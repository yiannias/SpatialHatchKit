//! SVG export of one pattern tile (Hatch Pattern Editor, "Export to... > SVG").
//!
//! A pure function: tile in, SVG text out. Unlike `.pat`, SVG can hold the
//! tile as drawn, so curves stay curves (SVG elliptical-arc and cubic Bezier
//! commands, never chords), points are dots, and a tile style's line type
//! becomes `stroke-dasharray`.
//!
//! Units are millimetres: the `viewBox` is in mm and `width`/`height` carry an
//! `mm` suffix, so the file opens at true size. The tile's own coordinates are
//! Y-up; the drawing sits in one group flipped with `matrix(1 0 0 -1 0 H)` so
//! every coordinate and angle below stays in the tile's own convention (an SVG
//! arc with `sweep-flag=1` then runs counter-clockwise, matching
//! `TileElement::Arc`). The viewBox is padded by [`MARGIN_MM`] on every side so
//! the repeat boundary and edge strokes are not clipped by half their width.
//!
//! Parallelization (ADR 0015): one tile, a few KB of output; there is nothing
//! to partition.

use super::tile::{PatternTile, TileElement};
use crate::model::line_pattern::{LinePattern, LinePatternElement};
use std::f64::consts::{PI, TAU};
use std::fmt::Write as _;

/// Stroke width of pattern geometry, mm (a typical fine hatch line).
pub const STROKE_WIDTH_MM: f64 = 0.25;
/// Radius of a Point element's dot, mm.
pub const POINT_RADIUS_MM: f64 = 0.25;
/// Padding around the tile inside the viewBox, mm.
pub const MARGIN_MM: f64 = 1.0;

/// Escapes text for XML element content and attribute values.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters other than tab/newline are not valid XML 1.0.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// A number at 4 decimals (0.1 micron), trimmed, with `-0` folded to `0`.
fn num(value: f64) -> String {
    let rounded = (value * 1e4).round() / 1e4 + 0.0;
    let mut text = format!("{rounded:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" { "0".into() } else { text }
}

/// `stroke-dasharray` value for a line pattern, or `None` for a solid line.
///
/// SVG alternates dash, gap, dash, gap. A `Dot` is a zero-length dash (drawn
/// as a dot by the round cap the caller sets); a leading space gets a
/// zero-length dash first; neighbours of the same kind merge; an odd tail is
/// closed with a zero gap so the list is always even. Embedded text/shape
/// marks are not drawn, but their reserved length stays as a gap.
fn dash_array(style: &LinePattern) -> Option<String> {
    let mut runs: Vec<(bool, f64)> = Vec::new(); // (drawn, length)
    let mut push = |drawn: bool, length: f64| match runs.last_mut() {
        Some((last, total)) if *last == drawn => *total += length,
        _ => runs.push((drawn, length)),
    };
    for element in &style.elements {
        match element {
            LinePatternElement::Dash { length_mm } => push(true, length_mm.abs()),
            LinePatternElement::Dot => push(true, 0.0),
            LinePatternElement::Space { length_mm } => push(false, length_mm.abs()),
            LinePatternElement::Text { length_mm, .. }
            | LinePatternElement::Shape { length_mm, .. } => push(false, length_mm.abs()),
        }
    }
    if runs.iter().map(|(_, length)| length).sum::<f64>() < 1e-9 {
        return None;
    }
    let mut values = Vec::new();
    if runs.first().is_some_and(|(drawn, _)| !drawn) {
        values.push(0.0);
    }
    values.extend(runs.iter().map(|(_, length)| *length));
    if values.len() % 2 == 1 {
        values.push(0.0);
    }
    Some(values.iter().map(|v| num(*v)).collect::<Vec<_>>().join(" "))
}

fn has_dot(style: &LinePattern) -> bool {
    style
        .elements
        .iter()
        .any(|element| matches!(element, LinePatternElement::Dot))
}

/// Renders `tile` as an SVG document titled `name`.
pub fn tile_to_svg(tile: &PatternTile, name: &str) -> String {
    let (w, h) = (tile.width, tile.height);
    let total_w = w + 2.0 * MARGIN_MM;
    let total_h = h + 2.0 * MARGIN_MM;
    let mut out = String::new();
    let _ = writeln!(out, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}mm" height="{}mm" viewBox="{} {} {} {}">"#,
        num(total_w),
        num(total_h),
        num(-MARGIN_MM),
        num(-MARGIN_MM),
        num(total_w),
        num(total_h),
    );
    let _ = writeln!(out, "<title>{}</title>", escape(name));
    let _ = writeln!(
        out,
        r##"<g transform="matrix(1 0 0 -1 0 {})" fill="none" stroke="#000000" stroke-width="{}">"##,
        num(h),
        num(STROKE_WIDTH_MM),
    );
    let _ = writeln!(
        out,
        r##"<rect id="repeat-boundary" x="0" y="0" width="{}" height="{}" stroke="#808080" stroke-dasharray="1.5 1"/>"##,
        num(w),
        num(h),
    );
    for (index, element) in tile.elements().iter().enumerate() {
        let style = tile.style(index);
        let mut attrs = String::new();
        // A point is a dot whatever its style; everything else takes the
        // style's dash list.
        if !matches!(element, TileElement::Point { .. }) {
            if let Some(dashes) = dash_array(&style) {
                let _ = write!(attrs, r#" stroke-dasharray="{dashes}""#);
                if has_dot(&style) {
                    attrs.push_str(r#" stroke-linecap="round""#);
                }
            }
        }
        match element {
            TileElement::Line { p0, p1 } => {
                let _ = writeln!(
                    out,
                    r#"<line x1="{}" y1="{}" x2="{}" y2="{}"{attrs}/>"#,
                    num(p0.x()),
                    num(p0.y()),
                    num(p1.x()),
                    num(p1.y()),
                );
            }
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                let mut sweep = end_angle - start_angle;
                if sweep < 0.0 {
                    sweep = sweep.rem_euclid(TAU);
                }
                if sweep.abs() < 1e-12 || sweep >= TAU - 1e-9 {
                    let _ = writeln!(
                        out,
                        r#"<circle cx="{}" cy="{}" r="{}"{attrs}/>"#,
                        num(center.x()),
                        num(center.y()),
                        num(*radius),
                    );
                } else {
                    let at = |angle: f64| {
                        (
                            center.x() + radius * angle.cos(),
                            center.y() + radius * angle.sin(),
                        )
                    };
                    let (x0, y0) = at(*start_angle);
                    let (x1, y1) = at(start_angle + sweep);
                    let large = u8::from(sweep > PI);
                    let _ = writeln!(
                        out,
                        r#"<path d="M {} {} A {r} {r} 0 {large} 1 {} {}"{attrs}/>"#,
                        num(x0),
                        num(y0),
                        num(x1),
                        num(y1),
                        r = num(*radius),
                    );
                }
            }
            TileElement::Spline { control: c } => {
                let _ = writeln!(
                    out,
                    r#"<path d="M {} {} C {} {}, {} {}, {} {}"{attrs}/>"#,
                    num(c[0].x()),
                    num(c[0].y()),
                    num(c[1].x()),
                    num(c[1].y()),
                    num(c[2].x()),
                    num(c[2].y()),
                    num(c[3].x()),
                    num(c[3].y()),
                );
            }
            TileElement::Sketch { points } => {
                let mut d = String::new();
                for (i, p) in points.iter().enumerate() {
                    let _ = write!(
                        d,
                        "{}{} {}",
                        if i == 0 { "M " } else { " L " },
                        num(p.x()),
                        num(p.y())
                    );
                }
                if !d.is_empty() {
                    let _ = writeln!(out, r#"<path d="{d}"{attrs}/>"#);
                }
            }
            TileElement::Point { at } => {
                let _ = writeln!(
                    out,
                    r##"<circle cx="{}" cy="{}" r="{}" fill="#000000" stroke="none"/>"##,
                    num(at.x()),
                    num(at.y()),
                    num(POINT_RADIUS_MM),
                );
            }
        }
    }
    out.push_str("</g>\n</svg>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Coordinate;

    fn c(x: f64, y: f64) -> Coordinate {
        Coordinate::new(x, y)
    }

    fn tile() -> PatternTile {
        PatternTile::new_rectangular(20.0, 10.0)
    }

    #[test]
    fn document_is_millimetres_with_a_padded_viewbox_and_flipped_group() {
        let svg = tile_to_svg(&tile(), "Plain");
        assert!(svg.starts_with("<?xml"));
        assert!(svg.contains(r#"width="22mm" height="12mm" viewBox="-1 -1 22 12""#));
        assert!(svg.contains(r#"transform="matrix(1 0 0 -1 0 10)""#));
        assert!(svg.contains("<title>Plain</title>"));
        assert!(svg.trim_end().ends_with("</svg>"));
    }

    #[test]
    fn repeat_boundary_is_a_dashed_rect_of_the_tile_size() {
        let svg = tile_to_svg(&tile(), "t");
        assert!(svg.contains(r#"<rect id="repeat-boundary" x="0" y="0" width="20" height="10""#));
        assert!(svg.contains(r#"stroke-dasharray="1.5 1""#));
    }

    #[test]
    fn line_uses_tile_coordinates() {
        let mut t = tile();
        t.try_add(TileElement::Line {
            p0: c(0.0, 5.0),
            p1: c(20.0, 5.0),
        })
        .unwrap();
        let svg = tile_to_svg(&t, "t");
        assert!(
            svg.contains(r#"<line x1="0" y1="5" x2="20" y2="5"/>"#),
            "{svg}"
        );
    }

    #[test]
    fn short_arc_is_a_true_svg_arc_not_chords() {
        let mut t = tile();
        t.try_add(TileElement::Arc {
            center: c(10.0, 5.0),
            radius: 3.0,
            start_angle: 0.0,
            end_angle: PI / 2.0,
        })
        .unwrap();
        let svg = tile_to_svg(&t, "t");
        // Quarter turn CCW from (13,5) to (10,8): small arc, positive sweep.
        assert!(svg.contains(r#"d="M 13 5 A 3 3 0 0 1 10 8""#), "{svg}");
        assert!(!svg.contains(" L "));
    }

    #[test]
    fn arc_over_half_a_turn_sets_the_large_arc_flag() {
        let mut t = tile();
        t.try_add(TileElement::Arc {
            center: c(10.0, 5.0),
            radius: 3.0,
            start_angle: 0.0,
            end_angle: 1.5 * PI,
        })
        .unwrap();
        let svg = tile_to_svg(&t, "t");
        assert!(svg.contains(r#"d="M 13 5 A 3 3 0 1 1 10 2""#), "{svg}");
    }

    #[test]
    fn arc_wrapping_past_zero_sweeps_ccw() {
        let mut t = tile();
        // 270 deg to 90 deg: CCW through 0, a half turn: not "large".
        t.try_add(TileElement::Arc {
            center: c(10.0, 5.0),
            radius: 2.0,
            start_angle: 1.5 * PI,
            end_angle: PI / 2.0,
        })
        .unwrap();
        let svg = tile_to_svg(&t, "t");
        assert!(svg.contains(" 0 0 1 "), "{svg}");
    }

    #[test]
    fn full_circle_is_a_circle_element() {
        let mut t = tile();
        t.try_add(TileElement::Arc {
            center: c(10.0, 5.0),
            radius: 2.0,
            start_angle: 0.0,
            end_angle: TAU,
        })
        .unwrap();
        let svg = tile_to_svg(&t, "t");
        assert!(svg.contains(r#"<circle cx="10" cy="5" r="2"/>"#), "{svg}");
    }

    #[test]
    fn spline_is_one_cubic_bezier() {
        let mut t = tile();
        t.try_add(TileElement::Spline {
            control: [c(2.0, 2.0), c(5.0, 8.0), c(10.0, 1.0), c(14.0, 6.0)],
        })
        .unwrap();
        let svg = tile_to_svg(&t, "t");
        assert!(svg.contains(r#"d="M 2 2 C 5 8, 10 1, 14 6""#), "{svg}");
    }

    #[test]
    fn sketch_is_a_polyline_through_its_points() {
        let mut t = tile();
        t.try_add(TileElement::Sketch {
            points: vec![c(1.0, 1.0), c(2.0, 3.0), c(4.0, 2.0)],
        })
        .unwrap();
        let svg = tile_to_svg(&t, "t");
        assert!(svg.contains(r#"d="M 1 1 L 2 3 L 4 2""#), "{svg}");
    }

    #[test]
    fn point_is_a_filled_dot() {
        let mut t = tile();
        t.try_add(TileElement::Point { at: c(5.0, 5.0) }).unwrap();
        let svg = tile_to_svg(&t, "t");
        assert!(
            svg.contains(r##"<circle cx="5" cy="5" r="0.25" fill="#000000" stroke="none"/>"##),
            "{svg}"
        );
    }

    fn dashed(elements: Vec<LinePatternElement>) -> LinePattern {
        LinePattern {
            name: "Custom".into(),
            description: String::new(),
            elements,
            builtin: false,
            meta: Default::default(),
        }
    }

    fn styled_line(style: LinePattern) -> String {
        let mut t = tile();
        t.try_add(TileElement::Line {
            p0: c(0.0, 5.0),
            p1: c(20.0, 5.0),
        })
        .unwrap();
        t.set_style(0, style);
        tile_to_svg(&t, "t")
    }

    #[test]
    fn dashed_style_becomes_stroke_dasharray() {
        let svg = styled_line(dashed(vec![
            LinePatternElement::Dash { length_mm: 3.0 },
            LinePatternElement::Space { length_mm: 1.5 },
        ]));
        assert!(
            svg.contains(r#"<line x1="0" y1="5" x2="20" y2="5" stroke-dasharray="3 1.5"/>"#),
            "{svg}"
        );
    }

    #[test]
    fn dot_is_a_zero_dash_with_round_caps() {
        let svg = styled_line(dashed(vec![
            LinePatternElement::Dash { length_mm: 4.0 },
            LinePatternElement::Space { length_mm: 1.0 },
            LinePatternElement::Dot,
            LinePatternElement::Space { length_mm: 1.0 },
        ]));
        assert!(
            svg.contains(r#"stroke-dasharray="4 1 0 1" stroke-linecap="round""#),
            "{svg}"
        );
    }

    #[test]
    fn odd_or_space_first_lists_are_made_even() {
        assert_eq!(
            dash_array(&dashed(vec![LinePatternElement::Dash { length_mm: 2.0 }])).as_deref(),
            Some("2 0")
        );
        assert_eq!(
            dash_array(&dashed(vec![
                LinePatternElement::Space { length_mm: 1.0 },
                LinePatternElement::Dash { length_mm: 2.0 },
            ]))
            .as_deref(),
            Some("0 1 2 0")
        );
    }

    #[test]
    fn continuous_style_has_no_dasharray_on_the_element() {
        let svg = styled_line(LinePattern::continuous());
        assert!(
            svg.contains(r#"<line x1="0" y1="5" x2="20" y2="5"/>"#),
            "{svg}"
        );
    }

    #[test]
    fn pattern_name_is_escaped() {
        let svg = tile_to_svg(&tile(), r#"A&B <"x"> 'y'"#);
        assert!(
            svg.contains("<title>A&amp;B &lt;&quot;x&quot;&gt; &apos;y&apos;</title>"),
            "{svg}"
        );
    }

    #[test]
    fn numbers_are_trimmed_and_never_negative_zero() {
        assert_eq!(num(3.0), "3");
        assert_eq!(num(-0.00001), "0");
        assert_eq!(num(1.23456), "1.2346");
        assert_eq!(num(0.5), "0.5");
    }
}
