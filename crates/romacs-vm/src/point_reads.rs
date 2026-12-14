//! The point primitives' common case, read or moved in place in the current
//! multibyte buffer: each primitive's leaf tries it first, and the threaded
//! engine runs it at a direct call site as GNU's byte code runs an opcode
//! (`point_op` in threaded/kernels.rs). None leaves the call to the leaf's general path:
//! no buffer yet, a unibyte buffer, a marker or bignum argument, a motion
//! that reaches the accessible region's edge.
//!
//! Each takes the call's one argument, nil for none, so one handler shape
//! serves them all.
use crate::annotations::AnnotatedBuffer;
use crate::coordinates::{ByteOffset, CharOffset};
use crate::data::Object;
use crate::{Value, Vm};

/// A point primitive's in-place case.
pub(crate) type InPlace = fn(&mut Vm, Value) -> Option<Value>;

/// The current buffer, when it is a multibyte one.
#[inline]
fn current(vm: &Vm) -> Option<&AnnotatedBuffer> {
    let v = vm.buffer_cell();
    if v == Value::NIL || !v.tag_is(0) {
        return None;
    }
    match vm.objects.get(v.payload() - 1)? {
        Object::Buffer(t) => Some(t),
        _ => None,
    }
}

/// After `current` verified the buffer without marking its entry, a move
/// in another turn's buffer must fall back to the path that can park.
#[inline]
fn current_mut(vm: &mut Vm, moving: bool) -> Option<&mut AnnotatedBuffer> {
    let index = vm.buffer_cell().payload() - 1;
    if moving && !vm.claim_free(index) { return None; }
    match vm.objects.get_entry_mut(index)? {
        Object::Buffer(t) => Some(t),
        _ => None,
    }
}

/// A character, or nil for none.
fn character(c: Option<i64>) -> Value {
    c.map_or(Value::NIL, Value::expect_fixnum)
}

/// Whether every character of T is one byte, so a byte offset is its
/// character offset.
#[inline]
fn ascii(t: &AnnotatedBuffer) -> bool {
    t.len_bytes() == t.len_chars()
}

/// The position of byte AT.
#[inline]
fn position(t: &AnnotatedBuffer, at: ByteOffset) -> Option<Value> {
    let c = if ascii(t) { at.0 } else { t.char_of_byte(at).ok()?.0 };
    Some(Value::expect_fixnum(c + 1))
}

/// The byte of character position C, None past the text.
fn byte_of_position(t: &AnnotatedBuffer, c: i64) -> Option<ByteOffset> {
    let c = CharOffset::from_position(c)?.0;
    if c > t.len_chars() {
        return None;
    }
    if ascii(t) {
        return Some(ByteOffset(c));
    }
    t.byte_of_char(CharOffset(c)).ok()
}

#[inline(never)]
pub(crate) fn current_buffer(vm: &mut Vm, _: Value) -> Option<Value> {
    let v = vm.buffer_cell();
    (v != Value::NIL).then_some(v)
}

#[inline(never)]
pub(crate) fn point(vm: &mut Vm, _: Value) -> Option<Value> {
    let t = current(vm)?;
    position(t, t.point)
}

#[inline(never)]
pub(crate) fn point_min(vm: &mut Vm, _: Value) -> Option<Value> {
    let t = current(vm)?;
    position(t, t.accessible().start)
}

#[inline(never)]
pub(crate) fn point_max(vm: &mut Vm, _: Value) -> Option<Value> {
    let t = current(vm)?;
    position(t, t.accessible().end)
}

#[inline(never)]
pub(crate) fn buffer_size(vm: &mut Vm, buffer: Value) -> Option<Value> {
    if buffer != Value::NIL {
        return None;
    }
    Some(Value::expect_fixnum(current(vm)?.len_chars()))
}

/// GNU `Fgoto_char` of a fixnum: point there, within the accessible region.
#[inline(never)]
pub(crate) fn goto_char(vm: &mut Vm, x: Value) -> Option<Value> {
    let c = x.integer_value()?;
    let t = current(vm)?;
    let accessible = t.accessible();
    let c = CharOffset::from_position(c.max(1))?.0.min(t.len_chars());
    let at = if ascii(t) { ByteOffset(c) } else { t.byte_of_char(CharOffset(c)).ok()? };
    let at = at.clamp(accessible.start, accessible.end);
    let moving = at != t.point;
    current_mut(vm, moving)?.point = at;
    Some(x)
}

/// GNU `Fchar_after` of nil or a fixnum.
#[inline(never)]
pub(crate) fn char_after(vm: &mut Vm, x: Value) -> Option<Value> {
    let t = current(vm)?;
    let at = if x == Value::NIL {
        t.point
    } else {
        match byte_of_position(t, x.integer_value()?) {
            Some(at) => at,
            None => return Some(Value::NIL),
        }
    };
    if !t.accessible().contains(&at) {
        return Some(Value::NIL);
    }
    if ascii(t) {
        return Some(character(t.byte_at(at.0).map(i64::from)));
    }
    Some(character(t.character_at(at).ok()?))
}

/// GNU `Fchar_before` of nil or a fixnum.
#[inline(never)]
pub(crate) fn char_before(vm: &mut Vm, x: Value) -> Option<Value> {
    let t = current(vm)?;
    let accessible = t.accessible();
    let at = if x == Value::NIL {
        t.point
    } else {
        match byte_of_position(t, x.integer_value()?) {
            Some(at) => at,
            None => return Some(Value::NIL),
        }
    };
    if at <= accessible.start || at > accessible.end {
        return Some(Value::NIL);
    }
    if ascii(t) {
        return Some(character(t.byte_at(at.0 - 1).map(i64::from)));
    }
    Some(character(t.character_at(ByteOffset(t.char_start_before(at.0))).ok()?))
}

/// GNU `Ffollowing_char`: the character after point, 0 at the end.
#[inline(never)]
pub(crate) fn following_char(vm: &mut Vm, _: Value) -> Option<Value> {
    let c = char_after(vm, Value::NIL)?;
    Some(if c == Value::NIL { Value::expect_fixnum(0) } else { c })
}

/// GNU `Fpreceding_char`: the character before point, 0 at the beginning.
#[inline(never)]
pub(crate) fn preceding_char(vm: &mut Vm, _: Value) -> Option<Value> {
    let c = char_before(vm, Value::NIL)?;
    Some(if c == Value::NIL { Value::expect_fixnum(0) } else { c })
}

/// Whether point is at an edge of the accessible region or its line: a
/// newline is one byte and never part of another character, so no
/// position is converted.
fn at_edge(vm: &Vm, line: bool, end: bool) -> Option<Value> {
    let t = current(vm)?;
    let (point, accessible) = (t.point, t.accessible());
    let at = match (line, end) {
        (false, false) => point == accessible.start,
        (false, true) => point == accessible.end,
        (true, false) => point == accessible.start || t.byte_at(point.0 - 1) == Some(b'\n'),
        (true, true) => point == accessible.end || t.byte_at(point.0) == Some(b'\n'),
    };
    Some(Value::from_bool(at))
}

#[inline(never)]
pub(crate) fn bobp(vm: &mut Vm, _: Value) -> Option<Value> {
    at_edge(vm, false, false)
}

#[inline(never)]
pub(crate) fn eobp(vm: &mut Vm, _: Value) -> Option<Value> {
    at_edge(vm, false, true)
}

#[inline(never)]
pub(crate) fn bolp(vm: &mut Vm, _: Value) -> Option<Value> {
    at_edge(vm, true, false)
}

#[inline(never)]
pub(crate) fn eolp(vm: &mut Vm, _: Value) -> Option<Value> {
    at_edge(vm, true, true)
}

/// Point N characters on, nil for 1, when that stays within the
/// accessible region; the edge's signal is the leaf's.
fn move_chars(vm: &mut Vm, n: i64) -> Option<Value> {
    current(vm)?;
    let t = current_mut(vm, n != 0)?;
    let at = if ascii(t) {
        ByteOffset(t.point.0.checked_add_signed(isize::try_from(n).ok()?)?)
    } else {
        move_multibyte(t, n)?
    };
    let accessible = t.accessible();
    if at < accessible.start || at > accessible.end {
        return None;
    }
    t.point = at;
    Some(Value::NIL)
}

/// A short move steps directly from point. For a long move convert only
/// the two endpoints, leaving the restriction in bytes.
#[inline(never)]
fn move_multibyte(t: &mut AnnotatedBuffer, n: i64) -> Option<ByteOffset> {
    let point = t.point;
    if let Some(at) = t.step_chars_mut(point, n) {
        return Some(at);
    }
    let point = t.char_of_byte(point).ok()?;
    let target = point.0.checked_add_signed(isize::try_from(n).ok()?)?;
    if target > t.len_chars() { return None; }
    t.byte_of_char(CharOffset(target)).ok()
}

#[inline(never)]
pub(crate) fn forward_char(vm: &mut Vm, n: Value) -> Option<Value> {
    move_chars(vm, if n == Value::NIL { 1 } else { n.integer_value()? })
}

#[inline(never)]
pub(crate) fn backward_char(vm: &mut Vm, n: Value) -> Option<Value> {
    move_chars(vm, if n == Value::NIL { -1 } else { n.integer_value()?.checked_neg()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_moves_respect_both_edges_of_a_narrowed_buffer() {
        for text in ["a", "é"] {
            let mut vm = Vm::new();
            vm.eval_source_raw(&format!(r#"(insert "{}") (narrow-to-region 2 23) (goto-char 3)"#, text.repeat(25))).unwrap();
            assert_eq!(forward_char(&mut vm, Value::expect_fixnum(20)), Some(Value::NIL));
            assert_eq!(forward_char(&mut vm, Value::NIL), None);
            assert_eq!(vm.point_char().ok(), Some(23));
            assert_eq!(backward_char(&mut vm, Value::expect_fixnum(21)), Some(Value::NIL));
            assert_eq!(backward_char(&mut vm, Value::NIL), None);
            assert_eq!(vm.point_char().ok(), Some(2));
            for (position, expected) in [(Value::MAX_FIXNUM, 23), (Value::MIN_FIXNUM, 2)] {
                let arg = Value::expect_fixnum(position);
                assert_eq!(goto_char(&mut vm, arg), Some(arg));
                assert_eq!(forward_char(&mut vm, arg), None);
                assert_eq!(vm.point_char().ok(), Some(expected));
            }
        }
    }
}
