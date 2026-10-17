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
//! Parallelization (ADR 0015): a thumbnail is a few hundred segments on a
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

/// Tolerance, in millimetres, for "strictly inside the window" and for
/// dropping zero-length dashes.
const EPS_MM: f64 = 1e-9;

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

    let scale = rect.width().max(rect.height()) / THUMBNAIL_WINDOW_MM as f32;
    let centre = rect.center();
    let half = THUMBNAIL_WINDOW_MM / 2.0;
    // Window millimetres (y up, as in the model) to screen points (y down).
    let to_screen = |p: Coordinate| {
        Pos2::new(
            centre.x + (p.x() - half) as f32 * scale,
            centre.y - (p.y() - half) as f32 * scale,
        )
    };
    let stroke = Stroke::new(1.0, ink);
    for (a, b) in family_segments(&entry.def, THUMBNAIL_WINDOW_MM) {
        painter.line_segment([to_screen(a), to_screen(b)], stroke);
    }
}

/// The segments of every family in `def` inside the square window
/// `[0, window_mm]^2`, in window millimetres, at most
/// [`MAX_THUMBNAIL_SEGMENTS`] of them.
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
///
/// Line `k` of a family passes through `origin + k * offset`. The loop tries
/// every whole `k` that can reach the window, and the interior test drops the
/// ones that only touch it.
fn family_segments(def: &FillPatternDef, window_mm: f64) -> Vec<(Coordinate, Coordinate)> {
    let mut out = Vec::new();
    for line in &def.lines {
        if out.len() >= MAX_THUMBNAIL_SEGMENTS {
            break;
        }
        push_family(line, window_mm, &mut out);
    }
    out
}

/// Appends the segments of one family, stopping at [`MAX_THUMBNAIL_SEGMENTS`].
fn push_family(line: &FillPatternLine, window: f64, out: &mut Vec<(Coordinate, Coordinate)>) {
    let (sin, cos) = line.angle.sin_cos();
    let dir = (cos, sin);
    let normal = (-sin, cos);
    // Signed distance between neighbouring lines of the family, across it.
    let step = line.offset.x() * normal.0 + line.offset.y() * normal.1;
    if !step.is_finite() || step.abs() < EPS_MM {
        return;
    }
    let dashes = &line.dash_lengths;
    if !dashes.is_empty() && !dashes.iter().any(|&d| d > EPS_MM) {
        // A pattern with no drawn dash draws nothing.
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
    let lo = k_a.min(k_b).floor() as i64;
    let hi = k_a.max(k_b).ceil() as i64;

    for k in lo..=hi {
        if out.len() >= MAX_THUMBNAIL_SEGMENTS {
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
            push_dashes(anchor, dir, (t0, t1), dashes, out);
        }
    }
}

/// The parameter range `[t0, t1]` over which `from + t * dir` lies inside
/// `[0, window]^2`, or `None` when that range is empty or a single point.
fn clip_to_window(from: Coordinate, dir: (f64, f64), window: f64) -> Option<(f64, f64)> {
    let mut t0 = f64::NEG_INFINITY;
    let mut t1 = f64::INFINITY;
    for (p, d) in [(from.x(), dir.0), (from.y(), dir.1)] {
        if d.abs() < 1e-12 {
            if p < 0.0 || p > window {
                return None;
            }
        } else {
            let a = (0.0 - p) / d;
            let b = (window - p) / d;
            t0 = t0.max(a.min(b));
            t1 = t1.min(a.max(b));
        }
    }
    (t1 - t0 > EPS_MM).then_some((t0, t1))
}

/// Cuts the line `from + t * dir`, for `t` in `range`, into its dashes. The
/// dash pattern repeats every `sum(|d|)` from `t = 0`, and positive entries
/// draw.
fn push_dashes(
    from: Coordinate,
    dir: (f64, f64),
    range: (f64, f64),
    dashes: &[f64],
    out: &mut Vec<(Coordinate, Coordinate)>,
) {
    let (t0, t1) = range;
    let cycle: f64 = dashes.iter().map(|d| d.abs()).sum();
    let mut cycle_start = (t0 / cycle).floor() * cycle;
    while cycle_start < t1 {
        let mut pos = cycle_start;
        for &d in dashes {
            let end = pos + d.abs();
            if d > EPS_MM {
                let a = pos.max(t0);
                let b = end.min(t1);
                if b - a > EPS_MM {
                    if out.len() >= MAX_THUMBNAIL_SEGMENTS {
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

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::RectShape;
    use egui::{Shape, Vec2};

    const INK: Color32 = Color32::WHITE;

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
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    /// Horizontal family, 5 mm apart, with its origin at y = 2.5. The lines
    /// sit at y = 2.5, 7.5, 12.5 and 17.5 inside the 20 mm window. The line at
    /// y = 0 or y = 20 would only touch an edge and is excluded by the rule,
    /// so the origin is offset by half a spacing to keep every line clearly
    /// inside. Four segments, each running the full window width.
    #[test]
    fn family_segments_horizontal_spacing() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 2.5), (0.0, 5.0), &[])]),
            THUMBNAIL_WINDOW_MM,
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
        );
        assert_eq!(segments.len(), 28);
        let (a, b) = segments[0];
        assert_close(a.x(), 0.0);
        assert_close(b.x(), 2.0);
        let (a, b) = segments[6];
        assert_close(a.x(), 18.0);
        assert_close(b.x(), 20.0);
    }

    /// A 0.1 mm family gives 200 lines, all under the cap.
    #[test]
    fn a_dense_family_stays_under_the_cap() {
        let segments = family_segments(
            &def(vec![line(0.0, (0.0, 0.05), (0.0, 0.1), &[])]),
            THUMBNAIL_WINDOW_MM,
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
        );
        assert_eq!(segments.len(), MAX_THUMBNAIL_SEGMENTS);
    }

    #[test]
    fn solid_entry_paints_one_rect() {
        let ctx = egui::Context::default();
        let solid = entry(true, Vec::new());
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(40.0));
            paint_builtin_thumbnail(ui.painter(), rect, &solid, INK);
        });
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
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            paint_builtin_thumbnail(ui.painter(), rect, &hatch, INK);
        });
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
