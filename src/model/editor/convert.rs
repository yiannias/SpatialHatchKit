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

use super::tile::{PatternTile, TileElement};
use crate::model::Coordinate;
use crate::model::fill::{FillPatternDef, FillPatternLine};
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
fn distance_to_segment(p: Coordinate, a: Coordinate, b: Coordinate) -> f64 {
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

fn chord_direction_exportable(p0: Coordinate, p1: Coordinate, width: f64, height: f64) -> bool {
    let d = (p1.x() - p0.x(), p1.y() - p0.y());
    if d.0.hypot(d.1) < 1e-9 {
        return true; // degenerate (zero-length) -- nothing to export, don't block on it
    }
    is_direction_exportable(d, width, height, EXPORTABLE_MAX_K)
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
fn line_intersection(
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

/// Every element in the tile, reduced to straight chords -- lines pass
/// through unchanged, arcs are stepped per `chord_tolerance_mm` and the
/// tile's own commensurate directions (`stepped_arc_chords`).
fn tile_to_chords(tile: &PatternTile, chord_tolerance_mm: f64) -> Vec<Chord> {
    let mut chords = Vec::new();
    for element in tile.elements() {
        match element {
            TileElement::Spline { .. } | TileElement::Sketch { .. } => {
                chords.extend(
                    element
                        .stroke_points(chord_tolerance_mm)
                        .windows(2)
                        .filter(|pair| pair[0] != pair[1])
                        .map(|pair| Chord {
                            p0: pair[0],
                            p1: pair[1],
                        }),
                );
            }
            // Points are not chords; `to_fill_pattern_def` emits them as
            // zero-length-dash families.
            TileElement::Point { .. } => {}
            TileElement::Line { p0, p1 } => chords.push(Chord { p0: *p0, p1: *p1 }),
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => chords.extend(stepped_arc_chords(
                *center,
                *radius,
                *start_angle,
                *end_angle,
                tile.width,
                tile.height,
                chord_tolerance_mm,
            )),
        }
    }
    chords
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
            if (cross / len).abs() > 2e-4 {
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

/// Builds one PAT-style line family reproducing `chord`'s position under
/// the tile's rectangular repeat lattice (translations by `(width, 0)` and
/// `(0, height)`), when the chord's direction is commensurate with the
/// tile's aspect ratio.
///
/// **How this is exact, not an approximation, for the commensurate case:**
/// `hatch_line_segments` (`crates/sdb_render/src/mesh.rs`) renders a
/// family as infinite lines at `base = origin + offset*index` for every
/// integer `index`, each carrying `dash_lengths` cycling periodically
/// along `direction`. Set `dash_lengths = [chord_len, -(C - chord_len)]`
/// (one "on" dash of exactly the chord, starting at `origin`, then "off"
/// for the rest of a period `C`) where `C*direction` equals a tile-lattice
/// vector `(rW, sH)` found by `commensurate_lattice_vector` -- i.e. moving
/// one full dash period *is* a valid tile-repeat translation. And set
/// `offset` to whichever tile axis vector (`(W,0)` or `(0,H)`) is *not*
/// parallel to `direction` -- also a lattice vector. Then the set of "on"
/// points the family draws is `{origin + i*offset + k*(rW,sH) : i,k in Z}`.
/// Since `offset` and `(rW,sH)` are two non-parallel tile-lattice vectors,
/// every integer combination `i*offset + k*(rW,sH)` is itself a
/// tile-lattice vector, and -- because a 2D lattice generated by two
/// independent primitive-axis-derived vectors this way always spans the
/// *same* full lattice `{(mW, nH) : m,n in Z}` when one of the two is a
/// bare axis vector -- the union covers every `(mW, nH)` translate of the
/// chord exactly once each, no gaps, no duplicates missed. Verified
/// directly (not just argued) by `pat_export`'s re-tiling sample test.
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

    let lattice = commensurate_lattice_vector(direction, width, height, EXPORTABLE_MAX_K);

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

    let dash_lengths = match lattice {
        Some((lx, ly)) => {
            let period = lx.hypot(ly);
            if period > chord_len + 1e-9 {
                vec![chord_len, -(period - chord_len)]
            } else {
                // The period collapsed onto (or inside) the chord itself
                // (a chord as long as the tile) -- draw solid, no gap
                // needed since the next copy starts exactly where this
                // one ends.
                Vec::new()
            }
        }
        // No commensurate period found within MAX_K: emit a single
        // occurrence per family line by using a period far larger than
        // any tile could plausibly need to repeat within (documented
        // limitation, see this fn's doc comment).
        None => vec![chord_len, -(1_000_000.0 * (width.max(height).max(1.0)))],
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
}
