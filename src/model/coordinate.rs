use serde::{Deserialize, Serialize};
use std::ops::{Add, Div, Mul, Neg, Sub};

/// A 2D coordinate using `f64` precision.
///
/// Mirrors `sdb_geometry::Coordinate`'s method names and semantics; the
/// remaining `sdb_geometry` methods are added as the moved code needs them. It uses plain fields rather than
/// `glam::DVec2` because the kit must not take a glam dependency, and the
/// fields stay private so the representation can change without breaking users.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Coordinate {
    x: f64,
    y: f64,
}

impl Coordinate {
    /// Creates a coordinate from its components.
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// The x component.
    pub fn x(&self) -> f64 {
        self.x
    }

    /// The y component.
    pub fn y(&self) -> f64 {
        self.y
    }

    /// Euclidean distance to another coordinate.
    ///
    /// Uses sqrt of squares, not `hypot`, for bit-exact parity with `sdb_geometry` (glam).
    pub fn distance_to(&self, other: &Coordinate) -> f64 {
        let dx = other.x - self.x;
        let dy = other.y - self.y;
        (dx * dx + dy * dy).sqrt()
    }

    /// Angle from this coordinate to another, in radians.
    pub fn angle_to(&self, other: &Coordinate) -> f64 {
        (other.y() - self.y()).atan2(other.x() - self.x())
    }

    /// Linear interpolation between two coordinates.
    ///
    /// Same arithmetic as glam's `DVec2::lerp`: `self * (1 - t) + other * t`.
    pub fn lerp(&self, other: &Coordinate, t: f64) -> Coordinate {
        Coordinate::new(
            self.x * (1.0 - t) + other.x * t,
            self.y * (1.0 - t) + other.y * t,
        )
    }

    /// Rotate this coordinate around a center point by an angle in radians.
    pub fn rotate_around(&self, center: &Coordinate, angle: f64) -> Coordinate {
        let ox = self.x - center.x;
        let oy = self.y - center.y;
        let rx = ox * angle.cos() - oy * angle.sin();
        let ry = ox * angle.sin() + oy * angle.cos();
        Coordinate::new(center.x + rx, center.y + ry)
    }
}

impl Add for Coordinate {
    type Output = Self;
    fn add(self, rhs: Self) -> Self::Output {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub for Coordinate {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self::Output {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f64> for Coordinate {
    type Output = Self;
    fn mul(self, rhs: f64) -> Self::Output {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

impl Div<f64> for Coordinate {
    type Output = Self;
    fn div(self, rhs: f64) -> Self::Output {
        Self::new(self.x / rhs, self.y / rhs)
    }
}

impl Neg for Coordinate {
    type Output = Self;
    fn neg(self) -> Self::Output {
        Self::new(-self.x, -self.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_and_accessors() {
        let c = Coordinate::new(1.5, -2.0);
        assert_eq!(c.x(), 1.5);
        assert_eq!(c.y(), -2.0);
    }

    #[test]
    fn distance_to_matches_glam_formula() {
        let a = Coordinate::new(0.0, 0.0);
        let b = Coordinate::new(3.0, 4.0);
        assert_eq!(a.distance_to(&b), 5.0);
    }

    #[test]
    fn distance_to_is_bit_exact_with_sqrt_of_squares() {
        let cases: [((f64, f64), (f64, f64)); 2] =
            [((0.1, 0.2), (0.7, 0.9)), ((1e-3, 1e3), (-2.5e-4, 7.0))];
        for ((ax, ay), (bx, by)) in cases {
            let (dx, dy) = (bx - ax, by - ay);
            let expected = (dx * dx + dy * dy).sqrt();
            let got = Coordinate::new(ax, ay).distance_to(&Coordinate::new(bx, by));
            assert_eq!(got.to_bits(), expected.to_bits());
        }
    }
}
