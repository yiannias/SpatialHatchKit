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
//! Dashed families convert as individual segments: one `Line` element per
//! drawn dash, clipped to the tile. A dot (a zero-length dash) becomes a
//! `Point` element, or a very short `Line` when it sits on a tile edge, where
//! a `Point` is refused. A tile repeats a dashed family only when its edges
//! are whole multiples of the spacing and of the dash period (see
//! [`translation_ok`]), so the search also tries those multiples.
//!
//! ## What does not (and why)
//!
//! - Dashed families whose dashes do not repeat in any rectangular tile within
//!   the search limits, and dashed families whose exact tile would hold more
//!   than [`MAX_DASH_ELEMENTS`] elements. The whole pattern is then imported
//!   **solid**: the same lines, with no dashes. The model cannot keep those
//!   dashes exactly, so this is the one place the import draws geometry the
//!   original does not have.
//! - Families with no spacing, or spacing under [`MIN_SPACING_MM`].
//! - Dash patterns whose dashes have no length at all.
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
use super::tile::{BOUNDARY_EPSILON_MM, PatternTile, TileElement};
use super::{DEFAULT_CHORD_TOLERANCE_MM, is_exportable_direction};
use crate::model::Coordinate;
use crate::model::fill::{FillPatternDef, FillPatternLine};

/// Spacings below this cannot be told apart from float noise.
pub const MIN_SPACING_MM: f64 = 0.05;
/// Largest tile edge the conversion will build.
pub const MAX_TILE_MM: f64 = 400.0;
/// Most lines a converted tile may hold.
pub const MAX_CHORDS: usize = 600;
/// Most elements a tile may hold when any family is dashed. A dashed tile
/// draws one element per dash, so a dash that is tiny next to the tile hits
/// this limit quickly.
pub const MAX_DASH_ELEMENTS: usize = 2000;
/// Length of the short segment that stands in for a dot on a tile edge.
const EDGE_DOT_LENGTH_MM: f64 = 5e-7;
/// Smallest comfortable tile edge; smaller solutions are only used if nothing
/// larger fits.
const COMFORT_TILE_MM: f64 = 5.0;
/// Whole multiples of each continuous family's minimal tile edge to try.
const MAX_MULTIPLE: usize = 12;
/// Whole multiples of each dashed family's line spacing or dash period to try.
const MAX_DASH_MULTIPLE: usize = 24;

/// Why a pattern could not be turned into an editable tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyTileError {
    /// The pattern has no line families at all.
    Empty,
    /// A family's dash pattern has no length, so it cannot repeat.
    Dashed,
    /// A family has no spacing between lines, or one too small to be real.
    NoSpacing,
    /// No common rectangular tile reproduces every family.
    NoCommonTile,
    /// The exact tile would be too large or hold too many elements.
    TooLarge,
    /// The built tile failed the exactness check (never returned as a guess).
    NotExact,
}

impl std::fmt::Display for CopyTileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "it has no lines",
            Self::Dashed => "its dash pattern has no length",
            Self::NoSpacing => "its line spacing is missing or too small",
            Self::NoCommonTile => "its lines do not repeat in one simple tile",
            Self::TooLarge => "an exact copy would be too large",
            Self::NotExact => "the copy could not be checked as exact",
        })
    }
}

/// The drawn runs of one dash period. A dot is a run with `start == end`.
struct Dashes {
    period: f64,
    runs: Vec<(f64, f64)>,
}

struct Family {
    dir: (f64, f64),
    normal: (f64, f64),
    /// Signed distance of the line through `origin`, measured along `normal`.
    c0: f64,
    /// Distance between neighbouring lines. Always positive.
    spacing: f64,
    origin: (f64, f64),
    /// Offset from line `k` to line `k + 1`, flipped so that `step . normal`
    /// is `spacing`. Line `k` passes through `origin + k * step`.
    step: (f64, f64),
    /// `None` for a continuous family.
    dashes: Option<Dashes>,
}

/// One drawn piece of a family inside a box.
enum Piece {
    Run(Coordinate, Coordinate),
    Dot(Coordinate),
}

fn decode_dashes(lengths: &[f64]) -> Result<Dashes, CopyTileError> {
    let period: f64 = lengths.iter().map(|d| d.abs()).sum();
    if !period.is_finite() || period < 1e-9 {
        return Err(CopyTileError::Dashed);
    }
    let mut start = 0.0;
    let mut runs = Vec::new();
    for &dash in lengths {
        if dash > 0.0 {
            runs.push((start, start + dash));
        } else if dash == 0.0 {
            runs.push((start, start));
        }
        start += dash.abs();
    }
    Ok(Dashes { period, runs })
}

fn families(def: &FillPatternDef) -> Result<Vec<Family>, CopyTileError> {
    if def.lines.is_empty() {
        return Err(CopyTileError::Empty);
    }
    def.lines.iter().map(family).collect()
}

fn family(line: &FillPatternLine) -> Result<Family, CopyTileError> {
    let (sin, cos) = line.angle.sin_cos();
    let normal = (-sin, cos);
    let (dx, dy) = (line.offset.x(), line.offset.y());
    let signed = dx * normal.0 + dy * normal.1;
    let spacing = signed.abs();
    if !spacing.is_finite() || spacing < MIN_SPACING_MM {
        return Err(CopyTileError::NoSpacing);
    }
    let flip = signed.signum();
    let dashes = if line.dash_lengths.is_empty() {
        None
    } else {
        Some(decode_dashes(&line.dash_lengths)?)
    };
    Ok(Family {
        dir: (cos, sin),
        normal,
        c0: line.origin.x() * normal.0 + line.origin.y() * normal.1,
        spacing,
        origin: (line.origin.x(), line.origin.y()),
        step: (flip * dx, flip * dy),
        dashes,
    })
}

/// Whether translating the whole family by `t` maps it onto itself. The lines
/// must land on lines (`t . normal` a whole number of spacings), and for a
/// dashed family the dashes must land on dashes (the shift along the line,
/// after accounting for the line change, a whole number of dash periods).
fn translation_ok(f: &Family, t: (f64, f64)) -> bool {
    let across = (t.0 * f.normal.0 + t.1 * f.normal.1) / f.spacing;
    let lines = across.round();
    if (across - lines).abs() > 1e-6 {
        return false;
    }
    match &f.dashes {
        None => true,
        Some(dashes) => {
            let along = ((t.0 - lines * f.step.0) * f.dir.0 + (t.1 - lines * f.step.1) * f.dir.1)
                / dashes.period;
            (along - along.round()).abs() <= 1e-6
        }
    }
}

/// Translation lengths along one tile axis that can map `f` onto itself.
/// Every candidate is checked later by [`translation_ok`]; this only lists
/// whole multiples of the family's spacing, or of its dash period when the
/// family runs parallel to the axis.
fn axis_candidates(f: &Family, axis: (f64, f64)) -> Vec<f64> {
    let across = (f.normal.0 * axis.0 + f.normal.1 * axis.1).abs();
    let along = (f.dir.0 * axis.0 + f.dir.1 * axis.1).abs();
    match &f.dashes {
        None if across > 1e-9 => (1..=MAX_MULTIPLE)
            .map(|m| m as f64 * f.spacing / across)
            .collect(),
        None => Vec::new(),
        Some(_) if across > 1e-9 => (1..=MAX_DASH_MULTIPLE)
            .map(|m| m as f64 * f.spacing / across)
            .collect(),
        Some(dashes) if along > 1e-9 => (1..=MAX_DASH_MULTIPLE)
            .map(|m| m as f64 * dashes.period / along)
            .collect(),
        Some(_) => Vec::new(),
    }
}

fn dedup(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    values
}

fn candidate_tiles(fams: &[Family]) -> Vec<(f64, f64)> {
    let edges = |axis: (f64, f64)| {
        dedup(
            fams.iter()
                .flat_map(|f| axis_candidates(f, axis))
                .filter(|v| *v <= MAX_TILE_MM)
                .collect(),
        )
    };
    let mut widths = edges((1.0, 0.0));
    let mut heights = edges((0.0, 1.0));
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
                translation_ok(f, (*w, 0.0))
                    && translation_ok(f, (0.0, *h))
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

/// Parameter range of `base + t * dir` inside `[0,w] x [0,h]`.
fn line_span(base: (f64, f64), dir: (f64, f64), w: f64, h: f64) -> Option<(f64, f64)> {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for (b, d, limit) in [(base.0, dir.0, w), (base.1, dir.1, h)] {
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
    (hi >= lo).then_some((lo, hi))
}

fn point_on(base: (f64, f64), dir: (f64, f64), t: f64) -> Coordinate {
    Coordinate::new(base.0 + dir.0 * t, base.1 + dir.1 * t)
}

/// Every drawn piece of `f` inside `[0,w] x [0,h]`, or `TooLarge` once there
/// are more than `limit`. Continuous families yield their clipped chords;
/// dashed families yield one run per dash and one dot per zero-length dash.
fn family_pieces(f: &Family, w: f64, h: f64, limit: usize) -> Result<Vec<Piece>, CopyTileError> {
    let projections: Vec<f64> = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
        .iter()
        .map(|c| c.0 * f.normal.0 + c.1 * f.normal.1)
        .collect();
    let lo = projections.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = projections
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let k_lo = ((lo - f.c0) / f.spacing).ceil() as i64 - 1;
    let k_hi = ((hi - f.c0) / f.spacing).floor() as i64 + 1;
    let mut pieces = Vec::new();
    for k in k_lo..=k_hi {
        match &f.dashes {
            None => {
                let c = f.c0 + k as f64 * f.spacing;
                if let Some((p0, p1)) = clip_line(f, c, w, h) {
                    pieces.push(Piece::Run(p0, p1));
                }
            }
            Some(dashes) => {
                let base = (
                    f.origin.0 + k as f64 * f.step.0,
                    f.origin.1 + k as f64 * f.step.1,
                );
                let Some((tlo, thi)) = line_span(base, f.dir, w, h) else {
                    continue;
                };
                for &(start, end) in &dashes.runs {
                    let first = ((tlo - end) / dashes.period).floor() as i64;
                    let last = ((thi - start) / dashes.period).ceil() as i64;
                    for p in first..=last {
                        let t0 = p as f64 * dashes.period + start;
                        if end > start {
                            let t1 = p as f64 * dashes.period + end;
                            let (s0, s1) = (t0.max(tlo), t1.min(thi));
                            if s1 - s0 > 1e-9 {
                                pieces.push(Piece::Run(
                                    point_on(base, f.dir, s0),
                                    point_on(base, f.dir, s1),
                                ));
                            }
                        } else if t0 >= tlo - 1e-9 && t0 <= thi + 1e-9 {
                            pieces.push(Piece::Dot(point_on(base, f.dir, t0)));
                        }
                        if pieces.len() > limit {
                            return Err(CopyTileError::TooLarge);
                        }
                    }
                }
            }
        }
        if pieces.len() > limit {
            return Err(CopyTileError::TooLarge);
        }
    }
    Ok(pieces)
}

/// Whether a segment lies on the top or right edge. Such a segment repeats as
/// the bottom or left edge of the neighbouring tile, so it is drawn once.
fn on_far_edge(p0: Coordinate, p1: Coordinate, w: f64, h: f64) -> bool {
    (p0.y() >= h - 1e-9 && p1.y() >= h - 1e-9) || (p0.x() >= w - 1e-9 && p1.x() >= w - 1e-9)
}

/// The element for one dot. The tile keeps each dot once, moved by whole tile
/// repeats into `[0,w) x [0,h)`. A `Point` is refused on the tile boundary,
/// so a dot there becomes a very short segment leaving the dot along the
/// family direction (or along an axis, when that would leave the tile).
fn dot_elements(at: Coordinate, dir: (f64, f64), w: f64, h: f64) -> Vec<TileElement> {
    let mut x = at.x().rem_euclid(w);
    let mut y = at.y().rem_euclid(h);
    if x >= w {
        x = 0.0;
    }
    if y >= h {
        y = 0.0;
    }
    let eps = BOUNDARY_EPSILON_MM;
    if x > eps && x < w - eps && y > eps && y < h - eps {
        return vec![TileElement::Point {
            at: Coordinate::new(x, y),
        }];
    }
    let inside =
        |q: (f64, f64)| q.0 >= -1e-12 && q.0 <= w + 1e-12 && q.1 >= -1e-12 && q.1 <= h + 1e-12;
    let options = [
        dir,
        (-dir.0, -dir.1),
        (1.0, 0.0),
        (0.0, 1.0),
        (-1.0, 0.0),
        (0.0, -1.0),
    ];
    options
        .iter()
        .map(|d| (x + d.0 * EDGE_DOT_LENGTH_MM, y + d.1 * EDGE_DOT_LENGTH_MM))
        .find(|q| inside(*q))
        .map(|q| TileElement::Line {
            p0: Coordinate::new(x, y),
            p1: Coordinate::new(q.0, q.1),
        })
        .into_iter()
        .collect()
}

fn build_tile(fams: &[Family], w: f64, h: f64, limit: usize) -> Result<PatternTile, CopyTileError> {
    let mut tile = PatternTile::new_rectangular(w, h);
    let mut count = 0usize;
    for f in fams {
        for piece in family_pieces(f, w, h, limit)? {
            let elements = match piece {
                Piece::Run(p0, p1) => {
                    if on_far_edge(p0, p1, w, h) {
                        continue;
                    }
                    vec![TileElement::Line { p0, p1 }]
                }
                Piece::Dot(at) => dot_elements(at, f.dir, w, h),
            };
            for element in elements {
                count += 1;
                if count > limit {
                    return Err(CopyTileError::TooLarge);
                }
                tile.try_add(element).map_err(|_| CopyTileError::NotExact)?;
            }
        }
    }
    if count == 0 {
        return Err(CopyTileError::NoCommonTile);
    }
    Ok(tile)
}

/// Both directions, sampled: every drawn element lies on an original family,
/// and every original piece is reproduced across a block of tiles.
fn verify(original: &FillPatternDef, tile: &PatternTile) -> bool {
    const TOL: f64 = 1e-3;
    let compiled = to_fill_pattern_def(tile, DEFAULT_CHORD_TOLERANCE_MM);
    for element in tile.elements() {
        let samples: Vec<Coordinate> = match element {
            TileElement::Line { p0, p1 } => (0..=4)
                .map(|i| {
                    let t = i as f64 / 4.0;
                    Coordinate::new(
                        p0.x() + (p1.x() - p0.x()) * t,
                        p0.y() + (p1.y() - p0.y()) * t,
                    )
                })
                .collect(),
            TileElement::Point { at } => vec![*at],
            _ => return false,
        };
        if samples
            .iter()
            .any(|p| !pattern_contains_point(original, *p, TOL))
        {
            return false;
        }
    }
    // Original -> compiled, over a 3 x 3 block of tiles.
    let fams = match families(original) {
        Ok(fams) => fams,
        Err(_) => return false,
    };
    let (bw, bh) = (3.0 * tile.width, 3.0 * tile.height);
    for f in &fams {
        let Ok(pieces) = family_pieces(f, bw, bh, usize::MAX) else {
            return false;
        };
        for piece in &pieces {
            let samples: Vec<Coordinate> = match piece {
                Piece::Run(p0, p1) => [0.1, 0.37, 0.5, 0.83]
                    .iter()
                    .map(|t| {
                        Coordinate::new(
                            p0.x() + (p1.x() - p0.x()) * t,
                            p0.y() + (p1.y() - p0.y()) * t,
                        )
                    })
                    .collect(),
                Piece::Dot(at) => vec![*at],
            };
            if samples
                .iter()
                .any(|p| !pattern_contains_point(&compiled, *p, TOL))
            {
                return false;
            }
        }
    }
    true
}

/// The first exact tile for `def` within the search limits.
fn exact_tile(def: &FillPatternDef) -> Result<PatternTile, CopyTileError> {
    let fams = families(def)?;
    let dashed = fams.iter().any(|f| f.dashes.is_some());
    let limit = if dashed {
        MAX_DASH_ELEMENTS
    } else {
        MAX_CHORDS
    };
    let candidates = candidate_tiles(&fams);
    if candidates.is_empty() {
        return Err(CopyTileError::NoCommonTile);
    }
    // A dashed pattern can overflow the element budget on the larger tiles
    // and still fit a smaller one, so every candidate is tried.
    let tried = if dashed { candidates.len() } else { 16 };
    let mut last = CopyTileError::NoCommonTile;
    for (w, h) in candidates.into_iter().take(tried) {
        match build_tile(&fams, w, h, limit) {
            Ok(tile) if verify(def, &tile) => return Ok(tile),
            Ok(_) => last = CopyTileError::NotExact,
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// The same pattern with every dash removed, so each family is a continuous line.
fn without_dashes(def: &FillPatternDef) -> FillPatternDef {
    FillPatternDef {
        lines: def
            .lines
            .iter()
            .map(|line| FillPatternLine {
                dash_lengths: Vec::new(),
                ..line.clone()
            })
            .collect(),
    }
}

/// Turns `def` into an editable tile that reproduces it exactly, or says why
/// that is not possible. See the module documentation for the rules.
///
/// A pattern with dashes that cannot be drawn exactly within the limits is
/// imported solid instead of failing: the tile then has the same lines but no
/// dashes.
pub fn tile_from_fill_pattern_def(def: &FillPatternDef) -> Result<PatternTile, CopyTileError> {
    tile_from_fill_pattern_def_with_notes(def).map(|(tile, _)| tile)
}

/// Like [`tile_from_fill_pattern_def`], and also says what the import changed
/// that the user should know about. Empty notes mean the tile is exact.
pub fn tile_from_fill_pattern_def_with_notes(
    def: &FillPatternDef,
) -> Result<(PatternTile, Vec<ImportNote>), CopyTileError> {
    let error = match exact_tile(def) {
        Ok(tile) => return Ok((tile, Vec::new())),
        Err(error) => error,
    };
    let dashed: Vec<usize> = def
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.dash_lengths.is_empty())
        .map(|(index, _)| index)
        .collect();
    let reason = match error {
        CopyTileError::TooLarge => SolidDashReason::TooFine,
        CopyTileError::NoCommonTile | CopyTileError::NotExact if !dashed.is_empty() => {
            SolidDashReason::NotExact
        }
        _ => return Err(error),
    };
    let tile = exact_tile(&without_dashes(def)).map_err(|_| error)?;
    let notes = dashed
        .into_iter()
        .map(|family_index| ImportNote::DashesDrawnSolid {
            family_index,
            reason,
        })
        .collect();
    Ok((tile, notes))
}

/// Something an import did that the user should be told about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportNote {
    /// A dashed family was imported as solid lines, without its dashes.
    DashesDrawnSolid {
        /// Index of the family in the imported definition's `lines`.
        family_index: usize,
        /// Why its dashes could not be kept.
        reason: SolidDashReason,
    },
}

/// Why a dashed family was drawn solid instead of dashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolidDashReason {
    /// The dashes are too fine: an exact tile would hold more than
    /// [`MAX_DASH_ELEMENTS`] elements.
    TooFine,
    /// No rectangular tile repeats the dashes exactly within the search limits.
    NotExact,
}

impl SolidDashReason {
    /// Plain words for the reason, to finish a sentence such as "... because
    /// their dashes are too fine to edit".
    pub fn text(self) -> &'static str {
        match self {
            Self::TooFine => "their dashes are too fine to edit",
            Self::NotExact => "their dashes cannot be represented exactly",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::editor::tile::PatternTile;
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
        let mut dashless = family(0.0, 5.0, (0.0, 0.0));
        dashless.dash_lengths = vec![0.0, 0.0];
        assert_eq!(
            tile_from_fill_pattern_def(&def(vec![dashless])),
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

    /// The first family of a `.pat` text, parsed by the real importer.
    fn pat_def(family_line: &str) -> FillPatternDef {
        let text = format!("*TEST\n{family_line}\n");
        crate::model::editor::parse_pat_text(&text)
            .patterns
            .into_iter()
            .next()
            .expect("one pattern")
            .def
    }

    /// Period and drawn runs `(start, end)` of one dash list; a dot has
    /// `start == end`. Written apart from the import code on purpose.
    fn dash_runs(lengths: &[f64]) -> (f64, Vec<(f64, f64)>) {
        if lengths.is_empty() {
            return (1.0, vec![(0.0, 1.0)]);
        }
        let period: f64 = lengths.iter().map(|d| d.abs()).sum();
        let mut start = 0.0;
        let mut runs = Vec::new();
        for &d in lengths {
            if d > 0.0 {
                runs.push((start, start + d));
            } else if d == 0.0 {
                runs.push((start, start));
            }
            start += d.abs();
        }
        (period, runs)
    }

    /// Parameter range over which the line `base + t * dir` is inside the box.
    fn window_span(base: (f64, f64), dir: (f64, f64), w: f64, h: f64) -> Option<(f64, f64)> {
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        for (b, d, limit) in [(base.0, dir.0, w), (base.1, dir.1, h)] {
            if d.abs() < 1e-12 {
                if b < -1e-9 || b > limit + 1e-9 {
                    return None;
                }
            } else {
                let (t0, t1) = (-b / d, (limit - b) / d);
                lo = lo.max(t0.min(t1));
                hi = hi.min(t0.max(t1));
            }
        }
        (lo <= hi).then_some((lo, hi))
    }

    /// Points a pattern draws inside `[0,w] x [0,h]`, sampled at the start,
    /// middle and end of every drawn run, so a dash that is off by a
    /// fraction of a micrometre shows up.
    fn drawn_samples(def: &FillPatternDef, w: f64, h: f64) -> Vec<Coordinate> {
        let mut out = Vec::new();
        for line in &def.lines {
            let (sin, cos) = line.angle.sin_cos();
            let dir = (cos, sin);
            let normal = (-sin, cos);
            let (ox, oy) = (line.origin.x(), line.origin.y());
            let (dx, dy) = (line.offset.x(), line.offset.y());
            let step = dx * normal.0 + dy * normal.1;
            assert!(step.abs() > 1e-9, "test families need a spacing");
            let c0 = ox * normal.0 + oy * normal.1;
            let projections: Vec<f64> = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
                .iter()
                .map(|c| c.0 * normal.0 + c.1 * normal.1)
                .collect();
            let lo = projections.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = projections
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            let (a, b) = ((lo - c0) / step, (hi - c0) / step);
            let (k_min, k_max) = (a.min(b).floor() as i64 - 2, a.max(b).ceil() as i64 + 2);
            let (period, runs) = dash_runs(&line.dash_lengths);
            for k in k_min..=k_max {
                let (bx, by) = (ox + k as f64 * dx, oy + k as f64 * dy);
                let Some((tlo, thi)) = window_span((bx, by), dir, w, h) else {
                    continue;
                };
                for p in ((tlo / period).floor() as i64 - 1)..=((thi / period).ceil() as i64 + 1) {
                    for &(start, end) in &runs {
                        for t in [start, 0.5 * (start + end), end] {
                            let t = p as f64 * period + t;
                            if t >= tlo - 1e-9 && t <= thi + 1e-9 {
                                out.push(Coordinate::new(bx + t * cos, by + t * sin));
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Both directions: everything `original` draws in the window is drawn by
    /// `copy` within 1e-6 mm, and the reverse.
    fn assert_same_drawing(original: &FillPatternDef, copy: &FillPatternDef, w: f64, h: f64) {
        for p in drawn_samples(original, w, h) {
            assert!(
                pattern_contains_point(copy, p, 1e-6),
                "original draws {p:?} inside {w} x {h}, the round trip does not"
            );
        }
        for p in drawn_samples(copy, w, h) {
            assert!(
                pattern_contains_point(original, p, 1e-6),
                "round trip draws {p:?} inside {w} x {h}, the original does not"
            );
        }
    }

    /// Imports `source`, exports the tile again, and checks the drawing over
    /// one tile repeat and over a 3 x 3 block of repeats.
    fn import_round_trip(source: &FillPatternDef) -> PatternTile {
        let tile =
            tile_from_fill_pattern_def(source).unwrap_or_else(|e| panic!("import failed: {e}"));
        let copy = to_fill_pattern_def(&tile, DEFAULT_CHORD_TOLERANCE_MM);
        let (w, h) = (tile.width, tile.height);
        assert_same_drawing(source, &copy, w, h);
        assert_same_drawing(source, &copy, 3.0 * w, 3.0 * h);
        tile
    }

    #[test]
    fn dashed_import_survives_a_pat_text_round_trip() {
        let source = pat_def("45, 0.176776695,0, 0,0.25, 0.125,-0.0625");
        let tile = import_round_trip(&source);
        let copy = to_fill_pattern_def(&tile, DEFAULT_CHORD_TOLERANCE_MM);
        let text = crate::model::editor::pattern_def_to_pat_text("RT", "", &copy, None);
        let reparsed = crate::model::editor::parse_pat_text(&text)
            .patterns
            .into_iter()
            .next()
            .expect("one pattern")
            .def;
        assert_same_drawing(&source, &reparsed, tile.width, tile.height);
        assert_same_drawing(&source, &reparsed, 3.0 * tile.width, 3.0 * tile.height);
    }

    #[test]
    fn ansi33_dashed_family_imports_as_segments_and_round_trips() {
        let source = pat_def("45, 0.176776695,0, 0,0.25, 0.125,-0.0625");
        let tile = import_round_trip(&source);
        assert!(tile.elements().len() > 1);
    }

    #[test]
    fn dash_dot_family_imports_with_dots_as_points() {
        let source = pat_def("0, 0,0, 0,0.5, 0.25,-0.125,0,-0.125");
        let tile = import_round_trip(&source);
        assert!(
            tile.elements()
                .iter()
                .any(|e| matches!(e, TileElement::Point { .. })),
            "the dot should be a point element"
        );
    }

    #[test]
    fn dot_on_the_tile_edge_is_kept_as_a_short_segment() {
        // The dot sits on the tile corner, where a Point is refused.
        let source = pat_def("0, 0,0, 0,0.5, 0,-0.25");
        let tile = import_round_trip(&source);
        assert!(tile.elements().iter().any(|e| match e {
            TileElement::Line { p0, p1 } => {
                (p1.x() - p0.x()).hypot(p1.y() - p0.y()) <= 1e-6
            }
            _ => false,
        }));
    }

    #[test]
    fn exact_import_reports_no_notes() {
        let source = pat_def("45, 0.176776695,0, 0,0.25, 0.125,-0.0625");
        let (_, notes) = tile_from_fill_pattern_def_with_notes(&source).expect("imports");
        assert!(notes.is_empty());
    }

    #[test]
    fn over_budget_dashes_report_a_too_fine_note() {
        let source = pat_def("45, 0.176776695,0, 0,0.25, 0.0001875,-0.0001875");
        let (_, notes) = tile_from_fill_pattern_def_with_notes(&source).expect("imports");
        assert_eq!(
            notes,
            vec![ImportNote::DashesDrawnSolid {
                family_index: 0,
                reason: SolidDashReason::TooFine,
            }]
        );
    }

    #[test]
    fn unrepeatable_dashes_report_a_not_exact_note() {
        // An irrational dash period shares no rectangular repeat with the spacing.
        let source = pat_def("45, 0.176776695,0, 0,0.25, 0.1414213562,-0.0606");
        let (_, notes) = tile_from_fill_pattern_def_with_notes(&source).expect("imports");
        assert_eq!(
            notes,
            vec![ImportNote::DashesDrawnSolid {
                family_index: 0,
                reason: SolidDashReason::NotExact,
            }]
        );
    }

    #[test]
    fn dashes_over_the_element_budget_fall_back_to_solid_lines() {
        // Dashes of 0.1875 um: an exact tile would hold over 2000 of them.
        let source = pat_def("45, 0.176776695,0, 0,0.25, 0.0001875,-0.0001875");
        let tile = tile_from_fill_pattern_def(&source).expect("falls back, does not fail");
        assert!(tile.elements().len() <= MAX_DASH_ELEMENTS);
        import_round_trip(&without_dashes(&source));
    }

    /// A tile of the common 8 x 4 inch size with the given drawn elements.
    fn inch_tile(elements: Vec<TileElement>) -> PatternTile {
        let mut tile = PatternTile::new_rectangular(203.2, 101.6);
        for element in elements {
            tile.try_add(element).expect("element fits the tile");
        }
        tile
    }

    /// Exports `tile` to lines, imports them back, and checks the reopened
    /// tile draws the same points over one tile and a 3 x 3 block.
    fn reopen_round_trip(label: &str, tile: &PatternTile) -> PatternTile {
        reopen_round_trip_at(label, tile, DEFAULT_CHORD_TOLERANCE_MM)
    }

    /// Like [`reopen_round_trip`], with the arc chord tolerance given.
    fn reopen_round_trip_at(label: &str, tile: &PatternTile, tolerance_mm: f64) -> PatternTile {
        let source = to_fill_pattern_def(tile, tolerance_mm);
        let reopened = tile_from_fill_pattern_def(&source)
            .unwrap_or_else(|e| panic!("{label}: reopen failed with {e:?}: {e}"));
        eprintln!(
            "{label}: reopened {} x {} mm with {} elements",
            reopened.width,
            reopened.height,
            reopened.elements().len()
        );
        let copy = to_fill_pattern_def(&reopened, tolerance_mm);
        let (w, h) = (reopened.width, reopened.height);
        assert_same_drawing(&source, &copy, w, h);
        assert_same_drawing(&source, &copy, 3.0 * w, 3.0 * h);
        reopened
    }

    #[test]
    fn fine_tolerance_circle_reopens_at_the_eight_by_four_inch_size() {
        // A 0.01 mm chord tolerance steps the circle into 900 chords. Some
        // of them used to come out just off every exportable direction, so
        // no rectangular tile could repeat them.
        let tile = inch_tile(vec![TileElement::Arc {
            center: Coordinate::new(101.6, 50.8),
            radius: 30.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        }]);
        let reopened = reopen_round_trip_at("circle r30 at 0.01 mm", &tile, 0.01);
        assert!((reopened.width - 203.2).abs() < 1e-6);
        assert!((reopened.height - 101.6).abs() < 1e-6);
    }

    #[test]
    fn circle_tile_reopens_at_the_eight_by_four_inch_size() {
        let tile = inch_tile(vec![TileElement::Arc {
            center: Coordinate::new(101.6, 50.8),
            radius: 30.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        }]);
        reopen_round_trip("circle r30", &tile);
    }

    #[test]
    fn fine_tolerance_circle_and_slope_line_reopen_together() {
        let tile = inch_tile(vec![
            TileElement::Arc {
                center: Coordinate::new(101.6, 50.8),
                radius: 30.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::TAU,
            },
            TileElement::Line {
                p0: Coordinate::new(0.0, 0.0),
                p1: Coordinate::new(203.2, 40.64),
            },
        ]);
        let reopened = reopen_round_trip_at("circle plus slope at 0.01 mm", &tile, 0.01);
        assert!((reopened.width - 203.2).abs() < 1e-6);
        assert!((reopened.height - 101.6).abs() < 1e-6);
    }

    #[test]
    fn steep_slope_line_reopens_at_the_eight_by_four_inch_size() {
        // Slope 1:5 across the whole tile width.
        let tile = inch_tile(vec![TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(203.2, 40.64),
        }]);
        reopen_round_trip("slope 1:5", &tile);
    }

    #[test]
    fn circle_and_slope_line_together_reopen() {
        let tile = inch_tile(vec![
            TileElement::Arc {
                center: Coordinate::new(101.6, 50.8),
                radius: 30.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::TAU,
            },
            TileElement::Line {
                p0: Coordinate::new(0.0, 0.0),
                p1: Coordinate::new(203.2, 40.64),
            },
        ]);
        reopen_round_trip("circle plus slope 1:5", &tile);
    }

    #[test]
    fn straight_axis_lines_still_reopen_at_the_eight_by_four_inch_size() {
        let tile = inch_tile(vec![
            TileElement::Line {
                p0: Coordinate::new(0.0, 25.4),
                p1: Coordinate::new(203.2, 25.4),
            },
            TileElement::Line {
                p0: Coordinate::new(50.8, 0.0),
                p1: Coordinate::new(50.8, 101.6),
            },
        ]);
        let reopened = reopen_round_trip("axis lines", &tile);
        assert_eq!((reopened.width, reopened.height), (203.2, 101.6));
    }
}
