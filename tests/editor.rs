#![cfg(feature = "ui")]

use spatial_hatch_kit::model::Coordinate;
use spatial_hatch_kit::model::editor::{
    ResizeEdge, TileElement, TileUnitPreference, validate_exportable,
};
use spatial_hatch_kit::ui::editor::{PatternEditorState, PatternEditorTool};

#[test]
fn line_tool_commits_a_core_snapped_line_after_two_points() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state.click_tile(Coordinate::new(10.0, 10.0));
    assert!(state.tile.elements().is_empty());
    state.click_tile(Coordinate::new(40.0, 40.0));
    assert_eq!(state.tile.elements().len(), 1);
}

#[test]
fn line_tool_rejects_zero_length_geometry() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    let point = Coordinate::new(10.0, 10.0);
    state.click_tile(point);
    state.click_tile(point);
    assert!(state.tile.elements().is_empty());
}

#[test]
fn line_tool_clips_an_outside_cursor_to_the_tile_boundary() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state.click_tile(Coordinate::new(20.0, 20.0));
    state.click_tile(Coordinate::new(120.0, 20.0));
    assert!(matches!(
        state.tile.elements(),
        [TileElement::Line { p1, .. }] if *p1 == Coordinate::new(100.0, 20.0)
    ));
}

// Rule: an object snap in reach beats Polar, Ortho, and grid snap.
#[test]
fn an_object_snap_in_reach_wins_over_polar_and_leaves_the_untileable_warning() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state
        .tile
        .try_add(TileElement::Line {
            p0: Coordinate::new(20.0, 40.0),
            p1: Coordinate::new(100.0, 21.2),
        })
        .unwrap();
    state.click_tile(Coordinate::new(20.0, 20.0));
    // The raw pointer is 1.2 mm from the existing end at (100, 21.2), inside
    // the 1.76 mm reach, so the object snap wins over the Polar angle.
    state.click_tile(Coordinate::new(100.0, 20.0));
    assert!(matches!(
        state.tile.elements().last(),
        Some(TileElement::Line { p0, p1 })
            if *p0 == Coordinate::new(20.0, 20.0)
                && *p1 == Coordinate::new(100.0, 21.2)
    ));
    // That angle cannot repeat across the tile, so the editor flags the line.
    // The existing line is only checked for the new one's index: the new line is last.
    let new_line = state.tile.elements().len() - 1;
    let flagged = validate_exportable(&state.tile, state.tile.width, state.tile.height);
    assert!(flagged.contains(&new_line));
}

// The other half: the same clicks with the object snap out of reach keep the
// Polar angle, which repeats.
#[test]
fn polar_still_snaps_the_same_clicks_when_no_object_snap_is_in_reach() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state
        .tile
        .try_add(TileElement::Line {
            p0: Coordinate::new(20.0, 40.0),
            p1: Coordinate::new(100.0, 23.5),
        })
        .unwrap();
    state.click_tile(Coordinate::new(20.0, 20.0));
    // The existing end is 3.5 mm away, beyond the 1.76 mm reach.
    state.click_tile(Coordinate::new(100.0, 20.0));
    assert!(matches!(
        state.tile.elements().last(),
        Some(TileElement::Line { p0, p1 })
            if *p0 == Coordinate::new(20.0, 20.0)
                && *p1 == Coordinate::new(100.0, 20.0)
    ));
    // The existing line may be flagged by its own angle; the new line must not be.
    let new_line = state.tile.elements().len() - 1;
    let flagged = validate_exportable(&state.tile, state.tile.width, state.tile.height);
    assert!(!flagged.contains(&new_line));
}

#[test]
fn arc_tool_commits_true_arc_geometry_after_three_points() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Arc);
    state.click_tile(Coordinate::new(50.0, 50.0));
    state.click_tile(Coordinate::new(60.0, 50.0));
    state.click_tile(Coordinate::new(50.0, 60.0));
    assert!(matches!(state.tile.elements(), [TileElement::Arc { .. }]));
}

#[test]
fn changing_tools_clears_an_unfinished_element() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.click_tile(Coordinate::new(1.0, 1.0));
    state.set_tool(PatternEditorTool::Arc);
    state.click_tile(Coordinate::new(20.0, 20.0));
    state.click_tile(Coordinate::new(30.0, 20.0));
    state.click_tile(Coordinate::new(20.0, 30.0));
    assert!(matches!(
        state.tile.elements(),
        [TileElement::Arc { center, .. }] if *center == Coordinate::new(20.0, 20.0)
    ));
}

#[test]
fn resizing_freezes_preview_until_the_gesture_finishes() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.begin_resize(ResizeEdge::Right);
    state.update_resize(120.0, TileUnitPreference::Centimeters);
    assert_eq!(state.tile.width, 120.0);
    assert_eq!(state.preview_tile().width, 100.0);
    state.finish_resize();
    assert_eq!(state.preview_tile().width, 120.0);
}

#[test]
fn resize_flags_lines_that_no_longer_export_at_the_new_tile_shape() {
    let mut state = PatternEditorState::new_square("test", 170.0);
    state.set_tool(PatternEditorTool::Line);
    state.click_tile(Coordinate::new(10.0, 10.0));
    state.click_tile(Coordinate::new(110.0, 110.0));
    state.begin_resize(ResizeEdge::Top);
    state.update_resize(130.0, TileUnitPreference::Centimeters);
    state.finish_resize();
    assert_eq!(state.invalid_line_indices(), &[0]);
}

#[test]
fn pat_export_uses_the_core_definition_and_text_writer() {
    let mut tile = spatial_hatch_kit::model::editor::PatternTile::new_square(100.0);
    tile.try_add(TileElement::Line {
        p0: Coordinate::new(10.0, 50.0),
        p1: Coordinate::new(90.0, 50.0),
    })
    .unwrap();
    let text = spatial_hatch_kit::ui::editor::pattern_tile_pat_text_for(
        &tile,
        "Horizontal",
        0.05,
        "test description",
        spatial_hatch_kit::model::PatternUnit::Millimeters,
    );
    assert!(text.starts_with(";%UNITS=MM\n*Horizontal,test description\n"));
    assert!(text.lines().count() > 1);
}

#[test]
fn an_object_snap_in_reach_beats_ortho_at_the_raw_pointer() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state.assists.ortho = true;
    state
        .tile
        .try_add(TileElement::Line {
            p0: Coordinate::new(10.0, 10.0),
            p1: Coordinate::new(70.0, 80.0),
        })
        .unwrap();
    state.click_tile(Coordinate::new(30.0, 10.0));
    // Ortho alone would pull this to (70.3, 10). The raw pointer is 0.4 mm
    // from the existing end at (70, 80), so the object snap wins.
    state.click_tile(Coordinate::new(70.3, 79.8));
    assert!(matches!(
        state.tile.elements().last(),
        Some(TileElement::Line { p0, p1 })
            if *p0 == Coordinate::new(30.0, 10.0) && *p1 == Coordinate::new(70.0, 80.0)
    ));
}

// The red warning shows as soon as an untileable line is drawn, not only at
// export or resize.
#[test]
fn drawing_an_untileable_line_flags_it_at_once() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state.assists.angle_snap = false;
    state.assists.object_snap = false;
    state.click_tile(Coordinate::new(20.0, 20.0));
    state.click_tile(Coordinate::new(100.0, 21.2));
    assert_eq!(state.tile.elements().len(), 1);
    assert_eq!(state.invalid_line_indices(), &[0]);
}

// Deleting the untileable line clears the warning again.
#[test]
fn deleting_the_untileable_line_clears_the_warning() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state.assists.angle_snap = false;
    state.assists.object_snap = false;
    state.click_tile(Coordinate::new(20.0, 20.0));
    state.click_tile(Coordinate::new(100.0, 21.2));
    state.delete_selected();
    assert!(state.tile.elements().is_empty());
    assert!(state.invalid_line_indices().is_empty());
}
