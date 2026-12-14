//! Numeric comparisons from GNU `src/data.c` (`arithcompare`, data.c:2718).
//!
//! GNU coerces a marker to its position, then compares a fixnum and a float
//! exactly: the fixnum is converted to a double, and a floating tie is broken
//! by comparing the integer values, so `(<= most-positive-fixnum 2.0e18...)`
//! never rounds a distinct integer into equality. NaN compares false.
//! `arithcompare_driver` (data.c:2856) stops at the first failing pair, so an
//! argument after it is never type-checked, and a single argument is not
//! checked at all.
use super::{Leaf, Out, Value};
use crate::numbers::bignum_ops::{IntRef, IntResult, NumRef};
use crate::prim::Fault;
use num_integer::Integer;
use std::cmp::Ordering;

const LT: u8 = 1;
const GT: u8 = 2;
const EQ: u8 = 4;

/// GNU `coerce_marker` followed by the type dispatch of `arithcompare`, which
/// signals `(wrong-type-argument number-or-marker-p X)` via
/// `not_number_or_marker` (data.c:2711).
#[inline]
fn number<'a>(cx: &'a Leaf<'_>, v: Value) -> std::result::Result<NumRef<'a>, Fault> {
    if let Some(n) = cx.numeric_ref(v) {
        return Ok(n);
    }
    if let Some(position) = cx.marker_position(v) {
        return position
            .map(NumRef::Fix)
            .ok_or_else(|| Fault::Error("Marker does not point anywhere".into()));
    }
    Err(Fault::Wrong("number-or-marker-p", v))
}

fn order_bits(order: Option<Ordering>) -> u8 {
    match order {
        Some(Ordering::Less) => LT,
        Some(Ordering::Greater) => GT,
        Some(Ordering::Equal) => EQ,
        None => 0,
    }
}

/// GNU `coerce_marker`'s failure; data.c arithcompare meets it for either
/// operand before it type-checks the first.
fn unset_marker(cx: &Leaf<'_>, v: Value) -> std::result::Result<(), Fault> {
    match cx.marker_position(v) {
        Some(None) => Err(Fault::Error("Marker does not point anywhere".into())),
        _ => Ok(()),
    }
}

fn arithcompare(cx: &Leaf<'_>, a: Value, b: Value) -> std::result::Result<u8, Fault> {
    if let (Some(x), Some(y)) = (cx.numeric_ref(a), cx.numeric_ref(b)) {
        return Ok(order_bits(x.compare(y)));
    }
    unset_marker(cx, a)?;
    unset_marker(cx, b)?;
    Ok(order_bits(number(cx, a)?.compare(number(cx, b)?)))
}

/// The numeric equality test in subr.el's `zerop`, including markers.
pub(super) fn zerop(cx: &Leaf<'_>, value: Value) -> std::result::Result<bool, Fault> {
    Ok(arithcompare(cx, value, Value::integer(0).map_err(Fault::Error)?)? == EQ)
}

fn driver(cx: &Leaf<'_>, first: Value, rest: &[Value], mask: u8) -> Out {
    let mut previous = first;
    for &next in rest {
        if arithcompare(cx, previous, next)? & mask == 0 {
            return Ok(Value::NIL);
        }
        previous = next;
    }
    Ok(Value::TRUE)
}

defsubr! { name = "car-less-than-car", gnu = "fileio.c:5870", effect = Reads,
fn car_less_than_car(cx, a: Value, b: Value) {
    let car = |v| if v == Value::NIL { Ok(Value::NIL) }
        else { cx.pair(v).map(|p| p.0).ok_or_else(|| Fault::Wrong("listp", v)) };
    Ok(if arithcompare(cx, car(a)?, car(b)?)? & LT != 0 { Value::TRUE } else { Value::NIL })
}}

#[cfg(test)]
mod car_less_tests {
    #[test]
    fn compares_cars_numerically() {
        let mut vm = crate::Vm::new();
        let v = vm.eval_source_raw("(list (car-less-than-car '(1 x) '(2 y)) (car-less-than-car '(2) '(1)) (car-less-than-car '(1.5) '(2)) (condition-case e (car-less-than-car 3 '(4)) (error e)))").unwrap();
        assert_eq!(vm.display(v).unwrap(), "(t nil t (wrong-type-argument listp 3))");
    }
}

/// GNU % truncates the quotient. GNU mod floors it.
enum RemainderSign { Dividend, Divisor }

impl RemainderSign {
    fn apply<T: Integer>(self, a: T, b: T) -> T {
        match self {
            Self::Dividend => a % b,
            Self::Divisor => a.mod_floor(&b),
        }
    }
}

fn integer_remainder(a: IntRef<'_>, b: IntRef<'_>, sign: RemainderSign) -> Option<IntResult> {
    if b.is_zero() { return None; }
    Some(if let (Some(a), Some(b)) = (a.try_to_i64(), b.try_to_i64()) {
        IntResult::from_i128(sign.apply(i128::from(a), i128::from(b)))
    } else {
        IntResult::from_bigint(sign.apply(a.to_bigint(), b.to_bigint()))
    })
}

fn remainder(cx: &mut Leaf<'_>, value: Option<IntResult>) -> Out {
    match value {
        Some(n) => Ok(cx.int_result(n)),
        None => Err(Fault::Signal(cx.intern("arith-error"), Value::NIL)),
    }
}

defsubr! { name = "mod", gnu = "data.c:3448", effect = Reads,
fn modulo(cx, x: Value, y: Value) {
    let (a, b) = (number(cx, x)?, number(cx, y)?);
    if let (Some(a), Some(b)) = (a.integer(), b.integer()) {
        let r = integer_remainder(a, b, RemainderSign::Divisor);
        return remainder(cx, r);
    }
    let (a, b) = (a.to_f64(), b.to_f64());
    let mut remainder = a % b;
    if (b < 0.0 && remainder > 0.0) || (b > 0.0 && remainder < 0.0) {
        remainder += b;
    }
    Ok(cx.float(remainder))
}}

defsubr! { name = "<=", gnu = "data.c:2894", effect = Pure,
fn leq(cx, first: Value; rest rest) {
    driver(cx, first, rest, LT | EQ)
}}

defsubr! { name = ">", gnu = "data.c:2883", effect = Pure,
fn gtr(cx, first: Value; rest rest) {
    driver(cx, first, rest, GT)
}}

defsubr! { name = ">=", gnu = "data.c:2905", effect = Pure,
fn geq(cx, first: Value; rest rest) {
    driver(cx, first, rest, GT | EQ)
}}

defsubr! { name = "/=", gnu = "data.c:2916", effect = Pure,
fn neq(cx, num1: Value, num2: Value) {
    Ok(if arithcompare(cx, num1, num2)? & EQ != 0 { Value::NIL } else { Value::TRUE })
}}

/// `CHECK_INTEGER_COERCE_MARKER`.
fn integer_or_marker<'a>(cx: &'a Leaf<'_>, v: Value) -> std::result::Result<IntRef<'a>, Fault> {
    match number(cx, v) {
        Ok(n) => n.integer().ok_or(Fault::Wrong("integer-or-marker-p", v)),
        Err(Fault::Wrong(..)) => Err(Fault::Wrong("integer-or-marker-p", v)),
        Err(fault) => Err(fault),
    }
}

defsubr! { name = "%", gnu = "data.c:3438", effect = Reads,
fn rem(cx, x: Value, y: Value) {
    let (a, b) = (integer_or_marker(cx, x)?, integer_or_marker(cx, y)?);
    let r = integer_remainder(a, b, RemainderSign::Dividend);
    remainder(cx, r)
}}
