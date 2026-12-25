use super::*;
use crate::model::editor::{
    DEFAULT_CHORD_TOLERANCE_MM, PatternTile, TileElement, family_contains_point, parse_pat_text,
    pattern_def_to_pat_text, to_fill_pattern_def, validate_exportable,
};
use crate::model::fill::FillPatternDef;

const TOL: f64 = DEFAULT_CHORD_TOLERANCE_MM;

fn c(x: f64, y: f64) -> Coordinate {
    Coordinate::new(x, y)
}

/// The two splines Chris drew on a 127 x 127 mm tile (the job page of
/// December 25, 2026).
fn spline_one() -> [Coordinate; 4] {
    [
        c(10.373101659, 80.208100796),
        c(31.024515122, 34.349795133),
        c(87.208544075, 44.371807098),
        c(113.022852302, 11.876179956),
    ]
}

fn spline_two() -> [Coordinate; 4] {
    [
        c(52.587031335, 114.829617321),
        c(89.334443867, 99.341047525),
        c(115.756114185, 20.987102419),
        c(109.985882878, 39.208949238),
    ]
}

/// The curves under test, drawn on a 127 x 127 tile.
fn shapes() -> Vec<(&'static str, TileElement)> {
    let spline = |control| TileElement::Spline { control };
    let wavy: Vec<Coordinate> = (0..=400)
        .map(|i| {
            let x = 5.0 + 115.0 * i as f64 / 400.0;
            // A little hand shake on top of a slow wave.
            let shake = 0.02 * ((i * 7919 % 13) as f64 - 6.0) / 6.0;
            c(x, 60.0 + 30.0 * (x / 17.0).sin() + shake)
        })
        .collect();
    let closed: Vec<Coordinate> = (0..=90)
        .map(|i| {
            let a = std::f64::consts::TAU * (i % 90) as f64 / 90.0;
            let r = 40.0 + 9.0 * (3.0 * a).sin();
            c(63.0 + r * a.cos(), 63.0 + r * a.sin())
        })
        .collect();
    vec![
        ("spline one", spline(spline_one())),
        ("spline two", spline(spline_two())),
        ("cusp", spline([c(20.0, 20.0), c(100.0, 100.0), c(20.0, 100.0), c(100.0, 20.0)])),
        ("loop", spline([c(20.0, 20.0), c(125.0, 110.0), c(2.0, 110.0), c(100.0, 20.0)])),
        ("closed spline", spline([c(63.0, 20.0), c(125.0, 110.0), c(2.0, 110.0), c(63.0, 20.0)])),
        ("small spline", spline([c(10.0, 10.0), c(10.3, 10.4), c(10.6, 9.8), c(10.9, 10.1)])),
        ("sketch", TileElement::Sketch { points: wavy }),
        ("closed sketch", TileElement::Sketch { points: closed }),
        (
            "sketch that turns back",
            TileElement::Sketch {
                points: vec![c(10.0, 10.0), c(80.0, 33.0), c(30.0, 16.5), c(30.0, 90.0)],
            },
        ),
    ]
}

/// `element` stretched from a 127 x 127 tile to `width` x `height`.
fn stretched(element: &TileElement, width: f64, height: f64) -> TileElement {
    let to = |p: Coordinate| c(p.x() * width / 127.0, p.y() * height / 127.0);
    match element {
        TileElement::Spline { control } => TileElement::Spline {
            control: control.map(to),
        },
        TileElement::Sketch { points } => TileElement::Sketch {
            points: points.iter().copied().map(to).collect(),
        },
        other => other.clone(),
    }
}

/// The real curve, very finely.
fn true_points(element: &TileElement) -> Vec<Coordinate> {
    match element {
        TileElement::Spline { control } => bezier_points(control, 1e-5),
        TileElement::Sketch { points } => points.clone(),
        _ => unreachable!(),
    }
}

fn joints_of(element: &TileElement, width: f64, height: f64) -> Vec<Coordinate> {
    match element {
        TileElement::Spline { control } => {
            let sampling = sampling_error(TOL);
            step_curve(&bezier_points(control, sampling), sampling, width, height, TOL)
        }
        TileElement::Sketch { points } => step_curve(points, 0.0, width, height, TOL),
        _ => unreachable!(),
    }
}

/// The largest distance from any point of `from` (sampled along its segments)
/// to the polyline `to`.
fn farthest(from: &[Coordinate], to: &[Coordinate]) -> f64 {
    from.windows(2)
        .flat_map(|w| samples(w[0], w[1], 0.02))
        .map(|p| {
            to.windows(2)
                .map(|w| distance_to_segment(p, w[0], w[1]))
                .fold(f64::INFINITY, f64::min)
        })
        .fold(0.0, f64::max)
}

/// Every family repeats on the tile, and draws each of its dashes on 40 tiles
/// and more, once, with the gaps between left empty.
fn assert_repeats(name: &str, def: &FillPatternDef, width: f64, height: f64) {
    for (index, line) in def.lines.iter().enumerate() {
        let what = format!("{name} on {width} x {height}, family {index}");
        assert_eq!(line.dash_lengths.len(), 2, "{what}: {:?}", line.dash_lengths);
        let (dash, gap) = (line.dash_lengths[0], -line.dash_lengths[1]);
        let period = dash + gap;
        assert!(dash > 0.0 && gap > 0.0, "{what}");
        assert!(period < 13.0 * width.hypot(height), "{what}: gap {gap}");
        // One family period per tile area: every tile once, none twice.
        let normal = (-line.angle.sin(), line.angle.cos());
        let spacing = (line.offset.x() * normal.0 + line.offset.y() * normal.1).abs();
        assert!(
            (period * spacing / (width * height) - 1.0).abs() < 1e-6,
            "{what}: period {period} x spacing {spacing}"
        );
        let along = (line.angle.cos(), line.angle.sin());
        let at = |s: f64| c(line.origin.x() + along.0 * s, line.origin.y() + along.1 * s);
        for m in -3..=3 {
            for n in -3..=3 {
                let shift = |p: Coordinate| c(p.x() + m as f64 * width, p.y() + n as f64 * height);
                for t in [0.02, 0.5, 0.98] {
                    assert!(
                        family_contains_point(line, shift(at(dash * t)), 1e-4),
                        "{what}: missing at tile ({m}, {n})"
                    );
                }
                if gap > 0.01 {
                    assert!(
                        !family_contains_point(line, shift(at(dash + gap / 2.0)), 1e-4),
                        "{what}: drawn in its gap at tile ({m}, {n})"
                    );
                }
            }
        }
    }
}

#[test]
fn splines_and_sketches_repeat_and_stay_on_the_curve() {
    // Square, 2:1, 1:2, 8 x 4 inches, and 5 x 3 inches.
    for (width, height) in [
        (127.0, 127.0),
        (254.0, 127.0),
        (127.0, 254.0),
        (203.2, 101.6),
        (127.0, 76.2),
    ] {
        for (name, base) in shapes() {
            let element = stretched(&base, width, height);
            let curve = true_points(&element);
            let joints = joints_of(&element, width, height);
            assert_eq!(joints.first(), curve.first(), "{name}: start");
            assert_eq!(joints.last(), curve.last(), "{name}: end");
            for w in joints.windows(2) {
                assert!(
                    chord_direction_exportable(w[0], w[1], width, height),
                    "{name} on {width} x {height}: {:?} to {:?}",
                    w[0],
                    w[1]
                );
            }
            let off = farthest(&curve, &joints).max(farthest(&joints, &curve));
            assert!(off <= TOL, "{name} on {width} x {height}: {off} mm off");

            let mut tile = PatternTile::new_rectangular(width, height);
            tile.try_add(element).unwrap();
            assert!(validate_exportable(&tile, width, height).is_empty(), "{name}");
            let def = to_fill_pattern_def(&tile, TOL);
            assert_eq!(def.lines.len(), joints.len() - 1, "{name}: one family a piece");
            // Joined end to end: each family starts where the last one's dash ends.
            for (line, w) in def.lines.iter().zip(joints.windows(2)) {
                assert_eq!(line.origin, w[0]);
                let end = c(
                    line.origin.x() + line.dash_lengths[0] * line.angle.cos(),
                    line.origin.y() + line.dash_lengths[0] * line.angle.sin(),
                );
                assert!(end.distance_to(&w[1]) < 1e-9, "{name}: a gap at a joint");
            }
            assert_repeats(name, &def, width, height);
            eprintln!(
                "{name} on {width} x {height}: {} families, {off:.4} mm",
                def.lines.len()
            );
        }
    }
}

#[test]
fn chris_two_splines_make_few_lines() {
    let mut counts = Vec::new();
    for control in [spline_one(), spline_two()] {
        let mut tile = PatternTile::new_square(127.0);
        tile.try_add(TileElement::Spline { control }).unwrap();
        counts.push(to_fill_pattern_def(&tile, TOL).lines.len());
    }
    assert!(counts.iter().sum::<usize>() <= 54, "{counts:?}");
}

#[test]
fn the_pat_file_still_draws_every_piece_in_far_tiles() {
    // In millimeters and in inches, as the file is written and read back.
    for scale in [1.0, 1.0 / 25.4] {
        let mut tile = PatternTile::new_square(127.0);
        for control in [spline_one(), spline_two()] {
            tile.try_add(TileElement::Spline { control }).unwrap();
        }
        let mut def = to_fill_pattern_def(&tile, TOL);
        for line in &mut def.lines {
            line.origin = c(line.origin.x() * scale, line.origin.y() * scale);
            line.offset = c(line.offset.x() * scale, line.offset.y() * scale);
            line.dash_lengths.iter_mut().for_each(|d| *d *= scale);
        }
        let read = parse_pat_text(&pattern_def_to_pat_text("CURVE", "", &def, None));
        assert!(read.warnings.is_empty(), "{:?}", read.warnings);
        let read = &read.patterns[0].def;
        assert_eq!(read.lines.len(), def.lines.len());
        for (line, made) in read.lines.iter().zip(&def.lines) {
            let middle = made.dash_lengths[0] / 2.0;
            for (m, n) in [(0.0, 0.0), (6.0, 0.0), (0.0, 6.0), (-5.0, 4.0)] {
                let p = c(
                    made.origin.x() + middle * made.angle.cos() + m * 127.0 * scale,
                    made.origin.y() + middle * made.angle.sin() + n * 127.0 * scale,
                );
                assert!(
                    family_contains_point(line, p, 0.02 * scale),
                    "{line:?} at tile ({m}, {n})"
                );
            }
        }
    }
}

#[test]
fn a_curve_with_nothing_to_draw_makes_no_lines() {
    for element in [
        TileElement::Sketch { points: Vec::new() },
        TileElement::Sketch {
            points: vec![c(5.0, 5.0)],
        },
        TileElement::Sketch {
            points: vec![c(5.0, 5.0), c(5.0, 5.0)],
        },
        TileElement::Spline {
            control: [c(5.0, 5.0); 4],
        },
    ] {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(element).unwrap();
        assert!(to_fill_pattern_def(&tile, TOL).lines.is_empty());
        assert!(validate_exportable(&tile, 10.0, 10.0).is_empty());
    }
}

/// Curves at and below the smallest step used to panic.
#[test]
fn tiny_curves_neither_panic_nor_leave_junk() {
    for (width, height) in [(127.0, 127.0), (254.0, 127.0)] {
        for length in [
            1e-7, 1e-6, 2e-6, 1e-5, 5e-5, 9.9e-5, 1e-4, 1.01e-4, 1.5e-4, 3e-4, 1e-3, 1e-2,
        ] {
            for turn in 0..24 {
                let a = 0.013 + std::f64::consts::TAU * turn as f64 / 24.0;
                let start = c(40.0, 30.0);
                let end = c(40.0 + length * a.cos(), 30.0 + length * a.sin());
                let joints = step_curve(&[start, end], 0.0, width, height, TOL);
                let what = format!("{length} mm at {a}: {joints:?}");
                if length < 9.95e-5 {
                    assert!(joints.is_empty(), "{what}");
                } else if length > 1.005e-4 {
                    assert_eq!(joints.first(), Some(&start), "{what}");
                    assert_eq!(joints.last(), Some(&end), "{what}");
                }
                for w in joints.windows(2) {
                    assert!(chord_direction_exportable(w[0], w[1], width, height), "{what}");
                    assert!(w[0].distance_to(&w[1]) <= TOL, "{what}");
                }
            }
        }
    }
}

/// The last resort: a curve that would take too many pieces ends with one
/// plain piece that does not repeat, which `validate_exportable` then names.
#[test]
fn a_curve_over_the_piece_limit_ends_in_a_piece_that_does_not_repeat() {
    let sampling = sampling_error(TOL);
    let points = bezier_points(&spline_one(), sampling);
    let joints = step_curve_capped(&points, sampling, 127.0, 127.0, TOL, 3);
    assert_eq!(joints.last(), points.last(), "the curve is not cut short");
    let n = joints.len();
    assert!(!chord_direction_exportable(
        joints[n - 2],
        joints[n - 1],
        127.0,
        127.0
    ));
}
