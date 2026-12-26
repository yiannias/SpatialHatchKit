//! Built-in list thumbnails: the kit's own preview of a hatch pattern, drawn
//! for a host that paints nothing itself (feature `ui`).
//!
//! The preview shows a fixed square window of the pattern, built from the same
//! line families a hatch fill uses, so it shows the pattern's own spacing,
//! angles and dashes rather than a stand-in drawing. A host that wants a
//! different look paints its own thumbnail and returns `true` from
//! [`HatchHost::paint_thumbnail`](crate::ui::HatchHost::paint_thumbnail).
//!
//! **Why the window is fixed at 20 mm.** Thumbnails are drawn at the scale of
//! the list, not at the scale of a drawing. A fixed window makes every pattern
//! show the same amount of drawing, so a 0.1 mm pattern reads as dense and a
//! 10 mm one reads as sparse.
//!
//! **Why the work is capped.** A thumbnail is drawn for every visible row, so
//! each one must stay cheap. [`MAX_THUMBNAIL_SEGMENTS`] bounds the segments per
//! thumbnail whatever the pattern holds, so a dense or dashed definition cannot
//! stall a frame.
//!
//! Parallelization: a thumbnail is a few hundred segments on a
//! single row, and the list already prepares only the visible rows. Splitting
//! that across threads would cost more than the drawing, so it stays serial.

use crate::model::Coordinate;
use crate::model::catalog::FillPatternDefData;
use crate::model::fill::{FillPatternDef, FillPatternLine};
use egui::{Color32, Painter, Pos2, Rect, Stroke};

/// Side of the square window, in millimetres, that a thumbnail shows.
pub const THUMBNAIL_WINDOW_MM: f64 = 20.0;

/// Most segments one thumbnail draws. A 0.1 mm family over the 20 mm window is
/// 200 lines, so one family always fits; a crosshatch of two such families
/// fits exactly; anything denser is cut off here rather than drawn.
pub const MAX_THUMBNAIL_SEGMENTS: usize = 400;

/// Length of a dot on screen, in points. A dot is drawn as a stroke this long,
/// so it shows as a mark instead of vanishing.
const DOT_LENGTH_PX: f32 = 0.25;

/// Repeat length of an all-dot pattern. Its dashes sum to zero, so it has no
/// repeat of its own; its dots are placed this far apart along each line.
const DOT_PITCH_MM: f64 = 1.0;

/// Tolerance, in millimetres, for "strictly inside the window" and for
/// deciding that a dash entry is a dot (length within this of zero).
const EPS_MM: f64 = 1e-9;

/// Most lines of one family examined per thumbnail. A family whose lines are
/// packed tighter than this is drawn only around the middle of the window.
const MAX_LINES_PER_FAMILY: f64 = 4.0 * MAX_THUMBNAIL_SEGMENTS as f64;

/// Paints the built-in preview of `entry` into `rect`, in `ink`.
///
/// The painter is clipped to `rect`. A solid entry fills the rect. A hatch
/// entry draws each line family across a [`THUMBNAIL_WINDOW_MM`] window
/// centred on `rect`, with 1.0 px strokes.
///
/// The window is square, so it is scaled by the larger side of `rect` to cover
/// it, and the pattern is cropped at the shorter side's edges. Scaling the two
/// axes separately would turn a 45 degree line into the wrong angle.
pub fn paint_builtin_thumbnail(
    painter: &Painter,
    rect: Rect,
    entry: &FillPatternDefData,
    ink: Color32,
) {
    let painter = painter.with_clip_rect(rect);
    if entry.solid {
        painter.rect_filled(rect, 0.0, ink);
        return;
    }

    let px_per_mm = rect.width().max(rect.height()) / THUMBNAIL_WINDOW_MM as f32;
    let centre = rect.center();
    let half = THUMBNAIL_WINDOW_MM / 2.0;
    // Window millimetres (y up, as in the model) to screen points (y down).
    let to_screen = |p: Coordinate| {
        Pos2::new(
            centre.x + (p.x() - half) as f32 * px_per_mm,
            centre.y - (p.y() - half) as f32 * px_per_mm,
        )
    };
    // A dot is a fixed number of points on screen, so its length in
    // millimetres depends on how far the window is scaled.
    let dot_mm = f64::from(DOT_LENGTH_PX / px_per_mm);
    let stroke = Stroke::new(1.0, ink);
    for (a, b) in family_segments(&entry.def, THUMBNAIL_WINDOW_MM, dot_mm) {
        painter.line_segment([to_screen(a), to_screen(b)], stroke);
    }
}

/// The segments of every family in `def` inside the square window
/// `[0, window_mm]^2`, in window millimetres, at most
/// [`MAX_THUMBNAIL_SEGMENTS`] of them. `dot_mm` is the length a dot is drawn.
///
/// Clipping rule, and why it is this one:
/// - A family line is drawn when it crosses the window's interior. A line that
///   only touches the window (it lies along an edge, or grazes a corner) gives
///   nothing, so a line on the boundary does not leave a stray stroke along the
///   thumbnail's border.
/// - A line that crosses the window gives one segment, clipped to the window.
/// - A dashed family is cut into its dashes. The dash phase is anchored at each
///   line's own anchor (`origin + k * offset`), the same anchor a hatch fill
///   uses, so the dashes line up with the fill.
/// - A dash of length zero is a dot: a segment `dot_mm` long, placed where the
///   dash starts.
///
/// Line `k` of a family passes through `origin + k * offset`. The loop tries
/// every whole `k` that can reach the window, and the interior test drops the
/// ones that only touch it.
fn family_segments(
    def: &FillPatternDef,
    window_mm: f64,
    dot_mm: f64,
) -> Vec<(Coordinate, Coordinate)> {
    let mut out = Vec::new();
    for line in &def.lines {
        push_family(line, window_mm, dot_mm, MAX_THUMBNAIL_SEGMENTS, &mut out);
    }
    out
}

/// The segments of every family in `def` inside the square of side `size_mm`
/// whose lower left corner is `corner`, in the pattern's own millimetres. The
/// same lines and dashes a hatch fill draws there. Each family gives at most
/// `per_family` segments, so a dense one cannot crowd out the others.
pub(crate) fn segments_in_square(
    def: &FillPatternDef,
    corner: Coordinate,
    size_mm: f64,
    dot_mm: f64,
    per_family: usize,
) -> Vec<(Coordinate, Coordinate)> {
    let mut out = Vec::new();
    for line in &def.lines {
        // The window code works from a corner at zero.
        let mut line = line.clone();
        line.origin = Coordinate::new(line.origin.x() - corner.x(), line.origin.y() - corner.y());
        let most = out.len() + per_family;
        push_family(&line, size_mm, dot_mm, most, &mut out);
    }
    let back = |p: Coordinate| Coordinate::new(p.x() + corner.x(), p.y() + corner.y());
    out.into_iter().map(|(a, b)| (back(a), back(b))).collect()
}

/// Appends the segments of one family, stopping when `out` holds `most`.
fn push_family(
    line: &FillPatternLine,
    window: f64,
    dot_mm: f64,
    most: usize,
    out: &mut Vec<(Coordinate, Coordinate)>,
) {
    let (sin, cos) = line.angle.sin_cos();
    let dir = (cos, sin);
    let normal = (-sin, cos);
    // Signed distance between neighbouring lines of the family, across it.
    // A negative step is the same family counted the other way, so its lines
    // cover the window exactly as the positive step's do.
    let step = line.offset.x() * normal.0 + line.offset.y() * normal.1;
    if !step.is_finite() || step.abs() < EPS_MM {
        return;
    }
    let dashes = &line.dash_lengths;
    // A dash entry draws unless it is a gap (negative, beyond EPS). Dots draw.
    if !dashes.is_empty() && !dashes.iter().any(|&d| d >= -EPS_MM) {
        // A pattern with nothing drawn in it draws nothing.
        return;
    }

    // The window's corners, measured along the normal, bound every line that
    // can cross the window's interior.
    let corners = [
        0.0,
        window * normal.0,
        window * normal.1,
        window * (normal.0 + normal.1),
    ];
    let c_min = corners.iter().copied().fold(f64::INFINITY, f64::min);
    let c_max = corners.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    // Line k sits at normal coordinate `base + k * step`.
    let base = line.origin.x() * normal.0 + line.origin.y() * normal.1;
    let k_a = (c_min - base) / step;
    let k_b = (c_max - base) / step;
    let mut lo_f = k_a.min(k_b).floor();
    let mut hi_f = k_a.max(k_b).ceil();
    // A tiny step puts billions of lines in the window. Keep only the band of
    // lines nearest the window's centre, so the work stays bounded.
    if hi_f - lo_f > MAX_LINES_PER_FAMILY {
        let centre_k = (((c_min + c_max) / 2.0 - base) / step)
            .round()
            .clamp(lo_f, hi_f);
        let half_span = MAX_LINES_PER_FAMILY / 2.0;
        lo_f = (centre_k - half_span).max(lo_f);
        hi_f = (centre_k + half_span).min(hi_f);
    }

    for k in (lo_f as i64)..=(hi_f as i64) {
        if out.len() >= most {
            return;
        }
        let c = base + k as f64 * step;
        if !(c > c_min + EPS_MM && c < c_max - EPS_MM) {
            continue;
        }
        let anchor = Coordinate::new(
            line.origin.x() + k as f64 * line.offset.x(),
            line.origin.y() + k as f64 * line.offset.y(),
        );
        let Some((t0, t1)) = clip_to_window(anchor, dir, window) else {
            continue;
        };
        if dashes.is_empty() {
            out.push((along(anchor, dir, t0), along(anchor, dir, t1)));
        } else {
            push_dashes(anchor, dir, (t0, t1), dashes, dot_mm, most, out);
        }
    }
}

/// The parameter range `[t0, t1]` over which `from + t * dir` lies inside
/// `[0, window]^2`, or `None` when that range is empty or a single point.
fn clip_to_window(from: Coordinate, dir: (f64, f64), window: f64) -> Option<(f64, f64)> {
    clip_to_rectangle(from, dir, [window, window])
}

fn clip_to_rectangle(
    from: Coordinate,
    dir: (f64, f64),
    [width, height]: [f64; 2],
) -> Option<(f64, f64)> {
    let mut t0 = f64::NEG_INFINITY;
    let mut t1 = f64::INFINITY;
    for (p, d, edge) in [(from.x(), dir.0, width), (from.y(), dir.1, height)] {
        if d.abs() < 1e-12 {
            if p < 0.0 || p > edge {
                return None;
            }
        } else {
            let a = (0.0 - p) / d;
            let b = (edge - p) / d;
            t0 = t0.max(a.min(b));
            t1 = t1.min(a.max(b));
        }
    }
    (t1 - t0 > EPS_MM).then_some((t0, t1))
}

/// Cuts the line `from + t * dir`, for `t` in `range`, into its dashes. The
/// dash pattern repeats every `sum(|d|)` from `t = 0`. Positive entries draw a
/// dash, negative entries leave a gap, and entries of length zero draw a dot
/// of `dot_mm`.
fn push_dashes(
    from: Coordinate,
    dir: (f64, f64),
    range: (f64, f64),
    dashes: &[f64],
    dot_mm: f64,
    most: usize,
    out: &mut Vec<(Coordinate, Coordinate)>,
) {
    let (t0, t1) = range;
    let dash_cycle: f64 = dashes.iter().map(|d| d.abs()).sum();
    let cycle = if dash_cycle > EPS_MM {
        dash_cycle
    } else {
        DOT_PITCH_MM
    };
    let mut cycle_start = (t0 / cycle).floor() * cycle;
    while cycle_start < t1 {
        let mut pos = cycle_start;
        for &d in dashes {
            let end = pos + d.abs();
            if d.abs() <= EPS_MM {
                if pos >= t0 && pos <= t1 {
                    let stop = (pos + dot_mm).min(t1);
                    if stop - pos > EPS_MM {
                        if out.len() >= most {
                            return;
                        }
                        out.push((along(from, dir, pos), along(from, dir, stop)));
                    }
                }
            } else if d > 0.0 {
                let a = pos.max(t0);
                let b = end.min(t1);
                if b - a > EPS_MM {
                    if out.len() >= most {
                        return;
                    }
                    out.push((along(from, dir, a), along(from, dir, b)));
                }
            }
            pos = end;
            if pos >= t1 {
                break;
            }
        }
        cycle_start += cycle;
    }
}

fn along(from: Coordinate, dir: (f64, f64), t: f64) -> Coordinate {
    Coordinate::new(from.x() + t * dir.0, from.y() + t * dir.1)
}

/// Geometry for Library pictures. The original list and drawing previews use
/// their own clipping and budgets.
pub(super) struct LibraryGeometry<'a> {
    families: Vec<LibraryFamily<'a>>,
    widest: f64,
}

struct LibraryFamily<'a> {
    line: &'a FillPatternLine,
    dir: (f64, f64),
    step: f64,
    cycle: f64,
    strokes: Vec<(f64, f64)>,
}

/// Limit candidate lines even when their strokes all fall outside the view.
const LIBRARY_LINE_LIMIT: f64 = 16_384.0;


impl<'a> LibraryGeometry<'a> {
    pub(super) fn new(def: &'a FillPatternDef) -> Self {
        let families: Vec<_> = def.lines.iter().filter_map(|line| {
            let (sin, cos) = line.angle.sin_cos();
            let step = line.offset.y() * cos - line.offset.x() * sin;
            if !step.is_finite() || step.abs() < EPS_MM {
                return None;
            }
            let mut period = 0.0;
            let mut strokes = Vec::new();
            for &dash in &line.dash_lengths {
                if !dash.is_finite() {
                    return None;
                }
                if dash.abs() <= EPS_MM {
                    strokes.push((period, 0.0));
                } else if dash > 0.0 {
                    strokes.push((period, dash));
                }
                period += dash.abs();
            }
            if !period.is_finite() || (!line.dash_lengths.is_empty() && strokes.is_empty()) {
                return None;
            }
            let cycle = if period > EPS_MM { period } else { DOT_PITCH_MM };
            Some(LibraryFamily { line, dir: (cos, sin), step, cycle, strokes })
        }).collect();
        let widest = families.iter().map(|family| family.step.abs()).fold(0.0, f64::max);
        Self { families, widest }
    }

    pub(super) fn widest_spacing(&self) -> f64 {
        if self.widest > EPS_MM { self.widest } else { 4.0 }
    }

    /// An approximate visual repeat, used only to frame a picture. Check
    /// both line spacing and dash phase so a short row spacing alone does
    /// not set the picture scale for a long motif.
    pub(super) fn motif_height(&self, aspect: f64) -> Option<f64> {
        if !self.families.iter().any(|f| !f.strokes.is_empty()) {
            return None;
        }
        let width = self.motif_repeat((1.0, 0.0)).unwrap_or(0.0);
        let height = self.motif_repeat((0.0, 1.0)).unwrap_or(0.0);
        let view = 3.0 * (width / aspect).max(height);
        // A very long or uncertain repeat is not a reason to zoom so far
        // out that the picture is hard to read.
        (view.is_finite() && view > 0.0 && view <= 64.0 * self.widest_spacing())
            .then_some(view)
    }

    fn motif_repeat(&self, axis: (f64, f64)) -> Option<f64> {
        const PHASE_TOL: f64 = 0.0005;
        let components = |f: &LibraryFamily<'_>| {
            let (cos, sin) = f.dir;
            (-sin * axis.0 + cos * axis.1, cos * axis.0 + sin * axis.1)
        };
        let step = self.families.iter().filter_map(|f| {
            let (across, _) = components(f);
            if across.abs() > 1e-9 {
                Some((f.step / across).abs())
            } else if !f.strokes.is_empty() {
                Some(f.cycle)
            } else {
                None
            }
        }).max_by(f64::total_cmp)?;
        for multiple in 1..=32 {
            let length = f64::from(multiple) * step;
            if self.families.iter().all(|f| {
                let (across, along) = components(f);
                let lines = length * across / f.step;
                if (lines - lines.round()).abs() > PHASE_TOL {
                    return false;
                }
                if f.strokes.is_empty() {
                    return true;
                }
                let step_along = f.line.offset.x() * f.dir.0 + f.line.offset.y() * f.dir.1;
                let phase = (length * along - lines.round() * step_along) / f.cycle;
                (phase - phase.round()).abs() <= PHASE_TOL
            }) {
                return Some(length);
            }
        }
        None
    }

    /// Returns the real clipped geometry, or stops on the first segment that
    /// would exceed the limit. Failed scale probes have no effect on the
    /// strokes kept in a successful picture.
    pub(super) fn segments(
        &self,
        corner: Coordinate,
        size: [f64; 2],
        dot: f64,
        limit: usize,
    ) -> Option<Vec<(Coordinate, Coordinate)>> {
        let mut out = Vec::new();
        for family in &self.families {
            if !family.visit(corner, size, dot, |segment| {
                if out.len() == limit {
                    return false;
                }
                out.push(segment);
                true
            }) {
                return None;
            }
        }
        Some(out)
    }

    /// This is the last resort for a window that cannot fit even at the hard
    /// ceiling. Count each family independently, then keep complete families
    /// at evenly spaced positions in the list of families that reach the view.
    pub(super) fn whole_families(
        &self,
        corner: Coordinate,
        size: [f64; 2],
        dot: f64,
        ceiling: usize,
    ) -> Vec<(Coordinate, Coordinate)> {
        let fitting: Vec<_> = self.families.iter().filter_map(|family| {
            let mut count = 0;
            let fits = family.visit(corner, size, dot, |_| {
                count += 1;
                count <= ceiling
            });
            (fits && count != 0).then_some((family, count))
        }).collect();
        if fitting.is_empty() {
            return Vec::new();
        }
        let total = fitting.iter().map(|&(_, count)| count).sum::<usize>();
        let mut keep = (fitting.len() * ceiling.min(total) / total).max(1);
        let stride = |index: usize, count: usize| (2 * index + 1) * fitting.len() / (2 * count);
        // A few unusually large families can land in the sample. Widen the
        // spacing until the whole sample fits, before producing any geometry.
        while (0..keep).map(|i| fitting[stride(i, keep)].1).sum::<usize>() > ceiling {
            keep = (keep / 2).max(1);
        }
        let mut out = Vec::new();
        for i in 0..keep {
            let family = fitting[stride(i, keep)].0;
            family.visit(corner, size, dot, |segment| {
                out.push(segment);
                true
            });
        }
        out
    }
}

impl LibraryFamily<'_> {
    /// Visits every clipped segment exactly once. A probe can stop early
    /// without walking the rest of the family's lines or dash repetitions.
    fn visit(
        &self,
        corner: Coordinate,
        size: [f64; 2],
        dot: f64,
        mut visit_segment: impl FnMut((Coordinate, Coordinate)) -> bool,
    ) -> bool {
        if size.iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return true;
        }
        let (cos, sin) = self.dir;
        let origin = Coordinate::new(
            self.line.origin.x() - corner.x(),
            self.line.origin.y() - corner.y(),
        );
        let normal_x = -sin * size[0];
        let normal_y = cos * size[1];
        let min = normal_x.min(0.0) + normal_y.min(0.0);
        let max = normal_x.max(0.0) + normal_y.max(0.0);
        let base = -sin * origin.x() + cos * origin.y();
        let a = (min + EPS_MM - base) / self.step;
        let b = (max - EPS_MM - base) / self.step;
        if !a.is_finite() || !b.is_finite() || max - min <= 2.0 * EPS_MM {
            return true;
        }
        let first = a.min(b).ceil();
        let last = a.max(b).floor();
        if last - first + 1.0 > LIBRARY_LINE_LIMIT {
            // An incomplete family cannot be counted as a successful fit.
            return false;
        }
        for k in (first as i64)..=(last as i64) {
            let k = k as f64;
            let c = base + k * self.step;
            if !(c > min + EPS_MM && c < max - EPS_MM) {
                continue;
            }
            let anchor = Coordinate::new(
                origin.x() + k * self.line.offset.x(),
                origin.y() + k * self.line.offset.y(),
            );
            let Some((start, end)) = clip_to_rectangle(anchor, self.dir, size) else {
                continue;
            };
            let mut push = |from, to| {
                let to_world = |t| {
                    let p = along(anchor, self.dir, t);
                    Coordinate::new(p.x() + corner.x(), p.y() + corner.y())
                };
                visit_segment((to_world(from), to_world(to)))
            };
            if self.strokes.is_empty() {
                if !push(start, end) {
                    return false;
                }
                continue;
            }
            for &(offset, length) in &self.strokes {
                // Find just the repetitions of this stroke that can reach
                // the chord, even if most of its period is empty.
                let lo = ((start - offset - length) / self.cycle).ceil();
                let hi = ((end - offset) / self.cycle).floor();
                if !lo.is_finite() || !hi.is_finite() {
                    continue;
                }
                for cycle in (lo as i64)..=(hi as i64) {
                    let at = (cycle as f64).mul_add(self.cycle, offset);
                    if length == 0.0 && at < start {
                        continue;
                    }
                    let from = at.max(start);
                    let to = (at + if length == 0.0 { dot } else { length }).min(end);
                    if to - from > EPS_MM && !push(from, to) {
                        return false;
                    }
                }
            }
        }
        true
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::RectShape;
    use egui::{Shape, Vec2};

    const INK: Color32 = Color32::WHITE;
    /// A dot length for the geometry tests, in millimetres.
    const TEST_DOT_MM: f64 = 0.25;

    #[test]
    fn library_caps_candidate_lines_even_when_their_dashes_are_off_view() {
        let def = def(vec![
            line(0.0, (100.0, 0.0), (0.0, 1e-8), &[1.0, -1e6]),
            line(0.0, (0.0, 0.5), (0.0, 1.0), &[]),
        ]);
        let geometry = LibraryGeometry::new(&def);
        let origin = Coordinate::new(0.0, 0.0);
        assert!(geometry.segments(origin, [1.0, 1.0], TEST_DOT_MM, 20_000).is_none());
        let segments = geometry.whole_families(origin, [1.0, 1.0], TEST_DOT_MM, 20_000);
        assert_eq!(segments.len(), 1);
        assert_close(segments[0].0.y(), 0.5);
    }

    fn line(angle: f64, origin: (f64, f64), offset: (f64, f64), dashes: &[f64]) -> FillPatternLine {
        FillPatternLine {
            angle,
            origin: Coordinate::new(origin.0, origin.1),
            offset: Coordinate::new(offset.0, offset.1),
            dash_lengths: dashes.to_vec(),
        }
    }

    fn def(lines: Vec<FillPatternLine>) -> FillPatternDef {
        FillPatternDef { lines }
    }

    fn entry(solid: bool, lines: Vec<FillPatternLine>) -> FillPatternDefData {
        FillPatternDefData {
            name: "Test".into(),
            def: def(lines),
            source_tile: None,
            solid,
            meta: Default::default(),
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    /// Whether `p` lies on the window's border (within 1e-9) and inside it.
    fn on_window_border(p: Coordinate) -> bool {
        let w = THUMBNAIL_WINDOW_MM;
        let eps = 1e-9;
        let inside = p.x() >= -eps && p.x() <= w + eps && p.y() >= -eps && p.y() <= w + eps;
        let on_edge = p.x().abs() < eps
            || (p.x() - w).abs() < eps
            || p.y().abs() < eps
            || (p.y() - w).abs() < eps;
        inside && on_edge
    }

    /// Horizontal family, 5 mm apart, with its origin at y = 2.5. The lines
    /// sit at y = 2.5, 7.5, 12.5 and 17.5 inside the 20 mm window. The line at
    /// y = 0 or y = 20 would only touch an edge and is excluded by the rule,
    /// so the origin is offset by half a spacing to keep every line clearly
    /// inside. Four segments, each running the full window width.
    #[test]
    fn a_square_anywhere_shows_every_family_even_after_a_dense_one() {
        let dense = line(0.0, (0.0, 0.0), (0.0, 0.1), &[]);
        let sparse = line(0.0, (0.0, 0.05), (0.0, 5.0), &[]);
        let corner = Coordinate::new(-52.0, 31.0);
        let found =
            segments_in_square(&def(vec![dense, sparse]), corner, 10.0, TEST_DOT_MM, 40);
        let sparse: Vec<_> = found
            .iter()
            .filter(|(a, _)| ((a.y() - 0.05) / 5.0).fract().abs() < 1e-6)
            .collect();
        assert_eq!(found.len(), 42, "40 of the dense one, and both others");
        assert_eq!(sparse.len(), 2);
        for (a, b) in sparse {
            assert_close(a.x(), -52.0);
            assert_close(b.x(), -42.0);
            assert!((31.0..=41.0).contains(&a.y()));
        }
    }

    #[test]
    fn family_segments_horizontal_spacing() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (0.0, 5.0), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert_eq!(segments.len(), 4);
        for (i, (a, b)) in segments.iter().enumerate() {
            assert_close(a.x(), 0.0);
            assert_close(b.x(), 20.0);
            assert_close(a.y(), 2.5 + 5.0 * i as f64);
            assert_close(b.y(), a.y());
        }
    }

    /// With the origin on the window's bottom edge, the lines at y = 0 and
    /// y = 20 only touch the window and give nothing. Only the three lines at
    /// y = 5, 10 and 15 remain.
    #[test]
    fn family_segments_lines_on_an_edge_are_excluded() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 0.0), (0.0, 5.0), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        let ys: Vec<f64> = segments.iter().map(|(a, _)| a.y()).collect();
        assert_eq!(ys.len(), 3);
        assert_close(ys[0], 5.0);
        assert_close(ys[2], 15.0);
    }

    /// The dash pattern [2, -1] over the window's 20 mm width repeats every
    /// 3 mm, starting at x = 0. The dashes are at 0-2, 3-5, ..., 18-20: seven
    /// per line, four lines, 28 in all. The last dash ends exactly on the
    /// window edge and is kept.
    #[test]
    fn family_segments_honour_a_dash_pattern() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (0.0, 5.0), &[2.0, -1.0])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert_eq!(segments.len(), 28);
        let (a, b) = segments[0];
        assert_close(a.x(), 0.0);
        assert_close(b.x(), 2.0);
        let (a, b) = segments[6];
        assert_close(a.x(), 18.0);
        assert_close(b.x(), 20.0);
    }

    /// A dot-only family (dash length zero, as AutoCAD's DOT) draws marks, not
    /// nothing. Each dot is `dot_mm` long and sits on one of the family's lines
    /// at y = 2.5, 7.5, 12.5 or 17.5.
    #[test]
    fn dot_only_family_draws_dots_on_its_lines() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (0.0, 5.0), &[0.0])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert!(!segments.is_empty());
        let expected_ys = [2.5, 7.5, 12.5, 17.5];
        for (a, b) in &segments {
            assert!(
                expected_ys.iter().any(|y| (a.y() - y).abs() < 1e-9),
                "dot at y = {} is off every line",
                a.y()
            );
            assert_close(b.y(), a.y());
            assert_close(b.x() - a.x(), TEST_DOT_MM);
            assert!(a.x() >= 0.0 && a.x() <= THUMBNAIL_WINDOW_MM);
        }
        for y in expected_ys {
            assert!(
                segments.iter().any(|(a, _)| (a.y() - y).abs() < 1e-9),
                "no dot on the line at y = {y}"
            );
        }
    }

    /// A 0.1 mm family gives 200 lines, all under the cap.
    #[test]
    fn a_dense_family_stays_under_the_cap() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 0.05), (0.0, 0.1), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert!(segments.len() <= MAX_THUMBNAIL_SEGMENTS);
        assert_eq!(segments.len(), 200);
    }

    /// Three 0.1 mm families are 600 lines before the cap; the thumbnail draws
    /// exactly the cap and no more.
    #[test]
    fn a_dense_crosshatch_is_cut_at_the_cap() {
        let segments = family_segments(
            &def(vec![
                line(0.0, (0.0, 0.05), (0.0, 0.1), &[]),
                line(std::f64::consts::FRAC_PI_3, (0.0, 0.05), (0.0, 0.1), &[]),
                line(
                    2.0 * std::f64::consts::FRAC_PI_3,
                    (0.0, 0.05),
                    (0.0, 0.1),
                    &[],
                ),
            ]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert_eq!(segments.len(), MAX_THUMBNAIL_SEGMENTS);
    }

    /// A step of 1e-8 mm would put two billion lines in the window. The k-range
    /// is clamped to the band nearest the centre, so this returns at once and
    /// draws no more than the cap, whether or not the family is dashed.
    #[test]
    fn a_tiny_step_returns_quickly_and_stays_under_the_cap() {
        let dashed = family_segments(
            &def(vec![line(0.0, (-1000.0, 0.0), (0.0, 1e-8), &[1.0, -1e6])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert!(dashed.len() <= MAX_THUMBNAIL_SEGMENTS);

        let continuous = family_segments(
            &def(vec![line(0.0, (0.0, 0.0), (0.0, 1e-8), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert_eq!(continuous.len(), MAX_THUMBNAIL_SEGMENTS);
    }

    /// A 45 degree family with its origin at (-30, -30) crosses the window
    /// diagonally. Every segment runs from one window border to another, so
    /// both endpoints lie on the border.
    #[test]
    fn a_diagonal_family_meets_the_window_border() {
        let segments = family_segments(
            &def(vec![line(
                std::f64::consts::FRAC_PI_4,
                (-30.0, -30.0),
                (0.0, 5.0),
                &[],
            )]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert!(!segments.is_empty());
        for (a, b) in &segments {
            assert!(on_window_border(*a), "start {a:?} is not on the border");
            assert!(on_window_border(*b), "end {b:?} is not on the border");
        }
    }

    /// Offset (1, 5) moves each line's anchor 1 mm along the line. The dashes
    /// are [2, -2], so the first full dash on each line starts 1 mm further
    /// along than on the line below: x = 0, 1, 2 and 3 for the four lines at
    /// y = 2.5, 7.5, 12.5 and 17.5. Only full-length dashes (2 mm) are compared.
    /// The line at y = 17.5 also has a dash cut by the window's left edge (the
    /// piece from x = 0 to 1, left over from the dash at x = -1 to 1); it is
    /// clipped, so it is not a full dash and is not compared.
    #[test]
    fn dash_start_shifts_by_the_offset_along_the_line() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (1.0, 5.0), &[2.0, -2.0])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        let first_starts: Vec<f64> = [2.5, 7.5, 12.5, 17.5]
            .iter()
            .map(|&y| {
                segments
                    .iter()
                    .filter(|(a, _)| (a.y() - y).abs() < 1e-9)
                    .filter(|(a, b)| (b.x() - a.x() - 2.0).abs() < 1e-9)
                    .map(|(a, _)| a.x())
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        assert_eq!(first_starts.len(), 4);
        for (i, start) in first_starts.iter().enumerate() {
            assert_close(*start, i as f64);
        }
    }

    /// A negative step names the same family as the positive one, so it
    /// covers the window with the same segments.
    #[test]
    fn a_negative_step_covers_the_window_like_a_positive_one() {
        let positive = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (0.0, 5.0), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        let negative = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (0.0, -5.0), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        let sorted = |segments: &[(Coordinate, Coordinate)]| {
            let mut keys: Vec<(f64, f64, f64)> = segments
                .iter()
                .map(|(a, b)| (a.y(), a.x(), b.x()))
                .collect();
            keys.sort_by(|p, q| p.partial_cmp(q).unwrap());
            keys
        };
        let (p, n) = (sorted(&positive), sorted(&negative));
        assert_eq!(p.len(), n.len());
        for (x, y) in p.iter().zip(&n) {
            assert_close(x.0, y.0);
            assert_close(x.1, y.1);
            assert_close(x.2, y.2);
        }
    }

    /// A NaN angle gives no lines, and neither does a family with no spacing.
    #[test]
    fn a_nan_angle_or_zero_spacing_gives_nothing() {
        let nan_angle = family_segments(
            &def(vec![line(f64::NAN, (0.0, 2.5), (0.0, 5.0), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert!(nan_angle.is_empty());

        let zero_spacing = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (0.0, 0.0), &[])]),
            THUMBNAIL_WINDOW_MM,
            TEST_DOT_MM,
        );
        assert!(zero_spacing.is_empty());
    }

    #[test]
    fn solid_entry_paints_one_rect() {
        let ctx = egui::Context::default();
        let solid = entry(true, Vec::new());
        let output = spatial_ui_kit::layout_output(ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(40.0));
            paint_builtin_thumbnail(ui.painter(), rect, &solid, INK);
        }));
        let filled: Vec<&RectShape> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Rect(rect) if rect.fill == INK => Some(rect),
                _ => None,
            })
            .collect();
        assert_eq!(filled.len(), 1);
        assert_eq!(output.shapes.len(), 1);
    }

    #[test]
    fn hatch_entry_paints_lines_clipped_to_the_rect() {
        let ctx = egui::Context::default();
        let hatch = entry(false, vec![line(0.0, (0.0, 2.5), (0.0, 5.0), &[])]);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(40.0));
        let output = spatial_ui_kit::layout_output(ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_builtin_thumbnail(ui.painter(), rect, &hatch, INK);
        }));
        let lines = output
            .shapes
            .iter()
            .filter(|clipped| matches!(clipped.shape, Shape::LineSegment { .. }))
            .count();
        assert_eq!(lines, 4);
        assert!(
            output
                .shapes
                .iter()
                .all(|clipped| clipped.clip_rect == rect)
        );
    }
}
