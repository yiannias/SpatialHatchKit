//! Mirror of sdb_geometry::angle_snap; kept bit-identical by sdb_geometry's kit_parity tests. Change both or neither.
//!
//! Soft angle snapping: the cursor is captured only when within a small cone
//! of a designated angle, and moves freely otherwise.

use std::f64::consts::TAU;

/// Smallest absolute difference between two angles, radians, in `0..=PI`.
pub fn angular_distance(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(TAU);
    d.min(TAU - d)
}

/// The designated angle (of `designated`, radians) that `angle` is within
/// `cone` radians of, nearest first; `None` when it is outside every cone.
/// A non-positive `cone` never captures.
pub fn soft_snap_angle(angle: f64, designated: &[f64], cone: f64) -> Option<f64> {
    if cone <= 0.0 {
        return None;
    }
    designated
        .iter()
        .copied()
        .map(|d| (d, angular_distance(angle, d)))
        .filter(|&(_, diff)| diff <= cone)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(d, _)| d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_PI_4, PI};

    #[test]
    fn captures_only_inside_the_cone() {
        let designated = [0.0, FRAC_PI_4, PI / 2.0];
        let cone = 4.0_f64.to_radians();
        assert_eq!(
            soft_snap_angle(47.0_f64.to_radians(), &designated, cone),
            Some(FRAC_PI_4)
        );
        assert_eq!(
            soft_snap_angle(20.0_f64.to_radians(), &designated, cone),
            None
        );
    }

    #[test]
    fn wraps_around_the_circle() {
        let cone = 4.0_f64.to_radians();
        assert_eq!(
            soft_snap_angle(359.0_f64.to_radians(), &[0.0], cone),
            Some(0.0)
        );
        assert!((angular_distance(-0.1, TAU - 0.1)).abs() < 1e-12);
    }

    #[test]
    fn a_zero_cone_never_captures() {
        assert_eq!(soft_snap_angle(0.0, &[0.0], 0.0), None);
    }
}
