//! Conversions at the boundary between integral geometry and display coordinates.
//! An `f32` represents every integer through 2²⁴ in magnitude. Larger positions
//! and counts can round to the same coordinate as their neighbours.

/// An unsigned pixel extent or position in display coordinates.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "pixel extents use the precision of the display coordinates"
)]
pub fn of(n: u32) -> f32 {
    n as f32
}

/// A signed offset or glyph metric in display coordinates.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "display coordinates use the precision of f32"
)]
pub fn signed(n: i64) -> f32 {
    n as f32
}

/// A cell or glyph count for scaling by a display advance.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "scale counts at the precision of the glyph advance"
)]
pub fn count(n: usize) -> f32 {
    n as f32
}

/// Round a measurement to display precision. Overflow gives signed infinity.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the display protocol stores coordinates as f32"
)]
pub fn narrow(v: f64) -> f32 {
    v as f32
}

/// Round to the nearest pixel, breaking ties away from zero.
/// Saturate at the bounds of `i32` and map NaN to zero.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "whole pixels saturate at the signed coordinate limits"
)]
pub fn whole(v: f32) -> i32 {
    v.round() as i32
}

/// Round to the nearest cell, breaking ties upward for positive counts.
/// Negative counts and NaN give zero. Overflow gives `usize::MAX`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "cell counts are rounded and clamped at zero, then saturate at usize::MAX"
)]
pub fn cells(v: f32) -> usize {
    v.round().max(0.0) as usize
}

#[cfg(test)]
mod tests {
    use super::{cells, whole};

    #[test]
    fn halfway_pixels_and_cell_counts() {
        assert_eq!(whole(1.5), 2);
        assert_eq!(whole(-1.5), -2);
        assert_eq!(cells(1.5), 2);
        assert_eq!(cells(-1.5), 0);
    }

    #[test]
    fn nonfinite_coordinates_saturate_or_give_zero() {
        assert_eq!(whole(f32::INFINITY), i32::MAX);
        assert_eq!(whole(f32::NEG_INFINITY), i32::MIN);
        assert_eq!(whole(f32::NAN), 0);
        assert_eq!(cells(f32::INFINITY), usize::MAX);
        assert_eq!(cells(f32::NEG_INFINITY), 0);
        assert_eq!(cells(f32::NAN), 0);
    }
}
