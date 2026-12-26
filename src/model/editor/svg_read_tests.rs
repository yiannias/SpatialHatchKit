use super::*;
use crate::model::Coordinate;
use crate::model::editor::{PatternTile, tile_to_svg};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

fn read_mm(body: &str) -> SvgShapes {
    read_svg(&format!(
        r#"<svg xmlns="{SVG_NS}" width="120mm" height="120mm" viewBox="0 0 120 120">{body}</svg>"#
    ))
    .unwrap()
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

fn xy(point: Coordinate, expected: (f64, f64)) {
    near(point.x(), expected.0);
    near(point.y(), expected.1);
}

fn endpoints(element: &TileElement, start: (f64, f64), end: (f64, f64)) {
    let (a, b) = element.endpoints().unwrap();
    xy(a, start);
    xy(b, end);
}

fn same_shape(actual: &TileElement, expected: &TileElement) {
    match (actual, expected) {
        (
            TileElement::Arc { center: a, radius: ar, .. },
            TileElement::Arc { center: b, radius: br, .. },
        ) => {
            xy(*a, (b.x(), b.y()));
            near(*ar, *br);
            if let Some((p0, p1)) = expected.endpoints() {
                endpoints(actual, (p0.x(), p0.y()), (p1.x(), p1.y()));
            } else {
                assert!(actual.endpoints().is_none());
            }
        }
        (TileElement::Spline { control: a }, TileElement::Spline { control: b }) => {
            for (actual, expected) in a.iter().zip(b) {
                xy(*actual, (expected.x(), expected.y()));
            }
        }
        (TileElement::Point { at: a }, TileElement::Point { at: b }) => xy(*a, (b.x(), b.y())),
        (TileElement::Line { .. }, TileElement::Line { p0, p1 }) => {
            endpoints(actual, (p0.x(), p0.y()), (p1.x(), p1.y()));
        }
        _ => panic!("different geometry: {actual:?}, {expected:?}"),
    }
}

#[test]
fn basic_shapes_and_polygon_closing_edge() {
    let shapes = read_mm(
        r#"<line x1="0" y1="0" x2="8"/>
           <polyline points="1,1 2,1 2,2"/>
           <polygon points="1 1, 2 1, 2 2"/>
           <rect width="8" height="8"/>
           <circle cx="4" cy="4" r="1"/>
           <ellipse cx="4" cy="4" rx="2" ry="1"/>"#,
    );
    assert_eq!(shapes.elements.len(), 15);
    assert!(shapes.elements[..10].iter().all(|item| matches!(item, TileElement::Line { .. })));
    endpoints(&shapes.elements[0], (0.0, 8.0), (8.0, 8.0));
    endpoints(&shapes.elements[2], (2.0, 7.0), (2.0, 6.0));
    endpoints(&shapes.elements[5], (2.0, 6.0), (1.0, 7.0));
    let TileElement::Arc { center, radius, start_angle, end_angle } = &shapes.elements[10] else {
        panic!("expected a circle");
    };
    xy(*center, (4.0, 4.0));
    near(*radius, 1.0);
    near(*start_angle, 0.0);
    near(*end_angle, TAU);
    assert!(shapes.elements[11..].iter().all(|item| matches!(item, TileElement::Spline { .. })));
    endpoints(&shapes.elements[11], (6.0, 4.0), (4.0, 3.0));
    endpoints(&shapes.elements[14], (4.0, 5.0), (6.0, 4.0));
    let TileElement::Spline { control } = &shapes.elements[11] else {
        panic!("expected a quarter ellipse");
    };
    let handle = 4.0 * (2.0_f64.sqrt() - 1.0) / 3.0;
    xy(control[1], (6.0, 4.0 - handle));
    xy(control[2], (4.0 + 2.0 * handle, 3.0));
}

#[test]
fn rounded_rectangles_copy_and_clamp_radii() {
    let circle_corners = read_mm(r#"<rect width="10" height="6" ry="2"/>"#);
    assert_eq!(circle_corners.elements.len(), 8);
    for corner in circle_corners.elements.iter().skip(1).step_by(2) {
        let TileElement::Arc { radius, start_angle, end_angle, .. } = corner else {
            panic!("expected a circular corner");
        };
        near(*radius, 2.0);
        near(end_angle - start_angle, FRAC_PI_2);
    }
    let oval = read_mm(r#"<rect width="10" height="6" rx="90" ry="40"/>"#);
    assert_eq!(oval.elements.len(), 4);
    assert!(oval.elements.iter().all(|item| matches!(item, TileElement::Spline { .. })));
    endpoints(&oval.elements[0], (5.0, 6.0), (10.0, 3.0));
}

#[test]
fn every_command_accepts_relative_forms_and_implicit_repetitions() {
    let absolute = read_mm(
        r#"<path d="M10 10 20 10 H24 28 V15 20 L30 22 Z
          M40 40 C42 40 44 42 46 44 48 46 50 44 52 42
          S56 38 58 40 60 42 62 44 Q64 46 66 44 68 42 70 44 T74 44 78 44
          A4 4 0 0 1 82 48 4 4 0 0 1 86 52 Z"/>"#,
    );
    let relative = read_mm(
        r#"<path d="m10 10 10 0 h4 4 v5 5 l2 2 z
          m30 30 c2 0 4 2 6 4 2 2 4 0 6-2
          s4-4 6-2 2 2 4 4 q2 2 4 0 2-2 4 0 t4 0 4 0
          a4 4 0 0 1 4 4 4 4 0 0 1 4 4 z"/>"#,
    );
    assert_eq!(absolute.elements.len(), 18);
    assert_eq!(relative.elements.len(), absolute.elements.len());
    for (actual, expected) in relative.elements.iter().zip(&absolute.elements) {
        same_shape(actual, expected);
    }
    let TileElement::Spline { control } = &absolute.elements[9] else {
        panic!("expected a smooth cubic");
    };
    xy(control[1], (44.0, 12.0));
    let TileElement::Spline { control } = &absolute.elements[13] else {
        panic!("expected a smooth quadratic raised to cubic");
    };
    xy(control[1], (61.333333333333, 6.666666666667));
}

#[test]
fn compact_numbers_flags_and_exponents() {
    let shapes = read_mm(r#"<path d="M1.5.5-2 .5L-.5e1+2"/>"#);
    assert_eq!(shapes.elements.len(), 2);
    endpoints(&shapes.elements[0], (6.5, 1.5), (3.0, 1.5));
    endpoints(&shapes.elements[1], (3.0, 1.5), (0.0, 0.0));
    let packed = read_mm(r#"<path d="M0 0A10 10 0 0110 10a10 10 0 10-10-10"/>"#);
    let spaced = read_mm(r#"<path d="M0 0 A10 10 0 0 1 10 10 a10 10 0 1 0 -10 -10"/>"#);
    assert_eq!(packed.elements.len(), 2);
    for (actual, expected) in packed.elements.iter().zip(&spaced.elements) {
        same_shape(actual, expected);
    }
    let TileElement::Arc { start_angle, end_angle, .. } = &packed.elements[1] else {
        panic!("expected large circular arc");
    };
    near(end_angle - start_angle, 3.0 * FRAC_PI_2);
}

#[test]
fn smooth_handles_reset_after_unrelated_commands_and_bounds_use_cubic_extrema() {
    let shapes = read_mm(r#"<path d="M3 4 C3 12 11 12 11 4 H13 S14 5 15 4 T17 4"/>"#);
    let TileElement::Spline { control } = &shapes.elements[0] else {
        panic!("expected a cubic");
    };
    xy(control[0], (0.0, 6.0));
    xy(control[1], (0.0, -2.0));
    let TileElement::Spline { control } = &shapes.elements[2] else {
        panic!("expected a cubic");
    };
    xy(control[1], (10.0, 6.0));
    let TileElement::Spline { control } = &shapes.elements[3] else {
        panic!("expected a quadratic raised to cubic");
    };
    xy(control[1], (12.0, 6.0));
}

#[test]
fn transform_lists_compose_in_order_across_groups() {
    let shapes = read_mm(
        r#"<g transform="translate(20 30),scale(2 3)">
             <g transform="rotate(90 1 2) skewY(45) skewX(45)">
               <line transform="matrix(2 0 0 3 4 5)" x2="1" y2="2"/>
             </g>
           </g>"#,
    );
    endpoints(&shapes.elements[0], (28.0, 24.0), (0.0, 0.0));
}

#[test]
fn reflections_keep_an_open_arc_on_the_right_side() {
    let body = r#"<path d="M10 0 A10 10 0 0 1 0 10"/>"#;
    let plain = read_mm(body);
    endpoints(&plain.elements[0], (0.0, 0.0), (10.0, 10.0));
    let mirrored = read_mm(&format!(r#"<g transform="scale(-1 1)">{body}</g>"#));
    endpoints(&mirrored.elements[0], (0.0, 10.0), (10.0, 0.0));
    let TileElement::Arc { center, radius, start_angle, end_angle } = &mirrored.elements[0] else {
        panic!("expected a circular arc");
    };
    xy(*center, (10.0, 10.0));
    near(*radius, 10.0);
    near(end_angle - start_angle, FRAC_PI_2);
}

#[test]
fn noncircular_spans_remain_curves_and_a_transformed_ellipse_can_become_circular() {
    let shapes = read_mm(
        r#"<circle r="2" transform="scale(2 1)"/>
           <circle r="2" transform="skewX(30)"/>
           <path d="M0 0 A8 3 35 1 1 6 2"/>
           <ellipse rx="2" ry="1" transform="scale(1 2)"/>"#,
    );
    assert!((12..=13).contains(&shapes.elements.len()));
    let (last, curves) = shapes.elements.split_last().unwrap();
    assert!(curves.iter().all(|item| matches!(item, TileElement::Spline { .. })));
    let TileElement::Arc { radius, start_angle, end_angle, .. } = last else {
        panic!("expected circular geometry after scaling");
    };
    near(*radius, 2.0);
    near(end_angle - start_angle, TAU);
    for circle in curves[..8].chunks_exact(4) {
        let (first, _) = circle[0].endpoints().unwrap();
        let (_, last) = circle[3].endpoints().unwrap();
        xy(last, (first.x(), first.y()));
    }
}

#[test]
fn arc_radius_correction_and_zero_geometry() {
    let shapes = read_mm(
        r#"<path d="M0 0 L0 0 A1 1 0 0 1 4 0 A4 4 0 1 0 4 0 A0 4 0 0 1 8 0
                   C8 0 8 0 8 0 C8 2 9 2 8 0"/>
           <line/><rect width="0" height="5"/><circle r="0"/>
           <circle r="5" transform="scale(0)"/>"#,
    );
    assert_eq!(shapes.elements.len(), 3);
    let TileElement::Arc { radius, start_angle, end_angle, .. } = &shapes.elements[0] else {
        panic!("expected a corrected circular arc");
    };
    near(*radius, 2.0);
    near(end_angle - start_angle, PI);
    assert!(matches!(shapes.elements[1], TileElement::Line { .. }));
    assert!(matches!(shapes.elements[2], TileElement::Spline { .. }));
}

#[test]
fn physical_lengths_and_assumed_pixel_scale() {
    for unit in ["25.4mm", "2.54cm", "1in", "72pt", "6pc", "96px", "96"] {
        let shapes = read_svg(&format!(
            r#"<svg width="{unit}" height="{unit}" viewBox="0 0 1 1"><line x2="1" y2="1"/></svg>"#
        ))
        .unwrap();
        endpoints(&shapes.elements[0], (0.0, 25.4), (25.4, 0.0));
        assert_eq!(shapes.assumed_units, matches!(unit, "96px" | "96"));
    }
    let shapes = read_svg(r#"<svg width="1in"><line x2="96" y2="96"/></svg>"#).unwrap();
    endpoints(&shapes.elements[0], (0.0, 25.4), (25.4, 0.0));
    let shapes = read_svg(r#"<svg viewBox="-12 -7 96 96"><line x1="-12" y1="-7" x2="84" y2="89"/></svg>"#).unwrap();
    endpoints(&shapes.elements[0], (0.0, 25.4), (25.4, 0.0));
    assert!(shapes.assumed_units);
}

#[test]
fn viewbox_meet_none_and_nested_viewports() {
    for (aspect, width, height) in [("", 25.4, 25.4), (r#"preserveAspectRatio="none""#, 50.8, 25.4)] {
        let shapes = read_svg(&format!(
            r#"<svg width="2in" height="1in" viewBox="10 20 100 100" {aspect}>
                 <line x1="10" y1="20" x2="110" y2="120"/>
               </svg>"#
        ))
        .unwrap();
        endpoints(&shapes.elements[0], (0.0, height), (width, 0.0));
    }
    let shapes = read_mm(
        r#"<line x2="1"/>
           <svg x="20" y="30" width="40" height="20" viewBox="5 7 10 10">
             <line x1="5" y1="7" x2="15" y2="17"/>
           </svg>
           <svg x="20" y="30" width="40" height="20" viewBox="5 7 10 10" preserveAspectRatio="none">
             <line x1="5" y1="7" x2="15" y2="17"/>
           </svg>"#,
    );
    endpoints(&shapes.elements[0], (0.0, 50.0), (1.0, 50.0));
    endpoints(&shapes.elements[1], (30.0, 20.0), (50.0, 0.0));
    endpoints(&shapes.elements[2], (20.0, 20.0), (60.0, 0.0));

    let empty = read_svg(r#"<svg viewBox="0 0 0 100"><line x2="50"/></svg>"#).unwrap();
    assert!(empty.elements.is_empty());
}

#[test]
fn use_resolves_local_ids_and_applies_instance_transform_and_viewport() {
    let shapes = read_mm(
        r##"<defs>
              <g id="drawing" transform="translate(2 1)"><line x2="2" y2="1"/></g>
              <symbol id="symbol" viewBox="0 0 10 10"><line x2="10" y2="10"/></symbol>
            </defs>
            <use xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="#drawing" x="5" y="7" transform="scale(2)"/>
            <use href="#symbol" x="30" y="10" width="10" height="10"/>
            <use href="https://example.invalid/drawing.svg#drawing"/>"##,
    );
    assert_eq!(shapes.elements.len(), 2);
    endpoints(&shapes.elements[0], (0.0, 4.0), (4.0, 2.0));
    endpoints(&shapes.elements[1], (16.0, 10.0), (26.0, 0.0));
    assert_eq!(shapes.skipped.other, 1);
}

#[test]
fn skip_counts_respect_inheritance_explicit_fill_and_visibility() {
    let shapes = read_svg(
        r#"<svg>
            <defs><text>unused</text><image/><rect width="1" height="1" fill="red"/></defs>
            <g display="none"><text/><image/></g>
            <g visibility="hidden"><text/><rect width="1" height="1" fill="red"/>
              <text visibility="visible">shown</text>
            </g>
            <image/>
            <g fill="red">
              <rect width="1" height="1"/>
              <rect width="1" height="1" fill="red" style="fill: blue !important; fill: none"/>
              <rect width="1" height="1" style="fill: none"/>
              <rect width="1" height="1" style="display: none"/>
            </g>
            <rect width="1" height="1" stroke="black"/>
            <path d="M0 0 L1 0 0 1 Z" style="fill: red; stroke: black"/>
            <foreignObject/>
            <title>Title only</title>
          </svg>"#,
    )
    .unwrap();
    assert_eq!(shapes.elements.len(), 19);
    assert_eq!(shapes.skipped, SvgSkipped { text: 1, images: 1, fills: 3, other: 1 });
    assert_eq!(shapes.message().as_deref(), Some(
        "Skipped 1 text item, 1 image, 3 fills, and 1 other item. Sizes assumed at 96 units per inch."
    ));
    assert_eq!(read_mm("<line x2=\"1\"/>").message(), None);
    assert_eq!(SvgSkipped { text: 2, images: 1, ..SvgSkipped::default() }.message().as_deref(),
        Some("Skipped 2 text items and 1 image."));
}

#[test]
fn malformed_and_nonfinite_input_has_an_error() {
    for bad in [
        "<svg><g></svg>",
        "<html/>",
        "<svg viewBox='0 0 -1 10'/>",
    ] {
        assert!(read_svg(bad).is_err(), "{bad}");
    }
    for bad in [
        "<svg width='NaN'/>",
        "<svg><line x2='-inf'/></svg>",
        "<svg><path d='M0 0 L1e999 0'/></svg>",
        "<svg><line x2='1e308' transform='scale(100)'/></svg>",
        "<svg><g transform='scale(1e308) scale(10)'/></svg>",
    ] {
        assert_eq!(read_svg(bad), Err(SvgReadError::NonFinite), "{bad}");
    }
}

#[test]
fn doctype_accepts_local_entities_and_bounds_expansion() {
    let external = read_svg(
        r#"<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "https://example.invalid/svg.dtd">
           <svg><line x2="10"/></svg>"#,
    )
    .unwrap();
    assert_eq!(external.elements.len(), 1);
    let local = read_svg(
        "<!DOCTYPE svg [<!ENTITY number '10'><!ENTITY end '&number;'>]><svg><line x2='&end;'/></svg>",
    )
    .unwrap();
    endpoints(&local.elements[0], (0.0, 0.0), (10.0 * MM_PER_PX, 0.0));
    assert!(matches!(
        read_svg("<!DOCTYPE svg [<!ENTITY recursive '&recursive;'>]><svg>&recursive;</svg>"),
        Err(SvgReadError::Xml(_))
    ));
    let replacement = "x".repeat(1_024);
    let references = "&label;".repeat(MAX_EXPANDED_ENTITY_BYTES / replacement.len() + 1);
    let repeated = format!("<!DOCTYPE svg [<!ENTITY label '{replacement}'>]><svg id='{references}'/>");
    assert_eq!(read_svg(&repeated), Err(SvgReadError::EntityExpansionLimit));
}

#[test]
fn switch_visits_only_its_first_supported_child() {
    let shapes = read_mm(
        r#"<switch transform="scale(2)">
             <foreignObject requiredExtensions="http://ns.adobe.com/AdobeIllustrator/10.0/"/>
             <g requiredExtensions="http://example.invalid/unsupported"><line x2="80"/></g>
             <g><line x2="4"/></g>
             <g><line x2="20"/></g>
           </switch>"#,
    );
    assert_eq!(shapes.elements.len(), 1);
    endpoints(&shapes.elements[0], (0.0, 0.0), (8.0, 0.0));
    assert_eq!(shapes.skipped, SvgSkipped::default());
}

#[test]
fn root_percentages_leave_the_viewbox_in_charge_of_dimensions() {
    let shapes = read_svg(
        r#"<svg width="100%" height="100%" viewBox="0 0 96 48"><line x2="96" y2="48"/></svg>"#,
    )
    .unwrap();
    endpoints(&shapes.elements[0], (0.0, 12.7), (25.4, 0.0));
    assert!(shapes.assumed_units);
    let mixed = read_svg(
        r#"<svg width="1in" height="100%" viewBox="0 0 8 4"><line x2="8" y2="4"/></svg>"#,
    )
    .unwrap();
    endpoints(&mixed.elements[0], (0.0, 12.7), (25.4, 0.0));
    assert!(!mixed.assumed_units);
}

#[test]
fn em_and_ex_work_in_viewport_and_shape_lengths() {
    let shapes = read_svg(r#"<svg width="6em" height="12ex"><line x2="6em" y2="12ex"/></svg>"#).unwrap();
    endpoints(&shapes.elements[0], (0.0, 25.4), (25.4, 0.0));
    assert!(shapes.assumed_units);
    let scaled = read_svg(
        r#"<svg width="6em" height="12ex" viewBox="0 0 1 1"><line x2="1" y2="1"/></svg>"#,
    )
    .unwrap();
    endpoints(&scaled.elements[0], (0.0, 25.4), (25.4, 0.0));
}

#[test]
fn stylesheet_selectors_apply_paint_with_specificity_and_inheritance() {
    let shapes = read_mm(
        r#"<g class="layer off"><line x2="99"/><text/></g>
           <g class="hidden">
             <line x2="99"/>
             <line id="visible" x2="5"/>
           </g>
           <rect id="plain" class="filled" width="2" height="2"/>
           <rect class="filled" width="2" height="2" style="fill: none"/>
           <rect width="2" height="2" fill="none"/>
           <rect class="forced" width="2" height="2" style="fill: none"/>
           <style><![CDATA[
               /* Illustrator classes may share a rule. */
               .off, .unused { display: none }
               .hidden { visibility: hidden }
               #visible { visibility: visible }
               #plain { fill: none }
               rect { fill: red }
               .filled { fill: blue }
               .forced { fill: red !important }
               @media print { rect { display: none } rect { fill: none } }
           ]]></style>"#,
    );
    assert_eq!(shapes.elements.len(), 17);
    endpoints(&shapes.elements[0], (0.0, 2.0), (5.0, 2.0));
    assert_eq!(shapes.skipped, SvgSkipped { fills: 2, ..SvgSkipped::default() });
}

#[test]
fn near_zero_edges_including_close_are_omitted_without_a_warning() {
    let shapes = read_mm(
        r#"<path d="M0 0 L0.0000000001 0 L10 0 L0.0000000001 0 z"/>
           <path d="M0 0 L0.0000000001 0 z" fill="red"/>
           <line x1="1" x2="1.0000000001"/>"#,
    );
    assert_eq!(shapes.elements.len(), 2);
    assert_eq!(shapes.message(), None);
    assert_eq!(read_mm(r#"<path d="M0 0 L10 0 L0.001 0 z"/>"#).elements.len(), 3);
}

#[test]
fn repeated_references_charge_total_path_work_even_without_geometry() {
    let path = format!("M0 0 {}", "0 0 ".repeat(25_000));
    let uses = r##"<use href="#long"/>"##;
    let count = MAX_PATH_BYTES / path.len();
    let input = |count| format!(r#"<svg><defs><path id="long" d="{path}"/></defs>{}</svg>"#, uses.repeat(count));
    assert!(read_svg(&input(1)).unwrap().elements.is_empty());
    assert_eq!(read_svg(&input(count + 1)), Err(SvgReadError::PathWorkLimit));
}

#[test]
fn foreign_namespaces_are_silent() {
    let shapes = read_mm(
        r#"<sodipodi:namedview xmlns:sodipodi="http://sodipodi.sourceforge.net/DTD/sodipodi-0.dtd"/>
           <alien:line xmlns:alien="urn:example" x2="100"/>
           <line x2="5"/>"#,
    );
    assert_eq!(shapes.elements.len(), 1);
    assert_eq!(shapes.message(), None);
}

#[test]
fn malformed_shapes_leave_neither_partial_geometry_nor_bounds() {
    for bad in [
        "<path d='L0 0'/>",
        "<path d='M-500 -500 L-400 -400 L1' fill='red'/>",
        "<path d='M0 0 Z 1 2'/>",
        "<path d='M0 0 A1 1 0 2 0 1 1'/>",
        "<path d='M0 0 L1e+ 2'/>",
        "<polyline points='-500,-500 -400,-400 3'/>",
        "<line transform='skewX(1 2)'/>",
        "<rect width='-1'/>",
    ] {
        let shapes = read_mm(&format!("<line x1='8' y1='17' x2='10' y2='18'/>{bad}<line x1='10' y1='18' x2='12' y2='19'/>"));
        assert_eq!(shapes.elements.len(), 2, "{bad}");
        assert_eq!(shapes.skipped, SvgSkipped { other: 1, ..SvgSkipped::default() }, "{bad}");
        endpoints(&shapes.elements[0], (0.0, 2.0), (2.0, 1.0));
        endpoints(&shapes.elements[1], (2.0, 1.0), (4.0, 0.0));
    }
}

#[test]
fn visible_ignored_clipping_is_reported_without_trimming_the_outline() {
    let shapes = read_mm(
        r#"<defs><clipPath id="clip"><rect width="1" height="1"/></clipPath></defs>
           <g clip-path="url(#clip)"><line x2="10" style="clip-path: none"/></g>
           <line class="clipped" y1="2" x2="10" y2="2"/>
           <style>.clipped { clip-path: url(#clip) }</style>"#,
    );
    assert_eq!(shapes.elements.len(), 2);
    endpoints(&shapes.elements[0], (0.0, 2.0), (10.0, 2.0));
    assert_eq!(shapes.message().as_deref(), Some("Clipping was ignored."));
    let hidden = read_mm(r#"<g clip-path="url(#clip)" display="none"><line x2="10"/></g>"#);
    assert_eq!(hidden.message(), None);
    let css_only = read_mm(r#"<style>line { clip-path: url(#clip) }</style><line x2="10"/>"#);
    assert_eq!(css_only.message().as_deref(), Some("Clipping was ignored."));
    let inline = read_mm(r#"<line x2="10" style="clip-path: url(#clip)"/>"#);
    assert_eq!(inline.message().as_deref(), Some("Clipping was ignored."));
}

#[test]
fn byte_geometry_and_reference_limits() {
    let mut text = "<svg/>".to_owned();
    text.push_str(&" ".repeat(MAX_BYTES - text.len()));
    assert!(read_svg(&text).is_ok());
    text.push(' ');
    assert_eq!(read_svg(&text), Err(SvgReadError::FileTooLarge));

    let line = "<line x2='1'/>";
    let max = line.repeat(MAX_ELEMENTS);
    assert_eq!(read_svg(&format!("<svg>{max}</svg>")).unwrap().elements.len(), MAX_ELEMENTS);
    assert_eq!(read_svg(&format!("<svg>{max}{line}</svg>")), Err(SvgReadError::TooManyElements));
    assert_eq!(
        read_svg(r##"<svg><defs><g id="a"><use href="#b"/></g><g id="b"><use href="#a"/></g></defs><use href="#a"/></svg>"##),
        Err(SvgReadError::ReferenceLoop),
    );
    let nested = format!("<svg>{}{line}{}</svg>", "<g>".repeat(MAX_DEPTH), "</g>".repeat(MAX_DEPTH));
    assert_eq!(read_svg(&nested), Err(SvgReadError::TraversalLimit));
}

#[test]
fn tile_export_round_trips_all_geometry() {
    let c = Coordinate::new;
    let mut tile = PatternTile::new_rectangular(40.0, 31.0);
    for element in [
        TileElement::Line { p0: c(4.0, 6.0), p1: c(6.0, 9.0) },
        TileElement::Arc { center: c(10.0, 11.0), radius: 2.0, start_angle: 0.0, end_angle: FRAC_PI_2 },
        TileElement::Arc { center: c(10.0, 11.0), radius: 2.0, start_angle: FRAC_PI_2, end_angle: 0.0 },
        TileElement::Arc { center: c(20.0, 21.0), radius: POINT_RADIUS_MM, start_angle: 0.0, end_angle: TAU },
        TileElement::Spline { control: [c(3.0, 4.0), c(7.0, 5.0), c(10.0, 3.0), c(15.0, 6.0)] },
        TileElement::Sketch { points: vec![c(3.0, 3.0), c(4.0, 5.0), c(5.0, 3.0)] },
        TileElement::Point { at: c(22.0, 25.0) },
    ] {
        tile.try_add(element).unwrap();
    }
    let shapes = read_svg(&tile_to_svg(&tile, "Tile & point")).unwrap();
    assert_eq!(shapes.tile, Some((40.0, 31.0)));
    assert_eq!(shapes.message(), None);
    assert_eq!(shapes.elements.len(), 8);
    for (actual, expected) in shapes.elements[..2].iter().zip(tile.elements()) {
        same_shape(actual, expected);
    }
    let TileElement::Arc { center, radius, start_angle, end_angle } = &shapes.elements[2] else {
        panic!("expected a wrapped circular arc");
    };
    xy(*center, (10.0, 11.0));
    near(*radius, 2.0);
    near(end_angle - start_angle, 3.0 * FRAC_PI_2);
    endpoints(&shapes.elements[2], (10.0, 13.0), (12.0, 11.0));
    same_shape(&shapes.elements[3], &tile.elements()[3]);
    same_shape(&shapes.elements[4], &tile.elements()[4]);
    endpoints(&shapes.elements[5], (3.0, 3.0), (4.0, 5.0));
    endpoints(&shapes.elements[6], (4.0, 5.0), (5.0, 3.0));
    same_shape(&shapes.elements[7], &tile.elements()[6]);
}

#[test]
fn generic_svg_ids_and_tiny_filled_circles_do_not_trigger_tile_import() {
    let shapes = read_mm(
        r##"<rect id="repeat-boundary" width="10" height="10"/>
            <circle cx="4" cy="4" r="0.25" fill="#000000" stroke="none"/>"##,
    );
    assert_eq!(shapes.tile, None);
    assert_eq!(shapes.skipped.fills, 1);
    assert_eq!(shapes.elements.len(), 5);
    assert!(matches!(shapes.elements[4], TileElement::Arc { .. }));
}

#[test]
fn tile_padding_can_round_differently_from_the_repeat_size() {
    let tile = PatternTile::new_rectangular(0.00015, 1.0);
    let svg = tile_to_svg(&tile, "Small tile");
    assert!(svg.contains(r#"width="2.0002mm" height="3mm" viewBox="-1 -1 2.0002 3""#));
    assert!(svg.contains(r#"width="0.0001" height="1""#));
    let shapes = read_svg(&svg).unwrap();
    assert_eq!(shapes.tile, Some((0.0001, 1.0)));
    assert!(shapes.elements.is_empty());
}
