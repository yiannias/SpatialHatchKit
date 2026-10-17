#![cfg(feature = "ui")]

use spatial_hatch_kit::model::Coordinate;
use spatial_hatch_kit::model::editor::{ResizeEdge, TileElement, TileUnitPreference};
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

#[test]
fn boundary_point_snap_does_not_break_exportable_line_angle() {
    let mut state = PatternEditorState::new_square("test", 100.0);
    state.set_tool(PatternEditorTool::Line);
    state
        .tile
        .try_add(TileElement::Line {
            p0: Coordinate::new(20.0, 21.2),
            p1: Coordinate::new(100.0, 21.2),
        })
        .unwrap();
    state.click_tile(Coordinate::new(20.0, 20.0));
    state.click_tile(Coordinate::new(100.0, 20.0));
    assert!(matches!(
        state.tile.elements().last(),
        Some(TileElement::Line { p0, p1 })
            if *p0 == Coordinate::new(20.0, 20.0)
                && *p1 == Coordinate::new(100.0, 20.0)
    ));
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
