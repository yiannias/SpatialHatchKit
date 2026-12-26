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
/// Inch grid (an eighth of an inch) that a tile edge snaps to.
const INCH_GRID_MM: f64 = 25.4 / 8.0;
/// Millimetre grid that a tile edge snaps to.
const MM_GRID_MM: f64 = 0.1;
/// Furthest a candidate tile edge may move to land on a grid value.
const SNAP_WINDOW_MM: f64 = 0.05;
/// Largest tile edge the conversion will build.
pub const MAX_TILE_MM: f64 = 2500.0;
/// Preserve the existing search order and grid for tiles that already open.
pub(crate) const LEGACY_TILE_MM: f64 = 400.0;
/// Most lines a converted tile may hold.
pub const MAX_CHORDS: usize = 600;
/// Most (width, height) pairs the tile search may check. Each pair is tested
/// against every family, so this bounds the search's work.
pub const MAX_CANDIDATE_PAIRS: usize = 250_000;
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
const EXTENDED_AXIS_MULTIPLES: usize = 50_000;
const EXTENDED_AXIS_CHECKS: usize = 250_000;
const EXTENDED_EDGE_CHOICES: usize = 12;
const EXTENDED_DIRECTION_CHECKS: usize = 3_000;
const EXTENDED_PIECE_CHECKS: usize = 300_000;
const EXTENDED_SAMPLE_CHECKS: usize = 4_000_000;
/// Submicron edge fragments are below the import verification tolerance.
const EXTENDED_MIN_PIECE_MM: f64 = 0.0001;
const EXTENDED_MAX_ASPECT: f64 = 20.0;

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
fn translation_ok(f: &Family, t: (f64, f64), repeat: Repeat) -> bool {
    let across = (t.0 * f.normal.0 + t.1 * f.normal.1) / f.spacing;
    let lines = across.round();
    let shift = t.0.hypot(t.1);
    if (across - lines).abs() * f.spacing
        > repeat_tol(f.spacing, shift, repeat, SPACING_ROUNDING_MULTIPLE)
    {
        return false;
    }
    match &f.dashes {
        None => true,
        Some(dashes) => {
            let along = ((t.0 - lines * f.step.0) * f.dir.0 + (t.1 - lines * f.step.1) * f.dir.1)
                / dashes.period;
            let shift = along.abs() * dashes.period;
            (along - along.round()).abs() * dashes.period
                <= repeat_tol(dashes.period, shift, repeat, PERIOD_ROUNDING_MULTIPLE)
        }
    }
}

/// How closely a family must repeat under a tile.
///
/// `Exact` is the check for numbers held in memory: a millionth of the family's
/// own spacing or dash period. `Rounded(mm)` is for numbers read from a `.pat`
/// file that are off by `mm` (half a unit of the file's last decimal). It only
/// applies to lengths many times that rounding, so a fine pattern still has to
/// repeat exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Repeat {
    Exact,
    Rounded(f64),
}

/// The millimetre slack a repeat check allows for a length `scale` (a spacing
/// or a dash period) under `repeat`.
///
/// `shift` is the length of the repeat being tested. A rounded number that
/// is off by `d` moves a repeat `k` times as long by about `k` times `d`, so
/// the slack grows with the shift as well.
fn repeat_tol(scale: f64, shift: f64, repeat: Repeat, min_multiple: f64) -> f64 {
    match repeat {
        Repeat::Rounded(rounding_mm) if scale >= min_multiple * rounding_mm => {
            rounding_mm * (1.0 + shift / scale)
        }
        _ => 1e-6 * scale,
    }
}

/// A spacing is checked against the file's rounding only when it is this many
/// roundings or more: a fine spacing cannot be told apart from its rounding.
const SPACING_ROUNDING_MULTIPLE: f64 = 1000.0;
/// Dash periods use a lower multiple, since circle chords have short periods.
const PERIOD_ROUNDING_MULTIPLE: f64 = 100.0;

/// Whether `v` sits on the inch or millimetre grid (to float precision).
fn on_grid(v: f64) -> bool {
    let on = |grid: f64| ((v / grid) - (v / grid).round()).abs() * grid < 1e-6;
    on(INCH_GRID_MM) || on(MM_GRID_MM)
}

/// The grid value a candidate edge snaps to, when one lies within
/// [`SNAP_WINDOW_MM`] and every family still repeats over it. An inch grid
/// value is preferred to a millimetre one. Otherwise the candidate is kept.
fn snap_edge(candidate: f64, fams: &[Family], axis: (f64, f64), repeat: Repeat) -> f64 {
    for grid in [INCH_GRID_MM, MM_GRID_MM] {
        let snapped = (candidate / grid).round() * grid;
        if snapped > 0.0
            && (snapped - candidate).abs() <= SNAP_WINDOW_MM
            && fams
                .iter()
                .all(|f| translation_ok(f, (snapped * axis.0, snapped * axis.1), repeat))
        {
            return snapped;
        }
    }
    candidate
}

/// Every grid value along `axis` that every family repeats over. Only used
/// on an axis that some family constrains, so the grid cannot flood a tile
/// the families leave free.
fn grid_edges(fams: &[Family], axis: (f64, f64), repeat: Repeat) -> Vec<f64> {
    let mut out = Vec::new();
    for grid in [INCH_GRID_MM, MM_GRID_MM] {
        let count = (LEGACY_TILE_MM / grid).floor() as usize;
        for n in 1..=count {
            let v = n as f64 * grid;
            if fams
                .iter()
                .all(|f| translation_ok(f, (v * axis.0, v * axis.1), repeat))
            {
                out.push(v);
            }
        }
    }
    out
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

fn candidate_tiles(fams: &[Family], repeat: Repeat) -> Result<Vec<(f64, f64)>, CopyTileError> {
    let edges = |axis: (f64, f64)| {
        let raw: Vec<f64> = fams
            .iter()
            .flat_map(|f| axis_candidates(f, axis))
            .filter(|v| *v <= LEGACY_TILE_MM)
            .collect();
        if repeat == Repeat::Exact {
            return dedup(raw);
        }
        if raw.is_empty() {
            return Vec::new();
        }
        // A rounded file puts a repeat a hair off its round value, and a
        // family can need a multiple past the ones tried above. So the
        // candidates are snapped to round values, and every grid value the
        // families all repeat over is added.
        let mut all: Vec<f64> = raw
            .into_iter()
            .map(|c| snap_edge(c, fams, axis, repeat))
            .collect();
        all.extend(grid_edges(fams, axis, repeat));
        dedup(all)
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
    // Every pair is checked against every family, so the pair count is the
    // work. A rounded file's tolerance grows with the tile size, which lets
    // nearly every grid value pass, and the pairs then grow with the square
    // of the grid (11 million for ANSI31 at 6 decimals). Past the budget the
    // search is given up, as too large to search, and the next pass runs.
    if widths.len().saturating_mul(heights.len()) > MAX_CANDIDATE_PAIRS {
        return Err(CopyTileError::TooLarge);
    }
    // Check axis translations once per edge. The raw pair budget above stays
    // where it was so old inputs choose the same pass and the same tile.
    widths.retain(|&w| fams.iter().all(|f| translation_ok(f, (w, 0.0), repeat)));
    heights.retain(|&h| fams.iter().all(|f| translation_ok(f, (0.0, h), repeat)));
    let mut pairs: Vec<(f64, f64)> = widths
        .iter()
        .flat_map(|w| heights.iter().map(move |h| (*w, *h)))
        .filter(|(w, h)| *w <= LEGACY_TILE_MM && *h <= LEGACY_TILE_MM)
        .collect();
    sort_tiles(&mut pairs, repeat);
    Ok(pairs)
}

fn sort_tiles(pairs: &mut [(f64, f64)], repeat: Repeat) {
    // Comfortable sizes first, then tiles whose edges are both round values
    // (so 8 x 4 inches beats a near-miss of it), then the smallest area.
    pairs.sort_by(|a, b| {
        let small = |p: &(f64, f64)| p.0.min(p.1) < COMFORT_TILE_MM;
        let round =
            |p: &(f64, f64)| matches!(repeat, Repeat::Rounded(_)) && on_grid(p.0) && on_grid(p.1);
        small(a)
            .cmp(&small(b))
            .then(round(b).cmp(&round(a)))
            .then((a.0 * a.1).partial_cmp(&(b.0 * b.1)).unwrap())
    });
}

/// An axis repeat must cross an integer number of lines of every family
/// that constrains it. For a parallel dashed family it must move an integer
/// number of dash periods instead. Start with the widest of those constraints
/// to avoid scanning a fine grid against all the families.
fn extended_edges(
    fams: &[Family],
    axis: (f64, f64),
    repeat: Repeat,
    checks: &mut usize,
) -> Result<Option<Vec<f64>>, CopyTileError> {
    let basic_step = |f: &Family| {
        let across = (f.normal.0 * axis.0 + f.normal.1 * axis.1).abs();
        if across > 1e-9 {
            Some(f.spacing / across)
        } else {
            f.dashes.as_ref().map(|dashes| dashes.period)
        }
    };
    let Some((seed, step)) = fams.iter().enumerate()
        .filter_map(|(i, f)| basic_step(f).map(|step| (i, step)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
    else {
        return Ok(None);
    };
    let available = ((MAX_TILE_MM + SNAP_WINDOW_MM) / step).floor() as usize;
    let count = available.min(EXTENDED_AXIS_MULTIPLES);
    let mut edges = Vec::new();
    for n in 1..=count {
        let raw = n as f64 * step;
        // A file's rounded repeat may land close to an inch or mm edge.
        // Test those neighbours first, rather than enumerate either grid.
        let nearby = [INCH_GRID_MM, MM_GRID_MM].map(|grid| (raw / grid).round() * grid);
        let candidates = match repeat {
            Repeat::Exact => [raw, 0.0, 0.0],
            Repeat::Rounded(_) => [nearby[0], nearby[1], raw],
        };
        for edge in candidates {
            if edge <= 0.0 || edge > MAX_TILE_MM || (edge - raw).abs() > SNAP_WINDOW_MM
                || edges.iter().any(|other: &f64| (*other - edge).abs() < 1e-6)
            {
                continue;
            }
            let t = (edge * axis.0, edge * axis.1);
            let mut fits = true;
            for f in std::iter::once(&fams[seed])
                .chain(fams[..seed].iter())
                .chain(fams[seed + 1..].iter())
            {
                spend(checks, 1)?;
                if !translation_ok(f, t, repeat) {
                    fits = false;
                    break;
                }
            }
            if fits {
                edges.push(edge);
                if edges.len() == EXTENDED_EDGE_CHOICES {
                    return Ok(Some(edges));
                }
                // Keep one representative of this multiple.
                break;
            }
        }
    }
    if edges.is_empty() && available > count {
        return Err(CopyTileError::TooLarge);
    }
    Ok(Some(edges))
}

fn spend(checks: &mut usize, count: usize) -> Result<(), CopyTileError> {
    if count > *checks {
        *checks = 0;
        return Err(CopyTileError::TooLarge);
    }
    *checks -= count;
    Ok(())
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
fn family_pieces(
    f: &Family,
    w: f64,
    h: f64,
    limit: usize,
    checks: &mut usize,
    min_piece: f64,
) -> Result<Vec<Piece>, CopyTileError> {
    let projections: Vec<f64> = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
        .iter()
        .map(|c| c.0 * f.normal.0 + c.1 * f.normal.1)
        .collect();
    let lo = projections.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = projections
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let k_lo = (((lo - f.c0) / f.spacing).ceil() as i64).saturating_sub(1);
    let k_hi = (((hi - f.c0) / f.spacing).floor() as i64).saturating_add(1);
    let mut pieces = Vec::new();
    for k in k_lo..=k_hi {
        spend(checks, 1)?;
        match &f.dashes {
            None => {
                let c = f.c0 + k as f64 * f.spacing;
                if let Some((p0, p1)) = clip_line(f, c, w, h) {
                    if min_piece == 0.0 || (p1.x() - p0.x()).hypot(p1.y() - p0.y()) > min_piece {
                        pieces.push(Piece::Run(p0, p1));
                    }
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
                        spend(checks, 1)?;
                        let t0 = p as f64 * dashes.period + start;
                        if end > start {
                            let t1 = p as f64 * dashes.period + end;
                            let (s0, s1) = (t0.max(tlo), t1.min(thi));
                            if s1 - s0 > 1e-9_f64.max(min_piece) {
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

fn build_tile(
    fams: &[Family],
    w: f64,
    h: f64,
    limit: usize,
    checks: &mut usize,
    legacy: bool,
) -> Result<PatternTile, CopyTileError> {
    // Stage the larger tiles within the total element budget before running
    // editor validation. Keep the legacy error order for the original pass.
    let mut staged = Vec::new();
    let mut tile = legacy.then(|| PatternTile::new_rectangular(w, h));
    let min_piece = if legacy { 0.0 } else { EXTENDED_MIN_PIECE_MM };
    let mut count = 0;
    for f in fams {
        for piece in family_pieces(f, w, h, limit, checks, min_piece)? {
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
                if count == limit {
                    return Err(CopyTileError::TooLarge);
                }
                count += 1;
                if let Some(tile) = &mut tile {
                    tile.try_add(element).map_err(|_| CopyTileError::NotExact)?;
                } else {
                    staged.push(element);
                }
            }
        }
    }
    if count == 0 {
        return Err(CopyTileError::NoCommonTile);
    }
    let mut tile = tile.unwrap_or_else(|| PatternTile::new_rectangular(w, h));
    for element in staged {
        tile.try_add(element).map_err(|_| CopyTileError::NotExact)?;
    }
    Ok(tile)
}

/// How far a rounded number can throw a sample off after `span` mm of a
/// family: each rounded offset or dash is off by up to
/// `rounding_mm`, and a sample `n` lines or periods away carries
/// `n` times that error. So the allowance grows with the index the sample
/// reaches, which is what keeps a short tile from passing on a loose check.
fn rounding_allowance(f: &Family, span: f64, rounding_mm: f64) -> f64 {
    let lines = (span / f.spacing).ceil();
    let periods = f
        .dashes
        .as_ref()
        .map_or(0.0, |d| (span / d.period).ceil());
    rounding_mm * (1.0 + lines + periods)
}

/// Both directions, sampled: every drawn element lies on an original family,
/// and every original piece is reproduced across a block of tiles.
/// The sampling tolerance of the exact check (the long-standing value).
const EXACT_VERIFY_TOL_MM: f64 = 1e-3;
/// `exact_tol` is the sampling tolerance for [`Repeat::Exact`]. A
/// [`Repeat::Rounded`] check takes its tolerance from the file's rounding.
fn verify(original: &FillPatternDef, tile: &PatternTile, repeat: Repeat, exact_tol: f64) -> bool {
    let (mut pieces, mut samples) = (usize::MAX, usize::MAX);
    verify_with_work(original, tile, repeat, exact_tol, &mut pieces, &mut samples, 0.0)
        .unwrap_or(false)
}

fn verify_with_work(
    original: &FillPatternDef,
    tile: &PatternTile,
    repeat: Repeat,
    exact_tol: f64,
    pieces_left: &mut usize,
    samples_left: &mut usize,
    min_piece: f64,
) -> Result<bool, CopyTileError> {
    let compiled = to_fill_pattern_def(tile, DEFAULT_CHORD_TOLERANCE_MM);
    let fams = match families(original) {
        Ok(fams) => fams,
        Err(_) => return Ok(false),
    };
    let tile_span = tile.width.hypot(tile.height);
    let tile_tol = match repeat {
        Repeat::Exact => exact_tol,
        Repeat::Rounded(rounding_mm) => fams
            .iter()
            .map(|f| rounding_allowance(f, tile_span, rounding_mm))
            .fold(rounding_mm, f64::max),
    };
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
            _ => return Ok(false),
        };
        for p in samples {
            spend(samples_left, original.lines.len())?;
            if !pattern_contains_point(original, p, tile_tol) {
                return Ok(false);
            }
        }
    }
    // Original -> compiled, over a 3 x 3 block of tiles.
    let (bw, bh) = (3.0 * tile.width, 3.0 * tile.height);
    let block_span = bw.hypot(bh);
    for f in &fams {
        let pieces = family_pieces(f, bw, bh, usize::MAX, pieces_left, min_piece)?;
        let tol = match repeat {
            Repeat::Exact => exact_tol,
            Repeat::Rounded(rounding_mm) => rounding_allowance(f, block_span, rounding_mm),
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
            for p in samples {
                spend(samples_left, compiled.lines.len())?;
                if !pattern_contains_point(&compiled, p, tol) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// The first exact tile for `def` within the search limits.
fn exact_tile(def: &FillPatternDef, repeat: Repeat) -> Result<PatternTile, CopyTileError> {
    let fams = families(def)?;
    let dashed = fams.iter().any(|f| f.dashes.is_some());
    let limit = if dashed {
        MAX_DASH_ELEMENTS
    } else {
        MAX_CHORDS
    };
    let candidates = candidate_tiles(&fams, repeat)?;
    if candidates.is_empty() {
        return Err(CopyTileError::NoCommonTile);
    }
    // A dashed pattern can overflow the element budget on the larger tiles
    // and still fit a smaller one, so every candidate is tried.
    let tried = if dashed { candidates.len() } else { 16 };
    let mut last = CopyTileError::NoCommonTile;
    let mut checks = usize::MAX;
    // Sorting before the direction filter keeps the same order among usable
    // candidates and avoids testing every direction after the first success.
    for (w, h) in candidates.into_iter()
        .filter(|(w, h)| fams.iter().all(|f| is_exportable_direction(f.dir, *w, *h)))
        .take(tried)
    {
        match build_tile(&fams, w, h, limit, &mut checks, true) {
            Ok(tile) if verify(def, &tile, repeat, EXACT_VERIFY_TOL_MM) => return Ok(tile),
            Ok(_) => last = CopyTileError::NotExact,
            Err(error) => last = error,
        }
    }
    Err(last)
}

struct ExtendedWork {
    axis: usize,
    directions: usize,
    pieces: usize,
    samples: usize,
}

impl Default for ExtendedWork {
    fn default() -> Self {
        Self {
            axis: EXTENDED_AXIS_CHECKS,
            directions: EXTENDED_DIRECTION_CHECKS,
            pieces: EXTENDED_PIECE_CHECKS,
            samples: EXTENDED_SAMPLE_CHECKS,
        }
    }
}

impl ExtendedWork {
    fn exhausted(&self) -> bool {
        self.axis == 0 || self.directions == 0 || self.pieces == 0 || self.samples == 0
    }
}

fn extended_candidate(
    def: &FillPatternDef,
    fams: &[Family],
    pair: (f64, f64),
    limit: usize,
    repeat: Repeat,
    work: &mut ExtendedWork,
) -> Result<Option<PatternTile>, CopyTileError> {
    let (w, h) = pair;
    for f in fams {
        spend(&mut work.directions, 1)?;
        if !translation_ok(f, (w, 0.0), repeat)
            || !translation_ok(f, (0.0, h), repeat)
            || !is_exportable_direction(f.dir, w, h)
        {
            return Ok(None);
        }
    }
    let tile = build_tile(fams, w, h, limit, &mut work.pieces, false)?;
    if verify_with_work(
        def, &tile, repeat, EXACT_VERIFY_TOL_MM, &mut work.pieces, &mut work.samples,
        EXTENDED_MIN_PIECE_MM,
    )? {
        Ok(Some(tile))
    } else {
        Err(CopyTileError::NotExact)
    }
}

fn extended_tile(
    def: &FillPatternDef,
    repeat: Repeat,
    work: &mut ExtendedWork,
) -> Result<PatternTile, CopyTileError> {
    let fams = families(def)?;
    let widths = extended_edges(&fams, (1.0, 0.0), repeat, &mut work.axis)?;
    let heights = extended_edges(&fams, (0.0, 1.0), repeat, &mut work.axis)?;
    // Use the other edge only when there really is no constraint on this one.
    let widths = widths.as_deref().or(heights.as_deref()).unwrap_or_default();
    let heights = heights.as_deref().unwrap_or(widths);
    let mut pairs: Vec<_> = widths.iter()
        .flat_map(|&w| heights.iter().map(move |&h| (w, h)))
        .collect();
    sort_tiles(&mut pairs, repeat);
    let limit = if has_dashes(def) { MAX_DASH_ELEMENTS } else { MAX_CHORDS };
    let mut last = CopyTileError::NoCommonTile;
    for (w, h) in pairs {
        match extended_candidate(def, &fams, (w, h), limit, repeat, work) {
            Ok(Some(tile)) => {
                // Keep the verified sliver available if a wider version is
                // too dense, fails export verification, or exhausts the work.
                if let Some(pair) = balanced_pair(w, h) {
                    if let Ok(Some(balanced)) = extended_candidate(def, &fams, pair, limit, repeat, work) {
                        return Ok(balanced);
                    }
                }
                return Ok(tile);
            }
            Ok(None) => {}
            Err(error) if work.exhausted() => return Err(error),
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn is_sliver(w: f64, h: f64) -> bool {
    w.max(h) > EXTENDED_MAX_ASPECT * w.min(h)
}

fn balanced_pair(w: f64, h: f64) -> Option<(f64, f64)> {
    if !is_sliver(w, h) {
        return None;
    }
    let longer = w.max(h);
    let short = w.min(h);
    let expanded = short * (longer / (EXTENDED_MAX_ASPECT * short)).ceil();
    (expanded <= MAX_TILE_MM).then_some(if w < h { (expanded, h) } else { (w, expanded) })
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
///
/// The search, and the first tile that passes is returned:
/// 1. an exact round-size tile;
/// 2. a round-size tile that repeats within the rounding of a 6 decimal inch
///    file (1.3e-5 mm, with a safety factor), then 5 decimals, then 4. The
///    rounded tile is taken when the exact search gives a non-round near miss
///    within 0.05 mm of it (203.19999 for an 8 inch tile), or when the exact
///    search fails for lack of a repeat. A round tile far from an exact one
///    is not taken, so in-memory patterns keep their exact tile;
/// 3. the exact tile, or the exact search's error and notes.
///
/// 4. a separate search for a verified repeat up to 2500 mm;
/// 5. if no dashed tile fits, the same pattern drawn solid with an
///    [`ImportNote`] saying so.
///
/// Every tile is verified against its own allowance, so a wrong tile is not
/// returned.
pub fn tile_from_fill_pattern_def_with_notes(
    def: &FillPatternDef,
) -> Result<(PatternTile, Vec<ImportNote>), CopyTileError> {
    let error = match legacy_tile(def) {
        Ok(tile) => return Ok((tile, Vec::new())),
        Err(error) => error,
    };
    if matches!(error, CopyTileError::Empty | CopyTileError::Dashed | CopyTileError::NoSpacing) {
        return Err(error);
    }
    let mut work = ExtendedWork::default();
    let exact_error = match extended_tile(def, Repeat::Exact, &mut work) {
        Ok(tile) => return Ok((tile, Vec::new())),
        Err(error) => error,
    };
    let mut no_repeat = exact_error == CopyTileError::NoCommonTile;
    if has_dashes(def) && has_large_family_repeat(def) {
        // On large edges the rounding allowance grows with the repeat.
        // Use the six-decimal file tolerance here. The original search above
        // still recognizes coarser files at their original sizes.
        match extended_tile(def, rounded_inches(6), &mut work) {
            Ok(tile) if is_round_size(&tile) => return Ok((tile, Vec::new())),
            Err(CopyTileError::NoCommonTile) => {}
            _ => no_repeat = false,
        }
    }
    solid_tile(def, error, &mut work).map_err(|error| {
        if error == CopyTileError::TooLarge && no_repeat && !work.exhausted() {
            CopyTileError::NoCommonTile
        } else {
            error
        }
    })
}

fn rounded_inches(decimals: i32) -> Repeat {
    let rounding_mm = 0.5 * 10f64.powi(-decimals) * 25.4;
    Repeat::Rounded(ROUNDING_SAFETY_FACTOR * rounding_mm)
}

fn has_large_family_repeat(def: &FillPatternDef) -> bool {
    // Extending a rounded search over thousands of repeats of a fine hatch
    // can make a genuinely different dash phase look like file rounding.
    let min = LEGACY_TILE_MM / MAX_DASH_MULTIPLE as f64;
    def.lines.iter().any(|line| {
        line.offset.x().hypot(line.offset.y()) >= min
            || line.dash_lengths.iter().map(|dash| dash.abs()).sum::<f64>() >= min
    })
}

fn legacy_tile(def: &FillPatternDef) -> Result<PatternTile, CopyTileError> {
    let exact = exact_tile(def, Repeat::Exact);
    if let Ok(tile) = &exact {
        if is_round_size(tile) {
            return Ok(tile.clone());
        }
    }
    // A failed exact search is retried only for dashed defs, which is what a
    // rounded file looks like. Undashed in-memory lines are refused as before.
    let rounding_error = match &exact {
        Ok(_) => true,
        Err(error) => {
            matches!(error, CopyTileError::NoCommonTile | CopyTileError::NotExact)
                && has_dashes(def)
        }
    };
    if rounding_error {
        for decimals in [6, 5, 4] {
            let Ok(rounded) = exact_tile(def, rounded_inches(decimals))
            else {
                continue;
            };
            let near_exact = match &exact {
                Ok(tile) => near_snap(&rounded, tile),
                Err(_) => true,
            };
            if is_round_size(&rounded) && near_exact {
                return Ok(rounded);
            }
        }
    }
    exact
}

/// Whether any family of `def` is dashed. Every family this crate writes to a
/// `.pat` file carries a dash list (a continuous chord is a dash of its own
/// length), so a dashed def is one that a rounded file could have produced.
fn has_dashes(def: &FillPatternDef) -> bool {
    def.lines.iter().any(|line| !line.dash_lengths.is_empty())
}

/// Whether `rounded` is a snapped copy of `exact`: each edge within 0.05 mm.
fn near_snap(rounded: &PatternTile, exact: &PatternTile) -> bool {
    (rounded.width - exact.width).abs() <= SNAP_WINDOW_MM
        && (rounded.height - exact.height).abs() <= SNAP_WINDOW_MM
}

/// Whether both edges of `tile` sit on a round inch or millimetre value.
fn is_round_size(tile: &PatternTile) -> bool {
    on_grid(tile.width) && on_grid(tile.height)
}

/// How many roundings a repeat check allows for. A repeat's error adds up
/// over an offset, an origin and a dash, so one rounding is too tight.
const ROUNDING_SAFETY_FACTOR: f64 = 4.0;

fn solid_tile(
    def: &FillPatternDef,
    error: CopyTileError,
    work: &mut ExtendedWork,
) -> Result<(PatternTile, Vec<ImportNote>), CopyTileError> {
    let dashed: Vec<usize> = def
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.dash_lengths.is_empty())
        .map(|(index, _)| index)
        .collect();
    if dashed.is_empty() {
        return Err(error);
    }
    let reason = match error {
        CopyTileError::TooLarge => SolidDashReason::TooFine,
        CopyTileError::NoCommonTile | CopyTileError::NotExact if !dashed.is_empty() => {
            SolidDashReason::NotExact
        }
        _ => return Err(error),
    };
    let continuous = without_dashes(def);
    let tile = exact_tile(&continuous, Repeat::Exact)
        .or_else(|_| extended_tile(&continuous, Repeat::Exact, work))
        .map_err(|_| error)?;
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
    fn existing_exact_tile_and_solid_notes_keep_the_legacy_result() {
        let small = def(vec![family(0.0, 25.4, (0.0, 0.0)), family(FRAC_PI_2, 50.8, (0.0, 0.0))]);
        let legacy = legacy_tile(&small).unwrap();
        assert_eq!(tile_from_fill_pattern_def_with_notes(&small), Ok((legacy, Vec::new())));

        let fine = pat_def("45, 0.176776695,0, 0,0.25, 0.0001875,-0.0001875");
        let error = legacy_tile(&fine).unwrap_err();
        let legacy = solid_tile(&fine, error, &mut ExtendedWork::default()).unwrap();
        assert!(!legacy.1.is_empty());
        assert_eq!(tile_from_fill_pattern_def_with_notes(&fine), Ok(legacy));
    }

    #[test]
    fn running_block_that_used_to_lose_dashes_opens_exactly() {
        let parsed = crate::model::editor::parse_pat_text(
            ";%UNITS=INCH\n*BLOCK\n90,0,0,8,8,8,-8\n0,0,0,0,8\n",
        );
        let source = parsed.patterns[0].def.converted(
            crate::model::PatternUnit::Inches,
            crate::model::PatternUnit::Millimeters,
        );
        let error = legacy_tile(&source).unwrap_err();
        let (_, notes) = solid_tile(&source, error, &mut ExtendedWork::default()).unwrap();
        assert!(!notes.is_empty());
        let (tile, notes) = tile_from_fill_pattern_def_with_notes(&source).unwrap();
        assert!(notes.is_empty());
        assert!((tile.width - 406.4).abs() < 1e-6);
        assert!((tile.height - 406.4).abs() < 1e-6);
        assert!(verify(&source, &tile, Repeat::Exact, EXACT_VERIFY_TOL_MM));
    }

    #[test]
    fn opens_large_material_repeats_up_to_ninety_six_inches() {
        for (width, height) in [(609.6, 609.6), (2438.4, 1219.2)] {
            let source = def(vec![
                family(FRAC_PI_2, width, (0.0, 0.0)),
                family(0.0, height, (0.0, 0.0)),
            ]);
            let (tile, notes) = tile_from_fill_pattern_def_with_notes(&source).unwrap();
            assert!(notes.is_empty());
            assert!((tile.width - width).abs() < 1e-6);
            assert!((tile.height - height).abs() < 1e-6);
            assert!(verify(&source, &tile, Repeat::Exact, EXACT_VERIFY_TOL_MM));
        }
        let source = def(vec![family(FRAC_PI_2, 2501.0, (0.0, 0.0))]);
        assert!(tile_from_fill_pattern_def(&source).is_err());
    }

    #[test]
    fn extended_search_reaches_a_common_repeat_beyond_the_old_multiples() {
        let source = def(vec![
            family(FRAC_PI_2, 23.0, (0.0, 0.0)),
            family(FRAC_PI_2, 29.0, (0.0, 0.0)),
            family(0.0, 100.0, (0.0, 0.0)),
        ]);
        assert!(legacy_tile(&source).is_err());
        let tile = tile_from_fill_pattern_def(&source).unwrap();
        assert!((tile.width - 667.0).abs() < 1e-6);
        assert!((tile.height - 100.0).abs() < 1e-6);
    }

    #[test]
    fn large_tile_still_refuses_too_many_pieces() {
        let source = def(vec![
            family(FRAC_PI_2, 0.5, (0.0, 0.0)),
            family(FRAC_PI_2, 610.0, (0.0, 0.0)),
            family(0.0, 610.0, (0.0, 0.0)),
        ]);
        assert_eq!(
            extended_tile(&source, Repeat::Exact, &mut ExtendedWork::default()),
            Err(CopyTileError::TooLarge),
        );
        assert!(tile_from_fill_pattern_def(&source).is_err());
    }

    #[test]
    fn extended_chevron_reopens_after_pat_export() {
        let parsed = crate::model::editor::parse_pat_text(concat!(
            "*WOOD-CHEVRON-5\n",
            "135,0,0,-68.589358,0.707107,16.970563,-220.617316\n",
            "90,0,0,0,12\n",
            "45,0,0,68.589358,0.707107,16.970563,-220.617316\n",
        ));
        let def = scale_def(&parsed.patterns[0].def, 25.4);
        let (tile, notes) = tile_from_fill_pattern_def_with_notes(&def).unwrap();
        assert!(tile.width.max(tile.height) > LEGACY_TILE_MM);
        assert!(notes.is_empty());
        assert!(tile.elements().iter().all(|element| match element {
            TileElement::Line { p0, p1 } => (p1.x() - p0.x()).hypot(p1.y() - p0.y()) > EXTENDED_MIN_PIECE_MM,
            _ => true,
        }));
        let reopened = inch_pass(&tile, None).expect("extended chevron reopens from PAT");
        assert!(verify(&to_fill_pattern_def(&tile, DEFAULT_CHORD_TOLERANCE_MM),
            &reopened, Repeat::Exact, EXACT_VERIFY_TOL_MM));
    }

    #[test]
    fn only_extended_piece_collection_drops_rounding_fragments() {
        let def = pat_def("0,11.999975,0.25,0,0.5,1,-10");
        let fams = families(&def).unwrap();
        let mut work = usize::MAX;
        let legacy = family_pieces(&fams[0], 12.0, 1.0, 600, &mut work, 0.0).unwrap();
        let extended = family_pieces(&fams[0], 12.0, 1.0, 600, &mut work, EXTENDED_MIN_PIECE_MM).unwrap();
        assert_eq!(legacy.len(), extended.len() + 2);
        assert_eq!(extended.len(), 2);
    }

    #[test]
    fn large_sliver_repeats_its_short_side_if_the_balanced_tile_fits() {
        let source = def(vec![
            family(FRAC_PI_2, 12.7, (0.0, 0.0)),
            family(0.0, 2438.4, (0.0, 0.0)),
        ]);
        let tile = tile_from_fill_pattern_def(&source).unwrap();
        assert!((tile.height - 2438.4).abs() < 1e-6);
        assert!((tile.width - 127.0).abs() < 1e-6);
        assert!(!is_sliver(tile.width, tile.height));

        let mut dense = source;
        dense.lines.push(family(FRAC_PI_2, 12.7 / 85.0, (0.0, 0.0)));
        let tile = tile_from_fill_pattern_def(&dense).unwrap();
        assert!((tile.width - 12.7).abs() < 1e-6);
        assert!((tile.height - 2438.4).abs() < 1e-6);
        assert!(tile.elements().len() <= MAX_CHORDS);
    }

    #[test]
    fn exhaustive_larger_axis_check_corrects_the_legacy_pair_budget_error() {
        let mut lines = Vec::new();
        for angle in [0.0, FRAC_PI_2] {
            for i in 0..48 {
                lines.push(family(angle, 1.0 + f64::from(i) * 0.0071, (0.0, 0.0)));
            }
            lines.push(family(angle, 2.0_f64.sqrt(), (0.0, 0.0)));
        }
        let def = def(lines);
        assert_eq!(legacy_tile(&def), Err(CopyTileError::TooLarge));
        assert_eq!(tile_from_fill_pattern_def(&def), Err(CopyTileError::NoCommonTile));
        let mut starved = ExtendedWork { axis: 0, ..Default::default() };
        assert_eq!(extended_tile(&def, Repeat::Exact, &mut starved), Err(CopyTileError::TooLarge));
    }

    #[test]
    #[ignore = "reads the PAT corpus from HATCH_PAT_DIR and reports timings"]
    fn report_pat_corpus_tile_imports() {
        use crate::model::PatternUnit;
        use std::time::{Duration, Instant};

        let folder = std::env::var_os("HATCH_PAT_DIR").expect("set HATCH_PAT_DIR to the PAT folder");
        let mut files: Vec<_> = std::fs::read_dir(folder).expect("read HATCH_PAT_DIR")
            .map(|entry| entry.expect("read PAT directory entry").path())
            .filter(|path| path.is_file() && path.extension().and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pat")))
            .collect();
        files.sort();
        assert!(!files.is_empty(), "HATCH_PAT_DIR contains no PAT files");
        let (mut exact, mut with_notes, mut errors, mut slow, mut warnings) = (0, 0, 0, 0, 0);
        let mut total = Duration::ZERO;
        let mut slowest = Duration::ZERO;
        for path in &files {
            let input = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let parsed = crate::model::editor::parse_pat_text(&input);
            warnings += parsed.warnings.len();
            for pattern in parsed.patterns {
                let source = pattern.def.converted(
                    pattern.unit.unwrap_or(PatternUnit::Inches), PatternUnit::Millimeters,
                );
                let started = Instant::now();
                let outcome = tile_from_fill_pattern_def_with_notes(&source);
                let elapsed = started.elapsed();
                total += elapsed;
                slowest = slowest.max(elapsed);
                if elapsed > Duration::from_secs(1) {
                    slow += 1;
                }
                let ms = elapsed.as_secs_f64() * 1000.0;
                match outcome {
                    Ok((tile, notes)) => {
                        let status = if notes.is_empty() {
                            exact += 1;
                            "opened exact"
                        } else {
                            with_notes += 1;
                            "opened with notes"
                        };
                        println!("{}, {status}, {:.4} x {:.4} mm, {} pieces, {ms:.2} ms",
                            pattern.name, tile.width, tile.height, tile.elements().len());
                    }
                    Err(error) => {
                        errors += 1;
                        println!("{}, error {error:?}, no tile, 0 pieces, {ms:.2} ms", pattern.name);
                    }
                }
            }
        }
        println!(
            "Totals: {} files, {} patterns, {exact} exact, {with_notes} with notes, {errors} errors, \
            {warnings} parse warnings, {slow} over one second, {:.2} ms total, {:.2} ms slowest",
            files.len(), exact + with_notes + errors, total.as_secs_f64() * 1_000.0,
            slowest.as_secs_f64() * 1_000.0,
        );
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
            assert!(verify(&source, &tile, Repeat::Exact, EXACT_VERIFY_TOL_MM));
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

    /// Scales every number of a family list (positions, offsets, dashes) by
    /// `factor`. Used to go between millimetres and inches.
    fn scale_def(def: &FillPatternDef, factor: f64) -> FillPatternDef {
        FillPatternDef {
            lines: def
                .lines
                .iter()
                .map(|line| FillPatternLine {
                    angle: line.angle,
                    origin: Coordinate::new(line.origin.x() * factor, line.origin.y() * factor),
                    offset: Coordinate::new(line.offset.x() * factor, line.offset.y() * factor),
                    dash_lengths: line.dash_lengths.iter().map(|d| d * factor).collect(),
                })
                .collect(),
        }
    }

    /// Rounds every number of a `.pat` text to `decimals` places, as a file
    /// saved with that many decimals would hold them. Header lines stay.
    fn round_pat_numbers(text: &str, decimals: usize) -> String {
        let mut out = String::new();
        for line in text.lines() {
            if line.is_empty() || line.starts_with('*') || line.starts_with(';') {
                out.push_str(line);
            } else {
                let fields: Vec<String> = line
                    .split(',')
                    .map(|field| {
                        let v: f64 = field.trim().parse().expect("a number");
                        format!("{v:.decimals$}")
                    })
                    .collect();
                out.push_str(&fields.join(", "));
            }
            out.push('\n');
        }
        out
    }

    /// One pass of the user's loop: the tile is written as inch `.pat` text
    /// (millimetres divided by 25.4), read back, and converted to millimetres.
    /// `decimals` rounds the file's numbers first, when given.
    fn inch_pass(
        tile: &PatternTile,
        decimals: Option<usize>,
    ) -> Result<PatternTile, CopyTileError> {
        let inches = scale_def(
            &to_fill_pattern_def(tile, DEFAULT_CHORD_TOLERANCE_MM),
            1.0 / 25.4,
        );
        let mut text = crate::model::editor::pattern_def_to_pat_text(
            "RT",
            "",
            &inches,
            Some(crate::model::PatternUnit::Inches),
        );
        if let Some(decimals) = decimals {
            text = round_pat_numbers(&text, decimals);
        }
        let parsed = crate::model::editor::parse_pat_text(&text);
        let def = scale_def(&parsed.patterns[0].def, 25.4);
        tile_from_fill_pattern_def(&def)
    }

    fn assert_eight_by_four(label: &str, tile: &PatternTile) {
        assert!(
            (tile.width - 203.2).abs() < 1e-9 && (tile.height - 101.6).abs() < 1e-9,
            "{label}: tile is {} x {} mm, expected 203.2 x 101.6",
            tile.width,
            tile.height
        );
    }

    /// The circle from the bug report: center (2.34, 2.5) in, radius 1.1 in.
    fn bug_circle_tile() -> PatternTile {
        inch_tile(vec![TileElement::Arc {
            center: Coordinate::new(2.34 * 25.4, 2.5 * 25.4),
            radius: 1.1 * 25.4,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        }])
    }

    fn slope_element() -> TileElement {
        TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(203.2, 40.64),
        }
    }

    #[test]
    fn inch_round_trip_keeps_the_eight_by_four_size_on_every_pass() {
        let cases = [
            ("circle", inch_tile(bug_circle_tile().elements().to_vec())),
            ("slope 1:5", inch_tile(vec![slope_element()])),
            (
                "circle and slope",
                inch_tile({
                    let mut all = bug_circle_tile().elements().to_vec();
                    all.push(slope_element());
                    all
                }),
            ),
            (
                "axis lines",
                inch_tile(vec![
                    TileElement::Line {
                        p0: Coordinate::new(0.0, 25.4),
                        p1: Coordinate::new(203.2, 25.4),
                    },
                    TileElement::Line {
                        p0: Coordinate::new(50.8, 0.0),
                        p1: Coordinate::new(50.8, 101.6),
                    },
                ]),
            ),
        ];
        for (label, tile) in &cases {
            let first = inch_pass(tile, None)
                .unwrap_or_else(|e| panic!("{label}: first pass failed: {e}"));
            assert_eight_by_four(&format!("{label}, first pass"), &first);
            let second = inch_pass(&first, None)
                .unwrap_or_else(|e| panic!("{label}: second pass failed: {e}"));
            assert_eight_by_four(&format!("{label}, second pass"), &second);
            let third = inch_pass(&second, None)
                .unwrap_or_else(|e| panic!("{label}: third pass failed: {e}"));
            assert_eight_by_four(&format!("{label}, third pass"), &third);
        }
    }

    #[test]
    fn inch_file_rounded_to_six_five_and_four_decimals_reads_the_circle() {
        for decimals in [6, 5, 4] {
            let tile = inch_pass(&bug_circle_tile(), Some(decimals))
                .unwrap_or_else(|e| panic!("circle at {decimals} decimals: {e}"));
            assert_eight_by_four(&format!("circle at {decimals} decimals"), &tile);
        }
    }

    #[test]
    fn inch_file_rounded_to_six_and_five_decimals_reads_the_slope() {
        for decimals in [6, 5] {
            let tile = inch_pass(&inch_tile(vec![slope_element()]), Some(decimals))
                .unwrap_or_else(|e| panic!("slope at {decimals} decimals: {e}"));
            assert_eight_by_four(&format!("slope at {decimals} decimals"), &tile);
        }
    }

    #[test]
    fn inch_file_rounded_to_four_decimals_reads_the_slope() {
        // At 4 decimals each inch number is only good to about 0.0013 mm. The
        // dashes must still repeat, so the tile is the 8 by 4 inch one. The old
        // reader opened a 40.64 mm tile, drawn solid.
        let tile = inch_pass(&inch_tile(vec![slope_element()]), Some(4))
            .unwrap_or_else(|e| panic!("slope at 4 decimals: {e}"));
        assert_eight_by_four("slope at 4 decimals", &tile);
    }

    #[test]
    fn millimetre_file_rounded_to_four_decimals_reads_the_circle() {
        let text = crate::model::editor::pattern_def_to_pat_text(
            "MM",
            "",
            &to_fill_pattern_def(&bug_circle_tile(), DEFAULT_CHORD_TOLERANCE_MM),
            Some(crate::model::PatternUnit::Millimeters),
        );
        let text = round_pat_numbers(&text, 4);
        let parsed = crate::model::editor::parse_pat_text(&text);
        // Millimetres rounded to 4 decimals: half a unit is 0.00005 mm.
        let tile = tile_from_fill_pattern_def(&parsed.patterns[0].def)
            .unwrap_or_else(|e| panic!("mm circle at 4 decimals: {e}"));
        assert_eight_by_four("mm circle at 4 decimals", &tile);
    }

    /// The 4 decimal inch slope, read through the old entry point, never opens
    /// as the 40.64 mm solid tile the old reader drew. It opens 8 by 4 inches.
    #[test]
    fn four_decimal_slope_never_opens_as_the_forty_point_six_four_solid_tile() {
        let tile = inch_pass(&inch_tile(vec![slope_element()]), Some(4))
            .unwrap_or_else(|e| panic!("slope at 4 decimals: {e}"));
        assert!((tile.width - 40.64).abs() > 1e-6, "opened as 40.64 mm wide");
        assert_eight_by_four("slope at 4 decimals", &tile);
    }

    /// Dashes whose numbers do not repeat (one dash off by 0.01 mm) are drawn
    /// solid, with a note, as at HEAD. This happens only after the rounded
    /// search has also failed to find a tile.
    #[test]
    fn dashes_that_do_not_repeat_are_drawn_solid_with_a_note() {
        let mut def = to_fill_pattern_def(&inch_tile(vec![slope_element()]), DEFAULT_CHORD_TOLERANCE_MM);
        for line in &mut def.lines {
            if let Some(first) = line.dash_lengths.first_mut() {
                *first += 0.01;
            }
        }
        let (_, notes) = tile_from_fill_pattern_def_with_notes(&def)
            .expect("a non-repeating dash imports solid, not refused");
        assert!(
            notes.iter().any(|n| matches!(n, ImportNote::DashesDrawnSolid { .. })),
            "the solid import must carry a DashesDrawnSolid note"
        );
    }

    /// A 7 decimal inch file is read as the exact 8 by 4 inch tile.
    #[test]
    fn inch_file_rounded_to_seven_decimals_reads_the_circle() {
        let tile = inch_pass(&bug_circle_tile(), Some(7))
            .unwrap_or_else(|e| panic!("circle at 7 decimals: {e}"));
        assert_eight_by_four("circle at 7 decimals", &tile);
    }
}

#[cfg(test)]
mod fine_pattern_tests;
