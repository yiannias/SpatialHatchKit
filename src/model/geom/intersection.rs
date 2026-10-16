//! Mirror of sdb_geometry::intersection (line_line, line_circle, circle_circle, ray_circle); kept bit-identical by sdb_geometry's kit_parity tests. Change both or neither.

use super::math::approx_zero;
use super::vector::Vector2;
use crate::model::Coordinate;

/// Intersection of the infinite lines through `p1`-`p2` and `p3`-`p4`;
/// `None` when parallel.
pub fn line_line(
    p1: &Coordinate,
    p2: &Coordinate,
    p3: &Coordinate,
    p4: &Coordinate,
) -> Option<Coordinate> {
    let d1x = p2.x() - p1.x();
    let d1y = p2.y() - p1.y();
    let d2x = p4.x() - p3.x();
    let d2y = p4.y() - p3.y();
    let denom = d1x * d2y - d1y * d2x;
    if approx_zero(denom, 1e-10) {
        return None;
    }
    let t = ((p3.x() - p1.x()) * d2y - (p3.y() - p1.y()) * d2x) / denom;
    Some(Coordinate::new(p1.x() + t * d1x, p1.y() + t * d1y))
}

/// Intersections of the infinite line through `line_a`-`line_b` with a circle.
pub fn line_circle(
    line_a: &Coordinate,
    line_b: &Coordinate,
    center: &Coordinate,
    radius: f64,
) -> Vec<Coordinate> {
    let dx = line_b.x() - line_a.x();
    let dy = line_b.y() - line_a.y();
    let a = dx * dx + dy * dy;
    if a < 1e-15 {
        let d = line_a.distance_to(center);
        if d <= radius + 1e-10 {
            return vec![*line_a];
        }
        return Vec::new();
    }
    let fx = line_a.x() - center.x();
    let fy = line_a.y() - center.y();
    let b = 2.0 * (fx * dx + fy * dy);
    let c = fx * fx + fy * fy - radius * radius;
    let disc = b * b - 4.0 * a * c;
    if disc < -1e-10 {
        return Vec::new();
    }
    if disc < 1e-10 {
        let t = -b / (2.0 * a);
        return vec![Coordinate::new(line_a.x() + t * dx, line_a.y() + t * dy)];
    }
    let sqrt_disc = disc.sqrt();
    let t1 = (-b + sqrt_disc) / (2.0 * a);
    let t2 = (-b - sqrt_disc) / (2.0 * a);
    vec![
        Coordinate::new(line_a.x() + t1 * dx, line_a.y() + t1 * dy),
        Coordinate::new(line_a.x() + t2 * dx, line_a.y() + t2 * dy),
    ]
}

/// Intersections of two circles.
pub fn circle_circle(c1: &Coordinate, r1: f64, c2: &Coordinate, r2: f64) -> Vec<Coordinate> {
    let dx = c2.x() - c1.x();
    let dy = c2.y() - c1.y();
    let d = (dx * dx + dy * dy).sqrt();
    if approx_zero(d, 1e-10) || d > r1 + r2 + 1e-10 || d < (r1 - r2).abs() - 1e-10 {
        return Vec::new();
    }
    if approx_zero(d - (r1 + r2), 1e-10) || approx_zero(d - (r1 - r2).abs(), 1e-10) {
        let t = r1 / d;
        return vec![Coordinate::new(c1.x() + dx * t, c1.y() + dy * t)];
    }
    let a = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
    let h = (r1 * r1 - a * a).sqrt();
    let px = c1.x() + dx * a / d;
    let py = c1.y() + dy * a / d;
    vec![
        Coordinate::new(px + h * dy / d, py - h * dx / d),
        Coordinate::new(px - h * dy / d, py + h * dx / d),
    ]
}

/// Intersections of the ray from `origin` along `direction` with a circle.
pub fn ray_circle(
    origin: &Coordinate,
    direction: &Vector2,
    center: &Coordinate,
    radius: f64,
) -> Vec<Coordinate> {
    let fx = origin.x() - center.x();
    let fy = origin.y() - center.y();
    let dx = direction.x();
    let dy = direction.y();
    let a = dx * dx + dy * dy;
    let b = 2.0 * (fx * dx + fy * dy);
    let c = fx * fx + fy * fy - radius * radius;
    let disc = b * b - 4.0 * a * c;
    if disc < -1e-10 {
        return Vec::new();
    }
    if disc < 1e-10 {
        let t = -b / (2.0 * a);
        if t >= 0.0 {
            return vec![Coordinate::new(origin.x() + t * dx, origin.y() + t * dy)];
        }
        return Vec::new();
    }
    let sqrt_disc = disc.sqrt();
    let t1 = (-b - sqrt_disc) / (2.0 * a);
    let t2 = (-b + sqrt_disc) / (2.0 * a);
    let mut results = Vec::new();
    if t1 >= 0.0 {
        results.push(Coordinate::new(origin.x() + t1 * dx, origin.y() + t1 * dy));
    }
    if t2 >= 0.0 {
        results.push(Coordinate::new(origin.x() + t2 * dx, origin.y() + t2 * dy));
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(x: f64, y: f64) -> Coordinate {
        Coordinate::new(x, y)
    }

    #[test]
    fn line_line_intersecting_and_parallel() {
        let pt = line_line(&c(0.0, 0.0), &c(10.0, 0.0), &c(5.0, -5.0), &c(5.0, 5.0)).unwrap();
        assert!((pt.x() - 5.0).abs() < 1e-10 && pt.y().abs() < 1e-10);
        assert!(line_line(&c(0.0, 0.0), &c(10.0, 0.0), &c(0.0, 5.0), &c(10.0, 5.0)).is_none());
    }

    #[test]
    fn line_circle_cases() {
        let o = c(0.0, 0.0);
        assert_eq!(line_circle(&c(-10.0, 0.0), &c(10.0, 0.0), &o, 5.0).len(), 2);
        assert_eq!(line_circle(&c(0.0, 5.0), &c(10.0, 5.0), &o, 5.0).len(), 1);
        assert_eq!(line_circle(&c(0.0, 10.0), &c(10.0, 10.0), &o, 5.0).len(), 0);
        assert_eq!(line_circle(&o, &o, &o, 5.0).len(), 1);
        assert_eq!(line_circle(&c(10.0, 0.0), &c(10.0, 0.0), &o, 5.0).len(), 0);
    }

    #[test]
    fn circle_circle_cases() {
        let o = c(0.0, 0.0);
        assert_eq!(circle_circle(&o, 5.0, &c(5.0, 0.0), 5.0).len(), 2);
        let t = circle_circle(&o, 5.0, &c(10.0, 0.0), 5.0);
        assert_eq!(t.len(), 1);
        assert!((t[0].x() - 5.0).abs() < 1e-10);
        assert_eq!(circle_circle(&o, 5.0, &c(20.0, 0.0), 5.0).len(), 0);
        assert_eq!(circle_circle(&o, 5.0, &o, 3.0).len(), 0);
    }

    #[test]
    fn ray_circle_cases() {
        let dir = Vector2::new(1.0, 0.0);
        let r = ray_circle(&c(0.0, 0.0), &dir, &c(10.0, 0.0), 5.0);
        assert_eq!(r.len(), 2);
        assert!((r[0].x() - 5.0).abs() < 1e-10 && (r[1].x() - 15.0).abs() < 1e-10);
        assert_eq!(ray_circle(&c(20.0, 0.0), &dir, &c(10.0, 0.0), 5.0).len(), 0);
    }
}
