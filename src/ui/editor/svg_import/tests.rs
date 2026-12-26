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
fn invalid_saved_geometry_leaves_the_original_tile_and_history_intact() {
    let (_, mut shapes) = saved_tile_file();
    shapes.elements.push(line(43.0, 1.0, 46.0, 1.0));
    let mut draft = PatternEditorState::default();
    let before = draft.tile.clone();
    draft.receive_svg(shapes);
    assert_eq!(draft.tile, before);
    assert!(!draft.can_undo());
    assert_eq!(
        draft.error.as_deref(),
        Some("An SVG shape does not fit inside its saved tile.")
    );
}
