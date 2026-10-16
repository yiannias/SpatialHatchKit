//! Mirror of sdb_geometry::vector (only the components `ray_circle` reads); kept bit-identical by sdb_geometry's kit_parity tests. Change both or neither.

/// A 2D direction vector.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vector2 {
    x: f64,
    y: f64,
}

impl Vector2 {
    /// Creates a vector from its components.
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
}
