use super::*;
use crate::model::{
    Coordinate,
    editor::{TileElement, tile_to_svg},
};
use std::io::{self, Cursor};

fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> TileElement {
    TileElement::Line {
        p0: Coordinate::new(x0, y0),
        p1: Coordinate::new(x1, y1),
    }
}

fn saved_tile_file() -> (PatternTile, SvgShapes) {
    let mut tile = PatternTile::new_rectangular(42.0, 69.0);
    tile.try_add(line(5.0, 6.0, 15.0, 6.0)).unwrap();
    let text = tile_to_svg(&tile, "Saved tile");
    let shapes = read_svg_bytes(Cursor::new(text.as_bytes()), text.len() as u64).unwrap();
    (tile, shapes)
}

#[test]
fn saved_tile_file_into_an_empty_draft_restores_size_and_coordinates_as_one_edit() {
    let (tile, shapes) = saved_tile_file();
    let mut draft = PatternEditorState::default();
    let before = draft.tile.clone();
    draft.receive_svg(shapes);
    assert_eq!(draft.tile, tile);
    assert!(draft.paste.is_none());
    assert!(draft.is_dirty());
    assert!(draft.undo());
    assert_eq!(draft.tile, before);
    assert!(!draft.can_undo());
    assert!(draft.redo());
    assert_eq!(draft.tile, tile);
}

#[test]
fn saved_tile_file_into_a_drawn_draft_uses_the_anchor_and_keeps_the_existing_size() {
    let (_, shapes) = saved_tile_file();
    let mut draft = PatternEditorState::default();
    draft.assists.grid_snap = false;
    draft.assists.object_snap = false;
    draft.tile.try_add(line(40.0, 55.0, 50.0, 55.0)).unwrap();
    draft.clear_history();
    let before = draft.tile.clone();
    draft.receive_svg(shapes);
    assert_eq!(draft.tile, before);
    assert!(draft.paste.is_some());
    draft.click_tile(Coordinate::new(20.0, 20.0));
    assert_eq!(
        draft.tile.elements(),
        &[line(40.0, 55.0, 50.0, 55.0), line(25.0, 26.0, 35.0, 26.0),]
    );
    assert_eq!(
        (draft.tile.width, draft.tile.height),
        (before.width, before.height)
    );
    assert!(draft.undo());
    assert_eq!(draft.tile, before);
    assert!(!draft.can_undo());
}

#[test]
fn oversized_svg_file_is_refused_before_reading_or_when_it_grows() {
    struct NeverRead;
    impl Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("an oversized file must not be read");
        }
    }

    let error = SvgReadError::FileTooLarge.to_string();
    assert_eq!(
        read_svg_bytes(NeverRead, MAX_BYTES as u64 + 1),
        Err(error.clone())
    );
    assert_eq!(read_svg_bytes(io::repeat(b'x'), 100), Err(error));
}

#[test]
fn saved_geometry_outside_the_rounding_tolerance_falls_back_to_placement() {
    let (_, mut shapes) = saved_tile_file();
    shapes.elements.push(line(43.0, 1.0, 46.0, 1.0));
    let mut draft = PatternEditorState::default();
    let before = draft.tile.clone();
    draft.receive_svg(shapes);
    assert_eq!(draft.tile, before);
    assert_eq!(
        draft
            .paste
            .as_ref()
            .and_then(|paste| paste.import_message.as_deref()),
        Some(SAVED_TILE_FALLBACK),
    );
    draft.assists.grid_snap = false;
    draft.assists.object_snap = false;
    draft.click_tile(Coordinate::new(10.0, 10.0));
    assert_eq!(
        draft.tile.elements(),
        &[line(15.0, 16.0, 25.0, 16.0), line(53.0, 11.0, 56.0, 11.0)]
    );
    assert!(draft.undo());
    assert_eq!(draft.tile, before);
    assert!(!draft.can_undo());
}

#[test]
fn exported_circles_filling_one_and_five_sixteenths_inch_squares_restore_as_circles() {
    for sixteenths in [1, 5] {
        let side = 25.4 * f64::from(sixteenths) / 16.0;
        let radius = side / 2.0;
        let mut tile = PatternTile::new_square(side);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(radius, radius),
            radius,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        let shapes = read_text(&tile_to_svg(&tile, "Tangent circle")).unwrap();
        let [rounded] = shapes.elements.as_slice() else {
            panic!("expected a circle")
        };
        assert!(
            Bounds::of(rounded).unwrap().max.x() > side,
            "export should round the circle past the edge"
        );
        let mut draft = PatternEditorState::default();
        let before = draft.tile.clone();
        draft.receive_svg(shapes);
        assert_eq!((draft.tile.width, draft.tile.height), (side, side));
        assert!(draft.paste.is_none());
        let [circle @ TileElement::Arc { radius: actual, .. }] = draft.tile.elements() else {
            panic!("the round trip should restore a true circle");
        };
        let bounds = Bounds::of(circle).unwrap();
        for actual in [
            bounds.min.x(),
            bounds.min.y(),
            side - bounds.max.x(),
            side - bounds.max.y(),
        ] {
            assert!(
                actual.abs() < 1e-9,
                "circle no longer touches all four edges"
            );
        }
        assert!((*actual - radius).abs() < 1e-9);
        assert!(draft.undo());
        assert_eq!(draft.tile, before);
        assert!(!draft.can_undo());
    }
}

#[test]
fn exported_open_arcs_snap_back_to_each_tile_edge_after_center_rounding() {
    use std::f64::consts::FRAC_PI_2;

    let edges = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)];
    for (side, radius_fraction, half_degrees) in [
        (1.5875, 0.28, 86.0_f64),
        (7.9375, 0.24, 88.0_f64),
        (80.0, 0.21, 85.0_f64),
    ] {
        let mut tile = PatternTile::new_square(side);
        let radius = side * radius_fraction;
        let mid = side / 2.0;
        let half_sweep = half_degrees.to_radians();
        for (edge, (dx, dy)) in edges.into_iter().enumerate() {
            let tangent_angle = edge as f64 * FRAC_PI_2;
            tile.try_add(TileElement::Arc {
                center: Coordinate::new(mid + dx * (mid - radius), mid + dy * (mid - radius)),
                radius,
                start_angle: tangent_angle - half_sweep,
                end_angle: tangent_angle + half_sweep,
            })
            .unwrap();
        }
        let outward = |element: &TileElement, edge: usize| {
            let bounds = Bounds::of(element).unwrap();
            [
                bounds.max.x() - side,
                bounds.max.y() - side,
                -bounds.min.x(),
                -bounds.min.y(),
            ][edge]
        };

        let shapes = read_text(&tile_to_svg(&tile, "Tangent arcs")).unwrap();
        assert_eq!(shapes.tile, Some((side, side)));
        assert_eq!(shapes.elements.len(), edges.len());
        for (edge, arc) in shapes.elements.iter().enumerate() {
            let spill = outward(arc, edge);
            assert!(
                (0.0002..SAVED_TILE_SNAP_MM).contains(&spill),
                "{side} mm, edge {edge}: the raw import should exceed the old tolerance, got {spill}"
            );
        }
        let mut draft = PatternEditorState::default();
        let before = draft.tile.clone();
        draft.receive_svg(shapes);
        assert!(draft.error.is_none());
        assert!(
            draft.paste.is_none(),
            "{side} mm should restore without placing"
        );
        assert_eq!((draft.tile.width, draft.tile.height), (side, side));
        assert_eq!(draft.tile.elements().len(), edges.len());
        for (edge, arc) in draft.tile.elements().iter().enumerate() {
            assert!(matches!(arc, TileElement::Arc { .. }) && arc.endpoints().is_some());
            assert!(outward(arc, edge).abs() <= BOUNDARY_EPSILON_MM);
        }
        assert!(draft.undo());
        assert_eq!(draft.tile, before);
        assert!(!draft.can_undo());
    }
}

#[test]
fn svg_tile_size_limits_are_checked_before_adopting_the_tile() {
    for (width, height) in [(0.0099, 1.0), (100_000.0001, 100.0), (10.0001, 0.01)] {
        let file = tile_to_svg(
            &PatternTile::new_rectangular(width, height),
            "Outside limits",
        );
        let shapes = read_text(&file).unwrap();
        assert!(
            shapes.tile.is_some(),
            "fixture should match the kit's export"
        );
        let mut draft = PatternEditorState::default();
        let before = draft.tile.clone();
        draft.receive_svg(shapes);
        assert_eq!(draft.error.as_deref(), Some(TILE_SIZE_MESSAGE));
        assert_eq!(draft.tile, before);
        assert!(!draft.can_undo());
    }
    for (width, height) in [(10.0, 0.01), (100_000.0, 100.0)] {
        let file = tile_to_svg(&PatternTile::new_rectangular(width, height), "On limits");
        let mut draft = PatternEditorState::default();
        draft.receive_svg(read_text(&file).unwrap());
        assert!(draft.error.is_none());
        assert_eq!((draft.tile.width, draft.tile.height), (width, height));
    }
}
