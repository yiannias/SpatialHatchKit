//! PAT-style fill pattern definitions: the rendering/export shape of a hatch
//! pattern, one or more line families.

use super::Coordinate;

/// A hatch pattern definition (one or more PAT-style line families).
#[derive(Clone, Debug, PartialEq)]
pub struct FillPatternDef {
    pub lines: Vec<FillPatternLine>,
}

/// One line family in a PAT-style hatch definition.
#[derive(Clone, Debug, PartialEq)]
pub struct FillPatternLine {
    /// Direction of the line family, in radians.
    pub angle: f64,
    /// Origin from which the line family is translated by each offset step.
    pub origin: Coordinate,
    /// Translation from one line to the next. This may include both along-line
    /// and across-line components, as in an AutoCAD `.pat` definition.
    pub offset: Coordinate,
    /// Alternating dash and gap lengths; positive values draw and negative
    /// values leave a gap. An empty array means a continuous line.
    pub dash_lengths: Vec<f64>,
}
