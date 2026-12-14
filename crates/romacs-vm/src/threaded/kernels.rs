//! Fast operations behind the audited instruction handlers.
use super::{Engine, Value, Vm, audited, coordinates, data, numbers, traversal, watched};

/// Float arithmetic or comparison for `threaded/hot.rs`'s non-fixnum fallback.
#[inline]
pub(super) fn float_op(vm: &mut Vm, op: audited::FloatOp, x: Value, y: Value) -> Value {
    let code = match op {
        audited::FloatOp::Add => numbers::op::ADD,
        audited::FloatOp::Sub => numbers::op::SUB,
        audited::FloatOp::Mul => numbers::op::MUL,
        audited::FloatOp::Div => numbers::op::DIV,
        audited::FloatOp::Less => numbers::op::LESS,
        audited::FloatOp::Greater => numbers::op::GREATER,
        audited::FloatOp::LessEqual => numbers::op::LESS_EQUAL,
        audited::FloatOp::GreaterEqual => numbers::op::GREATER_EQUAL,
        audited::FloatOp::Equal => numbers::op::EQUAL,
    };
    vm.float_kernel(code, x, y)
}
/// Pure VM read kernel for `threaded/hot.rs`: UNBOUND falls back to `sealed_call`.
#[inline(always)]
pub(super) fn through_op(e: &Engine<'_>, op: audited::ThroughOp, x: Value, y: Value) -> Value {
    use audited::ThroughOp::{DeepEqual, Get, MatchBeginning, MatchEnd, Member, Nthcdr, SymbolFunction, SymbolValue};
    match op {
        DeepEqual => e.vm.equal_site_kernel(x, y),
        Member => e.vm.member_kernel(x, y),
        Get => e.vm.get_kernel(x, y),
        Nthcdr => e.vm.nthcdr_kernel(x, y),
        SymbolFunction => function_cell(e.vm, x).unwrap_or(Value::UNBOUND),
        SymbolValue => if watched(e) { Value::UNBOUND } else { e.vm.plain_symbol_value(x) },
        MatchBeginning => e.vm.mutator.regexp.limit_kernel(x, false),
        MatchEnd => e.vm.mutator.regexp.limit_kernel(x, true),
    }
}
/// In-place point/buffer read or motion for `threaded/hot.rs`.
#[inline(always)]
pub(super) fn point_op(vm: &mut Vm, op: audited::PointOp, x: Value) -> Option<Value> {
    use audited::PointOp;
    use crate::point_reads;
    match op {
        PointOp::CurrentBuffer => point_reads::current_buffer(vm, x),
        PointOp::Point => point_reads::point(vm, x),
        PointOp::PointMin => point_reads::point_min(vm, x),
        PointOp::PointMax => point_reads::point_max(vm, x),
        PointOp::BufferSize => point_reads::buffer_size(vm, x),
        PointOp::GotoChar => point_reads::goto_char(vm, x),
        PointOp::CharAfter => point_reads::char_after(vm, x),
        PointOp::CharBefore => point_reads::char_before(vm, x),
        PointOp::FollowingChar => point_reads::following_char(vm, x),
        PointOp::PrecedingChar => point_reads::preceding_char(vm, x),
        PointOp::Bobp => point_reads::bobp(vm, x),
        PointOp::Eobp => point_reads::eobp(vm, x),
        PointOp::Bolp => point_reads::bolp(vm, x),
        PointOp::Eolp => point_reads::eolp(vm, x),
        PointOp::ForwardChar => point_reads::forward_char(vm, x),
        PointOp::BackwardChar => point_reads::backward_char(vm, x),
    }
}
/// Heap-object type predicate for `threaded/hot.rs` (out-of-line so no frame
/// address leaks into the handler).
#[inline]
pub(super) fn type_pred(vm: &Vm, pred: audited::TypePred, x: Value) -> bool {
    match pred {
        audited::TypePred::Integer => is_bignum(vm, x),
        audited::TypePred::Number => is_bignum_or_float(vm, x),
        audited::TypePred::String => is_string(vm, x),
    }
}
#[inline(never)]
fn is_bignum(vm: &Vm, x: Value) -> bool {
    matches!(vm.object_if(x), Some(data::Object::Bignum(_)))
}
#[inline(never)]
fn is_bignum_or_float(vm: &Vm, x: Value) -> bool {
    matches!(vm.object_if(x), Some(data::Object::Bignum(_) | data::Object::Float(_)))
}
/// `insert_string`'s insertion of string S at point in the current
/// buffer when it runs no Lisp: None for the general call, Some(false) if
/// its undo record or mark deactivation failed. Kept out of line, as
/// the point reads are (`crate::point_reads`), so the handler's dispatch stays a tail call.
#[inline(never)]
pub(super) fn quiet_insert(vm: &mut Vm, s: Value) -> Option<bool> {
    let t = vm.buffer_cell();
    if s == Value::NIL || !s.tag_is(0) || t == Value::NIL || !t.tag_is(0) || s == t {
        return None;
    }
    let a = s.payload() - 1;
    let b = t.payload() - 1;
    if a.max(b) >= vm.objects.len() {
        return None;
    }
    // Only an insertion that runs no Lisp skips the general bracket; its
    // text is checked first, as the protocol's twins run when it is admitted.
    match &vm.objects[a] {
        data::Object::String(chars) if chars.is_utf8() && chars.properties.is_empty() => {
            // insert_from_string returns at once for an empty string.
            if chars.len() == 0 { return Some(true); }
        }
        _ => return None,
    }
    let quiet = vm.quiet_insertion()?;
    let length = quiet_append(vm, a, b)?;
    if vm.quiet_inserted(&quiet, length).is_err() {
        return Some(false);
    }
    vm.display_state.version += 1;
    Some(true)
}
/// Sequence length (`argc == 1`) or element read (`argc == 2`) for `t_length`
/// and `t_sequence_read`; UNBOUND falls back to `sealed_call`.
#[inline(never)]
pub(super) fn sequence_read_value(vm: &Vm, x: Value, y: Value, argc: usize) -> Value {
    if x == Value::NIL || !x.tag_is(0) {
        return Value::UNBOUND;
    }
    let Some(object) = vm.objects.get(x.payload() - 1) else {
        return Value::UNBOUND;
    };
    let result = if argc == 1 {
        match object {
            data::Object::String(s) | data::Object::RawString(s) => Value::fixnum(s.len()),
            data::Object::Vector(s) | data::Object::Record(s) => Value::fixnum(s.len()),
            _ => None,
        }
    } else {
        // A negative index is beyond every sequence, so the lookup's
        // bounds check also rejects it.
        let Some(index) = y.integer_value() else { return Value::UNBOUND };
        let Ok(at) = usize::try_from(index.cast_unsigned()) else { return Value::UNBOUND };
        match object {
            data::Object::String(s) | data::Object::RawString(s) => s
                .char_code(coordinates::CharOffset(at))
                .and_then(Value::fixnum),
            data::Object::Vector(s) | data::Object::Record(s) => s.get(at).copied(),
            // A char table's own value when it is an immediate: nil
            // reads the parent, and a uniprop table's compressed block
            // is a string (`Vm::char_table_get` takes both).
            data::Object::CharTable(t) => char_table_immediate(t, at),
            _ => None,
        }
    };
    result.unwrap_or(Value::UNBOUND)
}
/// A char table's own value at AT when it is an immediate, for
/// `sequence_read_value`.
#[inline(never)]
fn char_table_immediate(t: &crate::char_table::CharTable, at: usize) -> Option<Value> {
    t.get(at).ok().filter(|v| *v != Value::NIL && !v.tag_is(0))
}
/// `quiet_insert`'s append of string A to buffer B, a buffer of no family:
/// the characters appended, or None for the general path.
#[inline]
fn quiet_append(vm: &mut Vm, a: usize, b: usize) -> Option<usize> {
    let (target, source) = vm.objects.entry_mut_with(b, a);
    // An edit of shared text moves the other buffers' positions: the
    // general path does that.
    let data::Object::String(chars) = source else {
        return None;
    };
    if let data::Object::Buffer(text) = &*target
        && (text.base != Value::NIL || !text.indirect.is_empty())
    {
        return None;
    }
    let mut text = crate::text_access::TextMut::of(target).ok()?;
    let length = chars.len();
    if !chars.is_utf8() || !chars.properties.is_empty() || !text.quiet_insert_utf8(chars.as_str(), false) {
        return None;
    }
    Some(length)
}
/// Out of line, returning a register-sized value: a wide or address-taken
/// result in the handler keeps a native frame across its dispatch (the
/// bounded-stack regression: `tests/traversal.rs`).
#[inline(never)]
fn is_string(vm: &Vm, x: Value) -> bool {
    vm.str_view(x).is_some()
}
/// `car-safe'/`cdr-safe' of X: the half of a cons, nil for anything else;
/// None when the cons cannot be read here.
#[inline(never)]
pub(super) fn safe_half(vm: &Vm, x: Value, cdr: bool) -> Option<Value> {
    if !x.tag_is(3) {
        return Some(Value::NIL);
    }
    traversal::pair(vm, x).map(|(a, d)| if cdr { d } else { a })
}
/// The function cell of symbol X (nil when void), as `symbol-function`
/// answers; None for anything else, or a macro, whose answer it conses.
#[inline(never)]
fn function_cell(vm: &Vm, x: Value) -> Option<Value> {
    if x == Value::UNBOUND {
        return None;
    }
    let slot = x.index_if(7)?.checked_sub(1)?;
    let cell = vm.slots.get(slot)?;
    if cell.is_macro() {
        return None;
    }
    Some(if cell.function == Value::UNBOUND { Value::NIL } else { cell.function })
}
/// `(nconc LIST TAIL)` on a non-nil private list that ends within the list
/// limit: TAIL on its last cons, or UNBOUND for the general primitive.
#[inline(never)]
pub(super) fn nconc2_value(vm: &mut Vm, list: Value, tail: Value) -> Value {
    let limit = vm.list_limit();
    let mut cursor = list;
    let mut steps = 0;
    loop {
        if !cursor.tag_is(3) || Vm::image_value(cursor) || steps > limit {
            return Value::UNBOUND;
        }
        let Some(&(_, next)) = vm.conses.inline_get(cursor.payload()) else {
            return Value::UNBOUND;
        };
        if !next.tag_is(3) {
            break;
        }
        cursor = next;
        steps += 1;
    }
    vm.conses.set_cdr(cursor.payload(), tail);
    list
}
