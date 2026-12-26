//! Tile edge resize -- item 2 of the Pattern Editor CORE task: dragging the
//! left/right or top/bottom edge, snapped to whole inches or whole
//! centimeters (the caller's unit preference; internal storage is always
//! mm, per `AGENTS.md`), with the opposite edge staying anchored so the
//! tile grows/shrinks from the edge actually being dragged.

use super::tile::{PatternEditError, PatternTile, TileElement};
use crate::model::Coordinate;

/// The two "whole units" a tile resize snaps to, per
/// `docs/design/2026-09-24_pattern-editor-and-libraries.md`: "Edge drags
/// snap to whole inches or whole centimeters, following the project's
/// user-facing unit preference". Deliberately a narrower type than
/// `sdb_core::ecs::resources::EcsUnits` (four variants, the document's
/// *storage* unit) -- this is the two-way *display* preference the design
/// doc actually specifies, and keeping it local avoids the Pattern Editor
/// core depending on `ecs::resources` at all (task requirement: no
/// dependence on app/document state beyond units).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileUnitPreference {
    Inches,
    Centimeters,
}

impl TileUnitPreference {
    /// One whole unit, in mm.
    pub(crate) fn step_mm(self) -> f64 {
        match self {
            TileUnitPreference::Inches => 25.4,
            TileUnitPreference::Centimeters => 10.0,
        }
    }
}

/// Which edge is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl ResizeEdge {
    fn is_horizontal_axis(self) -> bool {
        matches!(self, ResizeEdge::Left | ResizeEdge::Right)
    }

    /// Whether this edge sits at the tile's local origin (0,0) side. Moving
    /// an origin-side edge must translate existing geometry so the
    /// invariant "elements are in `[0,width]x[0,height]`, origin at
    /// bottom-left" keeps holding -- see `resize_edge`'s doc comment.
    fn is_origin_side(self) -> bool {
        matches!(self, ResizeEdge::Left | ResizeEdge::Bottom)
    }
}

/// Snaps `raw_mm` (an absolute new tile width or height, before snapping)
/// to the nearest whole inch/cm. Can round down to `0.0` for a target under
/// half a unit -- `resize_edge` is what turns that into `TooSmall`, since
/// whether zero/negative is even reachable depends on the caller's drag
/// direction, not on this pure rounding step.
pub fn snap_length(raw_mm: f64, unit: TileUnitPreference) -> f64 {
    let step = unit.step_mm();
    (raw_mm / step).round() * step
}

fn translate(element: &TileElement, dx: f64, dy: f64) -> TileElement {
    match element {
        TileElement::Spline { .. } | TileElement::Sketch { .. } | TileElement::Point { .. } => {
            element.translated(dx, dy)
        }
        TileElement::Line { p0, p1 } => TileElement::Line {
            p0: Coordinate::new(p0.x() + dx, p0.y() + dy),
            p1: Coordinate::new(p1.x() + dx, p1.y() + dy),
        },
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => TileElement::Arc {
            center: Coordinate::new(center.x() + dx, center.y() + dy),
            radius: *radius,
            start_angle: *start_angle,
            end_angle: *end_angle,
        },
    }
}

/// Resizes one edge of `tile`, snapping the target size to a whole inch/cm
/// per `unit`, and returns the new tile -- or refuses if the snapped size
/// would cut existing geometry.
///
/// **Decision (task item 2): reject the resize, don't clip.** Same
/// rationale as `PatternTile::try_add` (see its doc comment): clipping
/// drawn geometry on a resize is a silent, one-way loss of what the user
/// drew, and a shrink that would cut geometry is exactly the case where
/// the user needs to *see* what's in the way and choose (move it, delete
/// it, or don't shrink that far) rather than have it truncated for them.
/// A UI layer can preview the snapped target size live and gray out /
/// refuse the drag past the point that would start cutting geometry,
/// using the same `try_resize` call to test each candidate size.
///
/// Anchoring: dragging `Right`/`Top` leaves the origin-side edge (0,0)
/// fixed, so existing geometry's coordinates don't change, only
/// `width`/`height`. Dragging `Left`/`Bottom` leaves the *opposite* edge's
/// physical position fixed, which means the tile's local origin itself
/// moves -- every element is translated by `new_size - old_size` along
/// that axis so it stays positioned relative to the edge that didn't move
/// (worked out in the doc comment history: for the right edge fixed at
/// physical `old_origin + old_width`, solving `new_origin + new_width =
/// old_origin + old_width` for the per-element coordinate shift gives
/// `delta = new_width - old_width`).
pub fn resize_edge(
    tile: &PatternTile,
    edge: ResizeEdge,
    target_size_mm: f64,
    unit: TileUnitPreference,
) -> Result<PatternTile, PatternEditError> {
    let snapped = snap_length(target_size_mm, unit);
    if snapped < unit.step_mm() - 1e-9 {
        return Err(PatternEditError::TooSmall);
    }

    let (new_width, new_height, dx, dy) = if edge.is_horizontal_axis() {
        let delta = snapped - tile.width;
        let dx = if edge.is_origin_side() { delta } else { 0.0 };
        (snapped, tile.height, dx, 0.0)
    } else {
        let delta = snapped - tile.height;
        let dy = if edge.is_origin_side() { delta } else { 0.0 };
        (tile.width, snapped, 0.0, dy)
    };

    let mut candidate = PatternTile::new_square(0.0);
    candidate.width = new_width;
    candidate.height = new_height;

    for element in tile.elements() {
        let moved = translate(element, dx, dy);
        candidate
            .try_add(moved)
            .map_err(|_| PatternEditError::OutOfBounds)?;
    }

    for index in 0..tile.elements().len() {
        candidate.set_style(index, tile.style(index));
    }
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_translates_points_and_refuses_cutting_them() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Point {
            at: Coordinate::new(15.0, 5.0),
        })
        .unwrap();
        let grown = resize_edge(
            &tile,
            ResizeEdge::Left,
            30.0,
            TileUnitPreference::Centimeters,
        )
        .unwrap();
        assert_eq!(
            grown.elements()[0],
            TileElement::Point {
                at: Coordinate::new(25.0, 5.0)
            }
        );
        assert!(
            resize_edge(
                &tile,
                ResizeEdge::Right,
                10.0,
                TileUnitPreference::Centimeters
            )
            .is_err()
        );
    }

    #[test]
    fn snap_length_rounds_to_whole_inches() {
        // 52mm is ~2.05in -> snaps to 2in = 50.8mm.
        assert!((snap_length(52.0, TileUnitPreference::Inches) - 50.8).abs() < 1e-9);
    }

    #[test]
    fn snap_length_rounds_to_whole_centimeters() {
        // 47mm -> nearest cm is 5cm = 50mm.
        assert!((snap_length(47.0, TileUnitPreference::Centimeters) - 50.0).abs() < 1e-9);
    }

    #[test]
    fn snap_length_can_round_down_to_zero_for_a_sub_half_unit_target() {
        assert_eq!(snap_length(2.0, TileUnitPreference::Centimeters), 0.0);
    }

    #[test]
    fn dragging_right_edge_out_keeps_geometry_coordinates_unchanged() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(1.0, 1.0),
            p1: Coordinate::new(9.0, 9.0),
        })
        .unwrap();
        let resized = resize_edge(
            &tile,
            ResizeEdge::Right,
            20.0,
            TileUnitPreference::Centimeters,
        )
        .unwrap();
        assert_eq!(resized.width, 20.0); // already a whole cm (2cm), no rounding needed
        match resized.elements()[0] {
            TileElement::Line { p0, p1 } => {
                assert_eq!(p0.x(), 1.0);
                assert_eq!(p1.x(), 9.0);
            }
            _ => panic!("expected a line"),
        }
    }

    #[test]
    fn dragging_left_edge_translates_geometry_to_keep_the_right_edge_anchored() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(1.0, 1.0),
            p1: Coordinate::new(9.0, 9.0),
        })
        .unwrap();
        // Grow to 20mm (already a whole-cm value) by dragging the left edge.
        let resized = resize_edge(
            &tile,
            ResizeEdge::Left,
            20.0,
            TileUnitPreference::Centimeters,
        )
        .unwrap();
        assert_eq!(resized.width, 20.0);
        match resized.elements()[0] {
            TileElement::Line { p0, p1 } => {
                // delta = new_width - old_width = 10.0, added to x.
                assert!((p0.x() - 11.0).abs() < 1e-9);
                assert!((p1.x() - 19.0).abs() < 1e-9);
                assert_eq!(p0.y(), 1.0);
                assert_eq!(p1.y(), 9.0);
            }
            _ => panic!("expected a line"),
        }
    }

    #[test]
    fn shrinking_past_geometry_is_rejected_not_clipped() {
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(5.0, 5.0),
            p1: Coordinate::new(90.0, 90.0),
        })
        .unwrap();
        // Shrink width to ~10mm (1cm) -- the line's x=90 endpoint no longer fits.
        let result = resize_edge(
            &tile,
            ResizeEdge::Right,
            10.0,
            TileUnitPreference::Centimeters,
        );
        assert_eq!(result, Err(PatternEditError::OutOfBounds));
    }

    #[test]
    fn shrinking_to_clear_room_succeeds() {
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(5.0, 5.0),
            p1: Coordinate::new(20.0, 20.0),
        })
        .unwrap();
        let result = resize_edge(
            &tile,
            ResizeEdge::Right,
            30.0,
            TileUnitPreference::Centimeters,
        );
        assert!(result.is_ok());
        assert_eq!(result.unwrap().width, 30.0);
    }

    #[test]
    fn too_small_target_is_rejected() {
        let tile = PatternTile::new_square(10.0);
        let result = resize_edge(
            &tile,
            ResizeEdge::Right,
            0.2,
            TileUnitPreference::Centimeters,
        );
        assert_eq!(result, Err(PatternEditError::TooSmall));
    }
}
