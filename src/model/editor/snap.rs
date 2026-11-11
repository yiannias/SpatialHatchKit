//! Boundary snap points -- item 3 of the Pattern Editor CORE task.
//!
//! Rectangular tiling repeats a tile by pure translation: `(width, 0)`
//! horizontally, `(0, height)` vertically, no brick-style stagger (the
//! design doc doesn't ask for one, and nothing else in the task implies
//! it). Under that model, a point on the left edge at height `y` and the
//! point on the right edge at the *same* `y` are the same physical point
//! once two tiles sit side by side -- that's "the point on the opposite
//! edge where the pattern continues into the neighboring tile" from the
//! design doc, and it's just a coordinate swap (`0 <-> width` or
//! `0 <-> height`), not a projection or search.

use super::tile::{BOUNDARY_EPSILON_MM, PatternTile, TileElement};
use crate::model::Coordinate;

/// Which of the tile's four edges a boundary point sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl TileEdge {
    /// The edge directly opposite -- where a crossing continues into the
    /// neighboring tile.
    pub fn opposite(self) -> TileEdge {
        match self {
            TileEdge::Left => TileEdge::Right,
            TileEdge::Right => TileEdge::Left,
            TileEdge::Top => TileEdge::Bottom,
            TileEdge::Bottom => TileEdge::Top,
        }
    }
}

/// One snap point on a tile boundary. `is_continuation` distinguishes a
/// point the user actually drew geometry up to (`false`) from its
/// computed mirror on the opposite edge (`true`) -- both are snap points
/// per the design doc ("After geometry is committed, all boundary points
/// (both sides) are snap points"), but a UI may want to style them
/// differently (e.g. the doc's "highlighted dot" vs. the delayed "matching
/// dot" on the far side).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoundarySnapPoint {
    pub edge: TileEdge,
    pub point: Coordinate,
    pub is_continuation: bool,
}

/// Classifies which edge(s) `point` sits on, if any (a corner sits on two).
fn edges_touched(tile: &PatternTile, point: Coordinate) -> Vec<TileEdge> {
    let mut edges = Vec::new();
    if point.x().abs() <= BOUNDARY_EPSILON_MM {
        edges.push(TileEdge::Left);
    }
    if (point.x() - tile.width).abs() <= BOUNDARY_EPSILON_MM {
        edges.push(TileEdge::Right);
    }
    if point.y().abs() <= BOUNDARY_EPSILON_MM {
        edges.push(TileEdge::Bottom);
    }
    if (point.y() - tile.height).abs() <= BOUNDARY_EPSILON_MM {
        edges.push(TileEdge::Top);
    }
    edges
}

/// The point on `edge`'s opposite edge that continues the pattern, per the
/// module doc comment's "pure translation" tiling model.
pub fn opposite_edge_point(tile: &PatternTile, point: Coordinate, edge: TileEdge) -> Coordinate {
    match edge {
        TileEdge::Left => Coordinate::new(tile.width, point.y()),
        TileEdge::Right => Coordinate::new(0.0, point.y()),
        TileEdge::Bottom => Coordinate::new(point.x(), tile.height),
        TileEdge::Top => Coordinate::new(point.x(), 0.0),
    }
}

impl PatternTile {
    /// Every boundary snap point in the tile: for each drawn element whose
    /// endpoint touches an edge, the point itself plus its continuation on
    /// the opposite edge. Query API for a UI's "list of boundary points"
    /// (task item 3).
    pub fn boundary_points(&self) -> Vec<BoundarySnapPoint> {
        let mut points = Vec::new();
        for element in self.elements() {
            let Some((p0, p1)) = element.endpoints() else {
                continue; // full circle -- no boundary-touching endpoints
            };
            for p in [p0, p1] {
                for edge in edges_touched(self, p) {
                    points.push(BoundarySnapPoint {
                        edge,
                        point: p,
                        is_continuation: false,
                    });
                    points.push(BoundarySnapPoint {
                        edge: edge.opposite(),
                        point: opposite_edge_point(self, p, edge),
                        is_continuation: true,
                    });
                }
            }
        }
        points
    }

    /// The nearest boundary snap point to `near`, within `tolerance_mm` --
    /// query API for a UI's cursor-snap behavior (task item 3). `None` if
    /// nothing is within tolerance. Linear scan: a hand-drawn tile has at
    /// most a few dozen boundary points, nowhere near needing a spatial
    /// index.
    pub fn nearest_snap_point(
        &self,
        near: Coordinate,
        tolerance_mm: f64,
    ) -> Option<BoundarySnapPoint> {
        self.boundary_points()
            .into_iter()
            .map(|bp| {
                let d = (bp.point.x() - near.x()).hypot(bp.point.y() - near.y());
                (bp, d)
            })
            .filter(|(_, d)| *d <= tolerance_mm)
            .min_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap())
            .map(|(bp, _)| bp)
    }

    /// The nearest end of any drawn element (line, arc, spline or sketch
    /// end; a point itself) within `tolerance_mm` of `near`. Unlike
    /// `nearest_snap_point` it also finds ends strictly inside the tile, so a
    /// new line can join an existing vertex.
    pub fn nearest_element_end(&self, near: Coordinate, tolerance_mm: f64) -> Option<Coordinate> {
        let ends = self.elements().iter().flat_map(|element| match element {
            TileElement::Point { at } => vec![*at],
            other => other
                .endpoints()
                .map(|(a, b)| vec![a, b])
                .unwrap_or_default(),
        });
        ends.map(|p| (p, (p.x() - near.x()).hypot(p.y() - near.y())))
            .filter(|(_, d)| *d <= tolerance_mm)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(p, _)| p)
    }

    /// The nearest midpoint of a finite line or partial arc within
    /// `tolerance_mm`. Arc midpoints lie halfway along the stored sweep, matching SDB's
    /// object-snap convention rather than using the chord midpoint. Splines
    /// and freehand sketches are omitted because their midpoint convention
    /// (parameter versus travelled length, and per-span versus whole stroke)
    /// is not established for the Pattern Editor.
    pub fn nearest_element_midpoint(
        &self,
        near: Coordinate,
        tolerance_mm: f64,
    ) -> Option<Coordinate> {
        self.elements()
            .iter()
            .filter_map(|element| match element {
                TileElement::Line { p0, p1 } => Some(Coordinate::new(
                    (p0.x() + p1.x()) * 0.5,
                    (p0.y() + p1.y()) * 0.5,
                )),
                TileElement::Arc {
                    center,
                    radius,
                    start_angle,
                    end_angle,
                } => {
                    // A closed circle has no distinguished midpoint (and
                    // SDB treats Circle2D as center/quadrant snaps).
                    if (end_angle - start_angle).abs() >= 2.0 * std::f64::consts::PI - 1e-9 {
                        return None;
                    }
                    let angle = (start_angle + end_angle) * 0.5;
                    Some(Coordinate::new(
                        center.x() + radius * angle.cos(),
                        center.y() + radius * angle.sin(),
                    ))
                }
                TileElement::Spline { .. }
                | TileElement::Sketch { .. }
                | TileElement::Point { .. } => None,
            })
            .map(|point| (point, (point.x() - near.x()).hypot(point.y() - near.y())))
            .filter(|(_, distance)| *distance <= tolerance_mm)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(point, _)| point)
    }

    /// For a segment that exits the tile at `edge` (one endpoint sits on
    /// that edge), the ghost element as it would appear entering from the
    /// opposite edge of the *same* tile view -- i.e. `element` translated
    /// by `-(width,0)`/`-(0,height)` so the neighboring tile's copy of it
    /// is expressed in this tile's own local frame. This is the query API
    /// behind the design doc's "a matching dot appears on the opposite
    /// boundary" preview: a UI can draw this returned element as a faint
    /// continuation stub coming in from the far edge.
    pub fn continuation(&self, element: &TileElement, edge: TileEdge) -> TileElement {
        let (dx, dy) = match edge {
            TileEdge::Left => (self.width, 0.0),
            TileEdge::Right => (-self.width, 0.0),
            TileEdge::Bottom => (0.0, self.height),
            TileEdge::Top => (0.0, -self.height),
        };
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_horizontal_line_across_the_tile_produces_left_and_right_boundary_points() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 5.0),
            p1: Coordinate::new(10.0, 5.0),
        })
        .unwrap();
        let points = tile.boundary_points();
        // 2 endpoints x (self + mirror) = 4 boundary snap points.
        assert_eq!(points.len(), 4);
        assert!(
            points
                .iter()
                .any(|p| p.edge == TileEdge::Left && !p.is_continuation && p.point.x() == 0.0)
        );
        assert!(
            points
                .iter()
                .any(|p| p.edge == TileEdge::Right && p.is_continuation && p.point.x() == 10.0)
        );
    }

    #[test]
    fn opposite_edge_point_mirrors_across_the_correct_axis() {
        let tile = PatternTile::new_square(10.0);
        let p = Coordinate::new(0.0, 3.0);
        let mirrored = opposite_edge_point(&tile, p, TileEdge::Left);
        assert_eq!(mirrored, Coordinate::new(10.0, 3.0));
    }

    #[test]
    fn nearest_snap_point_finds_the_closest_within_tolerance() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 2.0),
            p1: Coordinate::new(5.0, 2.0),
        })
        .unwrap();
        let found = tile
            .nearest_snap_point(Coordinate::new(0.1, 2.05), 1.0)
            .unwrap();
        assert_eq!(found.point, Coordinate::new(0.0, 2.0));
    }

    #[test]
    fn nearest_snap_point_returns_none_outside_tolerance() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 2.0),
            p1: Coordinate::new(5.0, 2.0),
        })
        .unwrap();
        assert!(
            tile.nearest_snap_point(Coordinate::new(0.0, 9.0), 0.5)
                .is_none()
        );
    }

    #[test]
    fn nearest_element_midpoint_finds_line_and_arc_midpoints_on_their_geometry() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(2.0, 4.0),
            p1: Coordinate::new(10.0, 8.0),
        })
        .unwrap();
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(10.0, 10.0),
            radius: 3.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::PI,
        })
        .unwrap();

        assert_eq!(
            tile.nearest_element_midpoint(Coordinate::new(6.1, 6.0), 0.5),
            Some(Coordinate::new(6.0, 6.0))
        );
        let arc_mid = tile
            .nearest_element_midpoint(Coordinate::new(10.0, 13.0), 0.5)
            .unwrap();
        assert!((arc_mid.x() - 10.0).abs() < 1e-9);
        assert!((arc_mid.y() - 13.0).abs() < 1e-9);
        assert!(
            tile.nearest_element_midpoint(Coordinate::new(6.2, 6.0), 0.1)
                .is_none()
        );
    }

    #[test]
    fn spline_sketch_and_point_do_not_get_ambiguous_midpoint_candidates() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Spline {
            control: [
                Coordinate::new(1.0, 1.0),
                Coordinate::new(2.0, 4.0),
                Coordinate::new(4.0, 4.0),
                Coordinate::new(5.0, 1.0),
            ],
        })
        .unwrap();
        tile.try_add(TileElement::Sketch {
            points: vec![Coordinate::new(1.0, 6.0), Coordinate::new(5.0, 6.0)],
        })
        .unwrap();
        tile.try_add(TileElement::Point {
            at: Coordinate::new(8.0, 8.0),
        })
        .unwrap();
        assert!(
            tile.nearest_element_midpoint(Coordinate::new(3.0, 4.0), 20.0)
                .is_none()
        );
    }

    #[test]
    fn full_circle_arc_has_no_midpoint_candidate() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(10.0, 10.0),
            radius: 3.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();

        assert!(
            tile.nearest_element_midpoint(Coordinate::new(7.0, 10.0), 0.1)
                .is_none()
        );
    }

    #[test]
    fn continuation_translates_the_element_by_one_tile_in_the_exit_direction() {
        let tile = PatternTile::new_square(10.0);
        let element = TileElement::Line {
            p0: Coordinate::new(0.0, 1.0),
            p1: Coordinate::new(3.0, 4.0),
        };
        let ghost = tile.continuation(&element, TileEdge::Left);
        match ghost {
            TileElement::Line { p0, p1 } => {
                assert_eq!(p0, Coordinate::new(10.0, 1.0));
                assert_eq!(p1, Coordinate::new(13.0, 4.0));
            }
            _ => panic!("expected a line"),
        }
    }

    #[test]
    fn a_corner_point_is_a_boundary_point_on_both_its_edges() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(5.0, 5.0),
        })
        .unwrap();
        let points = tile.boundary_points();
        let corner_edges: Vec<_> = points
            .iter()
            .filter(|p| p.point == Coordinate::new(0.0, 0.0) && !p.is_continuation)
            .map(|p| p.edge)
            .collect();
        assert!(corner_edges.contains(&TileEdge::Left));
        assert!(corner_edges.contains(&TileEdge::Bottom));
    }
}
