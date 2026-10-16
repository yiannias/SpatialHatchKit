//! `.pat` text import: the inverse of [`super::pat_export::pattern_def_to_pat_text`].
//!
//! A `.pat` file holds any number of patterns; each is a `*NAME[,description]`
//! header followed by one line per family: `angle, x0, y0, delta-x, delta-y
//! [, dash, ...]`. Angles are degrees. Dash lengths keep the file's own sign
//! convention (positive pen-down, negative gap, zero a dot), which is also what
//! `FillPatternLine::dash_lengths` stores.
//!
//! **Offsets are in the line's own frame.** In a `.pat` file `delta-x` shifts
//! each successive line *along* its direction and `delta-y` is the spacing
//! *across* it. `FillPatternLine::offset` is the world-frame vector (what DXF
//! and DWG hatch records and the renderer use), so this module and the exporter
//! rotate between the two. Keeping both directions here is what makes
//! export -> import lossless, and what makes a file written by AutoCAD land
//! with the right spacing.
//!
//! Parsing is pure and single-file (ADR 0015: nothing here is worth
//! partitioning; a `.pat` file is a few kilobytes).

use crate::model::Coordinate;
use crate::model::PatternUnit;
use crate::model::fill::{FillPatternDef, FillPatternLine};

/// One pattern read from a `.pat` file.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedPattern {
    pub name: String,
    pub description: String,
    pub def: FillPatternDef,
    /// The file's declared `;%UNITS=` unit, or `None` if it declares none
    /// (callers treat that as their own native unit).
    pub unit: Option<PatternUnit>,
}

/// Everything read from a `.pat` file, plus what had to be skipped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PatParse {
    pub patterns: Vec<ParsedPattern>,
    /// One plain-language line per skipped pattern or family.
    pub warnings: Vec<String>,
}

/// World-frame offset from a `.pat` file's line-frame `(delta-x, delta-y)`.
pub fn offset_from_line_frame(angle: f64, delta_x: f64, delta_y: f64) -> Coordinate {
    let (sin, cos) = angle.sin_cos();
    Coordinate::new(delta_x * cos - delta_y * sin, delta_x * sin + delta_y * cos)
}

/// A world-frame offset as a `.pat` file's line-frame `(delta-x, delta-y)`.
pub fn offset_to_line_frame(angle: f64, offset: Coordinate) -> (f64, f64) {
    let (sin, cos) = angle.sin_cos();
    (
        offset.x() * cos + offset.y() * sin,
        -offset.x() * sin + offset.y() * cos,
    )
}

/// Reads a `;%UNITS=INCH|MM` directive (case-insensitive). AutoCAD writes it
/// as a comment line before the first `*` header, so older readers ignore it.
fn parse_units_line(raw: &str) -> Option<PatternUnit> {
    let rest = raw.trim().strip_prefix(";%")?;
    let (key, value) = rest.split_once('=')?;
    if !key.trim().eq_ignore_ascii_case("units") {
        return None;
    }
    match value.trim().to_ascii_uppercase().as_str() {
        "INCH" => Some(PatternUnit::Inches),
        "MM" => Some(PatternUnit::Millimeters),
        _ => None,
    }
}

fn finish(current: &mut Option<ParsedPattern>, out: &mut PatParse) {
    if let Some(pattern) = current.take() {
        if pattern.def.lines.is_empty() {
            out.warnings.push(format!(
                "'{}' has no usable lines and was skipped",
                pattern.name
            ));
        } else {
            out.patterns.push(pattern);
        }
    }
}

/// Parses every pattern in `.pat` text. Never fails: what cannot be read is
/// reported in [`PatParse::warnings`] and the rest is still returned.
pub fn parse_pat_text(text: &str) -> PatParse {
    let mut out = PatParse::default();
    let mut current: Option<ParsedPattern> = None;
    let mut seen_header = false;
    let mut unit: Option<PatternUnit> = None;
    for (number, raw) in text.lines().enumerate() {
        if !seen_header {
            if let Some(u) = parse_units_line(raw) {
                unit = Some(u);
                continue;
            }
        }
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('*') {
            finish(&mut current, &mut out);
            seen_header = true;
            let (name, description) = match header.split_once(',') {
                Some((name, description)) => (name.trim(), description.trim()),
                None => (header.trim(), ""),
            };
            if name.is_empty() {
                out.warnings.push(format!(
                    "Line {}: a pattern with no name was skipped",
                    number + 1
                ));
                continue;
            }
            current = Some(ParsedPattern {
                name: name.to_owned(),
                description: description.to_owned(),
                def: FillPatternDef { lines: Vec::new() },
                unit,
            });
            continue;
        }
        let Some(pattern) = current.as_mut() else {
            if !seen_header {
                out.warnings.push(format!(
                    "Line {}: a pattern line before any *NAME header was skipped",
                    number + 1
                ));
            }
            // Otherwise the header was rejected; its lines go with it.
            continue;
        };
        let numbers: Result<Vec<f64>, _> =
            line.split(',').map(|n| n.trim().parse::<f64>()).collect();
        match numbers {
            Ok(n) if n.len() >= 5 && n.iter().all(|v| v.is_finite()) => {
                let angle = n[0].to_radians();
                let offset = offset_from_line_frame(angle, n[3], n[4]);
                if offset.x().hypot(offset.y()) < 1e-9 {
                    out.warnings.push(format!(
                        "'{}' line {}: zero spacing, skipped",
                        pattern.name,
                        number + 1
                    ));
                    continue;
                }
                pattern.def.lines.push(FillPatternLine {
                    angle,
                    origin: Coordinate::new(n[1], n[2]),
                    offset,
                    dash_lengths: n[5..].to_vec(),
                });
            }
            _ => out.warnings.push(format!(
                "'{}' line {}: could not read it as a pattern line, skipped",
                pattern.name,
                number + 1
            )),
        }
    }
    finish(&mut current, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::editor::{PatternTile, TileElement, pat_export, to_fill_pattern_def};

    #[test]
    fn reads_several_patterns_comments_and_descriptions() {
        let parsed = parse_pat_text(
            ";; header comment\r\n*ANSI31, ANSI Iron, Brick\r\n45, 0,0, 0,3.175\r\n\r\n*DOTS\r\n0, 0,0, 0,5, 0, -5 ; trailing\r\n",
        );
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        assert_eq!(parsed.patterns.len(), 2);
        assert_eq!(parsed.patterns[0].name, "ANSI31");
        assert_eq!(parsed.patterns[0].description, "ANSI Iron, Brick");
        let line = &parsed.patterns[0].def.lines[0];
        assert!((line.angle - 45f64.to_radians()).abs() < 1e-12);
        // delta-y is the spacing across the line, so the world offset is the
        // across-vector (-sin, cos) scaled, never (0, 3.175).
        let across = (-line.angle.sin() * 3.175, line.angle.cos() * 3.175);
        assert!(
            (line.offset.x() - across.0).abs() < 1e-9 && (line.offset.y() - across.1).abs() < 1e-9
        );
        assert_eq!(
            parsed.patterns[1].def.lines[0].dash_lengths,
            vec![0.0, -5.0]
        );
    }

    #[test]
    fn pat_without_units_line_reports_none() {
        let parsed = parse_pat_text(
            "*A
0,0,0,0,1
",
        );
        assert_eq!(parsed.patterns[0].unit, None);
    }

    #[test]
    fn pat_units_inch_and_mm_parsed() {
        let inch = parse_pat_text(
            ";%UNITS=INCH
*A, d
0,0,0,0,1
*B
0,0,0,0,1
",
        );
        assert!(inch.warnings.is_empty(), "{:?}", inch.warnings);
        assert!(
            inch.patterns
                .iter()
                .all(|p| p.unit == Some(PatternUnit::Inches))
        );
        let mm = parse_pat_text(
            ";; c
;%units=mm
*A
0,0,0,0,1
",
        );
        assert_eq!(mm.patterns[0].unit, Some(PatternUnit::Millimeters));
        let late = parse_pat_text(
            "*A
0,0,0,0,1
;%UNITS=INCH
",
        );
        assert_eq!(late.patterns[0].unit, None);
    }

    #[test]
    fn bad_lines_and_headerless_lines_are_reported_not_fatal() {
        let parsed = parse_pat_text("0,0,0,0,1\n*A\n0,0,0,0,1\nnonsense\n0,0,0,0,0\n*EMPTY\n*,x\n");
        assert_eq!(parsed.patterns.len(), 1);
        assert_eq!(parsed.patterns[0].name, "A");
        assert_eq!(parsed.warnings.len(), 5, "{:?}", parsed.warnings);
    }

    #[test]
    fn export_then_import_reproduces_every_family() {
        let mut tile = PatternTile::new_square(10.0);
        for element in [
            TileElement::Line {
                p0: Coordinate::new(0.0, 0.0),
                p1: Coordinate::new(10.0, 10.0),
            },
            TileElement::Line {
                p0: Coordinate::new(0.0, 5.0),
                p1: Coordinate::new(10.0, 5.0),
            },
            TileElement::Line {
                p0: Coordinate::new(2.0, 0.0),
                p1: Coordinate::new(2.0, 10.0),
            },
            TileElement::Arc {
                center: Coordinate::new(5.0, 5.0),
                radius: 3.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::FRAC_PI_2,
            },
        ] {
            tile.try_add(element).unwrap();
        }
        let def = to_fill_pattern_def(&tile, 0.05);
        let text = pat_export::pattern_def_to_pat_text("ROUND", "round trip", &def, None);
        let parsed = parse_pat_text(&text);
        assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
        let back = &parsed.patterns[0];
        assert_eq!(
            (back.name.as_str(), back.description.as_str()),
            ("ROUND", "round trip")
        );
        assert_eq!(back.def.lines.len(), def.lines.len());
        // The file carries six decimals, so compare through the geometry the
        // families draw as well as field by field.
        for (a, b) in def.lines.iter().zip(&back.def.lines) {
            assert!((a.angle - b.angle).abs() < 1e-6);
            assert!(a.origin.distance_to(&b.origin) < 1e-5);
            assert!(a.offset.distance_to(&b.offset) < 1e-5, "{a:?} vs {b:?}");
            assert_eq!(a.dash_lengths.len(), b.dash_lengths.len());
        }
        for i in -2..=2 {
            for j in -2..=2 {
                for t in [0.0, 0.5, 1.0] {
                    let q = Coordinate::new(10.0 * t + 10.0 * i as f64, 10.0 * t + 10.0 * j as f64);
                    assert_eq!(
                        pat_export::pattern_contains_point(&def, q, 1e-4),
                        pat_export::pattern_contains_point(&back.def, q, 1e-4)
                    );
                }
            }
        }
    }
}
