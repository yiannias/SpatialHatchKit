//! Clip a freshly drawn element to the tile (Chris, 2026-10-15).
//!
//! The user may start or end a line, arc, spline or sketch anywhere in the
//! editor's canvas, outside the tile as well as in it. Only the part inside
//! the tile is kept, and where it crosses the boundary it ends exactly on it,
//! which is what makes the boundary points (the pink dots) appear.
//!
//! `PatternTile::try_add` still refuses anything outside the tile -- that
//! invariant is deliberate (see its doc comment) and clipping lives here, in
//! the caller's layer, producing already-legal elements for it to accept.
//! Each result piece is a whole element of the same kind as the input:
//! a line gives a shorter line, an arc gives arcs of the same circle, a cubic
//! gives sub-cubics (de Casteljau, so the curve itself does not change), a
//! sketch gives shorter sketches. One input can give several pieces (a circle
//! poking through two edges, a curve leaving and re-entering).

use super::tile::{BOUNDARY_EPSILON_MM, TileElement};
use crate::model::Coordinate;

/// Samples per parameter range when looking for where a curve crosses the
/// boundary. Crossings are then refined by bisection, so this only has to be
/// fine enough not to step over a whole inside-or-outside stretch.
const SAMPLES: usize = 512;

/// Shortest piece worth keeping, in millimetres.
const MIN_PIECE_MM: f64 = 1e-4;

/// The part(s) of `element` inside a `width` x `height` tile, as whole
/// elements. Empty when nothing of it is inside. A `Point` is kept only when
/// it lies strictly inside (a dot on the edge would be drawn twice).
pub fn clip_to_tile(element: &TileElement, width: f64, height: f64) -> Vec<TileElement> {
    match element {
        TileElement::Point { at } => {
            let eps = BOUNDARY_EPSILON_MM;
            if at.x() > eps && at.y() > eps && at.x() < width - eps && at.y() < height - eps {
                vec![element.clone()]
            } else {
                Vec::new()
            }
        }
        TileElement::Line { p0, p1 } => clip_segment(*p0, *p1, width, height)
            .map(|(a, b)| vec![TileElement::Line { p0: a, p1: b }])
            .unwrap_or_default(),
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let at = |angle: f64| {
                Coordinate::new(
                    center.x() + radius * angle.cos(),
                    center.y() + radius * angle.sin(),
                )
            };
            inside_ranges(at, *start_angle, *end_angle, width, height)
                .into_iter()
                .filter(|(a, b)| (b - a) * radius > MIN_PIECE_MM)
                .map(|(a, b)| TileElement::Arc {
                    center: *center,
                    radius: *radius,
                    start_angle: a,
                    end_angle: b,
                })
                .collect()
        }
        TileElement::Spline { control } => {
            let c = *control;
            inside_ranges(|t| bezier_at(&c, t), 0.0, 1.0, width, height)
                .into_iter()
                .filter(|(a, b)| {
                    let (p, q) = (bezier_at(&c, *a), bezier_at(&c, *b));
                    (b - a) > 1e-9 && (p.x() - q.x()).hypot(p.y() - q.y()) > MIN_PIECE_MM
                        || (b - a) > 1e-3
                })
                .map(|(a, b)| TileElement::Spline {
                    control: bezier_sub(&c, a, b),
                })
                .collect()
        }
        TileElement::Sketch { points } => clip_polyline(points, width, height)
            .into_iter()
            .map(|points| TileElement::Sketch { points })
            .collect(),
    }
}

/// Liang-Barsky: the part of segment `p0`-`p1` inside the tile, with the
/// endpoints that were moved landing exactly on the boundary.
fn clip_segment(
    p0: Coordinate,
    p1: Coordinate,
    w: f64,
    h: f64,
) -> Option<(Coordinate, Coordinate)> {
    let (dx, dy) = (p1.x() - p0.x(), p1.y() - p0.y());
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, p0.x()),
        (dx, w - p0.x()),
        (-dy, p0.y()),
        (dy, h - p0.y()),
    ] {
        if p.abs() < 1e-15 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
        }
    }
    if t0 >= t1 {
        return None;
    }
    let snap = |v: f64, max: f64| {
        if v.abs() < BOUNDARY_EPSILON_MM {
            0.0
        } else if (v - max).abs() < BOUNDARY_EPSILON_MM {
            max
        } else {
            v
        }
    };
    let at = |t: f64| Coordinate::new(snap(p0.x() + dx * t, w), snap(p0.y() + dy * t, h));
    let (a, b) = (at(t0), at(t1));
    ((a.x() - b.x()).hypot(a.y() - b.y()) > MIN_PIECE_MM).then_some((a, b))
}

/// A sketch's pieces inside the tile: each stroke segment clipped, joined
/// back up where consecutive segments stay inside.
fn clip_polyline(points: &[Coordinate], w: f64, h: f64) -> Vec<Vec<Coordinate>> {
    let mut out: Vec<Vec<Coordinate>> = Vec::new();
    let mut current: Vec<Coordinate> = Vec::new();
    for pair in points.windows(2) {
        match clip_segment(pair[0], pair[1], w, h) {
            Some((a, b)) => {
                let continues = current
                    .last()
                    .is_some_and(|last| (last.x() - a.x()).hypot(last.y() - a.y()) < MIN_PIECE_MM);
                if !continues {
                    if current.len() >= 2 {
                        out.push(std::mem::take(&mut current));
                    }
                    current = vec![a];
                }
                current.push(b);
            }
            None => {
                if current.len() >= 2 {
                    out.push(std::mem::take(&mut current));
                }
                current.clear();
            }
        }
    }
    if current.len() >= 2 {
        out.push(current);
    }
    out
}

/// Distance inside the tile: `>= 0` when `p` is inside or on the boundary.
fn depth(p: Coordinate, w: f64, h: f64) -> f64 {
    p.x().min(w - p.x()).min(p.y()).min(h - p.y())
}

/// The sub-ranges of `[t0, t1]` where `at(t)` lies inside the tile, with each
/// range end that is a crossing refined onto the boundary by bisection.
fn inside_ranges(
    at: impl Fn(f64) -> Coordinate,
    t0: f64,
    t1: f64,
    w: f64,
    h: f64,
) -> Vec<(f64, f64)> {
    let tol = BOUNDARY_EPSILON_MM * 0.5;
    let inside = |t: f64| depth(at(t), w, h) >= -tol;
    let step = (t1 - t0) / SAMPLES as f64;
    // Where the boundary lies between an inside sample and an outside one.
    let refine = |mut near: f64, mut far: f64| {
        for _ in 0..80 {
            let mid = 0.5 * (near + far);
            if inside(mid) {
                near = mid;
            } else {
                far = mid;
            }
        }
        near
    };
    let mut ranges = Vec::new();
    let mut start: Option<f64> = inside(t0).then_some(t0);
    let mut previous = t0;
    for i in 1..=SAMPLES {
        let t = if i == SAMPLES {
            t1
        } else {
            t0 + step * i as f64
        };
        match (start, inside(t)) {
            (Some(s), false) => {
                ranges.push((s, refine(previous, t)));
                start = None;
            }
            (None, true) => start = Some(refine(t, previous)),
            _ => {}
        }
        previous = t;
    }
    if let Some(s) = start {
        ranges.push((s, t1));
    }
    ranges
}

fn bezier_at(c: &[Coordinate; 4], t: f64) -> Coordinate {
    let u = 1.0 - t;
    let (b0, b1, b2, b3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    Coordinate::new(
        b0 * c[0].x() + b1 * c[1].x() + b2 * c[2].x() + b3 * c[3].x(),
        b0 * c[0].y() + b1 * c[1].y() + b2 * c[2].y() + b3 * c[3].y(),
    )
}

/// The cubic's control points for the part of the curve with parameter in
/// `[a, b]` -- the same curve, so nothing is resampled.
fn bezier_sub(c: &[Coordinate; 4], a: f64, b: f64) -> [Coordinate; 4] {
    let lerp = |p: Coordinate, q: Coordinate, t: f64| {
        Coordinate::new(p.x() + (q.x() - p.x()) * t, p.y() + (q.y() - p.y()) * t)
    };
    // Split at `t`, keeping the left half `[0, t]`.
    let left = |c: &[Coordinate; 4], t: f64| {
        let p01 = lerp(c[0], c[1], t);
        let p12 = lerp(c[1], c[2], t);
        let p23 = lerp(c[2], c[3], t);
        let p012 = lerp(p01, p12, t);
        let p123 = lerp(p12, p23, t);
        [c[0], p01, p012, lerp(p012, p123, t)]
    };
    // Split at `t`, keeping the right half `[t, 1]`.
    let right = |c: &[Coordinate; 4], t: f64| {
        let p01 = lerp(c[0], c[1], t);
        let p12 = lerp(c[1], c[2], t);
        let p23 = lerp(c[2], c[3], t);
        let p012 = lerp(p01, p12, t);
        let p123 = lerp(p12, p23, t);
        [lerp(p012, p123, t), p123, p23, c[3]]
    };
    let head = left(c, b);
    if b.abs() < 1e-15 {
        head
    } else {
        right(&head, a / b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::editor::tile::PatternTile;

    fn p(x: f64, y: f64) -> Coordinate {
        Coordinate::new(x, y)
    }

    /// Every piece must pass the tile's own boundary rule.
    fn all_legal(pieces: &[TileElement]) {
        for piece in pieces {
            let mut tile = PatternTile::new_square(100.0);
            tile.try_add(piece.clone())
                .unwrap_or_else(|e| panic!("{piece:?} refused: {e:?}"));
        }
    }

    #[test]
    fn a_line_crossing_the_tile_is_cut_where_it_enters_and_leaves() {
        // The markup's case: from well below-left to well above-right.
        let line = TileElement::Line {
            p0: p(-50.0, -50.0),
            p1: p(150.0, 150.0),
        };
        let pieces = clip_to_tile(&line, 100.0, 100.0);
        assert_eq!(pieces.len(), 1);
        let TileElement::Line { p0, p1 } = &pieces[0] else {
            panic!("a line clips to a line");
        };
        assert!((p0.x()).abs() < 1e-9 && (p0.y()).abs() < 1e-9);
        assert!((p1.x() - 100.0).abs() < 1e-9 && (p1.y() - 100.0).abs() < 1e-9);
        all_legal(&pieces);
    }

    #[test]
    fn a_line_wholly_outside_leaves_nothing() {
        let line = TileElement::Line {
            p0: p(-20.0, 10.0),
            p1: p(-5.0, 90.0),
        };
        assert!(clip_to_tile(&line, 100.0, 100.0).is_empty());
    }

    #[test]
    fn a_line_inside_is_unchanged() {
        let line = TileElement::Line {
            p0: p(10.0, 10.0),
            p1: p(60.0, 40.0),
        };
        assert_eq!(clip_to_tile(&line, 100.0, 100.0), vec![line]);
    }

    #[test]
    fn a_circle_poking_out_of_two_edges_gives_arcs_on_the_same_circle() {
        let circle = TileElement::Arc {
            center: p(100.0, 100.0),
            radius: 40.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        };
        let pieces = clip_to_tile(&circle, 100.0, 100.0);
        assert_eq!(pieces.len(), 1, "only the lower-left quarter is inside");
        let TileElement::Arc {
            radius,
            start_angle,
            end_angle,
            ..
        } = &pieces[0]
        else {
            panic!("an arc clips to arcs");
        };
        assert_eq!(*radius, 40.0);
        let sweep = end_angle - start_angle;
        assert!(
            (sweep - std::f64::consts::FRAC_PI_2).abs() < 1e-6,
            "{sweep}"
        );
        all_legal(&pieces);
    }

    #[test]
    fn a_cubic_is_cut_into_a_sub_cubic_of_the_same_curve() {
        let control = [
            p(-30.0, 50.0),
            p(30.0, 120.0),
            p(70.0, -20.0),
            p(130.0, 50.0),
        ];
        let spline = TileElement::Spline { control };
        let pieces = clip_to_tile(&spline, 100.0, 100.0);
        assert!(!pieces.is_empty());
        for piece in &pieces {
            let TileElement::Spline { control: sub } = piece else {
                panic!("a spline clips to splines");
            };
            // Both ends lie on the tile (inside or on the boundary).
            for end in [sub[0], sub[3]] {
                assert!(depth(end, 100.0, 100.0) > -1e-6, "{end:?}");
            }
            // And the piece is the original curve: its middle is on it.
            let mid = bezier_at(sub, 0.5);
            let on_original = (0..=2000).any(|i| {
                let q = bezier_at(&control, i as f64 / 2000.0);
                (q.x() - mid.x()).hypot(q.y() - mid.y()) < 0.1
            });
            assert!(on_original, "{mid:?} is not on the original curve");
        }
        all_legal(&pieces);
    }

    #[test]
    fn a_sketch_leaving_and_re_entering_gives_two_strokes() {
        let sketch = TileElement::Sketch {
            points: vec![
                p(10.0, 10.0),
                p(50.0, 50.0),
                p(150.0, 50.0),
                p(150.0, 80.0),
                p(50.0, 80.0),
            ],
        };
        let pieces = clip_to_tile(&sketch, 100.0, 100.0);
        assert_eq!(pieces.len(), 2);
        all_legal(&pieces);
    }

    #[test]
    fn a_point_is_kept_only_strictly_inside() {
        let inside = TileElement::Point { at: p(10.0, 10.0) };
        assert_eq!(clip_to_tile(&inside, 100.0, 100.0).len(), 1);
        let on_edge = TileElement::Point { at: p(0.0, 10.0) };
        assert!(clip_to_tile(&on_edge, 100.0, 100.0).is_empty());
        let outside = TileElement::Point { at: p(120.0, 10.0) };
        assert!(clip_to_tile(&outside, 100.0, 100.0).is_empty());
    }
}
