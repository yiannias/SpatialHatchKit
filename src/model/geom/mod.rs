//! Geometry primitives the pattern editor needs, mirrored from `sdb_geometry`.
//!
//! The kit must not depend on any app crate, so these are copies. Each file
//! says which `sdb_geometry` file it mirrors; `sdb_geometry`'s `kit_parity`
//! tests keep them bit-identical. Change both or neither.

pub mod angle_snap;
pub mod intersection;
pub mod math;
pub mod trim;
pub mod vector;

pub use angle_snap::{angular_distance, soft_snap_angle};
pub use trim::{
    Boundary, angle_in_arc_range, arc_boundary_intersections, line_boundary_intersections,
};
pub use vector::Vector2;
