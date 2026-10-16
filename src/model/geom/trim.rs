//! Mirror of sdb_geometry::trim (Boundary, angle_in_arc_range, line/arc boundary intersections and their helpers); kept bit-identical by sdb_geometry's kit_parity tests. Change both or neither.

use super::intersection;
use super::vector::Vector2;
use crate::model::Coordinate;

/// A cutting/extension edge. `Line`/`Arc` are bounded to their own extents;
/// `InfiniteLine`/`Circle` are unbounded; `Ray` keeps only the forward half.
#[derive(Debug, Clone, Copy)]
pub enum Boundary {
    /// Segment between two points.
    Line(Coordinate, Coordinate),
    /// Infinite line through two points.
    InfiniteLine(Coordinate, Coordinate),
    /// Ray from a base point along a direction.
    Ray(Coordinate, Coordinate),
    /// Full circle: center and radius.
    Circle(Coordinate, f64),
    /// Arc: center, radius, start angle, end angle, counter-clockwise flag.
    Arc(Coordinate, f64, f64, f64, bool),
}

/// Fraction of the way from `a` to `b` that `p` sits at.
fn t_along(p: &Coordinate, a: &Coordinate, b: &Coordinate) -> f64 {
    let dx = b.x() - a.x();
    let dy = b.y() - a.y();
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-15 {
        return 0.0;
    }
    ((p.x() - a.x()) * dx + (p.y() - a.y()) * dy) / len2
}

fn normalize_angle(a: f64) -> f64 {
    let two_pi = std::f64::consts::TAU;
    let mut a = a % two_pi;
    if a < 0.0 {
        a += two_pi;
    }
    a
}

/// True if `angle` lies within the arc swept from `start` to `end` going in
/// the `is_ccw` direction (wraparound-aware).
pub fn angle_in_arc_range(angle: f64, start: f64, end: f64, is_ccw: bool) -> bool {
    let a = normalize_angle(angle);
    let s = normalize_angle(start);
    let e = normalize_angle(end);
    const EPS: f64 = 1e-9;
    if is_ccw {
        if s <= e {
            a >= s - EPS && a <= e + EPS
        } else {
            a >= s - EPS || a <= e + EPS
        }
    } else if e <= s {
        a >= e - EPS && a <= s + EPS
    } else {
        a >= e - EPS || a <= s + EPS
    }
}

fn ray_filter_t_geq_0(
    base: &Coordinate,
    dir: &Coordinate,
    pts: Vec<Coordinate>,
) -> Vec<Coordinate> {
    let dd = dir.x() * dir.x() + dir.y() * dir.y();
    if dd < 1e-15 {
        return Vec::new();
    }
    pts.into_iter()
        .filter(|p| {
            let t = ((p.x() - base.x()) * dir.x() + (p.y() - base.y()) * dir.y()) / dd;
            t >= -1e-9
        })
        .collect()
}

/// All intersections of the infinite line through `a`/`b` against
/// `boundary`, restricted to `boundary`'s own extents where it has any.
pub fn line_boundary_intersections(
    a: Coordinate,
    b: Coordinate,
    boundary: &Boundary,
) -> Vec<Coordinate> {
    match boundary {
        Boundary::Line(p1, p2) => intersection::line_line(&a, &b, p1, p2)
            .filter(|p| {
                let t = t_along(p, p1, p2);
                (-1e-9..=1.0 + 1e-9).contains(&t)
            })
            .into_iter()
            .collect(),
        Boundary::InfiniteLine(p1, p2) => intersection::line_line(&a, &b, p1, p2)
            .into_iter()
            .collect(),
        Boundary::Ray(base, dir) => {
            let p2 = Coordinate::new(base.x() + dir.x(), base.y() + dir.y());
            let pts: Vec<Coordinate> = intersection::line_line(&a, &b, base, &p2)
                .into_iter()
                .collect();
            ray_filter_t_geq_0(base, dir, pts)
        }
        Boundary::Circle(center, radius) => intersection::line_circle(&a, &b, center, *radius),
        Boundary::Arc(center, radius, start, end, is_ccw) => {
            intersection::line_circle(&a, &b, center, *radius)
                .into_iter()
                .filter(|p| angle_in_arc_range(center.angle_to(p), *start, *end, *is_ccw))
                .collect()
        }
    }
}

/// All intersections of the full circle `(center, radius)` against
/// `boundary`, further restricted to the `[start,end]` (`is_ccw`) sweep of
/// the target arc itself.
pub fn arc_boundary_intersections(
    center: Coordinate,
    radius: f64,
    start: f64,
    end: f64,
    is_ccw: bool,
    boundary: &Boundary,
) -> Vec<Coordinate> {
    circle_boundary_intersections_raw(center, radius, boundary)
        .into_iter()
        .filter(|p| angle_in_arc_range(center.angle_to(p), start, end, is_ccw))
        .collect()
}

fn circle_boundary_intersections_raw(
    center: Coordinate,
    radius: f64,
    boundary: &Boundary,
) -> Vec<Coordinate> {
    match boundary {
        Boundary::Line(p1, p2) => intersection::line_circle(p1, p2, &center, radius)
            .into_iter()
            .filter(|p| {
                let t = t_along(p, p1, p2);
                (-1e-9..=1.0 + 1e-9).contains(&t)
            })
            .collect(),
        Boundary::InfiniteLine(p1, p2) => intersection::line_circle(p1, p2, &center, radius),
        Boundary::Ray(base, dir) => {
            intersection::ray_circle(base, &Vector2::new(dir.x(), dir.y()), &center, radius)
        }
        Boundary::Circle(c2, r2) => intersection::circle_circle(&center, radius, c2, *r2),
        Boundary::Arc(c2, r2, s2, e2, ccw2) => {
            intersection::circle_circle(&center, radius, c2, *r2)
                .into_iter()
                .filter(|p| angle_in_arc_range(c2.angle_to(p), *s2, *e2, *ccw2))
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_PI_2, TAU};

    fn c(x: f64, y: f64) -> Coordinate {
        Coordinate::new(x, y)
    }

    #[test]
    fn arc_range_handles_wraparound() {
        assert!(angle_in_arc_range(0.1, TAU - 0.5, 0.5, true));
        assert!(!angle_in_arc_range(FRAC_PI_2, TAU - 0.5, 0.5, true));
        assert!(angle_in_arc_range(
            FRAC_PI_2,
            0.0,
            std::f64::consts::PI,
            true
        ));
    }

    #[test]
    fn line_against_segment_boundary_respects_extent() {
        let b = Boundary::Line(c(5.0, -5.0), c(5.0, 5.0));
        assert_eq!(
            line_boundary_intersections(c(0.0, 0.0), c(10.0, 0.0), &b).len(),
            1
        );
        let far = Boundary::Line(c(5.0, 1.0), c(5.0, 5.0));
        assert!(line_boundary_intersections(c(0.0, 0.0), c(10.0, 0.0), &far).is_empty());
    }

    #[test]
    fn arc_against_line_keeps_points_in_sweep() {
        let b = Boundary::InfiniteLine(c(-10.0, 0.0), c(10.0, 0.0));
        let upper = arc_boundary_intersections(c(0.0, 0.0), 5.0, 0.0, 1.0, true, &b);
        assert_eq!(upper.len(), 1);
        assert!((upper[0].x() - 5.0).abs() < 1e-9);
    }
}
