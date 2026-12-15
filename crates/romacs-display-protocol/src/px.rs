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

/// A signed pixel offset for double-precision measurements such as tab
/// and stretch advances. Integers through 2⁵³ in magnitude are exact.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "use the precision of the layout formula before narrowing for display"
)]
pub fn signed64(n: i64) -> f64 {
    n as f64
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

/// Truncate a pixel extent to whole pixels, saturating at `u32::MAX`.
/// Negative extents and NaN give zero. Call `ceil` first to
/// include a partial pixel.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel extents truncate and saturate to the unsigned range"
)]
pub fn extent(value: f32) -> u32 {
    value as u32
}

/// As [`extent`], keeping double precision until the conversion to whole pixels.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel extents truncate and saturate to the unsigned range"
)]
pub fn extent64(value: f64) -> u32 {
    value as u32
}

/// Truncate a signed pixel measurement toward zero, saturating at the
/// bounds of `i64`. NaN gives zero.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "integer font metrics and offsets drop fractional pixels and saturate"
)]
pub fn truncate(value: f32) -> i64 {
    value as i64
}

/// As [`truncate`], retaining double precision for stretch and display metrics.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "integer font metrics and offsets drop fractional pixels and saturate"
)]
pub fn truncate64(value: f64) -> i64 {
    value as i64
}

/// Truncate a signed pixel position toward zero, retaining the precision of
/// the input until conversion. Saturate at the bounds of `i32`. NaN gives zero.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "pixel positions truncate and saturate at the signed coordinate limits"
)]
pub fn position(v: impl Into<f64>) -> i32 {
    v.into() as i32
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
    use super::{cells, extent, extent64, position, truncate, truncate64, whole};

    #[test]
    fn pixel_positions_truncate_without_losing_double_precision() {
        assert_eq!(position(3.75_f32), 3);
        assert_eq!(position(-3.75_f32), -3);
        assert_eq!(position(16_777_217.75_f64), 16_777_217);
        assert_eq!(position(-16_777_217.75_f64), -16_777_217);
        assert_eq!(position(f64::INFINITY), i32::MAX);
        assert_eq!(position(f64::NEG_INFINITY), i32::MIN);
        assert_eq!(position(f64::NAN), 0);
    }

    #[test]
    fn signed_measurements_truncate_toward_zero_and_saturate() {
        assert_eq!(truncate(3.75), 3);
        assert_eq!(truncate(-3.75), -3);
        assert_eq!(truncate(-0.75), 0);
        assert_eq!(truncate(f32::MAX), i64::MAX);
        assert_eq!(truncate(f32::MIN), i64::MIN);
        assert_eq!(truncate(f32::INFINITY), i64::MAX);
        assert_eq!(truncate(f32::NEG_INFINITY), i64::MIN);
        assert_eq!(truncate(f32::NAN), 0);
        assert_eq!(truncate64(16_777_217.75), 16_777_217);
        assert_eq!(truncate64(-16_777_217.75), -16_777_217);
        assert_eq!(truncate64(f64::INFINITY), i64::MAX);
        assert_eq!(truncate64(f64::NEG_INFINITY), i64::MIN);
        assert_eq!(truncate64(f64::NAN), 0);
    }

    #[test]
    fn extents_truncate_and_saturate_without_rounding() {
        for (value, expected) in [
            (1.75, 1),
            (-1.75, 0),
            (f32::NAN, 0),
            (f32::NEG_INFINITY, 0),
            (f32::INFINITY, u32::MAX),
            (f32::MAX, u32::MAX),
        ] {
            assert_eq!(extent(value), expected);
            assert_eq!(extent64(f64::from(value)), expected);
        }
        assert_eq!(extent64(16_777_217.75), 16_777_217);
        assert_eq!(extent64(f64::from(u32::MAX) - 0.25), u32::MAX - 1);
    }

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
