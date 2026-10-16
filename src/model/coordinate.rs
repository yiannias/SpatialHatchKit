use serde::{Deserialize, Serialize};
use std::ops::{Add, Mul, Neg, Sub};

/// A 2D coordinate using `f64` precision.
///
/// Mirrors `sdb_geometry::Coordinate`'s method names and semantics so code
/// moved out of SDB compiles unchanged. It uses plain fields rather than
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
    pub fn distance_to(&self, other: &Coordinate) -> f64 {
        (other.x - self.x).hypot(other.y - self.y)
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
    fn distance_to_matches_hypot() {
        let a = Coordinate::new(0.0, 0.0);
        let b = Coordinate::new(3.0, 4.0);
        assert_eq!(a.distance_to(&b), 5.0);
    }
}
