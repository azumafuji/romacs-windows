//! Where to follow a mouse event and what to retry when it is unbound.
use super::Known;
use crate::Value;
use crate::prim::{Kind, Leaf};

/// A click behind a symbolic prefix (e.g. mode-line) supplies the position.
pub(super) fn position(cx: &mut Leaf<'_>, first: Value, second: Value) -> Value {
    let kind = cx.known_symbol(Known::EventKind);
    let click = cx.known_symbol(Known::MouseClick);
    let event = if first != Value::NIL && cx.kind(first) == Kind::Symbol { second } else { first };
    let Some((head, rest)) = cx.pair(event) else { return Value::NIL; };
    let Some((start, _)) = cx.pair(rest) else { return Value::NIL; };
    if cx.symbol_property(head, kind).is_ok_and(|kind| kind == click) { start } else { Value::NIL }
}

/// A click on a mode line, header line or margin gets a fake prefix.
/// A drag map reads bare mouse-movement even as it crosses those areas.
pub(super) fn area(cx: &mut Leaf<'_>, key: Value) -> Option<Value> {
    let (head, rest) = cx.pair(key)?;
    if head == cx.known_symbol(Known::MouseMovement) { return None; }
    let (position, _) = cx.pair(rest)?;
    let (_, rest) = cx.pair(position)?;
    let (area, _) = cx.pair(rest)?;
    let area = cx.pair(area).map_or(area, |(area, _)| area);
    (area != Value::NIL && cx.kind(area) == Kind::Symbol).then_some(area)
}

pub(super) enum Reduction {
    Retry(Value),
    Drop,
}

/// keyboard.c:11540. Try triple as double, double or drag as a click,
/// dropping unbound presses and releases. Keep the letter modifiers.
pub(super) fn reduce(cx: &mut Leaf<'_>, key: Value) -> Option<Reduction> {
    let (head, rest) = cx.pair(key)?;
    let (position, after) = cx.pair(rest)?;
    if head == Value::NIL || cx.kind(head) != Kind::Symbol { return None; }
    let name = cx.symbol_name(head).ok()?;
    let letters = 2 * name.as_bytes().chunks_exact(2)
        .take_while(|c| c[1] == b'-' && b"ACHMSs".contains(&c[0])).count();
    let (prefix, base) = name.split_at(letters);
    if base.starts_with("down-") || base.starts_with("up-") { return Some(Reduction::Drop); }
    let simpler = [("triple-", "double-"), ("double-", ""), ("drag-", "")].into_iter()
        .find_map(|(modifier, to)| base.strip_prefix(modifier).map(|rest| format!("{prefix}{to}{rest}")))?;
    let head = cx.intern(&simpler);
    // A wheel's line count, after its click count, stays its own.
    let tail = match cx.pair(after) {
        Some((_, lines)) if lines != Value::NIL && name.contains("wheel-") => {
            cx.cons(Value::integer(1).unwrap_or(Value::NIL), lines)
        }
        _ => Value::NIL,
    };
    let tail = cx.cons(position, tail);
    Some(Reduction::Retry(cx.cons(head, tail)))
}
