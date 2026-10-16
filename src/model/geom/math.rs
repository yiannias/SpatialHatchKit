//! Mirror of sdb_geometry::math (only `approx_zero`); kept bit-identical by sdb_geometry's kit_parity tests. Change both or neither.

/// True when `a` is within `tol` of zero.
pub fn approx_zero(a: f64, tol: f64) -> bool {
    a.abs() <= tol
}
