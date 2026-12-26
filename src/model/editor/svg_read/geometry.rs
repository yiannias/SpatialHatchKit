use super::{MAX_ELEMENTS, Result, SvgReadError, TileElement, finite, radians};
use crate::model::Coordinate;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::ops::{Add, Mul, Sub};

const LINE_EPSILON_MM: f64 = 1e-9;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct P {
    pub x: f64,
    pub y: f64,
}

impl P {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn checked(self) -> Result<Self> {
        finite(self.x)?;
        finite(self.y)?;
        Ok(self)
    }

    fn coordinate(self) -> Coordinate {
        Coordinate::new(self.x, self.y)
    }

    fn from_coordinate(p: Coordinate) -> Self {
        Self::new(p.x(), p.y())
    }

    fn norm(self) -> f64 {
        self.x.hypot(self.y)
    }

    fn unit_at(angle: f64) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self::new(cos, sin)
    }
}

impl Add for P {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub for P {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f64> for P {
    type Output = Self;

    fn mul(self, rhs: f64) -> Self {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Affine {
    x: P,
    y: P,
    offset: P,
}

impl Affine {
    pub const IDENTITY: Self = Self::new(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);

    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self { x: P::new(a, b), y: P::new(c, d), offset: P::new(e, f) }
    }

    pub fn scale(x: f64, y: f64) -> Self {
        Self::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }

    pub fn translate(offset: P) -> Self {
        Self { offset, ..Self::IDENTITY }
    }

    pub fn rotate(angle: f64) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self::new(cos, sin, -sin, cos, 0.0, 0.0)
    }

    fn vector(self, p: P) -> P {
        self.x * p.x + self.y * p.y
    }

    fn point(self, p: P) -> Result<P> {
        (self.vector(p.checked()?) + self.offset).checked()
    }

    /// The transform on the right acts first, as in an SVG transform list.
    pub fn then(self, inner: Self) -> Result<Self> {
        Ok(Self {
            x: self.vector(inner.x).checked()?,
            y: self.vector(inner.y).checked()?,
            offset: self.point(inner.offset)?,
        })
    }
}

#[derive(Default)]
pub(super) struct Geometry {
    elements: Vec<TileElement>,
    bounds: Option<(P, P)>,
}

impl Geometry {
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    pub fn checkpoint(&self) -> (usize, Option<(P, P)>) {
        (self.len(), self.bounds)
    }

    pub fn rollback(&mut self, (len, bounds): (usize, Option<(P, P)>)) {
        self.elements.truncate(len);
        self.bounds = bounds;
    }

    fn push(&mut self, element: TileElement) -> Result<()> {
        if self.len() >= MAX_ELEMENTS {
            return Err(SvgReadError::TooManyElements);
        }
        visit_extrema(&element, |p| {
            let p = p.checked()?;
            self.bounds = Some(match self.bounds {
                Some((min, max)) => (
                    P::new(min.x.min(p.x), min.y.min(p.y)),
                    P::new(max.x.max(p.x), max.y.max(p.y)),
                ),
                None => (p, p),
            });
            Ok(())
        })?;
        self.elements.push(element);
        Ok(())
    }

    pub fn finish(mut self, normalize: bool) -> Result<Vec<TileElement>> {
        if let Some((min, max)) = self.bounds.filter(|_| normalize) {
            (max - min).checked()?;
            for element in &mut self.elements {
                *element = element.translated(-min.x, -min.y);
                match element {
                    TileElement::Arc { center, .. } => {
                        P::from_coordinate(*center).checked()?;
                    }
                    TileElement::Spline { control } => {
                        for p in *control {
                            P::from_coordinate(p).checked()?;
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(self.elements)
    }

    pub fn point(&mut self, map: Affine, at: P) -> Result<()> {
        self.push(TileElement::Point { at: map.point(at)?.coordinate() })
    }

    pub fn line(&mut self, map: Affine, start: P, end: P) -> Result<()> {
        let (start, end) = (map.point(start)?, map.point(end)?);
        if (end - start).norm() > LINE_EPSILON_MM {
            self.push(TileElement::Line { p0: start.coordinate(), p1: end.coordinate() })?;
        }
        Ok(())
    }

    pub fn cubic(&mut self, map: Affine, control: [P; 4]) -> Result<()> {
        let [a, b, c, d] = control;
        self.mapped_cubic([map.point(a)?, map.point(b)?, map.point(c)?, map.point(d)?])
    }

    fn mapped_cubic(&mut self, control: [P; 4]) -> Result<()> {
        for point in control {
            point.checked()?;
        }
        if control[1..].iter().any(|p| *p != control[0]) {
            self.push(TileElement::Spline { control: control.map(P::coordinate) })?;
        }
        Ok(())
    }

    pub fn ellipse(&mut self, map: Affine, center: P, radii: P) -> Result<()> {
        check_dimensions(radii, "ellipse radius")?;
        if radii.x == 0.0 || radii.y == 0.0 {
            return Ok(());
        }
        self.elliptic_span(map, EllipticSpan::new(center, radii, 0.0, 0.0, TAU), None)
    }

    pub fn rect(&mut self, map: Affine, origin: P, size: P, radii: P) -> Result<()> {
        check_dimensions(size, "rectangle dimensions")?;
        check_dimensions(radii, "rectangle corner radius")?;
        if size.x == 0.0 || size.y == 0.0 {
            return Ok(());
        }
        let far = (origin + size).checked()?;
        let [left, top, right, bottom] = [origin.x, origin.y, far.x, far.y];
        let radii = P::new(radii.x.min(size.x * 0.5), radii.y.min(size.y * 0.5));
        if radii.x == 0.0 || radii.y == 0.0 {
            let corners = [origin, P::new(right, top), far, P::new(left, bottom), origin];
            for pair in corners.windows(2) {
                self.line(map, pair[0], pair[1])?;
            }
            return Ok(());
        }
        let rx = radii.x;
        let ry = radii.y;
        let sides = [
            (P::new(left + rx, top), P::new(right - rx, top), P::new(right - rx, top + ry)),
            (P::new(right, top + ry), P::new(right, bottom - ry), P::new(right - rx, bottom - ry)),
            (P::new(right - rx, bottom), P::new(left + rx, bottom), P::new(left + rx, bottom - ry)),
            (P::new(left, bottom - ry), P::new(left, top + ry), P::new(left + rx, top + ry)),
        ];
        for (index, &(start, end, center)) in sides.iter().enumerate() {
            self.line(map, start, end)?;
            let angle = (index as f64 - 1.0) * FRAC_PI_2;
            let next_start = sides[(index + 1) % sides.len()].0;
            self.elliptic_span(
                map,
                EllipticSpan::new(center, radii, 0.0, angle, FRAC_PI_2),
                Some((end, next_start)),
            )?;
        }
        Ok(())
    }

    pub fn endpoint_arc(&mut self, map: Affine, start: P, end: P, arc: ArcArguments) -> Result<()> {
        if start.checked()? == end.checked()? {
            return Ok(());
        }
        let mut radii = P::new(arc.radii.x.abs(), arc.radii.y.abs());
        if radii.x == 0.0 || radii.y == 0.0 {
            return self.line(map, start, end);
        }
        let rotation = radians(arc.rotation);
        let half_chord = Affine::rotate(-rotation).vector(start * 0.5 - end * 0.5);
        let chord = P::new(half_chord.x / radii.x, half_chord.y / radii.y);
        let norm = finite(chord.norm())?;
        if norm == 0.0 {
            // Distinct endpoints can still underflow when divided by huge radii.
            return Err(SvgReadError::Invalid("arc precision"));
        }
        let direction = P::new(chord.x / norm, chord.y / norm);
        let half = norm.min(1.0);
        if norm > 1.0 {
            radii = (radii * norm).checked()?;
        }
        // Work on the unit circle so the radius correction and flag choice
        // don't rely on products of squared SVG coordinates.
        let sign = if arc.large == arc.forward { -1.0 } else { 1.0 };
        let offset = P::new(direction.y, -direction.x) * (sign * ((1.0 - half) * (1.0 + half)).sqrt());
        let start_unit = direction * half - offset;
        let center = start * 0.5 + end * 0.5
            + Affine::rotate(rotation).vector(P::new(offset.x * radii.x, offset.y * radii.y));
        let minor = 2.0 * half.asin();
        let sweep = if arc.large { TAU - minor } else { minor };
        let sweep = if arc.forward { sweep } else { -sweep };
        let start_angle = start_unit.y.atan2(start_unit.x);
        self.elliptic_span(
            map,
            EllipticSpan::new(center, radii, rotation, start_angle, sweep),
            Some((start, end)),
        )
    }

    fn elliptic_span(&mut self, map: Affine, span: EllipticSpan, endpoints: Option<(P, P)>) -> Result<()> {
        let center = map.point(span.center)?;
        let u = map.vector(span.u).checked()?;
        let v = map.vector(span.v).checked()?;
        let (ru, rv) = (finite(u.norm())?, finite(v.norm())?);
        if ru == 0.0 && rv == 0.0 {
            return Ok(());
        }
        let at = |angle: f64| u * angle.cos() + v * angle.sin();
        if ru > 0.0 && rv > 0.0 && (ru - rv).abs() <= 1e-12 * ru.max(rv) {
            let a = P::new(u.x / ru, u.y / ru);
            let b = P::new(v.x / rv, v.y / rv);
            if (a.x * b.x + a.y * b.y).abs() <= 1e-12 {
                let sweep = span.sweep.abs();
                let start_angle = if sweep == TAU {
                    0.0
                } else {
                    let forward = (a.x * b.y - a.y * b.x).is_sign_positive() == span.sweep.is_sign_positive();
                    let angle = if forward { span.start } else { span.start + span.sweep };
                    let radial = a * angle.cos() + b * angle.sin();
                    radial.y.atan2(radial.x).rem_euclid(TAU)
                };
                let end_angle = start_angle + sweep;
                if end_angle > start_angle {
                    return self.push(TileElement::Arc {
                        center: center.coordinate(),
                        radius: ru,
                        start_angle,
                        end_angle,
                    });
                }
                // TileElement's full-circle convention cannot represent a
                // sweep that rounds to zero in its angular coordinate range.
            }
        }
        let derivative = |angle: f64| u * -angle.sin() + v * angle.cos();
        let pieces = (span.sweep.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
        let step = span.sweep / pieces as f64;
        let handle = 4.0 / 3.0 * (step / 4.0).tan();
        let exact = endpoints
            .map(|(start, end)| -> Result<_> { Ok((map.point(start)?, map.point(end)?)) })
            .transpose()?;
        let mut p0 = exact.map_or_else(|| center + at(span.start), |(start, _)| start);
        for index in 0..pieces {
            let a = span.start + step * index as f64;
            let b = span.start + step * (index + 1) as f64;
            let p3 = if index + 1 == pieces {
                exact.map_or_else(
                    || if span.sweep.abs() == TAU { center + at(span.start) } else { center + at(b) },
                    |(_, end)| end,
                )
            } else {
                center + at(b)
            };
            self.mapped_cubic([p0, p0 + derivative(a) * handle, p3 - derivative(b) * handle, p3])?;
            p0 = p3;
        }
        Ok(())
    }
}

fn check_dimensions(size: P, context: &'static str) -> Result<()> {
    if size.x < 0.0 || size.y < 0.0 {
        return Err(SvgReadError::Invalid(context));
    }
    Ok(())
}

pub(super) struct ArcArguments {
    pub radii: P,
    pub rotation: f64,
    pub large: bool,
    pub forward: bool,
}

struct EllipticSpan {
    center: P,
    u: P,
    v: P,
    start: f64,
    sweep: f64,
}

impl EllipticSpan {
    fn new(center: P, radii: P, rotation: f64, start: f64, sweep: f64) -> Self {
        let rotate = Affine::rotate(rotation);
        Self {
            center,
            u: rotate.vector(P::new(radii.x, 0.0)),
            v: rotate.vector(P::new(0.0, radii.y)),
            start,
            sweep,
        }
    }
}

fn visit_extrema(element: &TileElement, mut visit: impl FnMut(P) -> Result<()>) -> Result<()> {
    match element {
        TileElement::Point { at } => visit(P::from_coordinate(*at))?,
        TileElement::Line { p0, p1 } => {
            visit(P::from_coordinate(*p0))?;
            visit(P::from_coordinate(*p1))?;
        }
        TileElement::Sketch { points } => {
            for &p in points {
                visit(P::from_coordinate(p))?;
            }
        }
        TileElement::Arc { center, radius, start_angle, end_angle } => {
            let center = P::from_coordinate(*center);
            let at = |angle| center + P::unit_at(angle) * *radius;
            visit(at(*start_angle))?;
            visit(at(*end_angle))?;
            let sweep = end_angle - start_angle;
            for (index, axis) in [P::new(1.0, 0.0), P::new(0.0, 1.0), P::new(-1.0, 0.0), P::new(0.0, -1.0)].into_iter().enumerate() {
                let angle = FRAC_PI_2 * index as f64;
                if (angle - start_angle).rem_euclid(TAU) <= sweep {
                    visit(center + axis * *radius)?;
                }
            }
        }
        TileElement::Spline { control } => {
            let c = control.map(P::from_coordinate);
            visit(c[0])?;
            visit(c[3])?;
            for axis in [c.map(|p| p.x), c.map(|p| p.y)] {
                for t in extrema_times(axis) {
                    if t > 0.0 && t < 1.0 {
                        let mix = |a: P, b: P| a * (1.0 - t) + b * t;
                        let a = mix(c[0], c[1]);
                        let b = mix(c[1], c[2]);
                        let d = mix(c[2], c[3]);
                        visit(mix(mix(a, b), mix(b, d)))?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn extrema_times(controls: [f64; 4]) -> [f64; 2] {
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
