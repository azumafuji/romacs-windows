//! Exact conversion between binary floats, native timestamps and Lisp ticks.
use super::{Fault, time_value::{invalid_time, time_overflow}};

/// A timestamp must fit signed `time_t`. The positive bound is exclusive.
pub(super) fn timestamp_parts(n: f64) -> Result<(i64, i32), Fault> {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if n.is_nan() { return Err(invalid_time()); }
    if !(-LIMIT..LIMIT).contains(&n) { return Err(time_overflow()); }
    Ok(crate::numbers::binary_parts(n))
}

/// A signed 53-bit significand times 10^9 fits in i128. The arithmetic
/// shift floors even the smallest negative subnormal to -1 nanosecond.
pub(super) fn timestamp_nanos(n: f64) -> Result<i128, Fault> {
    let (mantissa, power) = timestamp_parts(n)?;
    let numerator = i128::from(mantissa) * 1_000_000_000;
    Ok(if power >= 0 { numerator << power } else { numerator >> (-power).min(127) })
}

/// Keep all the binary precision for `time-convert` and `decode-time`.
pub(super) fn float_ticks((mantissa, power): (i64, i32)) -> (num_bigint::BigInt, num_bigint::BigInt) {
    use num_bigint::BigInt;
    let ticks = BigInt::from(mantissa);
    if power < 0 {
        (ticks, BigInt::from(1) << power.unsigned_abs())
    } else {
        (ticks << power.unsigned_abs(), BigInt::from(1))
    }
}
// GNU frac_to_double rounds the exact ratio, not two rounded integer casts.
pub(super) fn stamp_float(ticks: i128, hz: i128) -> f64 {
    let (n, d) = (ticks.unsigned_abs(), hz.unsigned_abs());
    let magnitude = ratio_in_words(n, d).unwrap_or_else(|| ratio_in_bignums(n, d));
    if ticks < 0 { -magnitude } else { magnitude }
}

/// How far N is shifted left for N / D to be a 53-bit integer, or D, when
/// negative, given their bit lengths and whether N is BELOW D's power.
fn significand_shift(n_bits: u64, d_bits: u64, below: impl FnOnce(i64) -> bool) -> i64 {
    let exponent = i64::try_from(n_bits).unwrap_or(i64::MAX) - i64::try_from(d_bits).unwrap_or(i64::MAX);
    52 - (exponent - i64::from(below(exponent)))
}

/// The 53-bit QUOTIENT of N shifted by SHIFT, rounded half to even by how its
/// remainder doubled compares with the divisor, and scaled back.
fn round_ratio(quotient: u64, twice: std::cmp::Ordering, shift: i64) -> f64 {
    let up = twice.is_gt() || (twice.is_eq() && quotient & 1 != 0);
    // 2^-SHIFT: a ratio of 128-bit words shifts by at most 180.
    let scale = f64::from_bits((1023 - shift).cast_unsigned() << 52);
    let significand = (quotient + u64::from(up)).cast_signed();
    crate::numbers::bignum_ops::NumRef::Fix(significand).to_f64() * scale
}

/// N / D, D positive, as GNU rounds it, while the shifted operands fit in
/// 128 bits: a time of any current stamp does.
pub(super) fn ratio_in_words(n: u128, d: u128) -> Option<f64> {
    if n == 0 { return Some(0.0); }
    let bits = |v: u128| u128::BITS - v.leading_zeros();
    let shift = significand_shift(bits(n).into(), bits(d).into(), |exponent| {
        if exponent >= 0 { n < d << exponent } else { n << -exponent < d }
    });
    // N and D both keep a spare bit, for the remainder doubled.
    let (n, d) = if shift >= 0 {
        (if u32::try_from(shift).ok()? > n.leading_zeros().checked_sub(1)? { return None } else { n << shift }, d)
    } else {
        (n, if u32::try_from(-shift).ok()? > d.leading_zeros().checked_sub(1)? { return None } else { d << -shift })
    };
    let q = n / d;
    let r = n - q * d;
    Some(round_ratio(u64::try_from(q).ok()?, (r << 1).cmp(&d), shift))
}

/// `ratio_in_words` for what does not fit.
pub(super) fn ratio_in_bignums(n: u128, d: u128) -> f64 {
    use num_bigint::BigUint;
    if n == 0 { return 0.0; }
    let (n, d) = (BigUint::from(n), BigUint::from(d));
    let shift = significand_shift(n.bits(), d.bits(), |exponent| {
        if exponent >= 0 { n < (&d << exponent.unsigned_abs()) } else { (&n << exponent.unsigned_abs()) < d }
    });
    let (n, d) = if shift >= 0 { (n << shift.unsigned_abs(), d) } else { (n, d << shift.unsigned_abs()) };
    let quotient: u64 = (&n / &d).try_into().expect("53-bit time significand");
    round_ratio(quotient, ((n % &d) << 1usize).cmp(&d), shift)
}
