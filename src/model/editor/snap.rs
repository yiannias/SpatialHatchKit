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


impl PatternTile {
    /// The nearest point snap to `near` within `tolerance_mm`, over every
    /// point kind: boundary points, element ends, midpoints, arc centers and
    /// crossings. Each kind offers its own nearest candidate, and the nearest
    /// of those wins, so the order the kinds are checked in does not matter.
    /// The plain clamp onto a tile edge line is not a point snap and is not
    /// included; callers use it only when this returns `None`.
    pub fn nearest_point_snap(&self, near: Coordinate, tolerance_mm: f64) -> Option<Coordinate> {
        let mut found = Vec::new();
        found.extend(
            self.nearest_snap_point(near, tolerance_mm)
                .map(|bp| bp.point),
        );
        found.extend(self.nearest_element_end(near, tolerance_mm));
        found.extend(self.nearest_element_midpoint(near, tolerance_mm));
        found.extend(self.nearest_arc_center(near, tolerance_mm));
        found.extend(self.nearest_crossing(near, tolerance_mm));
        found
            .into_iter()
            .min_by(|a, b| a.distance_to(&near).total_cmp(&b.distance_to(&near)))
    }

    /// The nearest center of an arc or full circle within `tolerance_mm`.
    fn nearest_arc_center(&self, near: Coordinate, tolerance_mm: f64) -> Option<Coordinate> {
        self.elements()
            .iter()
            .filter_map(|element| match element {
                TileElement::Arc { center, radius, .. } if *radius > 0.0 => Some(*center),
                _ => None,
            })
            .filter(|center| center.distance_to(&near) <= tolerance_mm)
            .min_by(|a, b| a.distance_to(&near).total_cmp(&b.distance_to(&near)))
    }

    /// The nearest point where two drawn pieces cross, within `tolerance_mm`.
    /// Only real crossings count: each line must reach the point along its
    /// length, and each arc must sweep through it. Splines and sketches are
    /// left out for now because their crossings would need a polyline walk
    /// on every pointer move.
    fn nearest_crossing(&self, near: Coordinate, tolerance_mm: f64) -> Option<Coordinate> {
        // A crossing within reach has both of its pieces within reach too, so
        // only those pieces need to be paired.
        let close: Vec<&TileElement> = self
            .elements()
            .iter()
            .filter(|element| element_within_reach(element, near, tolerance_mm))
            .collect();
        let mut found = Vec::new();
        for (i, first) in close.iter().enumerate() {
            for second in &close[i + 1..] {
                found.extend(crossings_between(first, second));
            }
        }
        found
            .into_iter()
            .filter(|p| p.distance_to(&near) <= tolerance_mm)
            .min_by(|a, b| a.distance_to(&near).total_cmp(&b.distance_to(&near)))
    }
}

/// True if `element` passes within `reach` of `p`. For an arc this is a
/// quick test against the whole circle, which can only say "maybe" for an
/// arc that does not sweep that far, so the crossing test checks the sweep.
fn element_within_reach(element: &TileElement, p: Coordinate, reach: f64) -> bool {
    match element {
        TileElement::Line { p0, p1 } => spatial_geometry::point_to_segment(&p, p0, p1) <= reach,
        TileElement::Arc { center, radius, .. } => {
            *radius > 0.0 && (p.distance_to(center) - radius).abs() <= reach
        }
        TileElement::Spline { .. } | TileElement::Sketch { .. } | TileElement::Point { .. } => {
            false
        }
    }
}

/// Every point where `a` and `b` cross, counting only the parts that exist.
/// Parallel or overlapping lines give no crossing point, since their overlap
/// has no single place where they cross.
fn crossings_between(a: &TileElement, b: &TileElement) -> Vec<Coordinate> {
    use spatial_geometry::intersection::{circle_circle, line_circle, segment_segment};
    match (a, b) {
        (TileElement::Line { p0: a0, p1: a1 }, TileElement::Line { p0: b0, p1: b1 }) => {
            if is_parallel(a0, a1, b0, b1) {
                return Vec::new();
            }
            segment_segment(a0, a1, b0, b1).into_iter().collect()
        }
        (
            TileElement::Line { p0, p1 },
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            },
        )
        | (
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            },
            TileElement::Line { p0, p1 },
        ) => line_circle(p0, p1, center, *radius)
            .into_iter()
            .filter(|p| on_segment(p, p0, p1))
            .filter(|p| on_sweep(p, center, *start_angle, *end_angle))
            .collect(),
        (
            TileElement::Arc {
                center: c1,
                radius: r1,
                start_angle: s1,
                end_angle: e1,
            },
            TileElement::Arc {
                center: c2,
                radius: r2,
                start_angle: s2,
                end_angle: e2,
            },
        ) if *r1 > 0.0 && *r2 > 0.0 => circle_circle(c1, *r1, c2, *r2)
            .into_iter()
            .filter(|p| on_sweep(p, c1, *s1, *e1) && on_sweep(p, c2, *s2, *e2))
            .collect(),
        _ => Vec::new(),
    }
}

/// True if two segments are parallel (or either has no length).
fn is_parallel(a0: &Coordinate, a1: &Coordinate, b0: &Coordinate, b1: &Coordinate) -> bool {
    let (ax, ay) = (a1.x() - a0.x(), a1.y() - a0.y());
    let (bx, by) = (b1.x() - b0.x(), b1.y() - b0.y());
    let lengths = (ax.hypot(ay) * bx.hypot(by)).max(1e-18);
    (ax * by - ay * bx).abs() <= 1e-10 * lengths
}

/// True if `p`, already on the infinite line through `a` and `b`, lies
/// between `a` and `b`.
fn on_segment(p: &Coordinate, a: &Coordinate, b: &Coordinate) -> bool {
    let (dx, dy) = (b.x() - a.x(), b.y() - a.y());
    let t = ((p.x() - a.x()) * dx + (p.y() - a.y()) * dy) / (dx * dx + dy * dy).max(1e-18);
    (-1e-9..=1.0 + 1e-9).contains(&t)
}

/// True if `p`, on the circle around `center`, lies within the counter-
/// clockwise sweep from `start` to `end`. A full circle covers every point.
fn on_sweep(p: &Coordinate, center: &Coordinate, start: f64, end: f64) -> bool {
    if (end - start).abs() >= std::f64::consts::TAU - 1e-9 {
        return true;
    }
    spatial_geometry::trim::angle_in_arc_range(center.angle_to(p), start, end, true)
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

    fn assert_near(actual: Option<Coordinate>, expected: Coordinate) {
        let actual = actual.expect("expected a point snap");
        assert!(
            (actual.x() - expected.x()).abs() < 1e-6 && (actual.y() - expected.y()).abs() < 1e-6,
            "got {actual:?}, expected {expected:?}"
        );
    }

    #[test]
    fn nearest_point_snap_takes_the_nearest_kind_not_the_first_checked() {
        let mut tile = PatternTile::new_square(10.0);
        // The edge point (0, 2) is 0.3 mm from the pointer.
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 2.0),
            p1: Coordinate::new(5.0, 2.0),
        })
        .unwrap();
        // This free end is about 0.22 mm away, so it is the nearer snap.
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.5, 2.1),
            p1: Coordinate::new(4.0, 7.0),
        })
        .unwrap();
        assert_near(
            tile.nearest_point_snap(Coordinate::new(0.3, 2.0), 1.0),
            Coordinate::new(0.5, 2.1),
        );
    }

    #[test]
    fn nearest_point_snap_ignores_the_plain_edge_when_no_point_is_in_reach() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(3.0, 5.0),
            p1: Coordinate::new(6.0, 8.0),
        })
        .unwrap();
        assert!(
            tile.nearest_point_snap(Coordinate::new(0.2, 5.0), 0.5)
                .is_none()
        );
    }

    #[test]
    fn an_arc_center_is_a_point_snap() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(5.0, 5.0),
            radius: 3.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::FRAC_PI_2,
        })
        .unwrap();
        assert_near(
            tile.nearest_point_snap(Coordinate::new(5.1, 4.9), 0.5),
            Coordinate::new(5.0, 5.0),
        );
    }

    #[test]
    fn a_full_circle_center_is_a_point_snap() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(10.0, 10.0),
            radius: 3.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        assert_near(
            tile.nearest_point_snap(Coordinate::new(10.1, 9.95), 0.5),
            Coordinate::new(10.0, 10.0),
        );
    }

    #[test]
    fn a_crossing_of_two_lines_inside_both_is_a_point_snap() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(10.0, 10.0),
        })
        .unwrap();
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(1.0, 9.0),
            p1: Coordinate::new(9.0, 3.0),
        })
        .unwrap();
        // The lines cross at (39/7, 39/7), about 5.571 on each axis.
        let crossing = 39.0 / 7.0;
        assert_near(
            tile.nearest_point_snap(Coordinate::new(5.58, 5.56), 0.2),
            Coordinate::new(crossing, crossing),
        );
    }

    #[test]
    fn a_crossing_beyond_a_line_end_is_not_a_point_snap() {
        let mut tile = PatternTile::new_square(20.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(4.0, 4.0),
        })
        .unwrap();
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(1.0, 9.0),
            p1: Coordinate::new(9.0, 3.0),
        })
        .unwrap();
        // The second line crosses the first one's line at about (5.571, 5.571),
        // past the first line's end at (4, 4), so there is no crossing there.
        assert!(
            tile.nearest_point_snap(Coordinate::new(5.57, 5.57), 0.2)
                .is_none()
        );
    }

    #[test]
    fn a_line_crossing_an_arc_counts_only_on_the_arc_sweep() {
        // A line through the lower half of a circle, centered at (5, 5), radius 4.
        let line = TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(10.0, 4.0),
        };
        let mut lower = PatternTile::new_square(20.0);
        lower.try_add(line.clone()).unwrap();
        lower
            .try_add(TileElement::Arc {
                center: Coordinate::new(5.0, 5.0),
                radius: 4.0,
                start_angle: std::f64::consts::PI,
                end_angle: std::f64::consts::TAU,
            })
            .unwrap();
        let found = lower
            .nearest_point_snap(Coordinate::new(3.36, 1.34), 0.2)
            .expect("the crossing is on the lower arc");
        assert!(((found.x() - 5.0).hypot(found.y() - 5.0) - 4.0).abs() < 1e-6);
        assert!((found.y() - 0.4 * found.x()).abs() < 1e-6);

        let mut upper = PatternTile::new_square(20.0);
        upper.try_add(line).unwrap();
        upper
            .try_add(TileElement::Arc {
                center: Coordinate::new(5.0, 5.0),
                radius: 4.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::FRAC_PI_2,
            })
            .unwrap();
        assert!(
            upper
                .nearest_point_snap(Coordinate::new(3.36, 1.34), 0.2)
                .is_none()
        );
    }

    #[test]
    fn two_full_circles_cross_at_point_snaps() {
        // Full circles must lie inside the tile, so both sit well clear of its edges.
        let mut tile = PatternTile::new_square(30.0);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(10.0, 15.0),
            radius: 5.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(16.0, 15.0),
            radius: 5.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        // The circles cross at (13, 15 + 4) and (13, 15 - 4); the upper one is near here.
        assert_near(
            tile.nearest_point_snap(Coordinate::new(13.02, 18.97), 0.2),
            Coordinate::new(13.0, 19.0),
        );
    }

    #[test]
    fn a_crossing_is_found_among_three_hundred_elements() {
        let mut tile = PatternTile::new_square(100.0);
        for i in 0..150 {
            let offset = 1.0 + 0.5 * i as f64;
            tile.try_add(TileElement::Line {
                p0: Coordinate::new(1.0, offset),
                p1: Coordinate::new(99.0, offset),
            })
            .unwrap();
            tile.try_add(TileElement::Line {
                p0: Coordinate::new(offset, 1.0),
                p1: Coordinate::new(offset, 99.0),
            })
            .unwrap();
        }
        assert_near(
            tile.nearest_point_snap(Coordinate::new(25.05, 25.05), 0.3),
            Coordinate::new(25.0, 25.0),
        );
    }
}
