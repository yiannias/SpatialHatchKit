//! Explicit pattern units. SDB works in millimetres, but an AutoCAD `.pat`
//! file (and the drawing it came from) may be in inches; the unit has to
//! travel with the pattern so it is scaled exactly once.

use super::Coordinate;
use super::fill::{FillPatternDef, FillPatternLine};

/// Millimetres per inch.
const MM_PER_INCH: f64 = 25.4;

/// The length unit a pattern definition is expressed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternUnit {
    Millimeters,
    Inches,
}

impl PatternUnit {
    /// Millimetres per one of this unit.
    fn mm_per_unit(self) -> f64 {
        match self {
            PatternUnit::Millimeters => 1.0,
            PatternUnit::Inches => MM_PER_INCH,
        }
    }
}

impl FillPatternDef {
    /// This pattern re-expressed from unit `from` into unit `to`: `origin`,
    /// `offset` and `dash_lengths` are scaled (angles are unitless). The same
    /// unit returns a plain clone.
    pub fn converted(&self, from: PatternUnit, to: PatternUnit) -> FillPatternDef {
        if from == to {
            return self.clone();
        }
        let k = from.mm_per_unit() / to.mm_per_unit();
        let scale = |c: Coordinate| Coordinate::new(c.x() * k, c.y() * k);
        FillPatternDef {
            lines: self
                .lines
                .iter()
                .map(|l| FillPatternLine {
                    angle: l.angle,
                    origin: scale(l.origin),
                    offset: scale(l.offset),
                    dash_lengths: l.dash_lengths.iter().map(|d| d * k).collect(),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def() -> FillPatternDef {
        FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 0.3,
                origin: Coordinate::new(1.0, 2.0),
                offset: Coordinate::new(0.0, 0.125),
                dash_lengths: vec![0.5, -0.25],
            }],
        }
    }

    #[test]
    fn inch_to_mm_scales_by_25_4() {
        let mut d = def();
        d.lines[0].origin = Coordinate::new(0.0, 0.0);
        let out = d.converted(PatternUnit::Inches, PatternUnit::Millimeters);
        let l = &out.lines[0];
        assert!((l.offset.x() - 0.0).abs() < 1e-12);
        assert!((l.offset.y() - 3.175).abs() < 1e-12);
        assert!((l.dash_lengths[0] - 12.7).abs() < 1e-12);
        assert!((l.dash_lengths[1] + 6.35).abs() < 1e-12);
        assert_eq!(l.angle, 0.3);
    }

    #[test]
    fn mm_to_mm_is_identity() {
        let d = def();
        assert_eq!(
            d.converted(PatternUnit::Millimeters, PatternUnit::Millimeters),
            d
        );
    }

    #[test]
    fn mm_inch_mm_round_trip() {
        let d = def();
        let back = d
            .converted(PatternUnit::Millimeters, PatternUnit::Inches)
            .converted(PatternUnit::Inches, PatternUnit::Millimeters);
        let (a, b) = (&d.lines[0], &back.lines[0]);
        assert!((a.origin.x() - b.origin.x()).abs() < 1e-9);
        assert!((a.origin.y() - b.origin.y()).abs() < 1e-9);
        assert!((a.offset.y() - b.offset.y()).abs() < 1e-9);
        for (x, y) in a.dash_lengths.iter().zip(&b.dash_lengths) {
            assert!((x - y).abs() < 1e-9);
        }
    }
}
