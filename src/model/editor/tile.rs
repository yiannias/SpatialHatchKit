//! The Pattern Editor's tile model -- a single repeating cell of hatch-
//! pattern geometry, in tile-local mm coordinates with the origin at the
//! tile's bottom-left corner. See `pattern_editor` module docs for the
//! boundary-hard-limit rationale.

use crate::model::Coordinate;

/// Numeric slop for "is this point on the boundary" tests, in mm. Coordinates
/// arrive from UI mouse-drag math (f64 through several transforms), so an
/// exact `== 0.0`/`== width` comparison would reject legitimate boundary
/// points lost to float rounding. 1e-6 mm is far below drawing precision
/// (SDB's finest DWG/DXF interchange precision) but well above float noise
/// accumulated over a few transforms.
pub const BOUNDARY_EPSILON_MM: f64 = 1e-6;

/// One piece of geometry inside a pattern tile, in tile-local coordinates.
/// Curves stay true arcs here -- only `pat_export`/DWG export segment them
/// into chords (decision in `docs/design/2026-09-24_pattern-editor-and-libraries.md`).
#[derive(Clone, Debug, PartialEq)]
pub enum TileElement {
    Line {
        p0: Coordinate,
        p1: Coordinate,
    },
    /// A circular arc. `start_angle`/`end_angle` are radians, measured CCW
    /// from +X, swept CCW from start to end (matching `sdb_geometry`/DXF
    /// convention elsewhere in the codebase). A full circle is
    /// `start_angle: 0.0, end_angle: 2*PI`.
    Arc {
        center: Coordinate,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
    },
    /// Cubic Bezier span; control points remain editable in the native file.
    Spline {
        control: [Coordinate; 4],
    },
    /// Freehand stroke, retaining the original sampled polyline.
    Sketch {
        points: Vec<Coordinate>,
    },
    /// A fixed-size dot (stipple). Drawn at the hatch line weight with a
    /// minimum visible size; there is no per-point size. Must lie strictly
    /// inside the tile so it never doubles across neighbouring tiles.
    /// Appended last: the enum is stored positionally in `.sds`.
    Point {
        at: Coordinate,
    },
}

impl TileElement {
    /// Endpoints of this element, in drawing order. A full circle (sweep
    /// `>= 2*PI`) has no meaningful endpoints for boundary/snap purposes and
    /// returns `None` -- it either lies wholly inside the tile (common, e.g.
    /// a polka-dot pattern) or is rejected by `PatternTile::try_add` for
    /// crossing the boundary, since a full circle can't "touch and
    /// continue" the way an open arc or line can.
    pub fn endpoints(&self) -> Option<(Coordinate, Coordinate)> {
        match self {
            // A point has no endpoints, like a full circle.
            TileElement::Point { .. } => None,
            TileElement::Line { p0, p1 } => Some((*p0, *p1)),
            TileElement::Spline { control } => Some((control[0], control[3])),
            TileElement::Sketch { points } => points.first().copied().zip(points.last().copied()),
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                if (end_angle - start_angle).abs() >= 2.0 * std::f64::consts::PI - 1e-9 {
                    return None;
                }
                let p0 = Coordinate::new(
                    center.x() + radius * start_angle.cos(),
                    center.y() + radius * start_angle.sin(),
                );
                let p1 = Coordinate::new(
                    center.x() + radius * end_angle.cos(),
                    center.y() + radius * end_angle.sin(),
                );
                Some((p0, p1))
            }
        }
    }

    /// Sample points used for boundary containment checks -- endpoints plus,
    /// for arcs, enough interior points that a bulging arc can't sneak past
    /// the tile edge between its two endpoints while both endpoints stay
    /// inside. The arc and spline samples include their axis extrema.
    pub(crate) fn boundary_check_samples(&self) -> Vec<Coordinate> {
        match self {
            TileElement::Line { p0, p1 } => vec![*p0, *p1],
            // Actual cubic extrema, rather than its conservative control hull:
            // extending to an edge may place a control outside while the curve stays inside.
            TileElement::Spline { control: c } => {
                let at = |t: f64| {
                    let u = 1.0 - t;
                    let mix = |a: Coordinate, b: Coordinate| {
                        Coordinate::new(a.x() * u + b.x() * t, a.y() * u + b.y() * t)
                    };
                    let (a, b, d) = (mix(c[0], c[1]), mix(c[1], c[2]), mix(c[2], c[3]));
                    mix(mix(a, b), mix(b, d))
                };
                let mut out = vec![c[0], c[3]];
                for axis in [c.map(|p| p.x()), c.map(|p| p.y())] {
                    for t in cubic_extrema_times(axis) {
                        if t > 0.0 && t < 1.0 {
                            out.push(at(t));
                        }
                    }
                }
                out
            }
            TileElement::Sketch { points } => points.clone(),
            TileElement::Point { at } => vec![*at],
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                const SAMPLES: usize = 33;
                let mut sweep = end_angle - start_angle;
                if sweep.abs() < 1e-12 {
                    sweep = 2.0 * std::f64::consts::PI;
                }
                let mut points: Vec<_> = (0..=SAMPLES)
                    .map(|i| {
                        let t = i as f64 / SAMPLES as f64;
                        let a = start_angle + sweep * t;
                        Coordinate::new(
                            center.x() + radius * a.cos(),
                            center.y() + radius * a.sin(),
                        )
                    })
                    .collect();
                // Cardinal extrema are required: sampling alone can miss a
                // circle leaking a fraction of a millimetre past an edge.
                for angle in [
                    0.0,
                    std::f64::consts::FRAC_PI_2,
                    std::f64::consts::PI,
                    3.0 * std::f64::consts::FRAC_PI_2,
                ] {
                    let along = if sweep >= 0.0 {
                        (angle - start_angle).rem_euclid(std::f64::consts::TAU)
                    } else {
                        (start_angle - angle).rem_euclid(std::f64::consts::TAU)
                    };
                    if along <= sweep.abs() + 1e-12 {
                        points.push(Coordinate::new(
                            center.x() + radius * angle.cos(),
                            center.y() + radius * angle.sin(),
                        ));
                    }
                }
                points
            }
        }
    }

    /// Translates editable geometry without flattening curves.
    pub fn translated(&self, dx: f64, dy: f64) -> Self {
        let shift = |p: Coordinate| Coordinate::new(p.x() + dx, p.y() + dy);
        match self {
            Self::Line { p0, p1 } => Self::Line {
                p0: shift(*p0),
                p1: shift(*p1),
            },
            Self::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => Self::Arc {
                center: shift(*center),
                radius: *radius,
                start_angle: *start_angle,
                end_angle: *end_angle,
            },
            Self::Spline { control } => Self::Spline {
                control: control.map(shift),
            },
            Self::Sketch { points } => Self::Sketch {
                points: points.iter().copied().map(shift).collect(),
            },
            Self::Point { at } => Self::Point { at: shift(*at) },
        }
    }

    /// Adaptive Bezier display/export samples, or the retained sketch points.
    pub fn stroke_points(&self, tolerance: f64) -> Vec<Coordinate> {
        self.stroke_points_with_limits(tolerance, 8192, 16)
    }

    /// Like stroke_points, with lower limits for transient paste previews.
    pub(crate) fn stroke_points_with_limits(
        &self,
        tolerance: f64,
        arc_steps: usize,
        spline_depth: u8,
    ) -> Vec<Coordinate> {
        let Self::Spline { control } = self else {
            return match self {
                Self::Line { p0, p1 } => vec![*p0, *p1],
                Self::Arc {
                    center,
                    radius,
                    start_angle,
                    end_angle,
                } => {
                    let step = (2.0
                        * (1.0 - tolerance.max(0.0001) / radius.abs().max(0.0001))
                            .clamp(-1.0, 1.0)
                            .acos())
                    .max(0.001);
                    let count = ((end_angle - start_angle).abs() / step)
                        .ceil()
                        .clamp(8.0, arc_steps as f64) as usize;
                    (0..=count)
                        .map(|i| {
                            let angle =
                                start_angle + (end_angle - start_angle) * i as f64 / count as f64;
                            Coordinate::new(
                                center.x() + radius * angle.cos(),
                                center.y() + radius * angle.sin(),
                            )
                        })
                        .collect()
                }
                Self::Sketch { points } => points.clone(),
                Self::Point { at } => vec![*at],
                Self::Spline { .. } => unreachable!(),
            };
        };
        fn subdivide(c: [Coordinate; 4], tolerance: f64, remaining: u8, out: &mut Vec<Coordinate>) {
            let distance = |p: Coordinate| {
                let dx = c[3].x() - c[0].x();
                let dy = c[3].y() - c[0].y();
                let length = dx.hypot(dy);
                if length < 1e-12 {
                    (p.x() - c[0].x()).hypot(p.y() - c[0].y())
                } else {
                    let t = (((p.x() - c[0].x()) * dx + (p.y() - c[0].y()) * dy)
                        / (length * length))
                        .clamp(0.0, 1.0);
                    (p.x() - c[0].x() - t * dx).hypot(p.y() - c[0].y() - t * dy)
                }
            };
            if remaining == 0 || distance(c[1]).max(distance(c[2])) <= tolerance {
                out.push(c[3]);
                return;
            }
            let mid = |a: Coordinate, b: Coordinate| {
                Coordinate::new(a.x() * 0.5 + b.x() * 0.5, a.y() * 0.5 + b.y() * 0.5)
            };
            let a = mid(c[0], c[1]);
            let b = mid(c[1], c[2]);
            let d = mid(c[2], c[3]);
            let e = mid(a, b);
            let f = mid(b, d);
            let g = mid(e, f);
            subdivide([c[0], a, e, g], tolerance, remaining - 1, out);
            subdivide([g, f, d, c[3]], tolerance, remaining - 1, out);
        }
        let mut points = vec![control[0]];
        subdivide(*control, tolerance.max(0.001), spline_depth, &mut points);
        points
    }
}

/// Finds extrema on a normalized axis so huge finite controls do not overflow
/// the derivative coefficients or their discriminant during a bounds check.
pub(super) fn cubic_extrema_times(controls: [f64; 4]) -> [f64; 2] {
    let scale = controls.into_iter().map(f64::abs).fold(0.0, f64::max);
    if scale == 0.0 {
        return [0.0; 2];
    }
    let [p0, p1, p2, p3] = controls.map(|value| value / scale);
    let (d0, d1, d2) = (p1 - p0, p2 - p1, p3 - p2);
    let (a, b, c) = (d0 - 2.0 * d1 + d2, d1 - d0, d0);
    if a == 0.0 {
        return [if b == 0.0 { 0.0 } else { -c / (2.0 * b) }, 0.0];
    }
    let discriminant = b.mul_add(b, -a * c);
    if discriminant < 0.0 {
        return [0.0; 2];
    }
    let q = -b - discriminant.sqrt().copysign(b);
    if q == 0.0 { [0.0; 2] } else { [q / a, c / q] }
}

/// Why `PatternTile::try_add`/`try_resize` refused an operation.
#[derive(Clone, Debug, PartialEq)]
pub enum PatternEditError {
    /// The geometry (or, for a resize, existing geometry after the resize)
    /// would lie outside `[0, width] x [0, height]`.
    OutOfBounds,
    /// A resize target was too small to hold even one unit step (see
    /// `resize::snap_length`).
    TooSmall,
}

/// A rectangular pattern tile: size plus the drawn geometry inside it.
/// Starts square (decision: "A new pattern starts as a square").
#[derive(Clone, Debug, PartialEq)]
pub struct PatternTile {
    /// Tile width, mm.
    pub width: f64,
    /// Tile height, mm.
    pub height: f64,
    /// Drawn geometry, tile-local coordinates. Invariant, enforced by
    /// `try_add`/`try_resize` (never by direct field mutation, which is why
    /// this is intentionally not `pub` -- see `elements()`/`try_add`):
    /// every element lies within `[0, width] x [0, height]`.
    elements: Vec<TileElement>,
    styles: Vec<crate::model::line_pattern::LinePattern>,
}

impl PatternTile {
    /// A new square tile, `size_mm` on each side.
    pub fn new_square(size_mm: f64) -> Self {
        Self::new_rectangular(size_mm, size_mm)
    }

    /// A new empty tile with independently specified dimensions.
    ///
    /// This also restores persisted Pattern Editor geometry when the user
    /// resized only one edge of the tile.
    pub fn new_rectangular(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            elements: Vec::new(),
            styles: Vec::new(),
        }
    }

    pub fn elements(&self) -> &[TileElement] {
        &self.elements
    }

    /// Frozen per-primitive style; missing legacy entries are Continuous.
    pub fn style(&self, index: usize) -> crate::model::line_pattern::LinePattern {
        self.styles
            .get(index)
            .cloned()
            .unwrap_or_else(crate::model::line_pattern::LinePattern::continuous)
    }

    /// Changes only the chosen primitive, keeping creation style separate.
    pub fn set_style(&mut self, index: usize, style: crate::model::line_pattern::LinePattern) {
        if index < self.elements.len() {
            self.styles.resize_with(
                self.elements.len(),
                crate::model::line_pattern::LinePattern::continuous,
            );
            self.styles[index] = style;
        }
    }

    /// Drawn dash runs in tile-local millimetres; phase continues across curve samples.
    /// Embedded text/shape marks are added by the renderer's existing stamp engine.
    pub fn stroke_segments(&self, index: usize, tolerance: f64) -> Vec<(Coordinate, Coordinate)> {
        use crate::model::line_pattern::LinePatternElement;
        let Some(element) = self.elements.get(index) else {
            return Vec::new();
        };
        let points = element.stroke_points(tolerance);
        let style = self.style(index);
        if style.elements.is_empty() {
            return points.windows(2).map(|p| (p[0], p[1])).collect();
        }
        let runs: Vec<(bool, f64)> = style
            .elements
            .iter()
            .map(|e| match e {
                LinePatternElement::Dash { length_mm } => (true, length_mm.abs()),
                LinePatternElement::Dot => (true, 0.01),
                LinePatternElement::Space { length_mm }
                | LinePatternElement::Text { length_mm, .. }
                | LinePatternElement::Shape { length_mm, .. } => (false, length_mm.abs()),
            })
            .collect();
        let period: f64 = runs.iter().map(|r| r.1).sum();
        if !period.is_finite() || period < 1e-9 {
            return points.windows(2).map(|p| (p[0], p[1])).collect();
        }
        let runs: Vec<_> = runs.into_iter().filter(|r| r.1 > 1e-9).collect();
        if runs.is_empty() {
            return points.windows(2).map(|p| (p[0], p[1])).collect();
        }
        let mut phase = 0usize;
        let mut remaining = runs[0].1;
        let mut out = Vec::new();
        let mut steps = 0usize;
        for pair in points.windows(2) {
            let length = pair[0].distance_to(&pair[1]);
            if length < 1e-12 {
                continue;
            }
            let at = |d: f64| {
                Coordinate::new(
                    pair[0].x() + (pair[1].x() - pair[0].x()) * d / length,
                    pair[0].y() + (pair[1].y() - pair[0].y()) * d / length,
                )
            };
            let mut d = 0.0;
            while d < length - 1e-12 {
                // Match the renderer's bounded dash work: pathological imported
                // styles fall back to a continuous stroke instead of freezing editing.
                steps += 1;
                if steps > 4096 {
                    return points.windows(2).map(|p| (p[0], p[1])).collect();
                }
                let step = remaining.min(length - d);
                if runs[phase].0 {
                    out.push((at(d), at(d + step)));
                }
                d += step;
                remaining -= step;
                if remaining < 1e-12 {
                    phase = (phase + 1) % runs.len();
                    remaining = runs[phase].1;
                }
            }
        }
        out
    }

    /// Whether `point` lies within the tile bounds, inclusive of the
    /// boundary itself (within `BOUNDARY_EPSILON_MM`).
    pub fn contains(&self, point: Coordinate) -> bool {
        point.x() >= -BOUNDARY_EPSILON_MM
            && point.x() <= self.width + BOUNDARY_EPSILON_MM
            && point.y() >= -BOUNDARY_EPSILON_MM
            && point.y() <= self.height + BOUNDARY_EPSILON_MM
    }

    /// Adds `element` to the tile, or refuses it.
    ///
    /// **Decision (task item 1): reject, don't clip.** Geometry that would
    /// extend past the boundary is refused outright rather than silently
    /// truncated. Reasoning: a clip performed inside this API is a lossy,
    /// one-way transformation the caller didn't ask for and can't undo --
    /// the segment the user thought they drew is not the segment that ends
    /// up in the tile. Rejecting keeps the invariant ("every element is
    /// fully inside the tile") enforced at a single choke point with no
    /// silent data loss, and pushes the *visual* clip-as-you-draw behavior
    /// (item 3's "geometry snaps/sticks to the boundary") up to the caller,
    /// which already has to do live boundary-crossing math for the
    /// highlighted-dot preview and is better placed to clip an
    /// in-progress drag to the boundary *before* calling `try_add` with the
    /// final, already-legal element. This mirrors item 2's resize decision
    /// (reject over clip) for the same reason: one invariant, one rationale,
    /// applied consistently.
    pub fn try_add(&mut self, element: TileElement) -> Result<(), PatternEditError> {
        if matches!(&element,TileElement::Spline{control} if control.iter().any(|p|!p.x().is_finite()||!p.y().is_finite()))
        {
            return Err(PatternEditError::OutOfBounds);
        }
        if matches!(&element, TileElement::Arc { radius,start_angle,end_angle,.. } if !radius.is_finite() || *radius<=0.0 || !start_angle.is_finite() || !end_angle.is_finite())
        {
            return Err(PatternEditError::OutOfBounds);
        }
        // A point on or outside the edge is refused: on the edge it would be
        // drawn twice (once per neighbouring tile).
        if let TileElement::Point { at } = &element {
            let eps = BOUNDARY_EPSILON_MM;
            if !at.x().is_finite()
                || !at.y().is_finite()
                || at.x() <= eps
                || at.y() <= eps
                || at.x() >= self.width - eps
                || at.y() >= self.height - eps
            {
                return Err(PatternEditError::OutOfBounds);
            }
        }
        if element
            .boundary_check_samples()
            .iter()
            .any(|p| !p.x().is_finite() || !p.y().is_finite() || !self.contains(*p))
        {
            return Err(PatternEditError::OutOfBounds);
        }
        self.elements.push(element);
        self.styles
            .push(crate::model::line_pattern::LinePattern::continuous());
        Ok(())
    }

    /// Removes the element at `index`, if present.
    pub fn remove(&mut self, index: usize) -> Option<TileElement> {
        if index < self.elements.len() {
            self.styles.remove(index);
            Some(self.elements.remove(index))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitive_styles_keep_curve_dash_phase_and_copy_resize_metadata() {
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Sketch {
            points: vec![
                Coordinate::new(10.0, 10.0),
                Coordinate::new(12.0, 10.0),
                Coordinate::new(20.0, 10.0),
            ],
        })
        .unwrap();
        let style = crate::model::line_pattern::LinePattern {
            name: "Custom".into(),
            description: String::new(),
            builtin: false,
            elements: vec![
                crate::model::line_pattern::LinePatternElement::Dash { length_mm: 3.0 },
                crate::model::line_pattern::LinePatternElement::Space { length_mm: 2.0 },
            ],
            meta: Default::default(),
        };
        tile.set_style(0, style.clone());
        let runs = tile.stroke_segments(0, 0.01);
        assert_eq!(runs[1].1, Coordinate::new(13.0, 10.0));
        assert_eq!(runs[2].0, Coordinate::new(15.0, 10.0));
        let copied = super::super::modify::apply(
            &tile,
            0,
            super::super::modify::Modification::Move {
                delta: Coordinate::new(0.0, 10.0),
            },
            true,
        )
        .unwrap();
        assert_eq!(copied.style(1), style);
    }

    #[test]
    fn cubic_containment_checks_actual_extrema_and_rejects_nonfinite_controls() {
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Spline {
            control: [
                Coordinate::new(10.0, 50.0),
                Coordinate::new(-10.0, 60.0),
                Coordinate::new(110.0, 60.0),
                Coordinate::new(90.0, 50.0),
            ],
        })
        .unwrap();
        assert!(
            tile.try_add(TileElement::Spline {
                control: [
                    Coordinate::new(10.0, 50.0),
                    Coordinate::new(f64::NAN, 60.0),
                    Coordinate::new(20.0, 60.0),
                    Coordinate::new(90.0, 50.0)
                ]
            })
            .is_err()
        );
    }

    #[test]
    fn circle_extrema_cannot_leak_between_containment_samples() {
        let mut tile = PatternTile::new_square(20.0);
        assert_eq!(
            tile.try_add(TileElement::Arc {
                center: Coordinate::new(10.0, 9.99),
                radius: 10.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::TAU
            }),
            Err(PatternEditError::OutOfBounds)
        );
        let circle = TileElement::Arc {
            center: Coordinate::new(10.0, 10.0),
            radius: 0.01,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        };
        assert!(circle.stroke_points(10.0).len() >= 9);
    }

    #[test]
    fn spline_samples_keep_endpoints_and_collinear_turnbacks() {
        let control = [
            Coordinate::new(10.0, 10.0),
            Coordinate::new(80.0, 10.0),
            Coordinate::new(80.0, 10.0),
            Coordinate::new(20.0, 10.0),
        ];
        let element = TileElement::Spline { control };
        let points = element.stroke_points(0.01);
        assert_eq!(points.first(), Some(&control[0]));
        assert_eq!(points.last(), Some(&control[3]));
        assert!(points.iter().any(|point| point.x() > 50.0));
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(element).unwrap();
        assert_eq!(
            tile.try_add(TileElement::Sketch {
                points: vec![Coordinate::new(f64::NAN, 0.0)]
            }),
            Err(PatternEditError::OutOfBounds)
        );
    }

    #[test]
    fn point_must_be_strictly_inside_and_has_no_endpoints() {
        let mut tile = PatternTile::new_square(10.0);
        let p = |x, y| TileElement::Point {
            at: Coordinate::new(x, y),
        };
        assert!(tile.try_add(p(5.0, 5.0)).is_ok());
        for (x, y) in [
            (0.0, 5.0),
            (10.0, 5.0),
            (5.0, 0.0),
            (5.0, 10.0),
            (11.0, 5.0),
        ] {
            assert_eq!(tile.try_add(p(x, y)), Err(PatternEditError::OutOfBounds));
        }
        assert_eq!(
            tile.try_add(p(f64::NAN, 5.0)),
            Err(PatternEditError::OutOfBounds)
        );
        assert_eq!(tile.elements().len(), 1);
        assert_eq!(p(5.0, 5.0).endpoints(), None);
        assert_eq!(p(5.0, 5.0).translated(1.0, 2.0), p(6.0, 7.0));
        assert!(tile.stroke_segments(0, 0.01).is_empty());
    }

    #[test]
    fn new_square_starts_with_no_geometry() {
        let tile = PatternTile::new_square(10.0);
        assert_eq!(tile.width, 10.0);
        assert_eq!(tile.height, 10.0);
        assert!(tile.elements().is_empty());
    }

    #[test]
    fn try_add_accepts_a_fully_interior_line() {
        let mut tile = PatternTile::new_square(10.0);
        let result = tile.try_add(TileElement::Line {
            p0: Coordinate::new(1.0, 1.0),
            p1: Coordinate::new(9.0, 9.0),
        });
        assert!(result.is_ok());
        assert_eq!(tile.elements().len(), 1);
    }

    #[test]
    fn try_add_accepts_a_line_touching_the_boundary() {
        let mut tile = PatternTile::new_square(10.0);
        let result = tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 5.0),
            p1: Coordinate::new(10.0, 5.0),
        });
        assert!(result.is_ok());
    }

    #[test]
    fn try_add_rejects_a_line_past_the_boundary() {
        let mut tile = PatternTile::new_square(10.0);
        let result = tile.try_add(TileElement::Line {
            p0: Coordinate::new(1.0, 1.0),
            p1: Coordinate::new(11.0, 1.0),
        });
        assert_eq!(result, Err(PatternEditError::OutOfBounds));
        assert!(tile.elements().is_empty());
    }

    #[test]
    fn try_add_rejects_an_arc_that_bulges_past_the_boundary_between_its_endpoints() {
        let mut tile = PatternTile::new_square(10.0);
        // Both endpoints are inside, but the arc bulges out past x=10 at its
        // midpoint -- must be caught by the interior samples, not just the
        // two endpoints.
        let result = tile.try_add(TileElement::Arc {
            center: Coordinate::new(9.5, 5.0),
            radius: 3.0,
            start_angle: std::f64::consts::PI * 0.75,
            end_angle: -std::f64::consts::PI * 0.75,
        });
        assert_eq!(result, Err(PatternEditError::OutOfBounds));
    }

    #[test]
    fn try_add_accepts_a_full_circle_wholly_inside() {
        let mut tile = PatternTile::new_square(10.0);
        let result = tile.try_add(TileElement::Arc {
            center: Coordinate::new(5.0, 5.0),
            radius: 2.0,
            start_angle: 0.0,
            end_angle: 2.0 * std::f64::consts::PI,
        });
        assert!(result.is_ok());
    }

    #[test]
    fn remove_drops_the_indexed_element() {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(1.0, 1.0),
        })
        .unwrap();
        assert!(tile.remove(0).is_some());
        assert!(tile.elements().is_empty());
        assert!(tile.remove(0).is_none());
    }
}
