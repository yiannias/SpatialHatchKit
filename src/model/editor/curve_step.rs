//! Cuts any curve (a spline, a freehand sketch) into straight pieces that all
//! repeat on the tile, the way arcs are cut in `convert`.
//!
//! A hatch can only repeat a piece whose direction goes a whole number of
//! tiles over and a whole number up. So a curve is followed with one or two
//! pieces at such directions at a time, each time reaching as far along the
//! curve as it can while staying within the chord tolerance. Pieces are joined
//! end to end, and the first and last points are the curve's own ends.
//!
//! The curve is held as a fine polyline, so a function and a list of points
//! are handled the same way.

use super::convert::{
    EXPORTABLE_MAX_K, chord_direction_exportable, distance_to_segment,
    exportable_directions_with_complexity, line_intersection,
};
use crate::model::Coordinate;
use std::f64::consts::PI;

/// Most pieces one curve may make. Past this the rest of the curve is one
/// plain piece, which does not repeat, so the curve is refused. It is far
/// above what a curve needs on any usable tile.
const MAX_PIECES: usize = 20_000;
/// Shortest stretch of curve the search goes down to, mm.
const MIN_STEP_MM: f64 = 1e-4;
/// Ends closer than this are the same point, mm.
const SAME_POINT_MM: f64 = 1e-6;
/// How many directions nearest each angle of interest are tried.
const NEAREST_DIRECTIONS: usize = 16;
/// How many of the simplest directions (shortest repeat) are always tried.
const SIMPLE_DIRECTIONS: usize = 24;

/// A cubic Bezier as points, within `error` mm of the true curve.
pub(super) fn bezier_points(c: &[Coordinate; 4], error: f64) -> Vec<Coordinate> {
    let second = |a: Coordinate, b: Coordinate, d: Coordinate| {
        (a.x() - 2.0 * b.x() + d.x()).hypot(a.y() - 2.0 * b.y() + d.y())
    };
    let bend = 6.0 * second(c[0], c[1], c[2]).max(second(c[1], c[2], c[3]));
    let count = (bend / (8.0 * error)).sqrt().ceil().clamp(1.0, 100_000.0) as usize;
    let mut points = vec![c[0]];
    for i in 1..count {
        let t = i as f64 / count as f64;
        let u = 1.0 - t;
        let (a, b, d, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        points.push(Coordinate::new(
            a * c[0].x() + b * c[1].x() + d * c[2].x() + e * c[3].x(),
            a * c[0].y() + b * c[1].y() + d * c[2].y() + e * c[3].y(),
        ));
    }
    points.push(c[3]);
    points
}

/// How finely a function curve is sampled for a given chord tolerance.
pub(super) fn sampling_error(tolerance: f64) -> f64 {
    (tolerance / 20.0).min(0.0025)
}

/// The curve as a polyline, measured by distance along it.
struct Path {
    points: Vec<Coordinate>,
    along: Vec<f64>,
}

impl Path {
    fn new(points: &[Coordinate]) -> Self {
        let mut path = Self {
            points: points.first().copied().into_iter().collect(),
            along: vec![0.0],
        };
        for &point in points.iter().skip(1) {
            let length = path.points.last().unwrap().distance_to(&point);
            if length < 1e-12 {
                continue;
            }
            path.along.push(path.along.last().unwrap() + length);
            path.points.push(point);
        }
        // The last point is the curve's own end, exactly.
        if let (Some(kept), Some(end)) = (path.points.last_mut(), points.last()) {
            *kept = *end;
        }
        path
    }

    fn length(&self) -> f64 {
        *self.along.last().unwrap()
    }

    fn at(&self, s: f64) -> Coordinate {
        let i = self.along.partition_point(|a| *a < s);
        if i == 0 {
            return self.points[0];
        }
        if i >= self.points.len() {
            return *self.points.last().unwrap();
        }
        let (a, b) = (self.points[i - 1], self.points[i]);
        let t = (s - self.along[i - 1]) / (self.along[i] - self.along[i - 1]);
        Coordinate::new(a.x() + (b.x() - a.x()) * t, a.y() + (b.y() - a.y()) * t)
    }

    /// The stretch from `p0` (at `s0`) to `p1` (at `s1`).
    fn span(&self, s0: f64, s1: f64, p0: Coordinate, p1: Coordinate) -> Vec<Coordinate> {
        let from = self.along.partition_point(|a| *a <= s0);
        let to = self.along.partition_point(|a| *a < s1).max(from);
        let mut span = Vec::with_capacity(to - from + 2);
        span.push(p0);
        span.extend_from_slice(&self.points[from..to]);
        span.push(p1);
        span
    }
}

/// Points along the segment `a` to `b`, both ends included, no farther apart
/// than `spacing`.
fn samples(a: Coordinate, b: Coordinate, spacing: f64) -> impl Iterator<Item = Coordinate> {
    let count = (a.distance_to(&b) / spacing).ceil().clamp(1.0, 100_000.0) as usize;
    (0..=count).map(move |i| {
        let t = i as f64 / count as f64;
        Coordinate::new(a.x() + (b.x() - a.x()) * t, a.y() + (b.y() - a.y()) * t)
    })
}

fn near_polyline(p: Coordinate, line: &[Coordinate], limit: f64) -> bool {
    line.windows(2)
        .any(|w| distance_to_segment(p, w[0], w[1]) <= limit)
}

/// Both ways: every point of the curve stretch is near the pieces, and every
/// point of the pieces is near the curve stretch. The second half stops a
/// piece that runs out past a turn and back.
fn close_both_ways(span: &[Coordinate], pieces: &[Coordinate], limit: f64) -> bool {
    // A few spread points first: most bad pieces fail on these.
    let spread = [span.len() / 2, span.len() / 4, span.len() * 3 / 4];
    if !spread.iter().all(|i| near_polyline(span[*i], pieces, limit))
        || !span.windows(2).all(|w| {
            samples(w[0], w[1], limit).all(|p| near_polyline(p, pieces, limit))
        })
    {
        return false;
    }
    let segments = span.len() - 1;
    let near = |p: Coordinate, i: usize| distance_to_segment(p, span[i], span[i + 1]) <= limit;
    // The segment that matched the last sample is where to look for the next.
    let mut hint = 0usize;
    for leg in pieces.windows(2) {
        for p in samples(leg[0], leg[1], limit / 2.0) {
            let found = (0..segments).find_map(|step| {
                let ahead = hint + step;
                if ahead < segments && near(p, ahead) {
                    return Some(ahead);
                }
                let behind = hint.checked_sub(step)?;
                near(p, behind).then_some(behind)
            });
            match found {
                Some(index) => hint = index,
                None => return false,
            }
        }
    }
    true
}

struct Stepper {
    path: Path,
    /// Repeating directions, `(angle, complexity)`, sorted by angle.
    directions: Vec<(f64, i32)>,
    /// Indices of the simplest ones.
    simple: Vec<usize>,
    width: f64,
    height: f64,
    limit: f64,
}

impl Stepper {
    /// Directions worth trying for legs from `p0` to `p1`: those near the
    /// straight line between them, those near the curve's direction at each
    /// end, and the simplest ones. Simplest first, then closest.
    fn candidates(&self, span: &[Coordinate]) -> Vec<(f64, f64)> {
        let angle_of = |a: Coordinate, b: Coordinate| (b.y() - a.y()).atan2(b.x() - a.x());
        let last = span.len() - 1;
        let chord = angle_of(span[0], span[last]).rem_euclid(PI);
        let count = self.directions.len();
        let mut picked = self.simple.clone();
        for angle in [
            chord,
            angle_of(span[0], span[1]).rem_euclid(PI),
            angle_of(span[last - 1], span[last]).rem_euclid(PI),
        ] {
            let at = self.directions.partition_point(|d| d.0 < angle);
            let half = NEAREST_DIRECTIONS / 2;
            for i in 0..NEAREST_DIRECTIONS.min(count) {
                picked.push((at + count + i - half.min(count)) % count);
            }
        }
        picked.sort_unstable();
        picked.dedup();
        let gap = |a: f64| {
            let d = (a - chord).abs() % PI;
            d.min(PI - d)
        };
        picked.sort_by(|a, b| {
            let (a, b) = (self.directions[*a], self.directions[*b]);
            a.1.cmp(&b.1).then(gap(a.0).total_cmp(&gap(b.0)))
        });
        picked
            .into_iter()
            .map(|i| (self.directions[i].0.cos(), self.directions[i].0.sin()))
            .collect()
    }

    /// The pieces (as joint points after `p0`) that follow the curve from `p0`
    /// at `s0` to the point at `s1`, or `None` when one or two cannot.
    fn fit(&self, s0: f64, p0: Coordinate, s1: f64) -> Option<Vec<Coordinate>> {
        let p1 = self.path.at(s1);
        let span = self.path.span(s0, s1, p0, p1);
        let repeats = |a: Coordinate, b: Coordinate| {
            a.distance_to(&b) > SAME_POINT_MM
                && chord_direction_exportable(a, b, self.width, self.height)
        };
        if span.iter().all(|p| p0.distance_to(p) <= SAME_POINT_MM) {
            return Some(Vec::new()); // nothing there to draw
        }
        if repeats(p0, p1) && close_both_ways(&span, &[p0, p1], self.limit) {
            return Some(vec![p1]);
        }
        let directions = self.candidates(&span);
        for &d0 in &directions {
            for &d1 in &directions {
                let Some(m) = line_intersection(p0, d0, p1, d1) else {
                    continue;
                };
                // The joint must be near the curve, which rules out most pairs
                // without the full test.
                if near_polyline(m, &span, self.limit)
                    && repeats(p0, m)
                    && repeats(m, p1)
                    && close_both_ways(&span, &[p0, m, p1], self.limit)
                {
                    return Some(vec![m, p1]);
                }
            }
        }
        None
    }

    fn run(&self, tolerance: f64, max_pieces: usize) -> Vec<Coordinate> {
        let end = self.path.length();
        let mut joints = vec![self.path.points[0]];
        let mut s0 = 0.0;
        let mut step = end;
        while s0 < end {
            let p0 = *joints.last().unwrap();
            // Reach farther while it fits, then close in on where it stops.
            let mut good: Option<(f64, Vec<Coordinate>)> = None;
            let mut bad: Option<f64> = None;
            // Not `clamp`: what is left can be shorter than the smallest step.
            let mut trial = step.max(MIN_STEP_MM).min(end - s0);
            loop {
                let s1 = if trial >= end - s0 { end } else { s0 + trial };
                match self.fit(s0, p0, s1) {
                    Some(found) => good = Some((s1, found)),
                    None => bad = Some(s1 - s0),
                }
                let reached = good.as_ref().map_or(0.0, |g| g.0 - s0);
                match bad {
                    None if good.as_ref().is_some_and(|g| g.0 >= end) => break,
                    None => trial = reached * 1.6,
                    Some(bad) => {
                        if bad - reached <= (reached * 0.08).max(MIN_STEP_MM) {
                            break;
                        }
                        trial = (reached + bad) / 2.0;
                    }
                }
            }
            let Some((mut s1, mut found)) = good else {
                if end - s0 <= MIN_STEP_MM {
                    break; // a crumb too small to draw
                }
                joints.push(*self.path.points.last().unwrap()); // does not repeat
                break;
            };
            // Do not leave a crumb at the end of the curve: a very short last
            // piece is hard to make exact.
            if s1 < end && end - s1 < 4.0 * tolerance {
                let half = (s0 + end) / 2.0;
                if let Some(shorter) = self.fit(s0, p0, half) {
                    (s1, found) = (half, shorter);
                }
            }
            step = s1 - s0;
            s0 = s1;
            joints.extend(found);
            if joints.len() > max_pieces && s0 < end {
                joints.push(*self.path.points.last().unwrap()); // does not repeat
                break;
            }
        }
        joints
    }
}

/// The joint points of the repeating pieces that follow `curve` (a fine
/// polyline, or a sketch's own points) within `tolerance` mm on a `width` x
/// `height` tile. `sampling` is how far `curve` may already be from the true
/// curve. The first and last joints are the ends of `curve` exactly.
pub(super) fn step_curve(
    curve: &[Coordinate],
    sampling: f64,
    width: f64,
    height: f64,
    tolerance: f64,
) -> Vec<Coordinate> {
    step_curve_capped(curve, sampling, width, height, tolerance, MAX_PIECES)
}

fn step_curve_capped(
    curve: &[Coordinate],
    sampling: f64,
    width: f64,
    height: f64,
    tolerance: f64,
    max_pieces: usize,
) -> Vec<Coordinate> {
    if curve.len() < 2 {
        return Vec::new();
    }
    let tolerance = tolerance.max(0.001);
    let path = Path::new(curve);
    // A curve shorter than the smallest step has nothing to draw.
    if path.length() <= MIN_STEP_MM {
        return Vec::new();
    }
    let directions = exportable_directions_with_complexity(width, height, EXPORTABLE_MAX_K);
    let mut simple: Vec<usize> = (0..directions.len()).collect();
    simple.sort_by_key(|i| directions[*i].1);
    simple.truncate(SIMPLE_DIRECTIONS);
    Stepper {
        path,
        directions,
        simple,
        width,
        height,
        // A little inside the tolerance, to cover the sampling.
        limit: (tolerance - sampling) * 0.98,
    }
    .run(tolerance, max_pieces)
}

#[cfg(test)]
#[path = "curve_step_tests.rs"]
mod tests;
