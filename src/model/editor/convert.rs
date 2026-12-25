//! Tile geometry -> the existing `FillPatternLibrary` rendering model
//! (`FillPatternDef`/`FillPatternLine`) -- task item 4, and the shared
//! guts of item 5's `.pat` export (a `FillPatternLine` *is* the PAT
//! line-family shape; see `pat_export`).
//!
//! ## Why curves aren't in `FillPatternDef`, and what to do about it
//!
//! `FillPatternDef` (`crates/sdb_core/src/ecs/geo_components.rs`) holds
//! only `FillPatternLine` -- angle/origin/offset/dash_lengths, i.e.
//! exactly one AutoCAD PAT line family. There is no curve variant, and
//! there shouldn't be one added *there*: that struct's job is "what the
//! renderer and `.pat`/DWG export consume", and every one of those
//! consumers (see `hatch_line_segments` in `crates/sdb_render/src/
//! mesh.rs`, and the DWG/DXF hatch exporters) is line-family shaped by the
//! format it targets. Widening it to carry curves would mean every
//! consumer has to handle a case none of them can actually render/export
//! natively -- DWG HATCH boundary/pattern-line definitions don't have a
//! curve concept either.
//!
//! So per the design doc's "curves stay true curves inside SDB... only
//! converted to line segments when leaving SDB", `PatternTile` (this
//! module) *is* the true-curve source of record for a pattern authored in
//! the editor, and `to_fill_pattern_def` below is a one-way derivation
//! down to the line-family shape for rendering/export -- the same
//! relationship a mesh has to the geometry it was tessellated from.
//! `to_fill_pattern_def` is deliberately a pure function with no
//! dependency on `FillPatternLibrary`/`.sds` persistence: wiring a
//! `PatternTile` into the library so a pattern authored in curves survives
//! a save/reload with its curves intact is app/persistence-layer work
//! (touches `crates/sdb_io`, owned by another agent's in-flight change per
//! the board), not this module's job. The "Implementation notes" section
//! appended to the design doc proposes the minimal, `.sds`-safe field to
//! add for that -- an appended, `#[serde(default)]` `Option<PatternTile>`
//! next to `FillPatternDefData`, never touching `FillPatternDef` itself.

use super::curve_step::{bezier_points, sampling_error, step_curve};
use super::tile::{PatternTile, TileElement};
use crate::model::Coordinate;
use crate::model::fill::{FillPatternDef, FillPatternLine};
use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;

/// One straight chord, the unit both arc segmentation and line-family
/// synthesis work on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Chord {
    p0: Coordinate,
    p1: Coordinate,
}

/// Default chord tolerance for arc export, when a UI hasn't wired up its
/// own setting yet -- resolves the design doc's open question 3
/// ("`chord_tolerance_mm` isn't wired to a UI default anywhere... needs a
/// sensible default... well under drawing/plot resolution"). 0.05mm is
/// comfortably finer than a typical fine-pen plot line width (~0.13mm /
/// 0.005in), so the stepped approximation is invisible at plot scale, and
/// far above `tile::BOUNDARY_EPSILON_MM` (1e-6mm) so it isn't fighting
/// float noise -- it's also the value this module's own tests already
/// used informally before this constant existed.
pub const DEFAULT_CHORD_TOLERANCE_MM: f64 = 0.05;

/// Bounded search depth for "is this direction commensurate with the
/// tile" tests -- shared by `chord_to_family`'s line-family synthesis,
/// the stepped-arc export algorithm below, and (via `is_direction_exportable`/
/// `exportable_direction_angles`) the `angle_snap` module's drawing-time
/// snap API, so "exportable" means exactly the same thing everywhere: a
/// direction the UI let you draw is never one export then refuses, and
/// vice versa.
pub(crate) const EXPORTABLE_MAX_K: i32 = 12;

/// Whether `direction` (any nonzero vector; only its angle matters -- a
/// line and its reverse are the same direction) is commensurate with a
/// `width` x `height` tile's repeat lattice, i.e. whether
/// `commensurate_lattice_vector` finds a match within `max_k`. Thin
/// boolean wrapper so callers that only need yes/no (the angle-snap query
/// API, the stepped-arc algorithm's acceptance tests) don't need to know
/// about the lattice vector itself.
pub(crate) fn is_direction_exportable(
    direction: (f64, f64),
    width: f64,
    height: f64,
    max_k: i32,
) -> bool {
    commensurate_lattice_vector(direction, width, height, max_k).is_some()
}

const ANGLE_EPSILON_RAD: f64 = 2e-4; // matches commensurate_lattice_vector's own parallel-test tolerance

/// Every direction commensurate with a `width` x `height` tile, paired
/// with its "complexity" `|r| + |s|` -- the same score
/// `commensurate_lattice_vector` minimizes when it picks a lattice vector
/// for a direction, and a direct proxy for how large that direction's
/// exported repeat *period* ends up being (a high-complexity direction
/// like `r=8, s=1` still tiles exactly, but only every 8 tile-widths --
/// correct, but a impractically sparse `.pat` repeat for something a
/// human would want to look at). Sorted by angle ascending, deduplicated
/// within `ANGLE_EPSILON_RAD` (keeping whichever of two near-duplicate
/// angles has the lower complexity). Bounded: `(2*max_k+1)^2 - 1`
/// candidate `(r,s)` pairs, the same search space
/// `commensurate_lattice_vector` itself uses.
pub(crate) fn exportable_directions_with_complexity(
    width: f64,
    height: f64,
    max_k: i32,
) -> Vec<(f64, i32)> {
    let mut entries = Vec::new();
    for r in -max_k..=max_k {
        for s in -max_k..=max_k {
            if r == 0 && s == 0 {
                continue;
            }
            let (vx, vy) = (r as f64 * width, s as f64 * height);
            let angle = vy.atan2(vx).rem_euclid(PI);
            entries.push((angle, r.abs() + s.abs()));
        }
    }
    entries.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
    let mut result: Vec<(f64, i32)> = Vec::new();
    for (angle, score) in entries {
        if let Some(last) = result.last_mut() {
            if (angle - last.0).abs() < ANGLE_EPSILON_RAD {
                if score < last.1 {
                    *last = (angle, score);
                }
                continue;
            }
        }
        result.push((angle, score));
    }
    // The sort/merge above only catches *adjacent* runs -- catch the
    // wraparound pair too (an angle near 0 and one near PI are the same
    // direction mod PI), keeping whichever has the lower complexity.
    if result.len() > 1 {
        let first = result[0];
        let last = *result.last().unwrap();
        if (PI - last.0 + first.0).abs() < ANGLE_EPSILON_RAD {
            if first.1 <= last.1 {
                result.pop();
            } else {
                result.remove(0);
            }
        }
    }
    result
}

/// Every direction commensurate with a `width` x `height` tile, as angles
/// in `[0, PI)` (a line's angle and its +PI opposite are the same
/// direction, so there's no reason to list both), sorted ascending. Plain-
/// angle view of `exportable_directions_with_complexity` for callers that
/// only want the list, not the period-complexity score -- currently
/// `angle_snap::exportable_directions` (the UI query).
pub(crate) fn exportable_direction_angles(width: f64, height: f64, max_k: i32) -> Vec<f64> {
    exportable_directions_with_complexity(width, height, max_k)
        .into_iter()
        .map(|(angle, _)| angle)
        .collect()
}

fn point_on_circle(center: Coordinate, radius: f64, angle: f64) -> Coordinate {
    Coordinate::new(
        center.x() + radius * angle.cos(),
        center.y() + radius * angle.sin(),
    )
}

/// Squared-distance-minimizing point-to-segment distance -- the primitive
/// `max_deviation_from_polyline` samples against.
pub(super) fn distance_to_segment(p: Coordinate, a: Coordinate, b: Coordinate) -> f64 {
    let abx = b.x() - a.x();
    let aby = b.y() - a.y();
    let len_sq = abx * abx + aby * aby;
    let t = if len_sq < 1e-12 {
        0.0
    } else {
        (((p.x() - a.x()) * abx + (p.y() - a.y()) * aby) / len_sq).clamp(0.0, 1.0)
    };
    let proj = Coordinate::new(a.x() + abx * t, a.y() + aby * t);
    (p.x() - proj.x()).hypot(p.y() - proj.y())
}

/// Max distance from any densely-sampled point on the true arc `[a0,a1]`
/// to the nearest point on the polyline `pts` (>= 2 points) -- the single
/// tolerance check both the direct-chord and bridge cases below use, so
/// "within tolerance" always means the same thing: the actual curve, not
/// an approximation of it. 65 samples is far finer than any span this is
/// called with in practice (bisection only shrinks spans further), and
/// cheap -- this runs at export time, not interactively.
fn max_deviation_from_polyline(
    center: Coordinate,
    radius: f64,
    a0: f64,
    a1: f64,
    pts: &[Coordinate],
) -> f64 {
    const SAMPLES: usize = 65;
    let mut worst = 0.0_f64;
    for i in 0..=SAMPLES {
        let t = i as f64 / SAMPLES as f64;
        let a = a0 + (a1 - a0) * t;
        let p = point_on_circle(center, radius, a);
        let d = pts
            .windows(2)
            .map(|w| distance_to_segment(p, w[0], w[1]))
            .fold(f64::INFINITY, f64::min);
        worst = worst.max(d);
    }
    worst
}

fn circular_diff_mod_pi(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % PI;
    d.min(PI - d)
}

pub(super) fn chord_direction_exportable(p0: Coordinate, p1: Coordinate, width: f64, height: f64) -> bool {
    let d = (p1.x() - p0.x(), p1.y() - p0.y());
    let len = d.0.hypot(d.1);
    if len < 1e-9 {
        return true; // degenerate (zero-length) -- nothing to export, don't block on it
    }
    // The angle test expects a unit direction. A raw chord vector would make
    // the tolerance depend on the chord length. The test is exact, not the
    // loose lattice tolerance, so the stepper only keeps chords that repeat.
    commensurate_lattice_vector_within(
        (d.0 / len, d.1 / len),
        width,
        height,
        EXPORTABLE_MAX_K,
        EXACT_ANGLE_RAD,
    )
    .is_some()
}

/// How many of `dirs` `find_bridge` tries per endpoint before giving up on
/// this span and letting the caller bisect instead. Bounds the search to
/// `BRIDGE_CANDIDATE_LIMIT^2` line-intersection tests regardless of how
/// large `dirs` is (hundreds, for a generous `EXPORTABLE_MAX_K`) --
/// candidates ranked worse (see `find_bridge`'s ordering: low period-
/// complexity first, then closeness to the raw chord angle) are
/// exceedingly unlikely to be worth trying, and if none of the best-
/// ranked ones work, bisecting the span (which shrinks the tolerance
/// budget needed) is a better next move than exhaustively trying the rest.
const BRIDGE_CANDIDATE_LIMIT: usize = 40;

/// Two lines, `p0 + s*d0` and `p1 + t*d1`, intersected -- `None` if
/// parallel (no bridge possible through that direction pair).
pub(super) fn line_intersection(
    p0: Coordinate,
    d0: (f64, f64),
    p1: Coordinate,
    d1: (f64, f64),
) -> Option<Coordinate> {
    let denom = d0.0 * d1.1 - d0.1 * d1.0;
    if denom.abs() < 1e-12 {
        return None;
    }
    let ex = p1.x() - p0.x();
    let ey = p1.y() - p0.y();
    let s = (ex * d1.1 - ey * d1.0) / denom;
    Some(Coordinate::new(p0.x() + d0.0 * s, p0.y() + d0.1 * s))
}

/// Looks for a single interior point `m` such that `p0 -> m -> p1`, each
/// leg in some commensurate direction from `dirs`, stays within `tol` of
/// the true arc over `[a0,a1]` -- step 2 of `build_stepped`'s algorithm
/// (see its doc comment). Candidates are ranked by period-complexity
/// first (low `|r|+|s|` -- a small, practical repeat period; see
/// `exportable_directions_with_complexity`) and by closeness to the raw
/// chord's own angle second, truncated to `BRIDGE_CANDIDATE_LIMIT`, then
/// tried in that order so a found bridge is not just *some* exportable
/// pair but the most reasonable one available cheaply. Every candidate is
/// validated the same way the direct case is
/// (`max_deviation_from_polyline` against the *real* arc, not trusting
/// `m`'s position just because both legs are "exportable").
#[allow(clippy::too_many_arguments)]
fn find_bridge(
    p0: Coordinate,
    p1: Coordinate,
    a0: f64,
    a1: f64,
    center: Coordinate,
    radius: f64,
    dirs: &[(f64, i32)],
    tol: f64,
) -> Option<Coordinate> {
    let raw = (p1.x() - p0.x(), p1.y() - p0.y());
    let raw_angle = raw.1.atan2(raw.0).rem_euclid(PI);
    let mut ordered: Vec<(f64, i32)> = dirs.to_vec();
    ordered.sort_by(|a, b| {
        a.1.cmp(&b.1).then(
            circular_diff_mod_pi(a.0, raw_angle)
                .partial_cmp(&circular_diff_mod_pi(b.0, raw_angle))
                .unwrap(),
        )
    });
    ordered.truncate(BRIDGE_CANDIDATE_LIMIT);

    for &(a, _) in &ordered {
        let d0 = (a.cos(), a.sin());
        for &(b, _) in &ordered {
            let d1 = (b.cos(), b.sin());
            let Some(m) = line_intersection(p0, d0, p1, d1) else {
                continue;
            };
            if max_deviation_from_polyline(center, radius, a0, a1, &[p0, m, p1]) <= tol {
                return Some(m);
            }
        }
    }
    None
}

/// Recursion depth cap for `build_stepped` -- bounds the pathological
/// case (see the fallback branch below) to at most `2^MAX_BRIDGE_DEPTH`
/// leaf spans. In practice bridging (step 2) resolves almost every span
/// within a handful of levels, since `EXPORTABLE_MAX_K`'s direction set
/// is dense; this cap exists so the function is *guaranteed* to
/// terminate and always reach the true endpoint exactly, not because 14
/// levels of bisection is expected to be needed.
const MAX_BRIDGE_DEPTH: u32 = 14;

/// Builds the stepped, exportable-direction approximation of the arc span
/// `[a0,a1]` (on the circle `center`/`radius`) into one or more chords --
/// the design doc's 2026-09-25 "curves on export" decision: "a stepped
/// polyline whose every piece uses an exportable angle, within the chord
/// tolerance, so it tiles exactly".
///
/// **Why this terminates with exact endpoints and (almost always) every
/// piece exportable:** two points that both lie exactly on the circle
/// form a *true circle chord* -- its deviation from the arc between them
/// is bounded purely by the angular span (the sagitta formula), not by
/// which two points they are. So turning any span into an acceptable
/// piece only requires picking a commensurate direction between its
/// endpoints:
/// 1. **Direct**: if `p0 -> p1` is already exportable and within
///    tolerance, that's one piece.
/// 2. **Bridge**: otherwise, `find_bridge` looks for an interior point
///    reachable from `p0` and from `p1` each along an exportable
///    direction, checked against the real arc -- two pieces, still cheap,
///    and resolves the overwhelming majority of spans that fail step 1
///    (the commensurate direction set is dense: hundreds of angles for
///    the default `EXPORTABLE_MAX_K`).
/// 3. **Bisect**: failing both, split at the midpoint and recurse on each
///    half -- every recursive call retries steps 1-2 first, so this only
///    spends extra pieces where it has to, and a small enough span
///    eventually satisfies step 1's tolerance half regardless (sagitta ->
///    0 as span -> 0).
///
/// Past `MAX_BRIDGE_DEPTH`, the fallback is a direct chord between
/// whatever `p0`/`p1` remain, accepted even if its direction isn't
/// exportable -- the same "don't lose geometry, degrade instead" choice
/// `chord_to_family`'s own non-commensurate fallback makes below. Given
/// the direction density this is not expected to trigger for any
/// reasonable arc/tile/tolerance combination; it exists purely as a
/// termination guarantee.
///
/// Because every branch's `p0`/`p1` are the *exact* `point_on_circle` at
/// the true `a0`/`a1` of that span (never a recomputed/averaged point),
/// the very first and very last points of the full chord list are always
/// the caller's true arc endpoints exactly -- the property boundary-
/// crossing continuity (item 3's snap points) depends on.
#[allow(clippy::too_many_arguments)]
fn build_stepped(
    center: Coordinate,
    radius: f64,
    a0: f64,
    a1: f64,
    width: f64,
    height: f64,
    tol: f64,
    dirs: &[(f64, i32)],
    depth: u32,
) -> Vec<Chord> {
    let p0 = point_on_circle(center, radius, a0);
    let p1 = point_on_circle(center, radius, a1);

    if chord_direction_exportable(p0, p1, width, height)
        && max_deviation_from_polyline(center, radius, a0, a1, &[p0, p1]) <= tol
    {
        return vec![Chord { p0, p1 }];
    }

    if let Some(m) = find_bridge(p0, p1, a0, a1, center, radius, dirs, tol) {
        return vec![Chord { p0, p1: m }, Chord { p0: m, p1 }];
    }

    if depth >= MAX_BRIDGE_DEPTH {
        return vec![Chord { p0, p1 }]; // rare fallback -- see doc comment above
    }

    let mid = a0 + (a1 - a0) / 2.0;
    let mut left = build_stepped(center, radius, a0, mid, width, height, tol, dirs, depth + 1);
    let right = build_stepped(center, radius, mid, a1, width, height, tol, dirs, depth + 1);
    left.extend(right);
    left
}

/// Segments an arc into a stepped, exportable-direction approximation
/// within `chord_tolerance_mm` of the true arc -- task item 5's "curves
/// become straight segments only here", now with the added 2026-09-25
/// constraint that every piece's direction tiles exactly. Shared by
/// `to_fill_pattern_def` (item 4's line-family conversion, which must
/// segment curves for the same reason DWG/`.pat` export does -- there is
/// no other way to put a curve in a `FillPatternLine`) and, eventually,
/// DWG export.
fn stepped_arc_chords(
    center: Coordinate,
    radius: f64,
    start_angle: f64,
    end_angle: f64,
    width: f64,
    height: f64,
    chord_tolerance_mm: f64,
) -> Vec<Chord> {
    let mut sweep = end_angle - start_angle;
    if sweep.abs() < 1e-12 {
        sweep = 2.0 * PI;
    }
    let a1 = start_angle + sweep;
    let tol = chord_tolerance_mm.max(1e-9);
    let dirs = exportable_directions_with_complexity(width, height, EXPORTABLE_MAX_K);
    build_stepped(
        center,
        radius,
        start_angle,
        a1,
        width,
        height,
        tol,
        &dirs,
        0,
    )
}

/// One element reduced to straight chords: a line passes through unchanged,
/// an arc is stepped by `stepped_arc_chords`, and a spline or sketch by
/// `curve_step`. Every curve chord runs in a direction that repeats on the
/// tile.
fn element_chords(
    element: &TileElement,
    width: f64,
    height: f64,
    chord_tolerance_mm: f64,
) -> Vec<Chord> {
    let joined = |joints: Vec<Coordinate>| {
        joints
            .windows(2)
            .filter(|pair| pair[0] != pair[1])
            .map(|pair| Chord {
                p0: pair[0],
                p1: pair[1],
            })
            .collect()
    };
    match element {
        TileElement::Spline { .. } | TileElement::Sketch { .. } => {
            joined(curve_joints(element, width, height, chord_tolerance_mm))
        }
        // Points are not chords; `to_fill_pattern_def` emits them as
        // zero-length-dash families.
        TileElement::Point { .. } => Vec::new(),
        TileElement::Line { p0, p1 } => vec![Chord { p0: *p0, p1: *p1 }],
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => stepped_arc_chords(
            *center,
            *radius,
            *start_angle,
            *end_angle,
            width,
            height,
            chord_tolerance_mm,
        ),
    }
}

/// How many joint points of stepped curves are remembered, over all curves
/// (about 16 bytes each). Far more than one tile holds, even one imported from
/// an SVG with thousands of curves.
const REMEMBERED_JOINTS: usize = 1_000_000;

/// A curve, the tile size, and the tolerance, as exact numbers.
type CurveKey = (bool, Vec<u64>);

struct Stepped {
    joints: Vec<Coordinate>,
    last_used: u64,
}

/// The stepped curves kept, dropping the least recently used when full.
#[derive(Default)]
struct SteppedCurves {
    curves: HashMap<CurveKey, Stepped>,
    joints: usize,
    clock: u64,
}

impl SteppedCurves {
    fn get(&mut self, key: &CurveKey) -> Option<Vec<Coordinate>> {
        self.clock += 1;
        let found = self.curves.get_mut(key)?;
        found.last_used = self.clock;
        Some(found.joints.clone())
    }

    fn insert(&mut self, key: CurveKey, joints: Vec<Coordinate>, budget: usize) {
        // Each entry counts at least 1, so empty answers are bounded too.
        let cost = |joints: &Vec<Coordinate>| joints.len() + 1;
        self.clock += 1;
        self.joints += cost(&joints);
        let stepped = Stepped {
            joints,
            last_used: self.clock,
        };
        if let Some(replaced) = self.curves.insert(key, stepped) {
            self.joints -= cost(&replaced.joints);
        }
        if self.joints <= budget {
            return;
        }
        // Drop the oldest down to three quarters, so this sort is rare.
        let mut used: Vec<(u64, usize)> = self
            .curves
            .values()
            .map(|c| (c.last_used, cost(&c.joints)))
            .collect();
        used.sort_unstable();
        let mut oldest_kept = 0;
        for (last_used, cost) in used {
            if self.joints <= budget / 4 * 3 {
                break;
            }
            self.joints -= cost;
            oldest_kept = last_used + 1;
        }
        self.curves.retain(|_, c| c.last_used >= oldest_kept);
    }
}

thread_local! {
    static STEPPED: RefCell<SteppedCurves> = RefCell::default();
    /// How many curves this thread has stepped, to test what is remembered.
    #[cfg(test)]
    static STEPPINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The joints of a spline or sketch stepped by `curve_step`. The editor asks
/// again for the same curve on every check and redraw, so the answers are
/// kept.
fn curve_joints(element: &TileElement, width: f64, height: f64, tolerance: f64) -> Vec<Coordinate> {
    let tolerance = tolerance.max(0.001);
    let points: &[Coordinate] = match element {
        TileElement::Spline { control } => control,
        TileElement::Sketch { points } => points,
        _ => return Vec::new(),
    };
    let spline = matches!(element, TileElement::Spline { .. });
    let numbers = [width, height, tolerance]
        .into_iter()
        .chain(points.iter().flat_map(|p| [p.x(), p.y()]))
        .map(f64::to_bits)
        .collect();
    let key: CurveKey = (spline, numbers);
    if let Some(joints) = STEPPED.with_borrow_mut(|known| known.get(&key)) {
        return joints;
    }
    #[cfg(test)]
    STEPPINGS.set(STEPPINGS.get() + 1);
    let joints = match element {
        TileElement::Spline { control } => {
            let sampling = sampling_error(tolerance);
            let points = bezier_points(control, sampling);
            step_curve(&points, sampling, width, height, tolerance)
        }
        _ => step_curve(points, 0.0, width, height, tolerance),
    };
    STEPPED.with_borrow_mut(|known| known.insert(key, joints.clone(), REMEMBERED_JOINTS));
    joints
}

/// Whether every piece of a curve (arc, spline, or sketch) repeats on a
/// `width` x `height` tile, so that none of them would be written with the
/// "never again" gap. The safety net behind `angle_snap::validate_exportable`.
pub(super) fn curve_repeats(element: &TileElement, width: f64, height: f64) -> bool {
    element_chords(element, width, height, DEFAULT_CHORD_TOLERANCE_MM)
        .iter()
        .all(|chord| chord_repeats(chord, width, height))
}

fn chord_repeats(chord: &Chord, width: f64, height: f64) -> bool {
    let (dx, dy) = (chord.p1.x() - chord.p0.x(), chord.p1.y() - chord.p0.y());
    let length = dx.hypot(dy);
    length < 1e-9
        || commensurate_lattice_vector(
            (dx / length, dy / length),
            width,
            height,
            EXPORTABLE_MAX_K,
        )
        .is_some()
}

/// Every element in the tile, reduced to straight chords.
fn tile_to_chords(tile: &PatternTile, chord_tolerance_mm: f64) -> Vec<Chord> {
    tile.elements()
        .iter()
        .flat_map(|element| element_chords(element, tile.width, tile.height, chord_tolerance_mm))
        .collect()
}

/// Searches small integer combinations `(r, s)` for a tile-lattice
/// translation `(r*width, s*height)` parallel to `direction` -- see the
/// module-level "why this is exact for the common case" note below.
/// Returns `(r*width, s*height)` (i.e. the along-line repeat vector, not
/// yet normalized) for the smallest `|r| + |s|` match, or `None` if
/// nothing within `max_k` is commensurate.
pub(crate) fn commensurate_lattice_vector(
    direction: (f64, f64),
    width: f64,
    height: f64,
    max_k: i32,
) -> Option<(f64, f64)> {
    commensurate_lattice_vector_within(direction, width, height, max_k, ANGLE_EPSILON_RAD)
}

/// Angle tolerance for a direction to count as exactly commensurate. A
/// chord that matches a lattice vector only within `ANGLE_EPSILON_RAD` has a
/// period vector that is slightly off its own direction. That error grows
/// with the period, so over a long period the family misses the tile
/// lattice (a 0.01 mm circle has periods near 2000 mm).
const EXACT_ANGLE_RAD: f64 = 1e-9;

/// [`commensurate_lattice_vector`] with the angle tolerance given. The
/// direction must be a unit vector; the parallel test assumes one.
fn commensurate_lattice_vector_within(
    direction: (f64, f64),
    width: f64,
    height: f64,
    max_k: i32,
    tolerance_rad: f64,
) -> Option<(f64, f64)> {
    let mut best: Option<(i32, i32)> = None;
    for r in -max_k..=max_k {
        for s in -max_k..=max_k {
            if r == 0 && s == 0 {
                continue;
            }
            let v = (r as f64 * width, s as f64 * height);
            let len = v.0.hypot(v.1);
            if len < 1e-9 {
                continue;
            }
            // Parallel test: |cross product| / |v| within a tight angular
            // tolerance (~0.01 degree) -- generous enough for tile sizes
            // and angles a human enters via a UI (which will itself round
            // to some display precision), tight enough not to false-match
            // unrelated angles.
            let cross = direction.0 * v.1 - direction.1 * v.0;
            if (cross / len).abs() > tolerance_rad {
                continue;
            }
            let score = r.abs() + s.abs();
            if best.is_none_or(|(br, bs)| score < br.abs() + bs.abs()) {
                best = Some((r, s));
            }
        }
    }
    best.map(|(r, s)| (r as f64 * width, s as f64 * height))
}

fn gcd_i64(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd_i64(b, a % b) }
}

/// Extended Euclid: returns `(x, y)` with `a*x + b*y == 1`. Only called with
/// coprime `a` and `b`.
fn bezout_pair(a: i64, b: i64) -> (i64, i64) {
    fn ext_gcd(a: i64, b: i64) -> (i64, i64, i64) {
        if b == 0 {
            (a.abs(), a.signum(), 0)
        } else {
            let (g, x, y) = ext_gcd(b, a % b);
            (g, y, x - (a / b) * y)
        }
    }
    let (_, x, y) = ext_gcd(a, b);
    (x, y)
}

/// Integer coefficients `(r, s)` of a repeat vector `(lx, ly) = (r*width,
/// s*height)`, divided by their gcd so the vector is the shortest repeat
/// along its line.
fn reduced_lattice_coefficients(lx: f64, ly: f64, width: f64, height: f64) -> (i64, i64) {
    let r = (lx / width).round() as i64;
    let s = (ly / height).round() as i64;
    let g = gcd_i64(r.abs(), s.abs()).max(1);
    (r / g, s / g)
}

/// Offset `(u*width, v*height)` for a family whose period vector is
/// `(r*width, s*height)`, where `(r, s)` is already reduced (gcd 1). The two
/// vectors then form a basis of the tile lattice (determinant +/-1), so the
/// family covers every tile translate exactly once. Keeps the axis choices
/// that already work: `(width, 0)` when `|s| == 1`, else `(0, height)` when
/// `|r| == 1`. Otherwise solves `r*v - s*u == 1` and shifts the solution
/// along `(r, s)` so the offset's component along the line is as close to
/// zero as possible.
fn family_offset(r: i64, s: i64, width: f64, height: f64) -> (f64, f64) {
    if s.abs() == 1 {
        return (width, 0.0);
    }
    if r.abs() == 1 {
        return (0.0, height);
    }
    let (x, y) = bezout_pair(r, s); // r*x + s*y == 1
    // (u, v) = (-y, x) gives r*v - s*u == 1.
    let (mut u, mut v) = (-y, x);
    let (lx, ly) = (r as f64 * width, s as f64 * height);
    let len = lx.hypot(ly);
    let along = (u as f64 * width * lx + v as f64 * height * ly) / len;
    // Adding k*(r, s) keeps r*v - s*u == 1 and moves the along-line
    // component by exactly k*len.
    let k = (-along / len).round() as i64;
    u += k * r;
    v += k * s;
    (u as f64 * width, v as f64 * height)
}

/// Builds one PAT-style line family reproducing `chord`'s position under
/// the tile's rectangular repeat lattice (translations by `(width, 0)` and
/// `(0, height)`), when the chord's direction is commensurate with the
/// tile's aspect ratio.
///
/// **How this is exact, not an approximation, for the commensurate case:**
/// `hatch_line_segments` (`crates/sdb_render/src/mesh.rs`) renders a
/// family as infinite lines at `origin + offset*index` for every integer
/// `index`, each carrying `dash_lengths` repeating along `direction`. The
/// period is the length of the repeat vector `(r*W, s*H)` found by
/// `commensurate_lattice_vector`, with `(r, s)` divided by their gcd so the
/// vector is the shortest one along its line. The dashes are
/// `[chord_len, -(period - chord_len)]`: one "on" dash exactly on the chord,
/// then a gap, so one full period is a valid tile-repeat translation.
///
/// The offset is `(u*W, v*H)` with `r*v - s*u == 1` (see `family_offset`).
/// That makes `offset` and `(r*W, s*H)` a basis of the tile lattice: every
/// `i*offset + k*(r*W, s*H)` is a lattice translation, and every lattice
/// translation `(m*W, n*H)` is reached exactly once. So the family draws the
/// chord at every tile translate, with no gaps and no duplicates. The
/// offset is not always a bare axis vector. It is one only when `|s| == 1`
/// or `|r| == 1`; otherwise it is a non-axis lattice vector. Checked by the
/// tile-area and translate tests in this module, and by `pat_export`'s
/// re-tiling tests.
///
/// Non-commensurate angles (direction not parallel to any `(rW, sH)`
/// within `max_k`) have no exact single-family answer -- see the
/// "Implementation notes" appended to the design doc for the open
/// question this leaves for the Pattern Editor UI (angle/tile-ratio
/// snapping, most likely).
fn chord_to_family(chord: &Chord, width: f64, height: f64) -> FillPatternLine {
    let dx = chord.p1.x() - chord.p0.x();
    let dy = chord.p1.y() - chord.p0.y();
    let chord_len = dx.hypot(dy);
    if chord_len < 1e-9 {
        return FillPatternLine {
            angle: 0.0,
            origin: chord.p0,
            offset: Coordinate::new(0.0, height.max(1e-6)),
            dash_lengths: Vec::new(),
        };
    }
    let direction = (dx / chord_len, dy / chord_len);
    let angle = dy.atan2(dx);

    // An exact match first: its period vector is exactly parallel to the
    // chord. The loose match is only a fallback for chords that were not
    // made exact (a line drawn at a nearly exportable angle).
    let lattice = commensurate_lattice_vector_within(
        direction,
        width,
        height,
        EXPORTABLE_MAX_K,
        EXACT_ANGLE_RAD,
    )
    .or_else(|| commensurate_lattice_vector(direction, width, height, EXPORTABLE_MAX_K));

    let axis_a = (width, 0.0);
    let axis_b = (0.0, height);
    let parallel = |v: (f64, f64)| {
        let len = v.0.hypot(v.1);
        len < 1e-9 || (direction.0 * v.1 - direction.1 * v.0).abs() / len < 2e-4
    };
    let offset = if !parallel(axis_a) {
        axis_a
    } else if !parallel(axis_b) {
        axis_b
    } else {
        // Direction parallel to both tile axes only happens for a
        // degenerate zero-size tile; fall back to a non-zero offset so
        // rendering doesn't divide by zero.
        (0.0, height.max(1e-6))
    };

    let (offset, dash_lengths) = match lattice {
        Some((lx, ly)) => {
            let (r, s) = reduced_lattice_coefficients(lx, ly, width, height);
            let offset = family_offset(r, s, width, height);
            let period = (r as f64 * width).hypot(s as f64 * height);
            let dashes = if period > chord_len + 1e-9 {
                vec![chord_len, -(period - chord_len)]
            } else {
                // The period collapsed onto (or inside) the chord itself
                // (a chord as long as the tile) -- draw solid, no gap
                // needed since the next copy starts exactly where this
                // one ends.
                Vec::new()
            };
            (offset, dashes)
        }
        // No commensurate period found within MAX_K: emit a single
        // occurrence per family line by using a period far larger than
        // any tile could plausibly need to repeat within (documented
        // limitation, see this fn's doc comment).
        None => (
            offset,
            vec![chord_len, -(1_000_000.0 * (width.max(height).max(1.0)))],
        ),
    };

    FillPatternLine {
        angle,
        origin: chord.p0,
        offset: Coordinate::new(offset.0, offset.1),
        dash_lengths,
    }
}

/// A point as a `.pat` family: a zero-length dash followed by a gap that
/// completes the tile width, rows repeating every tile height. Lossless
/// (the dot lands on every `(mW, nH)` translate of the point), no
/// commensurability search needed because the axes are the tile axes.
fn point_to_family(at: Coordinate, width: f64, height: f64) -> FillPatternLine {
    FillPatternLine {
        angle: 0.0,
        origin: at,
        offset: Coordinate::new(0.0, height.max(1e-6)),
        dash_lengths: vec![0.0, -width.max(1e-6)],
    }
}

/// Converts `tile`'s drawn geometry into the existing `FillPatternDef`
/// rendering/export model -- task item 4. Arcs are segmented per
/// `chord_tolerance_mm` (item 5's parameter; item 4 needs it too since
/// `FillPatternDef` has no curve representation -- see this module's doc
/// comment). One `FillPatternLine` family per chord.
pub fn to_fill_pattern_def(tile: &PatternTile, chord_tolerance_mm: f64) -> FillPatternDef {
    let chords = tile_to_chords(tile, chord_tolerance_mm);
    let mut lines: Vec<FillPatternLine> = chords
        .iter()
        .map(|c| chord_to_family(c, tile.width, tile.height))
        .collect();
    lines.extend(tile.elements().iter().filter_map(|e| match e {
        TileElement::Point { at } => Some(point_to_family(*at, tile.width, tile.height)),
        _ => None,
    }));
    FillPatternDef { lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hundreds_of_curves_are_each_stepped_once() {
        let mut tile = PatternTile::new_square(127.0);
        for i in 0..300 {
            let (x, y) = (2.0 + (i % 20) as f64 * 6.0, 2.0 + (i / 20) as f64 * 6.0);
            tile.try_add(TileElement::Sketch {
                points: vec![Coordinate::new(x, y), Coordinate::new(x + 3.0, y + 1.1)],
            })
            .unwrap();
        }
        let before = STEPPINGS.get();
        let first = to_fill_pattern_def(&tile, DEFAULT_CHORD_TOLERANCE_MM);
        assert_eq!(STEPPINGS.get() - before, 300);
        for _ in 0..2 {
            assert_eq!(to_fill_pattern_def(&tile, DEFAULT_CHORD_TOLERANCE_MM), first);
        }
        assert_eq!(STEPPINGS.get() - before, 300);
    }

    #[test]
    fn a_full_cache_drops_the_least_recently_used_curve() {
        let key = |n: u64| (false, vec![n]);
        let joints = || vec![Coordinate::new(0.0, 0.0); 9]; // costs 10
        let mut known = SteppedCurves::default();
        for n in 0..4 {
            known.insert(key(n), joints(), 40);
        }
        assert!(known.get(&key(0)).is_some()); // now the newest
        known.insert(key(4), joints(), 40);
        let kept: Vec<u64> = (0..5).filter(|n| known.get(&key(*n)).is_some()).collect();
        assert_eq!(kept, [0, 3, 4]);
        assert_eq!(known.joints, 30);
    }

    #[test]
    fn stepped_arc_chords_endpoints_match_the_arc_exactly() {
        // Endpoints must be exact (not just close) -- boundary-crossing
        // continuity (the `snap` module's snap points) depends on a
        // stepped arc lining up with its continuation in the next tile.
        let chords = stepped_arc_chords(
            Coordinate::new(5.0, 5.0),
            5.0,
            0.0,
            PI / 2.0,
            10.0,
            10.0,
            0.05,
        );
        assert!(!chords.is_empty());
        assert_eq!(chords.first().unwrap().p0, Coordinate::new(10.0, 5.0));
        let last = chords.last().unwrap().p1;
        assert!((last.x() - 5.0).abs() < 1e-9);
        assert!((last.y() - 10.0).abs() < 1e-9);
        // Consecutive pieces must be contiguous -- no gaps, no overlaps.
        for w in chords.windows(2) {
            assert_eq!(w[0].p1, w[1].p0);
        }
    }

    #[test]
    fn stepped_arc_chords_stay_within_chord_tolerance() {
        let tol = 0.05;
        let chords = stepped_arc_chords(
            Coordinate::new(5.0, 5.0),
            5.0,
            0.0,
            PI / 2.0,
            10.0,
            10.0,
            tol,
        );
        for c in &chords {
            let mid = Coordinate::new((c.p0.x() + c.p1.x()) / 2.0, (c.p0.y() + c.p1.y()) / 2.0);
            let dist_from_center = (mid.x() - 5.0).hypot(mid.y() - 5.0);
            let sagitta = 5.0 - dist_from_center;
            assert!(
                sagitta <= tol + 1e-6,
                "sagitta {sagitta} exceeded tolerance"
            );
        }
    }

    #[test]
    fn stepped_arc_chords_every_piece_uses_an_exportable_direction() {
        let chords = stepped_arc_chords(
            Coordinate::new(5.0, 5.0),
            5.0,
            0.0,
            PI / 2.0,
            10.0,
            10.0,
            0.05,
        );
        assert!(
            chords.len() > 1,
            "expected the quarter circle to still need multiple pieces at this tolerance"
        );
        for c in &chords {
            assert!(
                chord_direction_exportable(c.p0, c.p1, 10.0, 10.0),
                "chord {:?}->{:?} is not commensurate with the tile",
                c.p0,
                c.p1
            );
        }
    }

    #[test]
    fn stepped_arc_chords_handles_a_2to1_tile() {
        // Non-square tile -- exercises a different exportable-direction
        // set than the square-tile tests above.
        let chords = stepped_arc_chords(
            Coordinate::new(10.0, 5.0),
            5.0,
            0.0,
            PI / 2.0,
            20.0,
            10.0,
            0.05,
        );
        assert_eq!(chords.first().unwrap().p0, Coordinate::new(15.0, 5.0));
        let last = chords.last().unwrap().p1;
        assert!((last.x() - 10.0).abs() < 1e-9);
        assert!((last.y() - 10.0).abs() < 1e-9);
        for c in &chords {
            assert!(chord_direction_exportable(c.p0, c.p1, 20.0, 10.0));
        }
    }

    #[test]
    fn to_fill_pattern_def_emits_one_family_per_line_element() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 5.0),
            p1: Coordinate::new(10.0, 5.0),
        })
        .unwrap();
        let def = to_fill_pattern_def(&tile, 0.1);
        assert_eq!(def.lines.len(), 1);
        assert!((def.lines[0].angle - 0.0).abs() < 1e-9);
    }

    #[test]
    fn point_exports_as_zero_length_dash_family_that_retiles() {
        let mut tile = PatternTile::new_rectangular(20.0, 10.0);
        tile.try_add(TileElement::Point {
            at: Coordinate::new(3.0, 4.0),
        })
        .unwrap();
        let def = to_fill_pattern_def(&tile, 0.1);
        assert_eq!(def.lines.len(), 1);
        assert_eq!(def.lines[0].dash_lengths, vec![0.0, -20.0]);
        for i in -2..=2 {
            for j in -2..=2 {
                let q = Coordinate::new(3.0 + 20.0 * i as f64, 4.0 + 10.0 * j as f64);
                assert!(super::super::pat_export::pattern_contains_point(
                    &def, q, 1e-6
                ));
            }
        }
        assert!(!super::super::pat_export::pattern_contains_point(
            &def,
            Coordinate::new(8.0, 4.0),
            1e-6
        ));
    }

    #[test]
    fn commensurate_lattice_vector_finds_the_square_diagonal() {
        let found =
            commensurate_lattice_vector((1.0 / 2f64.sqrt(), 1.0 / 2f64.sqrt()), 10.0, 10.0, 12);
        let (lx, ly) = found.expect("45 degrees on a square tile is commensurate");
        assert!((lx.hypot(ly) - 10.0 * 2f64.sqrt()).abs() < 1e-6);
    }

    fn gcd(a: i32, b: i32) -> i32 {
        if b == 0 { a.abs() } else { gcd(b, a % b) }
    }

    /// A 0.1 mm chord starting at `origin`, running in the tile-lattice
    /// direction `(r*width, s*height)`.
    fn short_chord_in_direction(r: i32, s: i32, width: f64, height: f64, origin: Coordinate) -> Chord {
        let (vx, vy) = (r as f64 * width, s as f64 * height);
        let len = vx.hypot(vy);
        Chord {
            p0: origin,
            p1: Coordinate::new(origin.x() + 0.1 * vx / len, origin.y() + 0.1 * vy / len),
        }
    }

    /// Relative error of the "one family period per tile area" rule: a
    /// family's lattice (offset, period vector) must cover the tile lattice
    /// exactly once, so period * spacing == width * height.
    fn family_area_error(line: &FillPatternLine, width: f64, height: f64) -> f64 {
        assert!(
            !line.dash_lengths.is_empty(),
            "family has no dashes, so its period is unknown here"
        );
        let period: f64 = line.dash_lengths.iter().map(|d| d.abs()).sum();
        let normal = (-line.angle.sin(), line.angle.cos());
        let spacing = (line.offset.x() * normal.0 + line.offset.y() * normal.1).abs();
        (period * spacing - width * height).abs() / (width * height)
    }

    #[test]
    fn every_exportable_direction_satisfies_the_tile_area_rule() {
        for &(w, h) in &[(10.0, 10.0), (203.2, 101.6)] {
            for r in -12i32..=12 {
                for s in -12i32..=12 {
                    if (r, s) == (0, 0) || gcd(r.abs(), s.abs()) != 1 {
                        continue;
                    }
                    let chord = short_chord_in_direction(r, s, w, h, Coordinate::new(0.0, 0.0));
                    let line = chord_to_family(&chord, w, h);
                    let err = family_area_error(&line, w, h);
                    assert!(
                        err <= 1e-6,
                        "tile {w}x{h}, direction ({r},{s}): period*spacing is off from W*H by relative {err} (offset {:?}, dashes {:?})",
                        line.offset,
                        line.dash_lengths
                    );
                }
            }
        }
    }

    #[test]
    fn chord_midpoint_reappears_at_every_tile_translate() {
        for &(w, h) in &[(10.0, 10.0), (203.2, 101.6)] {
            for &(r, s) in &[(1, 5), (3, 2), (2, 7)] {
                let chord = short_chord_in_direction(r, s, w, h, Coordinate::new(3.0, 4.0));
                let mid = Coordinate::new(
                    (chord.p0.x() + chord.p1.x()) / 2.0,
                    (chord.p0.y() + chord.p1.y()) / 2.0,
                );
                let def = FillPatternDef {
                    lines: vec![chord_to_family(&chord, w, h)],
                };
                for m in -3..=3 {
                    for n in -3..=3 {
                        let q = Coordinate::new(mid.x() + m as f64 * w, mid.y() + n as f64 * h);
                        assert!(
                            super::super::pat_export::pattern_contains_point(&def, q, 1e-6),
                            "tile {w}x{h}, direction ({r},{s}): midpoint missing at translate ({m},{n}) = {q:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn arc_families_satisfy_the_tile_area_rule_on_an_8_by_4_inch_tile() {
        let (w, h) = (203.2, 101.6);
        let mut tile = PatternTile::new_rectangular(w, h);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(w / 2.0, h / 2.0),
            radius: 30.0,
            start_angle: 0.0,
            end_angle: 2.0 * PI,
        })
        .unwrap();
        let def = to_fill_pattern_def(&tile, DEFAULT_CHORD_TOLERANCE_MM);
        assert!(def.lines.len() > 1, "a circle should segment into several families");
        for line in &def.lines {
            let err = family_area_error(line, w, h);
            assert!(
                err <= 1e-6,
                "arc family at angle {} has relative area error {err} (offset {:?}, dashes {:?})",
                line.angle,
                line.offset,
                line.dash_lengths
            );
        }
    }

    #[test]
    fn slanted_line_with_large_s_round_trips_through_import() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(2.0, 10.0),
        })
        .unwrap();
        let def = to_fill_pattern_def(&tile, DEFAULT_CHORD_TOLERANCE_MM);
        let back = super::super::from_def::tile_from_fill_pattern_def(&def)
            .expect("a steep slanted line should import back");
        let want = Coordinate::new(1.0, 5.0);
        let found = back.elements().iter().any(|e| match e {
            TileElement::Line { p0, p1 } => {
                ((p0.x() + p1.x()) / 2.0 - want.x()).abs() < 1e-6
                    && ((p0.y() + p1.y()) / 2.0 - want.y()).abs() < 1e-6
            }
            _ => false,
        });
        assert!(found, "no imported line has midpoint {want:?}: {:?}", back.elements());
    }
}
