//! Reading AutoCAD hatch pattern data back into the kit's pattern frame.
//!
//! AutoCAD stores a hatch's pattern lines with the hatch's own pattern scale
//! and angle already applied. The helpers here undo that, so a hatch read from
//! a drawing can be compared with, or written out as, a plain `.pat`
//! definition. Angles are radians inside the model and degrees at the API
//! boundary, matching how AutoCAD reports them.

use std::f64::consts::TAU;

use super::Coordinate;
use super::fill::{FillPatternDef, FillPatternLine};

/// Undoes AutoCAD's hatch scale and rotation on a set of pattern lines.
///
/// `scale` is the hatch's pattern scale and `angle_deg` its pattern angle in
/// degrees, both as AutoCAD reports them. Each line's angle drops by
/// `angle_deg` and wraps to `[0, 2π)` radians. Origins and offsets are divided
/// by `scale` and rotated by `-angle_deg` about (0, 0). Offsets are never
/// rotated into a line frame: `FillPatternLine::offset` is already a world
/// (drawing-frame) vector, and rotating it again would double the rotation.
/// Dash lengths are divided by `scale` and keep their sign.
///
/// `scale` must be positive and finite.
pub fn normalize_hatch_lines(lines: &FillPatternDef, scale: f64, angle_deg: f64) -> FillPatternDef {
    debug_assert!(
        scale > 0.0 && scale.is_finite(),
        "hatch scale must be positive"
    );
    let turn = angle_deg.to_radians();
    let (sin, cos) = turn.sin_cos();
    // Rotation by -turn: (x, y) -> (x cos + y sin, -x sin + y cos).
    let unscale_and_unrotate = |c: &Coordinate| {
        let (x, y) = (c.x() / scale, c.y() / scale);
        Coordinate::new(x * cos + y * sin, -x * sin + y * cos)
    };
    FillPatternDef {
        lines: lines
            .lines
            .iter()
            .map(|line| FillPatternLine {
                angle: wrap_angle(line.angle - turn),
                origin: unscale_and_unrotate(&line.origin),
                offset: unscale_and_unrotate(&line.offset),
                dash_lengths: line.dash_lengths.iter().map(|d| d / scale).collect(),
            })
            .collect(),
    }
}

/// `a` wrapped into `[0, 2π)`. Guards the case where `rem_euclid` returns `2π`
/// for a tiny negative input because of rounding.
fn wrap_angle(a: f64) -> f64 {
    let r = a.rem_euclid(TAU);
    if r >= TAU { 0.0 } else { r }
}

/// Whether two definitions describe the same pattern: the same number of
/// families, and each family matches pairwise. `tol` is an absolute tolerance
/// in model units (radians for angles, drawing units for lengths). Angles
/// compare modulo a full turn.
pub fn defs_agree(a: &FillPatternDef, b: &FillPatternDef, tol: f64) -> bool {
    a.lines.len() == b.lines.len()
        && a.lines.iter().zip(&b.lines).all(|(x, y)| {
            angles_agree(x.angle, y.angle, tol)
                && close(x.origin.x(), y.origin.x(), tol)
                && close(x.origin.y(), y.origin.y(), tol)
                && close(x.offset.x(), y.offset.x(), tol)
                && close(x.offset.y(), y.offset.y(), tol)
                && x.dash_lengths.len() == y.dash_lengths.len()
                && x.dash_lengths
                    .iter()
                    .zip(&y.dash_lengths)
                    .all(|(p, q)| close(*p, *q, tol))
        })
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn angles_agree(a: f64, b: f64, tol: f64) -> bool {
    let d = (a - b).rem_euclid(TAU);
    d.min(TAU - d) <= tol
}

/// Rounds every number in `def` to `digits` significant digits, so float noise
/// such as `44.99999999999999` degrees becomes `45`.
///
/// Angles are rounded in degrees and converted back to radians, because `.pat`
/// files and AutoCAD report degrees and whole-degree angles should come back
/// as exactly the canonical radian value. Zero and non-finite numbers pass
/// through unchanged. `digits` must be at least 1.
///
/// A tiny residual such as `4.9e-16` next to a large value keeps its own
/// magnitude, since the rounding is per number. Writers that print a fixed
/// number of decimals should clean those.
pub fn round_significant(def: &FillPatternDef, digits: u32) -> FillPatternDef {
    let round =
        |c: &Coordinate| Coordinate::new(round_sig(c.x(), digits), round_sig(c.y(), digits));
    FillPatternDef {
        lines: def
            .lines
            .iter()
            .map(|line| FillPatternLine {
                angle: round_sig(line.angle.to_degrees(), digits).to_radians(),
                origin: round(&line.origin),
                offset: round(&line.offset),
                dash_lengths: line
                    .dash_lengths
                    .iter()
                    .map(|d| round_sig(*d, digits))
                    .collect(),
            })
            .collect(),
    }
}

fn round_sig(v: f64, digits: u32) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let exp = v.abs().log10().floor() as i32;
    let factor = 10f64.powi(digits as i32 - 1 - exp);
    if !factor.is_finite() || factor == 0.0 {
        return v;
    }
    (v * factor).round() / factor
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::editor::pat_import::parse_pat_text;

    /// The spike's hatch A: ANSI31, scale 1, angle 0 (inch drawing). The data
    /// is copied verbatim from `HatchManager/spike/fixtures/capture.json`.
    fn capture_a() -> FillPatternDef {
        FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 0.7853981633974483,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(-0.08838834764831845, 0.08838834764831845),
                dash_lengths: vec![],
            }],
        }
    }

    /// The spike's hatch B: ANSI31, scale 2.5, angle 30 degrees (inch drawing).
    fn capture_b() -> FillPatternDef {
        FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 1.308996938995747,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(-0.30185182071533384, 0.08088095159453777),
                dash_lengths: vec![],
            }],
        }
    }

    #[test]
    fn ansi31_b_normalizes_to_a() {
        let normalized = normalize_hatch_lines(&capture_b(), 2.5, 30.0);
        assert!(defs_agree(&normalized, &capture_a(), 1e-9));
    }

    #[test]
    fn ansi31_a_offset_is_drawing_frame() {
        // 0.125 rotated by 45 degrees. A double rotation would give (0, 0.125).
        let normalized = normalize_hatch_lines(&capture_a(), 1.0, 0.0);
        let offset = normalized.lines[0].offset;
        assert!((offset.x() - -0.0884).abs() < 1e-4, "x = {}", offset.x());
        assert!((offset.y() - 0.0884).abs() < 1e-4, "y = {}", offset.y());
    }

    #[test]
    fn normalized_matches_pat_import_frame() {
        // The kit's own `.pat` importer must read ANSI31 into the same frame
        // as the normalized AutoCAD hatch. Otherwise the reader and importer
        // disagree, which is the double-rotation risk.
        let parsed = parse_pat_text(
            ";%UNITS=INCH\n*ANSI31, ANSI Iron, Brick, Stone masonry\n45, 0,0, 0,.125\n",
        );
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        let from_pat = &parsed.patterns[0].def.lines[0];
        let normalized = normalize_hatch_lines(&capture_a(), 1.0, 0.0);
        let from_acad = &normalized.lines[0];
        assert!((from_pat.angle - from_acad.angle).abs() < 1e-6);
        assert!((from_pat.offset.x() - from_acad.offset.x()).abs() < 1e-6);
        assert!((from_pat.offset.y() - from_acad.offset.y()).abs() < 1e-6);
    }

    #[test]
    fn disagreeing_defs_are_detected() {
        let mut a = capture_a();
        a.lines[0].dash_lengths = vec![0.5, -0.25];
        let mut b = a.clone();
        b.lines[0].dash_lengths[0] = 0.51;
        assert!(defs_agree(&a, &a, 1e-9));
        assert!(!defs_agree(&a, &b, 1e-9));
    }

    #[test]
    fn rounding_cleans_float_noise() {
        let def = FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 44.99999999999999f64.to_radians(),
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 0.0),
                dash_lengths: vec![],
            }],
        };
        let rounded = round_significant(&def, 10);
        assert_eq!(rounded.lines[0].angle, 45f64.to_radians());
    }
}
