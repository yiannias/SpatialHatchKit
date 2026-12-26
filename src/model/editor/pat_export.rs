//! `.pat` text export (task item 5) and the analytic re-tiling check used
//! to verify a converted pattern actually reproduces the source geometry
//! at every tile repeat.
//!
//! DWG HATCH pattern-line definitions use the identical shape --
//! `crates/sdb_dwg/src/export.rs` and `crates/sdb_io/src/export.rs` both
//! build `acadrust::entities::HatchPatternLine { angle, base_point, offset,
//! dash_lengths }` field-for-field from a `FillPatternDef`'s
//! `FillPatternLine`s (see `h.pattern.add_line(...)` in
//! `crates/sdb_dwg/src/export.rs`). So "the equivalent data for a DWG
//! HATCH definition" (item 5) is exactly `to_fill_pattern_def`'s output --
//! there is no separate structure to reuse or duplicate, which is why this
//! module only adds the `.pat` text writer on top of `convert`'s existing
//! output rather than a second conversion path.

use crate::model::fill::{FillPatternDef, FillPatternLine};
use crate::model::{Coordinate, PatternUnit};

/// Renders `def` as AutoCAD `.pat` text: a `*name,description` header line
/// followed by one line per family (`angle, x-origin, y-origin, delta-x,
/// delta-y[, dash, dash, ...]`), matching the standard PAT file grammar.
/// Angles are written in degrees (PAT convention); everything else is
/// already the same units/shape `FillPatternLine` stores. `unit`, when given,
/// is written as a `;%UNITS=MM|INCH` first line declaring what the numbers are in
/// (no conversion happens here).
pub fn pattern_def_to_pat_text(
    name: &str,
    description: &str,
    def: &FillPatternDef,
    unit: Option<PatternUnit>,
) -> String {
    let mut out = String::new();
    match unit {
        Some(PatternUnit::Millimeters) => out.push_str(
            ";%UNITS=MM
",
        ),
        Some(PatternUnit::Inches) => out.push_str(
            ";%UNITS=INCH
",
        ),
        None => {}
    }
    out.push('*');
    out.push_str(name);
    if !description.is_empty() {
        out.push(',');
        out.push_str(description);
    }
    out.push('\n');
    for line in &def.lines {
        // A .pat file's delta-x/delta-y are in the line's own frame (along,
        // across); the model stores the world-frame vector. See `pat_import`.
        let (delta_x, delta_y) = super::pat_import::offset_to_line_frame(line.angle, line.offset);
        let mut numbers = vec![
            line.angle.to_degrees(),
            line.origin.x(),
            line.origin.y(),
            delta_x,
            delta_y,
        ];
        numbers.extend(line.dash_lengths.iter().copied());
        out.push_str(&pat_family_line(&numbers));
        out.push('\n');
    }
    out
}

/// Adds host comment lines after the pattern text in `base`.
///
/// The comments follow the pattern's hatch lines, with every line break
/// written in the file's own line ending and a newline after the last line.
/// An empty comment string leaves `base` unchanged, so a host with no
/// comments gets the same bytes as today.
pub fn pat_text_with_comments(base: &str, comments: &str) -> String {
    let newline = if base.contains("\r\n") { "\r\n" } else { "\n" };
    let mut normalized = comments.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.is_empty() {
        return base.to_owned();
    }
    if !normalized.ends_with('\n') {
        normalized.push('\n');
    }
    let mut out = base.to_owned();
    if newline == "\r\n" {
        out.push_str(&normalized.replace('\n', "\r\n"));
    } else {
        out.push_str(&normalized);
    }
    out
}

/// AutoCAD reads a `.pat` line of at most this many columns.
const PAT_LINE_COLUMNS: usize = 80;
/// Most decimals a number is written with.
const MAX_PAT_DECIMALS: usize = 12;
/// Fewest decimals a number is written with. Four decimals of an inch is
/// 0.0013 mm, the rounding the reader allows for.
const MIN_PAT_DECIMALS: usize = 4;

/// One family line's numbers. Uses the most decimals that keep the line within
/// [`PAT_LINE_COLUMNS`]. For each decimal count, the line keeps the space after
/// each comma when it fits and drops it only when that is what lets the
/// decimal count go up. If even the fewest decimals do not fit, the line is
/// written at that fewest with no spaces and may run past the limit.
fn pat_family_line(numbers: &[f64]) -> String {
    for decimals in (MIN_PAT_DECIMALS..=MAX_PAT_DECIMALS).rev() {
        for separator in [", ", ","] {
            let line = numbers
                .iter()
                .map(|v| format_pat_number(*v, decimals))
                .collect::<Vec<_>>()
                .join(separator);
            if line.len() <= PAT_LINE_COLUMNS {
                return line;
            }
        }
    }
    numbers
        .iter()
        .map(|v| format_pat_number(*v, MIN_PAT_DECIMALS))
        .collect::<Vec<_>>()
        .join(",")
}

/// `v` with exactly `decimals` decimals. A value that rounds to zero prints
/// without a minus sign.
fn format_pat_number(v: f64, decimals: usize) -> String {
    let text = format!("{v:.decimals$}");
    match text.strip_prefix('-') {
        Some(rest) if rest.bytes().all(|b| b == b'0' || b == b'.') => rest.to_owned(),
        _ => text,
    }
}

/// Whether `point` lies on the pattern `line` draws, within `tol_mm` --
/// the exact math `hatch_line_segments` (`crates/sdb_render/src/mesh.rs`)
/// uses to rasterize a family, reproduced here purely analytically (no
/// boundary polygon, no rasterization) so pattern-editor-core tests can
/// verify tiling correctness without depending on `sdb_render`. Two
/// checks, matching the render code exactly:
/// 1. `point` sits on *one* of the family's infinite parallel lines
///    (`origin + offset*index` for some integer `index`).
/// 2. Its position along that line, measured from that line's own phase
///    origin, falls in an "on" dash of `dash_lengths` (empty = solid,
///    matching `hatch_line_segments`' `if line.dash_lengths.is_empty()`
///    branch).
pub fn family_contains_point(line: &FillPatternLine, point: Coordinate, tol_mm: f64) -> bool {
    let cos_a = line.angle.cos();
    let sin_a = line.angle.sin();
    let direction = (cos_a, sin_a);
    let normal = (-sin_a, cos_a);
    let offset = line.offset;
    let spacing = offset.x() * normal.0 + offset.y() * normal.1;
    let rel = (point.x() - line.origin.x(), point.y() - line.origin.y());
    let perp = rel.0 * normal.0 + rel.1 * normal.1;

    let index = if spacing.abs() < 1e-9 {
        if perp.abs() > tol_mm {
            return false;
        }
        0.0
    } else {
        let raw_index = perp / spacing;
        let nearest = raw_index.round();
        let base_perp = nearest * spacing;
        if (perp - base_perp).abs() > tol_mm {
            return false;
        }
        nearest
    };

    let base = Coordinate::new(
        line.origin.x() + offset.x() * index,
        line.origin.y() + offset.y() * index,
    );
    if line.dash_lengths.is_empty() {
        return true;
    }
    let along = (point.x() - base.x()) * direction.0 + (point.y() - base.y()) * direction.1;
    let period: f64 = line.dash_lengths.iter().map(|d| d.abs()).sum();
    if period < 1e-9 {
        return true;
    }
    let mut phase = along.rem_euclid(period);
    // A point a rounding error before a dash's start wraps to just under the
    // full period; that is the dash's start, not the gap before it.
    if period - phase <= tol_mm {
        phase = 0.0;
    }
    for dash in &line.dash_lengths {
        let len = dash.abs();
        if phase < len {
            return *dash > 0.0 || phase <= tol_mm || (len - phase) <= tol_mm;
        }
        phase -= len;
    }
    false
}

/// Whether `point` lies on *any* family in `def`, within `tol_mm`.
pub fn pattern_contains_point(def: &FillPatternDef, point: Coordinate, tol_mm: f64) -> bool {
    def.lines
        .iter()
        .any(|line| family_contains_point(line, point, tol_mm))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::editor::convert::to_fill_pattern_def;
    use crate::model::editor::tile::{PatternTile, TileElement};
    use std::f64::consts::PI;

    #[test]
    fn pat_text_has_a_header_and_one_line_per_family() {
        let def = FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 5.0),
                dash_lengths: vec![3.0, -2.0],
            }],
        };
        let text = pattern_def_to_pat_text("TEST31", "a test pattern", &def, None);
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap(), "*TEST31,a test pattern");
        // Eight decimals, no spaces after the commas: the most decimals that
        // fit AutoCAD's 80 columns for this seven-number line (see
        // `pat_numbers_take_the_most_decimals_that_fit`).
        assert_eq!(
            lines.next().unwrap(),
            "0.00000000,0.00000000,0.00000000,0.00000000,5.00000000,3.00000000,-2.00000000"
        );
    }

    #[test]
    fn pat_numbers_take_the_most_decimals_that_fit() {
        let def = FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 5.0),
                dash_lengths: vec![],
            }],
        };
        let text = pattern_def_to_pat_text("A", "", &def, None);
        assert_eq!(
            text.lines().nth(1).unwrap(),
            "0.000000000000, 0.000000000000, 0.000000000000, 0.000000000000, 5.000000000000"
        );
    }

    #[test]
    fn every_pat_line_fits_eighty_columns() {
        let dashed = FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 45f64.to_radians(),
                origin: Coordinate::new(-123.456789, 98.7654321),
                offset: Coordinate::new(-3.1415926535, 2.7182818284),
                dash_lengths: vec![0.123456789012, -0.0987654321, 0.0, -1.2345678901],
            }],
        };
        let text = pattern_def_to_pat_text("A", "", &dashed, None);
        for line in text.lines().filter(|l| !l.starts_with('*')) {
            assert!(line.len() <= 80, "{} columns: {line}", line.len());
        }
    }

    #[test]
    fn export_writes_units_header() {
        let def = FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 5.0),
                dash_lengths: vec![],
            }],
        };
        let mm = pattern_def_to_pat_text("A", "", &def, Some(PatternUnit::Millimeters));
        assert_eq!(mm.lines().next().unwrap(), ";%UNITS=MM");
        assert_eq!(mm.lines().nth(1).unwrap(), "*A");
        let inch = pattern_def_to_pat_text("A", "", &def, Some(PatternUnit::Inches));
        assert_eq!(inch.lines().next().unwrap(), ";%UNITS=INCH");
        let back = crate::model::editor::parse_pat_text(&inch);
        assert_eq!(back.patterns[0].unit, Some(PatternUnit::Inches));
    }

    /// Builds a source tile, converts it, and checks -- by direct
    /// analytic sampling, not by eyeballing an image -- that the
    /// resulting `.pat` line families reproduce the original chord at
    /// every lattice-translated tile position they're asked to cover.
    /// This is the "verify each produced line family re-tiles correctly"
    /// requirement from task item 5.
    fn assert_retiles_correctly(tile: &PatternTile, element: &TileElement, chord_tol: f64) {
        let def = to_fill_pattern_def(tile, chord_tol);
        let (p0, p1) = element.endpoints().expect("test elements have endpoints");
        for i in -2..=2 {
            for j in -2..=2 {
                let dx = i as f64 * tile.width;
                let dy = j as f64 * tile.height;
                for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                    let x = p0.x() + (p1.x() - p0.x()) * t + dx;
                    let y = p0.y() + (p1.y() - p0.y()) * t + dy;
                    let q = Coordinate::new(x, y);
                    assert!(
                        pattern_contains_point(&def, q, 1e-6),
                        "tile ({},{}) missing sample t={t} at {q:?} (source {p0:?}-{p1:?})",
                        i,
                        j
                    );
                }
            }
        }
    }

    #[test]
    fn horizontal_line_retiles_across_neighboring_tiles() {
        let mut tile = PatternTile::new_square(10.0);
        let element = TileElement::Line {
            p0: Coordinate::new(0.0, 5.0),
            p1: Coordinate::new(10.0, 5.0),
        };
        tile.try_add(element.clone()).unwrap();
        assert_retiles_correctly(&tile, &element, 0.1);
    }

    #[test]
    fn vertical_line_retiles_across_neighboring_tiles() {
        let mut tile = PatternTile::new_square(8.0);
        let element = TileElement::Line {
            p0: Coordinate::new(4.0, 0.0),
            p1: Coordinate::new(4.0, 8.0),
        };
        tile.try_add(element.clone()).unwrap();
        assert_retiles_correctly(&tile, &element, 0.1);
    }

    #[test]
    fn square_tile_diagonal_retiles_across_neighboring_tiles() {
        let mut tile = PatternTile::new_square(10.0);
        let element = TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(10.0, 10.0),
        };
        tile.try_add(element.clone()).unwrap();
        assert_retiles_correctly(&tile, &element, 0.1);
    }

    #[test]
    fn partial_interior_segment_retiles_across_neighboring_tiles() {
        // A short segment fully inside the tile (not edge-to-edge) at a
        // commensurate (2:1) slope on a non-square tile.
        let mut tile = PatternTile::new_square(20.0);
        tile.width = 20.0;
        tile.height = 10.0;
        let element = TileElement::Line {
            p0: Coordinate::new(2.0, 1.0),
            p1: Coordinate::new(6.0, 3.0), // slope 0.5 = height/width
        };
        tile.try_add(element.clone()).unwrap();
        assert_retiles_correctly(&tile, &element, 0.1);
    }

    #[test]
    fn segmented_arc_chords_retile_across_neighboring_tiles() {
        let mut tile = PatternTile::new_square(10.0);
        let element = TileElement::Arc {
            center: Coordinate::new(5.0, 5.0),
            radius: 5.0,
            start_angle: 0.0,
            end_angle: PI / 2.0,
        };
        tile.try_add(element).unwrap();
        // Since the 2026-09-25 "curves on export" decision, every stepped
        // chord's direction is chosen to be commensurate with the tile
        // (see `convert::stepped_arc_chords`) -- unlike the old uniform-
        // sagitta segmentation this replaced, *every* chord (not just the
        // original tile-local copy) is now guaranteed to re-tile exactly,
        // the same guarantee the straight-line tests above already check.
        //
        // Unlike those simple axis-aligned/45-degree tests, an arc chord's
        // minimal commensurate lattice vector can need a large `(r,s)`
        // (still exact, just a wider repeat period than one tile step --
        // see `exportable_directions_with_complexity`'s doc comment), so
        // this walks the family's *own* two lattice vectors (`offset`,
        // and the vector one dash period covers along `angle`) instead of
        // assuming a fixed small tile-grid window like
        // `assert_retiles_correctly` does.
        let def = to_fill_pattern_def(&tile, 0.05);
        assert!(
            def.lines.len() > 1,
            "expected the arc to segment into multiple chords"
        );
        for line in &def.lines {
            let direction = (line.angle.cos(), line.angle.sin());
            let period_len: f64 = line.dash_lengths.iter().map(|d| d.abs()).sum();
            let period_vec = (direction.0 * period_len, direction.1 * period_len);
            for i in -2..=2 {
                for k in -2..=2 {
                    let dx = i as f64 * line.offset.x() + k as f64 * period_vec.0;
                    let dy = i as f64 * line.offset.y() + k as f64 * period_vec.1;
                    let q = Coordinate::new(line.origin.x() + dx, line.origin.y() + dy);
                    assert!(
                        pattern_contains_point(&def, q, 1e-6),
                        "lattice step (i={i},k={k}) missing at {q:?} on chord {line:?}"
                    );
                }
            }
        }
    }
}
