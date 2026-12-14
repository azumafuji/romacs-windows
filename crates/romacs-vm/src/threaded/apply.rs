//! Spreading apply arguments and dispatching the resulting call.
use super::{
    CF_APPLY_FN, CF_SPREAD, Eng, Engine, Hot, Pc, Primitive, Value, dispatch_hot, fail, prim,
    watched,
};
use super::calls::{LEAF_ENTRY, SYMBOL_LEAF_ENTRY, invoke_full};
use super::frames::grow_registers;
use super::poll::drain_after;
use super::primitives::{invoke_leaf_body, leaf_failed};
use super::program::EntryTarget;
use super::trace::enter_native;

/// The apply adapter, a direct site's own (`direct`) or a resolved call's.
/// The spread goes at this caller's end, where the callee's window starts,
/// so the callee takes it as its arguments; nothing keeps a pointer into it
/// past the call.
pub(super) fn apply(mut e: Eng<'_, '_>, pc: Pc<'_>, start: usize, argc: usize) -> Value {
    enter_native::<true>(&mut e, pc, Value::reference(Primitive::Apply as usize, 6), start, argc);
    let base = e.frame_base();
    let at = base + e.vm.functions[e.function].regs.max(1);
    // Out of line: the Result's error drop would stop the tail dispatch.
    let regs = e.regs;
    let (r, offset) = t2_prepare_apply(&mut e, regs, base + start, argc, at);
    if r.is_null() {
        return Value::UNBOUND;
    }
    let (target, count) = (e.apply_function.expect("the spread's function"), e.spread_end - offset);
    invoke_full(e, pc, target, offset - base, count)
}
/// `apply` at a direct site whose entry holds its spread's callee as a leaf
/// (`direct`, which tests the entry it has loaded, so any other apply pays
/// nothing): the leaf with no activation (`apply_leaf`) while it is still
/// the one applied (`remembered_leaf`), else `apply`.
pub(super) fn apply_remembered(e: Eng<'_, '_>, pc: Pc<'_>, start: usize, argc: usize) -> Value {
    if argc > 1
        && let Some(leaf) = remembered_leaf(&e, pc.site(), e.reg(start), e.reg(start + argc - 1), argc - 2)
    {
        return apply_leaf(e, pc, start, argc, leaf);
    }
    apply(e, pc, start, argc)
}
/// The leaf body SITE's entry remembers as its spread's callee, when it is
/// still the leaf this call applies, nothing watches calls, and FIXED
/// arguments and LIST, a proper list short enough that its spread neither
/// polls nor grows the file, give the count it remembers. A direct site's
/// entry names the primitive (`resolve_entry`): TARGET, or the function of
/// TARGET's symbol, must still be it, the symbol no macro and unadvised.
/// A generic site's names the symbol (`remember_leaf`), and holds while no
/// function cell has been written since.
#[inline(never)]
fn remembered_leaf(e: &Engine<'_>, site: usize, target: Value, list: Value, fixed: usize) -> Option<prim::LeafBody> {
    let entry = e.entries.get(site)?;
    let EntryTarget::Leaf(leaf) = entry.cached else {
        return None;
    };
    let count = if let Some(count) = entry.simple_arity.checked_sub(LEAF_ENTRY) {
        let slot = target.index_if(7).and_then(|i| i.checked_sub(1));
        let (function, unsure) = match slot {
            Some(slot) => {
                let cell = e.vm.slots.get(slot)?;
                (cell.function, cell.is_macro() || cell.home.reclaimable())
            }
            None => (target, false),
        };
        if function != entry.target || unsure {
            return None;
        }
        count
    } else {
        if entry.world_version != e.vm.world_version || entry.target != target {
            return None;
        }
        entry.simple_arity - SYMBOL_LEAF_ENTRY
    };
    (!watched(e) && !e.vm.profiler.next_call && spread_count(e, list, fixed) == Some(count)).then_some(leaf)
}
/// FIXED arguments and those of LIST, a proper list, while they stay within
/// a leaf's (`prim::LEAF_ARGUMENTS`); None past that or for an improper list.
fn spread_count(e: &Engine<'_>, list: Value, fixed: usize) -> Option<usize> {
    let mut count = fixed;
    let mut rest = list;
    while rest != Value::NIL {
        rest = e.vm.cons_pair_if(rest)?.1;
        count += 1;
        if count > prim::LEAF_ARGUMENTS {
            return None;
        }
    }
    Some(count)
}
/// `apply`'s activation, made late (`apply_leaf`): its arguments where the
/// call at PC left them in the current frame, START..START+ARGC, the
/// spread's function set aside meanwhile, since it names the callee's.
#[cold]
#[inline(never)]
fn record_apply(e: &mut Engine<'_>, pc: Pc<'_>, start: usize, argc: usize) {
    let spread = e.apply_function.take();
    e.sync_call_flags();
    enter_native::<true>(e, pc, Value::reference(Primitive::Apply as usize, 6), start, argc);
    e.apply_function = spread;
    e.sync_call_flags();
}
/// An applied leaf's fault, before the leaf's own activation is recorded
/// (`leaf_failed`): `apply`'s activation, the call at PC, its arguments
/// START..START+ARGC, and the spread's function TARGET, which names the
/// leaf's.
#[cold]
#[inline(never)]
fn apply_leaf_fault(e: &mut Engine<'_>, pc: Pc<'_>, start: usize, argc: usize, target: Value) {
    record_apply(e, pc, start, argc);
    e.apply_function = Some(target);
    e.sync_call_flags();
}
/// `apply` of a leaf LEAF (`remembered_leaf`), its arguments START..START+ARGC:
/// the spread, then the leaf, with no activation, `apply`'s or the leaf's,
/// unless it faults, when both are recorded before its fault is reported,
/// as `leaf_failed` records one.
#[inline(never)]
fn apply_leaf(mut e: Eng<'_, '_>, pc: Pc<'_>, start: usize, argc: usize, leaf: prim::LeafBody) -> Value {
    let en: &mut Engine<'_> = &mut e;
    let base = en.frame_base();
    let at = base + en.vm.functions[en.function].regs.max(1);
    let regs = en.regs;
    let (r, offset) = t2_prepare_apply(en, regs, base + start, argc, at);
    if r.is_null() {
        // Only the file's growth can fail here: raised once this returns.
        record_apply(en, pc, start, argc);
        return Value::UNBOUND;
    }
    let (target, count) = (en.apply_function.take().expect("the spread's function"), en.spread_end - offset);
    en.spread_end = 0;
    en.call_flags &= !(CF_APPLY_FN | CF_SPREAD);
    crate::stall_sample::set_leaf(target.0);
    let value = invoke_leaf_body(en, pc, leaf, offset - base, count);
    if value == Value::UNBOUND && en.leaf_fault.is_some() {
        let Some((apply_start, apply_argc)) = pc.call_window() else { unreachable!("apply at a call site") };
        apply_leaf_fault(en, pc, apply_start, apply_argc, target);
        return leaf_failed(e, pc, target, offset - base, count);
    }
    if en.vm.poll_requested() && en.vm.may_collect(1) {
        en.budget = 0;
    }
    en.set_reg(pc.a(), value);
    if e.vm.mutator.deferred_writes.is_empty() { dispatch_hot(e, Hot::After(pc)) } else { drain_after(e, pc) }
}

/// Spread `apply`'s arguments at AT, the caller's end, where the callee's
/// window will start; `None` after recording the error. A spread the file
/// cannot hold grows it first, rebasing every activation (offsets are
/// unchanged), so the caller's registers move.
#[cold]
#[inline(never)]
/// R is the running engine's current frame (`Engine::regs`), holding the
/// registers the caller names.
pub(super) fn t2_prepare_apply(
    e: &mut Engine<'_>,
    r: *mut Value,
    start: usize,
    argc: usize,
    at: usize,
) -> (*mut Value, usize) {
    // Two words, in registers: a wider result would come back through a
    // pointer into the caller's frame, which keeps `apply`'s dispatch from
    // being a tail call. The target goes to `apply_function`, the count is
    // `spread_end` less the offset; a null frame is a failure, set.
    let mut r = r;
    loop {
        match e.vm.prepare_apply(start, argc, at) {
            Ok(Ok((target, offset, count))) => {
                debug_assert!(offset + count > 0);
                e.raise_stack_used(offset + count);
                e.spread_end = offset + count;
                e.apply_function = Some(target);
                e.call_flags |= CF_SPREAD | CF_APPLY_FN;
                return (r, offset);
            }
            Ok(Err(need)) => {
                let Some(rebased) = grow_registers(e, r, need) else {
                    fail(e, "register storage overflow");
                    return (std::ptr::null_mut(), 0);
                };
                r = rebased;
            }
            Err(error) => {
                // A poll's escape behind the spread's text, raised as
                // `primitive_value` raises it.
                if error == crate::quit::ESCAPED { e.take_propagated_escape(); }
                e.error = Some(error);
                return (std::ptr::null_mut(), 0);
            }
        }
    }
}
