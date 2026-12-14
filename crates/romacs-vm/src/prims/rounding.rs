//! `floor`, `round`, `ceiling` and `truncate`, GNU `rounding_driver` (floatfns.c:404),
//! measured on the window journey: GNU's own `split-window` rounds a new
//! window's pixel size to a character multiple with `round`
//! (window.el:5846) and `window--min-size-1` uses `ceiling`.
//!
//! GNU divides exactly: a float operand is scaled to an integer
//! (`double_integer_scale`, `rescale_for_division`) and the quotient is an
//! mpz division, so `(round 1.5 0.5)` and `(ceiling 0.1 0.01)` see the exact
//! binary values, never a rounded float quotient. Romacs does the same with each
//! double as an odd integer times a power of two, in big integers; fixnums
//! divide directly.
use super::{Fault, Leaf, Out, Value};
use crate::numbers::bignum_ops::{self, Bignum, IntResult, NumRef};
use num_bigint::{BigInt, Sign};
use num_integer::Integer;

fn signal(cx: &mut Leaf<'_>, condition: &str) -> Fault {
    let condition = cx.intern(condition);
    Fault::Signal(condition, Value::NIL)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Floor,
    Ceiling,
    Round,
    Truncate,
}

/// A finite double as (odd-or-zero mantissa, exponent): D = M * 2^E.
fn decompose(d: f64) -> (BigInt, i32) {
    if d == 0.0 {
        return (BigInt::from(0), 0);
    }
    let bits = d.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = (bits & ((1 << 52) - 1)).cast_signed();
    let (mut m, mut e) = if exponent == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1 << 52), exponent - 1075)
    };
    while m & 1 == 0 {
        m >>= 1;
        e += 1;
    }
    (BigInt::from(if d < 0.0 { -m } else { m }), e)
}

fn round_away(mode: Mode, negative: bool, q: &BigInt, r: &BigInt, d: &BigInt) -> bool {
    if r.sign() == Sign::NoSign { return false; }
    match mode {
        Mode::Truncate => false,
        Mode::Floor => negative,
        Mode::Ceiling => !negative,
        Mode::Round => {
            let twice = r.magnitude() * 2u32;
            match twice.cmp(d.magnitude()) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Equal => q.bit(0),
                std::cmp::Ordering::Less => false,
            }
        }
    }
}

fn scaled(n: NumRef<'_>) -> (BigInt, i32) {
    match n {
        NumRef::Fix(i) => (BigInt::from(i), 0),
        NumRef::Big(i) => (i.to_bigint(), 0),
        NumRef::Float(x) => decompose(x),
    }
}

/// Scale to a common exponent before dividing, as in GNU's `rounding_driver`.
fn exact(n: NumRef<'_>, d: NumRef<'_>, mode: Mode) -> IntResult {
    let (mut n, ne) = scaled(n);
    let (mut d, de) = scaled(d);
    if ne > de { n <<= ne.abs_diff(de); }
    if de > ne { d <<= de.abs_diff(ne); }
    rounded_quotient(n, d, mode)
}

fn rounded_quotient(n: BigInt, d: BigInt, mode: Mode) -> IntResult {
    if mode == Mode::Truncate {
        return IntResult::from_bigint(n / d);
    }
    let (q, r) = n.div_rem(&d);
    let negative = (n.sign() == Sign::Minus) != (d.sign() == Sign::Minus);
    let rounded = if round_away(mode, negative, &q, &r, &d) {
        if negative { q - 1i64 } else { q + 1i64 }
    } else {
        q
    };
    IntResult::from_bigint(rounded)
}

fn round_i128(n: i128, d: i128, mode: Mode) -> i128 {
    let (q, r) = (n / d, n % d);
    match mode {
        Mode::Truncate => q,
        Mode::Floor => q - i128::from(r != 0 && (n < 0) != (d < 0)),
        Mode::Ceiling => q + i128::from(r != 0 && (n < 0) == (d < 0)),
        Mode::Round => {
            let abs_r = r.unsigned_abs();
            let abs_r1 = d.unsigned_abs() - abs_r;
            if abs_r1 < abs_r + u128::from((q & 1) != 0) {
                q + if (d < 0) == (r < 0) { 1 } else { -1 }
            } else {
                q
            }
        }
    }
}

fn round_big_big(n: &Bignum, d: &Bignum, mode: Mode) -> IntResult {
    let negative = n.is_negative() != d.is_negative();
    if mode != Mode::Round
        && let Some((q, rem_nonzero)) = bignum_ops::try_exact_small_quotient(n, d)
    {
        let signed = if negative { -i128::from(q) } else { i128::from(q) };
        let adjusted = match mode {
            Mode::Truncate => signed,
            Mode::Floor => signed - i128::from(rem_nonzero && negative),
            Mode::Ceiling => signed + i128::from(rem_nonzero && !negative),
            Mode::Round => unreachable!(),
        };
        return IntResult::from_i128(adjusted);
    }
    rounded_quotient(n.to_bigint(), d.to_bigint(), mode)
}

fn round_float(n: f64, mode: Mode) -> IntResult {
    let y = match mode {
        Mode::Round => n.round_ties_even(),
        Mode::Floor => n.floor(),
        Mode::Ceiling => n.ceil(),
        Mode::Truncate => n.trunc(),
    };
    if let Some(magnitude) = crate::numbers::exact_unsigned(y.abs()) {
        let n = i128::from(magnitude);
        return IntResult::from_i128(if y < 0.0 { -n } else { n });
    }
    // An integer with magnitude at least 2^64 has a positive binary exponent.
    let (mantissa, exponent) = decompose(y);
    IntResult::from_bigint(mantissa << exponent.unsigned_abs())
}

fn divide(n: NumRef<'_>, d: NumRef<'_>, mode: Mode) -> IntResult {
    match (n, d) {
        (NumRef::Fix(n), NumRef::Fix(d)) => {
            IntResult::from_i128(round_i128(i128::from(n), i128::from(d), mode))
        }
        (NumRef::Big(n), NumRef::Big(d)) => round_big_big(n, d, mode),
        (NumRef::Big(n), NumRef::Fix(1)) => IntResult::Big(n.clone()),
        (NumRef::Big(n), NumRef::Fix(-1)) => IntResult::from_bignum(n.negated()),
        (NumRef::Big(n), NumRef::Fix(d)) => {
            round_big_big(n, &Bignum::from_i128(i128::from(d)), mode)
        }
        (NumRef::Fix(n), NumRef::Big(d)) => {
            if let Some(d) = d.try_to_i128() {
                IntResult::from_i128(round_i128(i128::from(n), d, mode))
            } else {
                round_big_big(&Bignum::from_i128(i128::from(n)), d, mode)
            }
        }
        _ => exact(n, d, mode),
    }
}

fn driver(cx: &mut Leaf<'_>, arg: Value, divisor: Value, mode: Mode) -> Out {
    let n = cx.number(arg)?;
    if divisor == Value::NIL {
        let NumRef::Float(x) = n else { return Ok(arg) };
        if !x.is_finite() { return Err(signal(cx, "overflow-error")); }
        return Ok(cx.int_result(round_float(x, mode)));
    }
    let d = cx.number(divisor)?;
    let zero = match d {
        NumRef::Fix(i) => i == 0,
        NumRef::Float(y) => y == 0.0,
        NumRef::Big(b) => b.sign() == Sign::NoSign,
    };
    if zero { return Err(signal(cx, "arith-error")); }
    if matches!(n, NumRef::Float(x) if !x.is_finite())
        || matches!(d, NumRef::Float(y) if y.is_nan())
    {
        return Err(signal(cx, "overflow-error"));
    }
    if matches!(d, NumRef::Float(y) if y.is_infinite()) {
        return Ok(Value::expect_fixnum(0));
    }
    Ok(cx.int_result(divide(n, d, mode)))
}

defsubr! { name = "ceiling", gnu = "floatfns.c:524", effect = Pure,
fn ceiling(cx, arg: Value; optional divisor: Value) {
    driver(cx, arg, divisor, Mode::Ceiling)
}}

defsubr! { name = "round", gnu = "floatfns.c:542", effect = Pure,
fn round(cx, arg: Value; optional divisor: Value) {
    driver(cx, arg, divisor, Mode::Round)
}}

defsubr! { name = "truncate", gnu = "floatfns.c:559", effect = Pure,
fn truncate(cx, arg: Value; optional divisor: Value) {
    driver(cx, arg, divisor, Mode::Truncate)
}}

defsubr! { name = "floor", gnu = "floatfns.c:530", effect = Pure,
fn floor(cx, arg: Value; optional divisor: Value) {
    driver(cx, arg, divisor, Mode::Floor)
}}
