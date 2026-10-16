//! Line families -> an editable tile ("Edit a copy" of a pattern that has no
//! drawn source).
//!
//! Built-in and imported patterns (ANSI31, PAT-library entries, DWG hatches)
//! are stored as PAT line families only: the Pattern Editor needs a drawn
//! [`PatternTile`], and `to_fill_pattern_def` only goes the other way. This
//! module goes backwards for the cases where that is **exact**, and says why
//! when it is not, so the editor can fall back to a blank pattern instead of
//! inventing geometry.
//!
//! ## What converts
//!
//! Continuous (undashed) families of any angle, as long as one rectangular
//! tile exists whose repeat lattice maps every family onto itself and whose
//! shape the forward conversion can reproduce (see
//! [`super::is_exportable_direction`]). A family of parallel lines at spacing
//! `d` and angle `theta` repeats under a translation `(W, 0)` exactly when
//! `W * |sin(theta)|` is a whole number of spacings, and under `(0, H)` when
//! `H * |cos(theta)|` is. The search tries whole multiples of those minimal
//! sizes, smallest tile first (but not tinier than a few millimetres, so the
//! tile is comfortable to edit), and draws every chord of every family
//! inside it as an exact `Line` element.
//!
//! Single-angle families, crosshatches (0/90, 45/135, ...) and mixtures with
//! compatible spacing all convert.
//!
//! ## What does not (and why)
//!
//! - Dashed families: a dash phase would need to line up with the tile edge
//!   to be reproduced as drawn lines, and the repeat can become very long.
//! - Families with no spacing, or spacing under [`MIN_SPACING_MM`].
//! - Mixtures that share no common tile within the search limits (for example
//!   0.1 mm and 7.3 mm spacings, or two unrelated slopes).
//! - Anything needing more than [`MAX_CHORDS`] lines or a tile over
//!   [`MAX_TILE_MM`].
//!
//! Every successful conversion is **verified** before it is returned: the
//! compiled tile must contain only points on the original families and the
//! original families must be reproduced inside a block of tiles. If that ever
//! fails the function returns [`CopyTileError::NotExact`] rather than a
//! near-miss.
//!
//! Parallelisation (ADR 0015): the work here is partitionable per family and
//! per line, but input is a handful of families and a few hundred chords at
//! most, so a thread pool would cost more than it saves. Deliberately serial.

use super::convert::to_fill_pattern_def;
use super::pat_export::pattern_contains_point;
use super::tile::{PatternTile, TileElement};
use super::{DEFAULT_CHORD_TOLERANCE_MM, is_exportable_direction};
use crate::model::Coordinate;
use crate::model::fill::FillPatternDef;

/// Spacings below this cannot be told apart from float noise.
pub const MIN_SPACING_MM: f64 = 0.05;
/// Largest tile edge the conversion will build.
pub const MAX_TILE_MM: f64 = 400.0;
/// Most lines a converted tile may hold.
pub const MAX_CHORDS: usize = 600;
/// Smallest comfortable tile edge; smaller solutions are only used if nothing
/// larger fits.
const COMFORT_TILE_MM: f64 = 5.0;
/// Whole multiples of each family's minimal tile edge to try.
const MAX_MULTIPLE: usize = 12;

/// Why a pattern could not be turned into an editable tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyTileError {
    /// The pattern has no line families at all.
    Empty,
    /// A family is dashed.
    Dashed,
    /// A family has no spacing between lines, or one too small to be real.
    NoSpacing,
    /// No common rectangular tile reproduces every family.
    NoCommonTile,
    /// The exact tile would be too large or hold too many lines.
    TooLarge,
    /// The built tile failed the exactness check (never returned as a guess).
    NotExact,
}

impl std::fmt::Display for CopyTileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "it has no lines",
            Self::Dashed => "it uses dashed lines",
            Self::NoSpacing => "its line spacing is missing or too small",
            Self::NoCommonTile => "its lines do not repeat in one simple tile",
            Self::TooLarge => "an exact copy would be too large",
            Self::NotExact => "the copy could not be checked as exact",
        })
    }
}

struct Family {
    dir: (f64, f64),
    normal: (f64, f64),
    /// Offset of the line set along `normal`, `c0 + k * spacing`.
    c0: f64,
    spacing: f64,
    /// Minimal tile width/height that map this family onto itself.
    min_w: Option<f64>,
    min_h: Option<f64>,
}

fn families(def: &FillPatternDef) -> Result<Vec<Family>, CopyTileError> {
    if def.lines.is_empty() {
        return Err(CopyTileError::Empty);
    }
    def.lines
        .iter()
        .map(|line| {
            if !line.dash_lengths.is_empty() {
                return Err(CopyTileError::Dashed);
            }
            let (sin, cos) = line.angle.sin_cos();
            let normal = (-sin, cos);
            let step = line.offset.x() * normal.0 + line.offset.y() * normal.1;
            let spacing = step.abs();
            if !spacing.is_finite() || spacing < MIN_SPACING_MM {
                return Err(CopyTileError::NoSpacing);
            }
            let c0 = line.origin.x() * normal.0 + line.origin.y() * normal.1;
            Ok(Family {
                dir: (cos, sin),
                normal,
                c0,
                spacing,
                min_w: (sin.abs() > 1e-9).then(|| spacing / sin.abs()),
                min_h: (cos.abs() > 1e-9).then(|| spacing / cos.abs()),
            })
        })
        .collect()
}

fn is_multiple(value: f64, unit: Option<f64>) -> bool {
    unit.is_none_or(|unit| {
        let ratio = value / unit;
        (ratio - ratio.round()).abs() < 1e-6 && ratio.round() >= 1.0
    })
}

fn dedup(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    values
}

fn candidate_tiles(fams: &[Family]) -> Vec<(f64, f64)> {
    let multiples = |pick: fn(&Family) -> Option<f64>| {
        dedup(
            fams.iter()
                .filter_map(pick)
                .flat_map(|unit| (1..=MAX_MULTIPLE).map(move |m| unit * m as f64))
                .collect(),
        )
    };
    let mut widths = multiples(|f| f.min_w);
    let mut heights = multiples(|f| f.min_h);
    // An unconstrained edge (all-horizontal or all-vertical patterns) may be
    // anything; reuse the constrained edge's sizes so the tile is squarish.
    if widths.is_empty() {
        widths = heights.clone();
    }
    if heights.is_empty() {
        heights = widths.clone();
    }
    let mut pairs: Vec<(f64, f64)> = widths
        .iter()
        .flat_map(|w| heights.iter().map(move |h| (*w, *h)))
        .filter(|(w, h)| *w <= MAX_TILE_MM && *h <= MAX_TILE_MM)
        .filter(|(w, h)| {
            fams.iter().all(|f| {
                is_multiple(*w, f.min_w)
                    && is_multiple(*h, f.min_h)
                    && is_exportable_direction(f.dir, *w, *h)
            })
        })
        .collect();
    pairs.sort_by(|a, b| {
        let small = |p: &(f64, f64)| p.0.min(p.1) < COMFORT_TILE_MM;
        small(a)
            .cmp(&small(b))
            .then((a.0 * a.1).partial_cmp(&(b.0 * b.1)).unwrap())
    });
    pairs
}

/// Clips the infinite line `normal . p = c` to `[0,w] x [0,h]`.
#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN-aware: a NaN span must be rejected, so `<=` is not equivalent
fn clip_line(f: &Family, c: f64, w: f64, h: f64) -> Option<(Coordinate, Coordinate)> {
    let base = (f.normal.0 * c, f.normal.1 * c);
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for (axis, limit) in [(0usize, w), (1usize, h)] {
        let (b, d) = if axis == 0 {
            (base.0, f.dir.0)
        } else {
            (base.1, f.dir.1)
        };
        if d.abs() < 1e-12 {
            if b < -1e-9 || b > limit + 1e-9 {
                return None;
            }
        } else {
            let (t0, t1) = ((0.0 - b) / d, (limit - b) / d);
            lo = lo.max(t0.min(t1));
            hi = hi.min(t0.max(t1));
        }
    }
    if !(hi - lo > 1e-7) {
        return None;
    }
    let point = |t: f64| {
        Coordinate::new(
            (base.0 + f.dir.0 * t).clamp(0.0, w),
            (base.1 + f.dir.1 * t).clamp(0.0, h),
        )
    };
    let (a, b) = (point(lo), point(hi));
    // A line along the top or right edge repeats as the bottom/left edge of
    // the neighbouring tile; draw it once.
    let on_top = a.y() >= h - 1e-9 && b.y() >= h - 1e-9;
    let on_right = a.x() >= w - 1e-9 && b.x() >= w - 1e-9;
    (!on_top && !on_right).then_some((a, b))
}

fn build_tile(fams: &[Family], w: f64, h: f64) -> Result<PatternTile, CopyTileError> {
    let mut tile = PatternTile::new_rectangular(w, h);
    let corners = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)];
    let mut count = 0usize;
    for f in fams {
        let proj: Vec<f64> = corners
            .iter()
            .map(|c| c.0 * f.normal.0 + c.1 * f.normal.1)
            .collect();
        let lo = proj.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = proj.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let k_lo = ((lo - f.c0) / f.spacing).ceil() as i64 - 1;
        let k_hi = ((hi - f.c0) / f.spacing).floor() as i64 + 1;
        for k in k_lo..=k_hi {
            let c = f.c0 + k as f64 * f.spacing;
            if let Some((p0, p1)) = clip_line(f, c, w, h) {
                count += 1;
                if count > MAX_CHORDS {
                    return Err(CopyTileError::TooLarge);
                }
                tile.try_add(TileElement::Line { p0, p1 })
                    .map_err(|_| CopyTileError::NotExact)?;
            }
        }
    }
    if count == 0 {
        return Err(CopyTileError::NoCommonTile);
    }
    Ok(tile)
}

/// Both directions, sampled: every drawn chord lies on an original family,
/// and every original line is reproduced across a block of tiles.
fn verify(original: &FillPatternDef, tile: &PatternTile) -> bool {
    const TOL: f64 = 1e-3;
    let compiled = to_fill_pattern_def(tile, DEFAULT_CHORD_TOLERANCE_MM);
    for element in tile.elements() {
        let TileElement::Line { p0, p1 } = element else {
            return false;
        };
        for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let p = Coordinate::new(
                p0.x() + (p1.x() - p0.x()) * t,
                p0.y() + (p1.y() - p0.y()) * t,
            );
            if !pattern_contains_point(original, p, TOL) {
                return false;
            }
        }
    }
    // Original -> compiled, over a 3 x 3 block of tiles.
    let (bw, bh) = (3.0 * tile.width, 3.0 * tile.height);
    let fams = match families(original) {
        Ok(fams) => fams,
        Err(_) => return false,
    };
    for f in &fams {
        let corners = [(0.0, 0.0), (bw, 0.0), (0.0, bh), (bw, bh)];
        let proj: Vec<f64> = corners
            .iter()
            .map(|c| c.0 * f.normal.0 + c.1 * f.normal.1)
            .collect();
        let lo = proj.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = proj.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let k_lo = ((lo - f.c0) / f.spacing).ceil() as i64;
        let k_hi = ((hi - f.c0) / f.spacing).floor() as i64;
        for k in k_lo..=k_hi {
            let c = f.c0 + k as f64 * f.spacing;
            let Some((a, b)) = clip_line(f, c, bw, bh) else {
                continue;
            };
            for t in [0.1, 0.37, 0.5, 0.83] {
                let p = Coordinate::new(a.x() + (b.x() - a.x()) * t, a.y() + (b.y() - a.y()) * t);
                if !pattern_contains_point(&compiled, p, TOL) {
                    return false;
                }
            }
        }
    }
    true
}

/// Turns `def` into an editable tile that reproduces it exactly, or says why
/// that is not possible. See the module documentation for the rules.
pub fn tile_from_fill_pattern_def(def: &FillPatternDef) -> Result<PatternTile, CopyTileError> {
    let fams = families(def)?;
    let candidates = candidate_tiles(&fams);
    if candidates.is_empty() {
        return Err(CopyTileError::NoCommonTile);
    }
    let mut last = CopyTileError::NoCommonTile;
    for (w, h) in candidates.into_iter().take(16) {
        match build_tile(&fams, w, h) {
            Ok(tile) if verify(def, &tile) => return Ok(tile),
            Ok(_) => last = CopyTileError::NotExact,
            Err(error) => last = error,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fill::FillPatternLine;
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

    fn family(angle: f64, spacing: f64, origin: (f64, f64)) -> FillPatternLine {
        let (sin, cos) = angle.sin_cos();
        FillPatternLine {
            angle,
            origin: Coordinate::new(origin.0, origin.1),
            offset: Coordinate::new(-sin * spacing, cos * spacing),
            dash_lengths: Vec::new(),
        }
    }

    fn def(lines: Vec<FillPatternLine>) -> FillPatternDef {
        FillPatternDef { lines }
    }

    #[test]
    fn single_angle_families_convert_exactly() {
        for (angle, spacing, origin) in [
            (0.0, 3.175, (0.0, 0.0)),
            (FRAC_PI_2, 4.0, (1.0, 0.0)),
            (FRAC_PI_4, 3.175, (0.0, 0.0)),
            (-FRAC_PI_4, 8.0, (2.5, 1.0)),
            (3.0 * FRAC_PI_4, 6.0, (0.0, 0.5)),
            (30f64.to_radians(), 5.0, (0.0, 0.0)),
        ] {
            let source = def(vec![family(angle, spacing, origin)]);
            let tile = tile_from_fill_pattern_def(&source)
                .unwrap_or_else(|e| panic!("angle {angle} spacing {spacing}: {e}"));
            assert!(!tile.elements().is_empty());
            assert!(verify(&source, &tile));
        }
    }

    #[test]
    fn crosshatch_and_mixed_families_convert() {
        let ortho = def(vec![
            family(0.0, 5.0, (0.0, 0.0)),
            family(FRAC_PI_2, 5.0, (0.0, 0.0)),
        ]);
        assert!(tile_from_fill_pattern_def(&ortho).is_ok());
        let diag = def(vec![
            family(FRAC_PI_4, 4.0, (0.0, 0.0)),
            family(3.0 * FRAC_PI_4, 4.0, (0.0, 0.0)),
        ]);
        assert!(tile_from_fill_pattern_def(&diag).is_ok());
        let mixed = def(vec![
            family(0.0, 5.0, (0.0, 0.0)),
            family(0.0, 10.0, (0.0, 2.5)),
        ]);
        assert!(tile_from_fill_pattern_def(&mixed).is_ok());
    }

    #[test]
    fn unsupported_inputs_say_why() {
        assert_eq!(
            tile_from_fill_pattern_def(&def(Vec::new())),
            Err(CopyTileError::Empty)
        );
        let mut dashed = family(0.0, 5.0, (0.0, 0.0));
        dashed.dash_lengths = vec![2.0, -1.0];
        assert_eq!(
            tile_from_fill_pattern_def(&def(vec![dashed])),
            Err(CopyTileError::Dashed)
        );
        let mut flat = family(0.0, 5.0, (0.0, 0.0));
        flat.offset = Coordinate::new(5.0, 0.0);
        assert_eq!(
            tile_from_fill_pattern_def(&def(vec![flat])),
            Err(CopyTileError::NoSpacing)
        );
        // 45 and 30 degree families share no lattice within the limits.
        let unrelated = def(vec![
            family(FRAC_PI_4, 4.0, (0.0, 0.0)),
            family(30f64.to_radians(), 4.0, (0.0, 0.0)),
        ]);
        assert!(tile_from_fill_pattern_def(&unrelated).is_err());
    }
}
