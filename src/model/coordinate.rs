//! The kit's coordinate type is `spatial_geometry::Coordinate`.
//!
//! The kit used to carry its own copy (plain `f64` fields, no glam) and mirrored
//! geometry functions, kept identical to SpatialDrawingBoard's `sdb_geometry` by
//! a parity test. Both now come from the shared SpatialGeometry crate, so there
//! is one type and nothing to keep in sync.

pub use spatial_geometry::Coordinate;
