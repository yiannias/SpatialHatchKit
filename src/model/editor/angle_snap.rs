//! Drawing-time angle snapping and the resize revalidation query -- the
//! UI-facing API for design doc decision (b), 2026-09-25: "while drawing
//! in the Pattern Editor, line/arc-chord directions snap to the nearest
//! angle that exports cleanly for the current tile shape, so every
//! pattern exports exactly... resizing the tile changes the available
//! angles -- the UI must re-validate existing geometry."
//!
//! Built directly on `convert`'s commensurate-lattice machinery so
//! "exportable" means exactly the same thing here as it does in
//! `to_fill_pattern_def`'s line-family synthesis and
//! `convert::stepped_arc_chords`'s curve stepping -- there's no separate,
//! looser notion of "close enough to snap to" that export would then turn
//! around and refuse.

use super::convert::{
    EXPORTABLE_MAX_K, exportable_direction_angles, exportable_directions_with_complexity,
    is_direction_exportable,
};
use super::tile::{PatternTile, TileElement};
use crate::model::Coordinate;
use std::f64::consts::PI;

/// Whether `direction` (any nonzero vector; only its angle matters -- a
/// line and its reverse are the same direction) is commensurate with a
/// `width` x `height` tile, i.e. would export as an exact repeat. Public
/// wrapper over `convert::is_direction_exportable` fixed to the shared
/// `EXPORTABLE_MAX_K` search depth, so a UI can check an arbitrary
/// direction (e.g. one it computed itself, not from `exportable_directions`)
/// against the same rule everything else in this module uses.
pub fn is_exportable_direction(direction: (f64, f64), width: f64, height: f64) -> bool {
    is_direction_exportable(direction, width, height, EXPORTABLE_MAX_K)
}

/// Every direction commensurate with a `width` x `height` tile, as angles
/// in `[0, PI)` (a line's angle and its +PI opposite are the same
/// direction), sorted ascending -- the UI's "list of angles that export
/// cleanly for the current tile shape" query. Bounded search
/// (`(2*EXPORTABLE_MAX_K+1)^2` candidate lattice pairs); recompute this
/// after every tile resize, since a resize changes which angles qualify
/// (the reason `validate_exportable` exists at all).
pub fn exportable_directions(width: f64, height: f64) -> Vec<f64> {
    exportable_direction_angles(width, height, EXPORTABLE_MAX_K)
}

fn circular_diff_mod_pi(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % PI;
    d.min(PI - d)
}

/// Clips the segment `start -> raw_end` to the tile's `[0,width] x
/// [0,height]` boundary, shortening it along the same direction if
/// `raw_end` would fall outside. `try_add` rejects out-of-bounds geometry
/// outright rather than clipping it (see `tile.rs`'s doc comment on why),
/// which means a UI that snapped an angle -- and thereby pushed the
/// endpoint past an edge the *unsnapped* cursor point was still inside --
/// needs the point pulled back in before it can call `try_add`, not an
/// error round-trip. Assumes `start` is itself within the tile (true for
/// drawing: `start` is either a prior committed endpoint or a click the
/// UI already clipped, per the same `try_add` doc comment's "the UI clips
/// an in-progress drag to the boundary itself" convention).
fn clip_to_tile(tile: &PatternTile, start: Coordinate, raw_end: Coordinate) -> Coordinate {
    if tile.contains(raw_end) {
        return raw_end;
    }
    let dx = raw_end.x() - start.x();
    let dy = raw_end.y() - start.y();
    let axis_bound = |s: f64, d: f64, hi: f64| -> f64 {
        if d.abs() < 1e-12 {
            return f64::INFINITY;
        }
        let target = if d > 0.0 { hi } else { 0.0 };
        ((target - s) / d).max(0.0)
    };
    let t = 1.0_f64
        .min(axis_bound(start.x(), dx, tile.width))
        .min(axis_bound(start.y(), dy, tile.height));
    Coordinate::new(start.x() + dx * t, start.y() + dy * t)
}

/// Complexity cap (`|r|+|s|`, see `convert::exportable_directions_with_complexity`)
/// for directions `snap_segment_end` will snap to. Deliberately much
/// tighter than `EXPORTABLE_MAX_K`'s full export-time search depth: with
/// every commensurate direction in play, the *literal* nearest one to
/// wherever the cursor happens to be is overwhelmingly likely to be some
/// obscure high-order lattice angle that is technically exact but not a
/// "nice" angle a person drawing by hand would recognize or want --
/// defeating the point of snapping at all. Capping to low complexity
/// keeps snap targets to the visually obvious angles (0/90/45 and the
/// tile's own simple diagonals); export-time code (`chord_to_family`,
/// `convert::stepped_arc_chords`) still searches the full depth, since it
/// isn't trying to "feel natural", only to be exact.
const SNAP_COMPLEXITY_CAP: i32 = 6;

/// Nearest-exportable-direction snap for a segment being drawn from a
/// fixed `start` to a live cursor position `cursor_end` -- the drawing-
/// time half of decision (b). Keeps the cursor's projected distance along
/// the snapped direction (so length tracks the cursor and only the angle
/// snaps), flips the direction to whichever sign points the same general
/// way the cursor is dragging (so a drag doesn't visually snap
/// "backward"), then clips the result to the tile boundary -- a snapped
/// angle can push the raw endpoint outside where the unsnapped cursor
/// point still was. See `SNAP_COMPLEXITY_CAP` for why this doesn't just
/// pick the literal closest commensurate direction.
/// The directions (radians, `0..PI`) a drawn line may snap to on `tile`: the
/// exportable ones simple enough to feel natural (see `SNAP_COMPLEXITY_CAP`).
pub fn snap_directions(tile: &PatternTile) -> Vec<f64> {
    let all_dirs = exportable_directions_with_complexity(tile.width, tile.height, EXPORTABLE_MAX_K);
    let simple: Vec<f64> = all_dirs
        .iter()
        .filter(|(_, score)| *score <= SNAP_COMPLEXITY_CAP)
        .map(|(a, _)| *a)
        .collect();
    if simple.is_empty() {
        all_dirs.into_iter().map(|(a, _)| a).collect()
    } else {
        simple
    }
}

/// Soft angle snap for a segment drawn from `start` to a live `cursor_end`:
/// when the cursor is within `cone` radians of an exportable direction the end
/// is pulled onto that ray (keeping its distance from `start`); anywhere else
/// the cursor is returned untouched, so the pencil moves freely between the
/// designated angles. Unlike [`snap_segment_end`] it never clips: a stroke may
/// run outside the tile and is cut at the boundary when it is committed.
pub fn soft_snap_segment_end(
    tile: &PatternTile,
    start: Coordinate,
    cursor_end: Coordinate,
    cone: f64,
) -> Coordinate {
    let (dx, dy) = (cursor_end.x() - start.x(), cursor_end.y() - start.y());
    let distance = dx.hypot(dy);
    if distance < 1e-9 {
        return cursor_end;
    }
    let designated: Vec<f64> = snap_directions(tile)
        .into_iter()
        .flat_map(|a| [a, a + PI])
        .collect();
    match spatial_geometry::angle_snap::soft_snap_angle(dy.atan2(dx), &designated, cone) {
        Some(angle) => Coordinate::new(
            start.x() + distance * angle.cos(),
            start.y() + distance * angle.sin(),
        ),
        None => cursor_end,
    }
}

pub fn snap_segment_end(
    tile: &PatternTile,
    start: Coordinate,
    cursor_end: Coordinate,
) -> Coordinate {
    let dx = cursor_end.x() - start.x();
    let dy = cursor_end.y() - start.y();
    if dx.hypot(dy) < 1e-9 {
        return start;
    }
    let raw_mod = dy.atan2(dx).rem_euclid(PI);
    let all_dirs = exportable_directions_with_complexity(tile.width, tile.height, EXPORTABLE_MAX_K);
    let simple: Vec<f64> = all_dirs
        .iter()
        .filter(|(_, score)| *score <= SNAP_COMPLEXITY_CAP)
        .map(|(a, _)| *a)
        .collect();
    // Fall back to the full set if the simple subset is somehow empty
    // (only possible for a degenerate near-zero tile) rather than
    // refusing to snap at all.
    let candidates: Vec<f64> = if simple.is_empty() {
        all_dirs.into_iter().map(|(a, _)| a).collect()
    } else {
        simple
    };
    let Some(best) = candidates.into_iter().min_by(|a, b| {
        circular_diff_mod_pi(*a, raw_mod)
            .partial_cmp(&circular_diff_mod_pi(*b, raw_mod))
            .unwrap()
    }) else {
        // No exportable direction at all (degenerate zero-size tile) --
        // nothing sensible to snap to, just clip the raw cursor point.
        return clip_to_tile(tile, start, cursor_end);
    };

    let (mut ux, mut uy) = (best.cos(), best.sin());
    if ux * dx + uy * dy < 0.0 {
        ux = -ux;
        uy = -uy;
    }
    let projected = dx * ux + dy * uy; // >= 0 after the flip above
    let raw_end = Coordinate::new(start.x() + ux * projected, start.y() + uy * projected);
    clip_to_tile(tile, start, raw_end)
}

/// Indices (into `tile.elements()`) of drawn `TileElement::Line`s whose
/// direction would no longer be commensurate with a `new_width` x
/// `new_height` tile -- the query a UI calls right after a resize (or
/// live, previewing a candidate size) per decision (b)'s "resizing the
/// tile changes the available angles -- the UI must re-validate existing
/// geometry".
///
/// **Only checks `Line` elements deliberately.** A line was snapped once
/// at draw time and stores a fixed direction that a resize can
/// invalidate. An arc has no single "direction" to invalidate in the same
/// sense -- `convert::stepped_arc_chords` re-derives its stepped,
/// exportable-direction approximation from whatever tile size is current
/// *at export time*, every time, so an arc never goes stale the way a
/// stored line direction can; there is nothing for this validator to
/// usefully flag about one. A direction check is translation-invariant
/// (only the delta between a line's two endpoints matters), so this
/// checks `tile`'s *original*, pre-resize element directions against the
/// *new* size directly -- correct regardless of whether the resize
/// anchors the origin-side edge (which would translate the elements) or
/// not, since translation never changes a line's direction.
pub fn validate_exportable(tile: &PatternTile, new_width: f64, new_height: f64) -> Vec<usize> {
    tile.elements()
        .iter()
        .enumerate()
        .filter_map(|(i, el)| match el {
            TileElement::Line { p0, p1 } => {
                let d = (p1.x() - p0.x(), p1.y() - p0.y());
                if d.0.hypot(d.1) < 1e-9 {
                    return None; // degenerate, nothing to invalidate
                }
                (!is_exportable_direction(d, new_width, new_height)).then_some(i)
            }
            TileElement::Arc { .. }
            | TileElement::Spline { .. }
            | TileElement::Sketch { .. }
            | TileElement::Point { .. } => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exportable_directions_on_a_square_tile_includes_the_axes_and_the_diagonal() {
        let dirs = exportable_directions(10.0, 10.0);
        let has_angle_near = |target: f64| dirs.iter().any(|a| (a - target).abs() < 1e-3);
        assert!(has_angle_near(0.0), "expected 0 degrees (horizontal)");
        assert!(has_angle_near(PI / 2.0), "expected 90 degrees (vertical)");
        assert!(has_angle_near(PI / 4.0), "expected 45 degrees (diagonal)");
        // Sorted ascending, no duplicates within the merge epsilon.
        for w in dirs.windows(2) {
            assert!(w[0] < w[1]);
        }
    }

    #[test]
    fn exportable_directions_on_a_2to1_tile_includes_the_half_slope() {
        let dirs = exportable_directions(20.0, 10.0);
        let has_angle_near = |target: f64| dirs.iter().any(|a| (a - target).abs() < 1e-3);
        // slope 0.5 = height/width is exact on a 2:1 tile (r=1, s=1 gives
        // vector (20,10), i.e. atan2(10,20)).
        assert!(has_angle_near((10.0_f64).atan2(20.0)));
    }

    #[test]
    fn exportable_directions_excludes_an_angle_that_needs_too_large_a_lattice_vector() {
        // 45 degrees needs r*width = s*height, i.e. r/s = height/width in
        // lowest terms. For a 17x13 tile that's 13/17 (already coprime),
        // so the smallest exact match is r=13, s=17 -- both past
        // `EXPORTABLE_MAX_K` (12), so this tile's search genuinely
        // shouldn't find it. (Contrast a "nice" ratio like 2:1 above,
        // where every angle whose slope is rational with small
        // numerator/denominator -- including 45 degrees itself -- stays
        // well within range.)
        let dirs = exportable_directions(17.0, 13.0);
        assert!(!dirs.iter().any(|a| (a - PI / 4.0).abs() < 1e-3));
    }

    #[test]
    fn soft_snap_captures_near_a_direction_and_leaves_the_rest_free() {
        let tile = PatternTile::new_square(10.0);
        let start = Coordinate::new(2.0, 2.0);
        let cone = 4.0_f64.to_radians();
        // About 1 degree off the diagonal: pulled onto it, distance kept.
        let near = Coordinate::new(2.0 + 8.0, 2.0 + 8.0 * 1.0175);
        let snapped = soft_snap_segment_end(&tile, start, near, cone);
        let (dx, dy) = (snapped.x() - start.x(), snapped.y() - start.y());
        assert!(
            (dx - dy).abs() < 1e-9,
            "on the 45 degree ray, got ({dx}, {dy})"
        );
        let kept = (near.x() - start.x()).hypot(near.y() - start.y());
        assert!((dx.hypot(dy) - kept).abs() < 1e-9);
        // A direction no cone covers: the cursor is untouched.
        let free = Coordinate::new(2.0 + 8.0, 2.0 + 8.0 * 0.6);
        let angle = (0.6_f64).atan();
        let covered = snap_directions(&tile)
            .into_iter()
            .any(|d| spatial_geometry::angle_snap::angular_distance(angle, d) <= cone);
        if !covered {
            assert_eq!(soft_snap_segment_end(&tile, start, free, cone), free);
        }
        // A zero cone never captures.
        assert_eq!(soft_snap_segment_end(&tile, start, near, 0.0), near);
    }

    #[test]
    fn snap_segment_end_picks_the_nearest_exportable_direction_on_a_square_tile() {
        let tile = PatternTile::new_square(10.0);
        let start = Coordinate::new(2.0, 2.0);
        // Cursor drags to a point just off the 45-degree diagonal --
        // should snap onto it, keeping the cursor's projected distance.
        let cursor = Coordinate::new(6.1, 5.9);
        let snapped = snap_segment_end(&tile, start, cursor);
        let dx = snapped.x() - start.x();
        let dy = snapped.y() - start.y();
        assert!(
            (dx - dy).abs() < 1e-6,
            "expected a 45-degree snap, got delta ({dx}, {dy})"
        );
        // Length should track the cursor's own projected distance, not
        // jump to some fixed step.
        let expected_len = ((cursor.x() - start.x()) * (1.0 / 2f64.sqrt())
            + (cursor.y() - start.y()) * (1.0 / 2f64.sqrt()))
        .abs();
        assert!((dx.hypot(dy) - expected_len).abs() < 1e-6);
    }

    #[test]
    fn snap_segment_end_picks_the_nearest_exportable_direction_on_a_2to1_tile() {
        let mut tile = PatternTile::new_square(20.0);
        tile.height = 10.0;
        let start = Coordinate::new(0.0, 0.0);
        // Near the 2:1 tile's exact half-slope direction (20,10).
        let cursor = Coordinate::new(8.0, 3.9);
        let snapped = snap_segment_end(&tile, start, cursor);
        let dx = snapped.x() - start.x();
        let dy = snapped.y() - start.y();
        assert!(
            (dy / dx - 0.5).abs() < 1e-6,
            "expected slope 0.5 (the 2:1 tile's commensurate diagonal), got {}",
            dy / dx
        );
    }

    #[test]
    fn snap_segment_end_clips_to_the_tile_boundary() {
        let tile = PatternTile::new_square(10.0);
        let start = Coordinate::new(8.0, 5.0);
        // Straight horizontal drag well past the right edge.
        let cursor = Coordinate::new(50.0, 5.0);
        let snapped = snap_segment_end(&tile, start, cursor);
        assert!((snapped.x() - 10.0).abs() < 1e-9);
        assert!((snapped.y() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn validate_exportable_flags_a_line_that_stops_being_commensurate_after_resize() {
        let mut tile = PatternTile::new_square(10.0);
        // Exactly 45 degrees -- commensurate on the original 10x10
        // square...
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(10.0, 10.0),
        })
        .unwrap();
        assert!(validate_exportable(&tile, 10.0, 10.0).is_empty());
        // ...but not on a 17x13 tile (see
        // `exportable_directions_excludes_an_angle_that_needs_too_large_a_lattice_vector`
        // for why 45 degrees needs r=13,s=17 there, past `EXPORTABLE_MAX_K`).
        let bad = validate_exportable(&tile, 17.0, 13.0);
        assert_eq!(bad, vec![0]);
    }

    #[test]
    fn validate_exportable_never_flags_arcs() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(5.0, 5.0),
            radius: 3.0,
            start_angle: 0.1234, // an arbitrary, non-"nice" sweep
            end_angle: 1.2345,
        })
        .unwrap();
        assert!(validate_exportable(&tile, 37.0, 11.0).is_empty());
    }

    #[test]
    fn validate_exportable_leaves_a_direction_alone_when_it_stays_commensurate() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 5.0),
            p1: Coordinate::new(10.0, 5.0),
        })
        .unwrap();
        // Horizontal is commensurate with any tile size.
        assert!(validate_exportable(&tile, 37.0, 11.0).is_empty());
    }
}
