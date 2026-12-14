//! GNU standard value ordering, following src/fns.c `value_cmp`.
use super::{Fault, Leaf, Value};
use crate::prim::Kind;
use std::cmp::Ordering;
use std::ops::ControlFlow::{self, Break, Continue};
use std::result::Result;

defsubr! { name = "value<", gnu = "fns.c:3291", effect = Reads,
fn value_less(cx, a: Value, b: Value) {
    Ok(if value_cmp(cx, a, b, 200)? == Ordering::Less { Value::TRUE } else { Value::NIL })
}}

fn basic_kind(kind: Kind) -> Kind {
    match kind {
        Kind::Bytes => Kind::String,
        Kind::ByteBuffer => Kind::Buffer,
        Kind::SyntaxTable => Kind::CharTable,
        kind => kind,
    }
}

fn vectorlike(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Bignum
            | Kind::Vector
            | Kind::BoolVector
            | Kind::Record
            | Kind::Marker
            | Kind::Buffer
            | Kind::Closure
            | Kind::Subr
            | Kind::HashTable
            | Kind::Obarray
            | Kind::CharTable
            | Kind::SubCharTable
            | Kind::Overlay
            | Kind::Window
            | Kind::Frame
            | Kind::Terminal
            | Kind::Backing
    )
}

/// fns.c `value_cmp`: two symbols with position compare as their symbols,
/// and one with a symbol does while `symbols-with-pos-enabled` is set;
/// None when neither is unwrapped.
fn positioned_bare(cx: &Leaf<'_>, a: Value, b: Value) -> Option<(Value, Value)> {
    let (x, y) = (cx.symbol_with_pos(a), cx.symbol_with_pos(b));
    if x.is_none() && y.is_none() || (x.is_none() || y.is_none()) && !cx.symbols_with_pos_enabled()
    {
        return None;
    }
    Some((
        x.map_or(a, |(symbol, _)| symbol),
        y.map_or(b, |(symbol, _)| symbol),
    ))
}

fn value_cmp(cx: &Leaf<'_>, mut a: Value, mut b: Value, depth: i32) -> Result<Ordering, Fault> {
    if depth < 0 {
        return Err(Fault::Error("Maximum depth exceeded in comparison".into()));
    }
    loop {
        if a == b {
            return Ok(Ordering::Equal);
        }
        if let Some(bare) = positioned_bare(cx, a, b) {
            (a, b) = bare;
            continue;
        }
        let kind = basic_kind(cx.kind(a));
        if kind != Kind::Cons {
            return compare_non_cons(cx, kind, a, b, depth);
        }
        match list_cmp(cx, a, b, depth)? {
            Break(order) => return Ok(order),
            Continue(tails) => (a, b) = tails,
        }
    }
}

/// Compare cars recursively, tails iteratively. GNU advances its cycle
/// detector on the right list only while the left still has a cons.
fn list_cmp(
    cx: &Leaf<'_>,
    mut a: Value,
    mut b: Value,
    depth: i32,
) -> Result<ControlFlow<Ordering, (Value, Value)>, Fault> {
    let (mut tortoise, mut steps) = (b, 0);
    while let Some((other, next)) = cx.pair(b) {
        let (head, rest) = cx.pair(a).ok_or_else(|| Fault::Wrong("consp", a))?;
        let order = value_cmp(cx, head, other, depth - 1)?;
        if order != Ordering::Equal {
            return Ok(Break(order));
        }
        if cx.pair(rest).is_none() {
            return Ok(Continue((rest, next)));
        }
        a = rest;
        (b, tortoise, steps) = super::fns_equal::for_each_tail_step(cx, b, tortoise, steps)?;
    }
    if b == Value::NIL {
        Ok(Break(Ordering::Greater))
    } else {
        Err(Fault::TypeMismatch(a, b))
    }
}

fn compare_non_cons(
    cx: &Leaf<'_>,
    kind: Kind,
    a: Value,
    b: Value,
    depth: i32,
) -> Result<Ordering, Fault> {
    let other = basic_kind(cx.kind(b));
    if matches!(kind, Kind::Integer | Kind::Float | Kind::Bignum) {
        if let (Some(x), Some(y)) = (cx.numeric_ref(a), cx.numeric_ref(b)) {
            return Ok(x.compare(y).unwrap_or(Ordering::Equal));
        }
        // GNU reverses this comparison, including the mismatch operands.
        if kind == Kind::Bignum && !vectorlike(other) {
            return value_cmp(cx, b, a, depth).map(Ordering::reverse);
        }
    }
    if a == Value::NIL && other == Kind::Cons {
        return Ok(Ordering::Less);
    }
    if matches!(kind, Kind::Cell | Kind::Unbound | Kind::Invalid) {
        return Err(Fault::Error(
            "Internal value has no standard value order".into(),
        ));
    }
    if kind != other {
        return Err(Fault::TypeMismatch(a, b));
    }
    match kind {
        Kind::Symbol => cx.symbol_name_order(a, b),
        Kind::String => cx.string_order(a, b),
        Kind::Vector | Kind::Record => sequence_cmp(cx, kind, a, b, depth),
        Kind::BoolVector => bit_cmp(cx, a, b),
        Kind::Marker => marker_cmp(cx, a, b, depth),
        Kind::Buffer => {
            let state = |v| cx.buffer_state(v).ok_or_else(|| Fault::Wrong("bufferp", v));
            Ok(state(a)?.name.cmp(&state(b)?.name))
        }
        _ if vectorlike(kind) => Ok(Ordering::Equal),
        _ => Err(Fault::TypeMismatch(a, b)),
    }
}

fn sequence_cmp(
    cx: &Leaf<'_>,
    kind: Kind,
    a: Value,
    b: Value,
    depth: i32,
) -> Result<Ordering, Fault> {
    let slots = |v| match kind {
        Kind::Vector => cx.vector_slots(v).ok_or_else(|| Fault::Wrong("vectorp", v)),
        _ => cx.record_slots(v).ok_or_else(|| Fault::Wrong("recordp", v)),
    };
    let (left, right) = (slots(a)?, slots(b)?);
    for (&x, &y) in left.iter().zip(right) {
        let order = value_cmp(cx, x, y, depth - 1)?;
        if order != Ordering::Equal {
            return Ok(order);
        }
    }
    Ok(left.len().cmp(&right.len()))
}

fn bit_cmp(cx: &Leaf<'_>, a: Value, b: Value) -> Result<Ordering, Fault> {
    let (x, y) = (cx.bool_vector_ref(a)?, cx.bool_vector_ref(b)?);
    for i in 0..x.len.min(y.len) {
        let order = x.get(i).cmp(&y.get(i));
        if order != Ordering::Equal {
            return Ok(order);
        }
    }
    Ok(x.len.cmp(&y.len))
}

fn marker_cmp(cx: &Leaf<'_>, a: Value, b: Value, depth: i32) -> Result<Ordering, Fault> {
    let (x, y) = (
        cx.value_order_marker_buffer(a),
        cx.value_order_marker_buffer(b),
    );
    if x == Value::NIL || y == Value::NIL {
        return Ok((x != Value::NIL).cmp(&(y != Value::NIL)));
    }
    let order = value_cmp(cx, x, y, depth - 1)?;
    Ok(order.then_with(|| cx.marker_position(a).cmp(&cx.marker_position(b))))
}
