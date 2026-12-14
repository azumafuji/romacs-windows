//! Primitive requests, continuation activations and their resumption.
use super::{
    CF_NATIVE, CF_SPREAD, Continue, Control, ControlKind, Eng, Engine, Escape, Frame, Inst,
    NO_MARK, Pc, Primitive, SignalHandler, Slow, Value, WINDOW, audited, continue_at, depth_room,
    fail, lend, orchestrate, prim, release_control, release_requests,
};
use super::apply::t2_prepare_apply;
use super::calls::{PrimitivePath, primitive_path, SYMBOL_LEAF_ENTRY, invoke_full};
use super::closures::{enter_closure, t2_enter_closure};
use super::frames::grow_registers;
use super::poll::drain_after;
use super::primitives::{enter_generated, leaf_call, measured_primitive_value};
use super::slow_call::{autoload_call, lambda_call, lambda_list_raise, lend_target, raise_uncallable};
use super::symbols::{SymbolTarget, remembered_slot, resolve_function, t2_remember_leaf};
use super::trace::{enter_native, leave_native};

// T2 call requests (PRIMITIVE-DOCTRINE section 3). A T2 primitive returns
// `Step::Call` instead of calling Lisp. The engine then pushes a CONTINUATION
// activation: an ordinary Frame whose registers begin where
// a callee's would, laid out as
//   [K_RES, K_THEN, K_F, K_SAVED_N, K_ARGS_N, K_PRIM, saved.., args..].
// It runs the fixed instructions of K_CODE: call F on the arguments
// (`t2_call`), hand the value and the saved registers to the continuation
// (`t2_resume`), and return K_RES to the primitive's caller (the ordinary
// `ret`); a protected call's caught signal lands on the fourth and a throw
// to its tag on the fifth (`t2_resume` there), which hand the continuation
// the condition, or the value thrown, instead. Saved Values are therefore registers of a live frame: `Vm::collect`
// traces and forwards them, the layout's width being the engine's top while it
// runs (`Suspended::top`), and an escape pops the activation like any other
// frame. The continuation is a `fn` pointer, named by
// a fixnum register through `MutatorRest::continuations`, so it captures nothing.
//
// While the activation runs, `e.function` is `K_FUNCTION`; the caller's is in
// its frame. No K_CODE instruction reads it; a callee's base is the
// activation's own width.
/// `Engine::function` in a continuation (`K_CODE`) activation, which runs no
/// function's code: the record's top then reads the layout's own width. No
/// `K_CODE` instruction reads `e.function`; `ret` and unwinding restore the
/// caller's from its frame.
pub(super) const K_FUNCTION: usize = u32::MAX as usize;
pub(super) const K_RES: usize = 0;
pub(super) const K_THEN: usize = 1;
pub(super) const K_F: usize = 2;
pub(super) const K_SAVED_N: usize = 3;
pub(super) const K_ARGS_N: usize = 4;
pub(super) const K_PRIM: usize = 5;
pub(super) const K_SAVED: usize = 6;
// Never an entry-cache index: K_CODE calls do not use the site caches.
pub(super) static K_CODE: [Inst; 6] = [Inst::k(t2_call, 0), Inst::k(t2_resume, 1), Inst::k(audited::t_return, 2), Inst::k(t2_resume, 3), Inst::k(t2_resume, 4), Inst::k(t2_resume, 5)];
/// GNU counts one level for `eval` and one for its form's `eval_sub`,
/// whose function call adds none; here `eval`'s continuation activation and
/// its request closure each hold a frame, and the callee a third. So while a
/// non-counting activation is live its engine counts one level
/// fewer: COUNTS false as it is pushed, true as its last continuation is done.
fn count_level(e: &mut Engine<'_>, counts: bool) {
    if counts {
        e.free_levels -= 1;
        e.depth_offset = e.depth_offset.wrapping_add(1);
    } else {
        e.free_levels += 1;
        e.depth_offset = e.depth_offset.wrapping_sub(1);
    }
}
/// Whether `K_THEN`'s PACKED names a protect (`K_PROTECT_SHIFT`) with its
/// `K_FREE_LEVEL` bit: a plain continuation's index uses the low bits.
pub(super) const fn free_level_packed(packed: usize) -> bool {
    packed >> K_PROTECT_SHIFT != 0 && packed & K_FREE_LEVEL != 0
}
/// Where a protected call's caught signal lands (`Step::Protected`).
const K_CAUGHT: usize = 3;
/// Where a throw to a protected call's tag lands.
const K_THROWN: usize = 4;
/// Where an escape its guard left lands at a protected call's cleanup
/// (`Protect::unwound`), the escape kept in its resume record.
const K_UNWOUND: usize = 5;
/// `K_THEN` holds a call's continuation index, or a protected call's
/// `Protect` index plus one above this bit (`Continuations::protect`).
const K_PROTECT_SHIFT: u32 = 32;
/// In `K_THEN` below the shift, a non-counting protect's bit: its
/// level (`count_level`) and its callee's frame (`call_window`) uncounted.
const K_FREE_LEVEL: usize = 1;
/// Where a continuation activation's call came back: which of its
/// `Protect`'s continuations runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Landing {
    Returned,
    Caught,
    Thrown,
    Unwound,
}
pub(super) fn k_count(v: Value) -> usize {
    v.integer_value().expect("continuation count register") as usize
}
/// Registers used by a continuation activation with these count registers.
pub(super) fn k_width(saved_n: Value, args_n: Value) -> usize {
    K_SAVED + k_count(saved_n) + k_count(args_n)
}

/// Act on a Step produced at `pc`: a call site, or `K_CODE[1]` when a
/// continuation ran in its own activation (which a further Call then reuses).
#[inline(never)]
pub(super) fn take_step<'x>(
    e: &mut Engine<'_>,
    pc: Pc<'x>,
    target: Value,
    step: std::result::Result<prim::Step, Option<(Value, Value)>>,
) -> Continue<'x> {
    if !e.vm.request_code.released.is_empty() { release_requests(e); }
    // BOUND: what the step's body bound for the activation its call
    // opens (`Vm::bind_for_step`); a continuation's are in its own already.
    let bound = std::mem::take(&mut e.vm.mutator.step_bound);
    let caller = Caller { pc, target, bound };
    let step = match step {
        Err(signal) => return step_escape(e, signal),
        Ok(step) => step,
    };
    let entered = match step {
        // Collections are lends, which the dispatch makes (`continue_at`).
        prim::Step::Collect => {
            leave_native(e);
            return Continue::Collect(pc);
        }
        prim::Step::CollectIdle => {
            leave_native(e);
            return Continue::CollectIdle(pc);
        }
        prim::Step::ResumeLoad { unwinding } => return if unwinding { Continue::UnwindLoad } else { Continue::ResumeLoad },
        prim::Step::RetryLoad => return Continue::RetryLoad,
        prim::Step::Safepoint => {
            leave_native(e);
            e.set_reg(pc.a(), Value::NIL);
            return Continue::PollAfter(pc);
        }
        prim::Step::Done(value) => return finish_step(e, pc, value),
        prim::Step::Call { f, args, then, saved } => caller.call(e, f, args, then, saved),
        prim::Step::Protected { f, args, protect, saved } => caller.protect(e, f, args, protect, saved),
        // Only a continuation may ask again (`resume_step`).
        prim::Step::Again { .. } => {
            fail(e, "Step::Again outside a continuation");
            return Continue::Stop;
        }
        prim::Step::Handle { body, handlers } => caller.handle(e, body, handlers),
        // A parked call has no callee. It resumes on what woke it, in K_RES.
        prim::Step::Park { wait, then, saved } => {
            if !caller.call(e, Value::NIL, Vec::new(), then, saved) { return lend::refused_park(e); }
            e.park = Some(*wait);
            return Continue::Park;
        }
    };
    if !entered { return Continue::Stop; }
    // Every Value of the request now lives in registers or traced handler storage.
    e.budget -= 1;
    if e.budget < 0 { Continue::Poll(Pc::k_call()) } else { step_at(e, Pc::k_call()) }
}

fn step_escape(e: &mut Engine<'_>, signal: Option<(Value, Value)>) -> Continue<'static> {
    if let Some((condition, data)) = signal {
        e.escape = Some(Escape::Signal(condition, data));
    } else {
        // A watcher's escape, its handler search already done.
        e.escape = e.vm.mutator.propagated_escape.take();
        e.escape_hooked = std::mem::take(&mut e.vm.mutator.propagated_escape_hooked);
        e.failed_eval_depth = e.vm.mutator.propagated_eval_depth.take();
    }
    Continue::Stop
}

/// The same call site may open a normal, protected, handler or parked activation.
struct Caller<'x> {
    pc: Pc<'x>,
    target: Value,
    bound: usize,
}

impl Caller<'_> {
    fn reserve(&self, e: &mut Engine<'_>, args: &[Value], saved: &[Value]) -> Option<usize> {
        reserve_activation(e, self.pc, self.bound, K_SAVED + saved.len() + args.len())
    }

    fn call(self, e: &mut Engine<'_>, f: Value, args: Vec<Value>, then: prim::Then, saved: Vec<Value>) -> bool {
        let Some(offset) = self.reserve(e, &args, &saved) else { return false };
        let index = e.vm.mutator_rest.continuations.index(then);
        write_activation(e, offset, self.target, index, f, saved, args);
        true
    }

    fn protect(self, e: &mut Engine<'_>, f: Value, args: Vec<Value>, protect: &'static prim::Protect, saved: Vec<Value>) -> bool {
        let Some(offset) = self.reserve(e, &args, &saved) else { return false };
        let index = protect_index(e, protect, &saved);
        write_activation(e, offset, self.target, index, f, saved, args);
        protect_call(e, protect);
        true
    }

    /// Install handlers only after the body has its continuation frame.
    fn handle(self, e: &mut Engine<'_>, body: Value, handlers: Vec<(Value, Value)>) -> bool {
        if !self.call(e, body, Vec::new(), handler_bind_return, Vec::new()) {
            return false;
        }
        let mark = e.vm.mutator.signal_handlers.len();
        for (conditions, function) in handlers.into_iter().rev() {
            e.vm.mutator.signal_handlers.push(SignalHandler::Bind { conditions, function, group: mark });
        }
        e.controls.push(Control { kind: ControlKind::HandlerBind { mark },
            dest: 0, target: 0, dynamic: e.vm.mutator.dynamic.len(), registry: None });
        true
    }
}

/// Reuse the activation on a resume. Otherwise push the current frame
/// and enter the new activation only after the register file has room.
fn reserve_activation(e: &mut Engine<'_>, pc: Pc<'_>, bound: usize, width: usize) -> Option<usize> {
    let resuming = pc.is_k(1);
    let base = e.frame_base();
    let offset = if resuming {
        base
    } else {
        if !depth_room(e) { return None; }
        let width = if pc.is_k(0) {
            // Current frame is a continuation activation, so its count registers hold fixnums.
            k_width(e.reg(K_SAVED_N), e.reg(K_ARGS_N))
        } else {
            e.vm.functions[e.function].regs.max(1)
        };
        base + width
    };
    // The layout goes at OFFSET, with `WINDOW` slots above it, as any window.
    let Some(need) = offset.checked_add(width).and_then(|end| end.checked_add(WINDOW)) else {
        fail(e, "register storage exhausted");
        return None;
    };
    if need > e.vm.mutator.stack.len() && grow_registers(e, e.regs, need).is_none() {
        fail(e, "register storage exhausted");
        return None;
    }
    if !resuming {
        e.vm.mutator_rest.frames.push(Frame {
            pc: pc.get().wrapping_add(1) as usize,
            regs: e.regs as usize,
            dest: pc.a() as u32,
            function: e.function as u32,
            dynamic: e.dynamic as u32,
            entry_dynamic: (e.vm.mutator.dynamic.len() - bound) as u32,
            controls_base: e.controls_base as u32,
            mark: e.native_mark.take().unwrap_or(NO_MARK) as u32,
        });
        e.call_flags &= !CF_NATIVE;
        e.controls_base = e.controls.len();
        e.regs = e.vm.mutator.stack.as_mut_ptr().wrapping_add(offset);
        e.function = K_FUNCTION;
        e.dynamic = e.vm.mutator.dynamic.len() - bound;
    }
    Some(offset)
}

fn write_activation(e: &mut Engine<'_>, offset: usize, target: Value, index: usize, f: Value, saved: Vec<Value>, args: Vec<Value>) {
    let width = K_SAVED + saved.len() + args.len();
    let count = |n: usize| Value::integer(n as i64).expect("register count");
    let header = [Value::NIL, count(index), f, count(saved.len()), count(args.len()), target];
    e.vm.mutator.stack[offset..offset + K_SAVED].copy_from_slice(&header);
    e.vm.mutator.stack[offset + K_SAVED..offset + K_SAVED + saved.len()].copy_from_slice(&saved);
    e.vm.mutator.stack[offset + K_SAVED + saved.len()..offset + width].copy_from_slice(&args);
    e.vm.mutator_rest.step_vecs.give(saved);
    e.vm.mutator_rest.step_vecs.give(args);
    e.raise_stack_used(offset + width);
    e.spread_end = 0;
    e.call_flags &= !CF_SPREAD;
}

/// Record an internal frame before the request's saved values move into registers.
fn protect_index(e: &mut Engine<'_>, protect: &'static prim::Protect, saved: &[Value]) -> usize {
    let internal = protect.frame != crate::step_call::CallFrame::Ordinary;
    if internal {
        count_level(e, false);
        lend::internal_call(e, protect.frame, saved);
    }
    ((e.vm.mutator_rest.continuations.protect_index(protect) + 1) << K_PROTECT_SHIFT)
        | (usize::from(internal) * K_FREE_LEVEL)
}

/// A completed continuation may still owe a handler exit or an unwind.
#[inline]
fn finish_step<'x>(e: &mut Engine<'_>, pc: Pc<'x>, value: Value) -> Continue<'x> {
    leave_native(e);
    if pc.is_k(1) && e.controls.len() > e.controls_base
        && e.controls.last().is_some_and(|c| matches!(c.kind, ControlKind::HandlerBind { .. })) {
        let control = e.controls.pop().unwrap();
        release_control(e, &control);
    }
    // An unwound cleanup's end (`Protect::unwound`): its escape
    // goes on, as `Op::ResumeExit` resumes a protect region's.
    if pc.is_k(1) && e.controls.len() > e.controls_base
        && e.controls.last().is_some_and(Control::is_cleanup) {
        let Some(Control { kind: ControlKind::Resume { exit, diagnostic, marks }, .. }) = e.controls.pop() else { unreachable!("a cleanup's record resumes") };
        e.vm.mutator.cleanup_ends(marks);
        e.escape = Some(exit);
        e.escape_hooked = true;
        e.error = diagnostic;
        return Continue::Stop;
    }
    e.set_reg(pc.a(), value);
    step_after(e, pc)
}
/// Where a step continues once its Values are in registers or handler storage:
/// PC, after any writes it queued.
#[inline]
pub(super) fn step_at<'x>(e: &Engine<'_>, pc: Pc<'x>) -> Continue<'x> {
    if e.vm.mutator.deferred_writes.is_empty() { Continue::At(pc) } else { Continue::Drain(pc) }
}
/// Where a finished step continues: the instruction after PC, once queued writes drain.
#[inline]
fn step_after<'x>(e: &Engine<'_>, pc: Pc<'x>) -> Continue<'x> {
    if e.vm.mutator.deferred_writes.is_empty() { Continue::After(pc) } else { Continue::DrainAfter(pc) }
}
fn handler_bind_return(_: &mut prim::Leaf<'_>, value: Value, _: &[Value]) -> prim::Next {
    Ok(prim::Step::Done(value))
}

fn landed(e: &mut Engine<'_>, landing: Landing, packed: usize) -> (prim::Then, Value) {
    let mut result = e.reg(K_RES);
    // The guard is finished, even if its continuation calls Lisp again.
    if free_level_packed(packed) { count_level(e, true); }
    let then = match packed >> K_PROTECT_SHIFT {
        0 => e.vm.mutator_rest.continuations.get(packed),
        index => {
            // Every landing leaves the guard first: the continuation
            // runs outside it. An unwound one's guard went as its
            // escape passed, the escape now in the resume record.
            let protect = e.vm.mutator_rest.continuations.protect(index - 1);
            if let Landing::Unwound = landing {
                result = unwound_outcome(e);
                protect.unwound.expect("an unwound landing's cleanup")
            } else {
                unprotect(e);
                match landing {
                    Landing::Returned => protect.then,
                    Landing::Caught => protect.caught,
                    Landing::Thrown | Landing::Unwound => protect.thrown,
                }
            }
        }
    };
    (then, result)
}

/// Run the continuation of the current activation on `K_RES` and its saved
/// registers, copied for the duration of a leaf call that cannot collect.
#[inline(never)]
fn resume_step(e: &mut Engine<'_>, landing: Landing) -> Continue<'static> {
    let packed = k_count(e.reg(K_THEN));
    let (then, result) = landed(e, landing, packed);
    let n = k_count(e.reg(K_SAVED_N));
    // Copied off the register stack, which the continuation may widen; on
    // the native stack for the common counts, as a primitive's arguments
    // are (`Vm::call_generated`).
    let mut small = [Value::NIL; 16];
    let heap;
    let saved: &[Value] = if n <= small.len() {
        small[..n].copy_from_slice(e.regs_slice(K_SAVED, n));
        &small[..n]
    } else {
        heap = e.regs_slice(K_SAVED, n).to_vec();
        &heap
    };
    let prim = e.reg(K_PRIM);
    let step = {
        let _native = crate::stall_sample::NativeGuard::enter(prim.0);
        e.vm.resume_generated(then, result, saved)
    };
    match step {
        // The same call again, one saved register changed: the argument
        // registers, which no callee frame overlaps, stand as they are.
        // Not from a protected activation, whose condition case its
        // return took away.
        Ok(prim::Step::Again { f, register, value }) => {
            if packed >> K_PROTECT_SHIFT != 0 || register >= n {
                fail(e, "Step::Again from a protected activation or past its registers");
                return Continue::Stop;
            }
            e.set_reg(K_SAVED + register, value);
            e.set_reg(K_F, f);
            e.set_reg(K_RES, Value::NIL);
            // Then call K_F again, as a `Call` continues (`take_step`).
            e.spread_end = 0;
            e.call_flags &= !CF_SPREAD;
            e.budget -= 1;
            if e.budget < 0 { Continue::Poll(Pc::k_call()) } else { step_at(e, Pc::k_call()) }
        }
        step => take_step(e, Pc::k_resume(e), prim, step),
    }
}
/// Put the continuation activation now current under PROTECT's guard: a
/// signal its condition case catches lands at `K_CAUGHT` with `(condition
/// . data)` in `K_RES`, a throw to its tag at `K_THROWN` with the value
/// (`land`); any escape they leave at `K_UNWOUND` when it has a cleanup,
/// a protect region outside them.
#[inline(never)]
fn protect_call(e: &mut Engine<'_>, protect: &prim::Protect) {
    let dynamic = e.vm.mutator.dynamic.len();
    if protect.unwound.is_some() {
        e.controls.push(Control { kind: ControlKind::Protect { end: 0 }, dest: K_RES, target: K_UNWOUND, dynamic, registry: None });
    }
    let pushed = e.vm.push_guard(protect.guard);
    if let Some((registry, tag)) = pushed.catch {
        e.controls.push(Control { kind: ControlKind::Catch(tag), dest: K_RES, target: K_THROWN, dynamic, registry: Some(registry) });
    }
    if let Some((registry, choices)) = pushed.condition {
        e.controls.push(Control { kind: ControlKind::Condition(choices), dest: K_RES, target: K_CAUGHT, dynamic, registry: Some(registry) });
    }
    if let Some(mark) = pushed.bind {
        e.controls.push(Control { kind: ControlKind::HandlerBind { mark }, dest: 0, target: 0, dynamic, registry: None });
    }
}
/// Take what is left of the current continuation activation's guard away
/// (`protect_call`): all of it after a return, the catch after a caught
/// signal, nothing after a throw to the tag. A cleanup's resume record,
/// beneath a call its cleanup protected, stays for the cleanup's end.
fn unprotect(e: &mut Engine<'_>) {
    while e.controls.len() > e.controls_base && !e.controls.last().is_some_and(Control::is_cleanup) {
        let control = e.controls.pop().expect("a guard's control");
        release_control(e, &control);
    }
}
/// The outcome of the escape an unwound cleanup runs for, from the resume
/// record its landing pushed (`Protect::unwound`).
fn unwound_outcome(e: &mut Engine<'_>) -> Value {
    let Some(Control { kind: ControlKind::Resume { exit, .. }, .. }) = e.controls.last() else {
        unreachable!("an unwound landing keeps its escape");
    };
    exit.outcome(&mut prim::Leaf::new(e.vm))
}
/// `K_CODE[0]`: call `K_F` on the argument registers.
#[cfg_attr(not(test), expect(unused_mut, reason = "test counter writes e.vm.test_stats.k_entry_hits"))]
fn t2_call(mut e: Eng<'_, '_>, _r: *mut Value, raw_pc: *const Inst) -> Value {
    let pc = Pc::k_call();
    debug_assert!(std::ptr::eq(raw_pc, pc.get()), "t2_call runs only at K_CODE[0]");
    let _ = raw_pc;
    let saved = k_count(e.reg(K_SAVED_N));
    let argc = k_count(e.reg(K_ARGS_N));
    let target = e.reg(K_F);
    if let Some((slot, entry)) = remembered_slot(&e, target) {
        match entry.target {
            SymbolTarget::Leaf(leaf) if entry.simple_arity == SYMBOL_LEAF_ENTRY + argc => {
                crate::stall_sample::set_leaf(e.vm.slots[slot].function.0);
                return leaf_call(e, pc, leaf, K_SAVED + saved, argc);
            }
            SymbolTarget::Closure(function) => {
                #[cfg(test)]
                { e.vm.test_stats.k_entry_hits += 1; }
                let closure = e.vm.slots[slot].function;
                let width = K_SAVED + saved + argc;
                return enter_closure(e, pc, closure, function, entry.simple_arity, width, K_SAVED + saved, argc);
            }
            _ => {}
        }
    }
    t2_dispatch(e, pc, target, K_SAVED + saved, argc)
}

/// `K_CODE[1]`: run the continuation on `K_RES` and the saved registers;
/// `K_CODE[3]` (`K_CAUGHT`): run a protected call's `caught` continuation
/// on the caught `(condition . data)` in `K_RES`, where its signal landed;
/// `K_CODE[4]` (`K_THROWN`): its `thrown` on the value thrown to its tag;
/// `K_CODE[5]` (`K_UNWOUND`): its `unwound` on the escape's outcome.
fn t2_resume(mut e: Eng<'_, '_>, _r: *mut Value, pc: *const Inst) -> Value {
    let at = |index: usize| std::ptr::eq(pc, std::ptr::from_ref(&K_CODE[index]));
    let landing = if at(K_CAUGHT) {
        Landing::Caught
    } else if at(K_THROWN) {
        Landing::Thrown
    } else if at(K_UNWOUND) {
        Landing::Unwound
    } else {
        Landing::Returned
    };
    let to = resume_step(&mut e, landing);
    continue_at(e, to)
}
/// Ordinary call semantics from the continuation activation. It mirrors
/// `invoke_full` but never touches the site caches, and places a callee frame
/// after the activation's own registers rather than the caller function's.
#[cold]
#[inline(never)]
pub(super) fn t2_dispatch(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let function = e.vm.sympos_bare(target);
    let Some(target) = resolve_function(&mut e, function) else { return Value::UNBOUND; };
    // A closure is neither an autoload nor a lambda list, `lend_target`'s
    // two cases, both conses.
    if target.tag_is(4) { return t2_enter_closure(e, pc, target, start, argc); }
    if target.tag_is(3) {
        match lend_target(&mut e, pc, (function, target), (start, argc), true) {
            Slow::Autoload(retry) => return orchestrate(e, retry, autoload_call, continue_at),
            Slow::Lambda(retry) => return orchestrate(e, retry, lambda_call, continue_at),
            Slow::Raise(raised) => return orchestrate(e, raised, lambda_list_raise, continue_at),
            Slow::Done => {}
        }
    }
    if prim::generated(target).is_some() {
        // Only ordinary continuation calls (callee in `K_F`, args in the `K_F`
        // window, nothing watching) may enter `leaf_call`; watched or spread
        // calls (`apply` via `run-hook-wrapped`) go straight to `enter_generated`.
        if (e.call_flags | e.vm.call_flags) == 0 && e.vm.tracking.is_none() {
            debug_assert_eq!(function, e.reg(K_F));
            if let Some(leaf) = t2_remember_leaf(&mut e, function, target, argc) {
                crate::stall_sample::set_leaf(target.0);
                return leaf_call(e, pc, leaf, start, argc);
            }
        }
        return enter_generated(e, pc, target, start, argc);
    }
    if !target.tag_is(6) { return raise_uncallable(&mut e, function, target); }
    let Some(p) = prim::legacy(target) else { return fail(&mut e, "invalid primitive reference"); };
    let base = e.frame_base();
    match primitive_path(target) {
        PrimitivePath::Apply => {
            enter_native::<true>(&mut e, pc, Value::reference(Primitive::Apply as usize, 6), start, argc);
            // A continuation's callee starts after its own layout.
            let at = base + k_width(e.reg(K_SAVED_N), e.reg(K_ARGS_N));
            let regs = e.regs;
            let (r, offset) = t2_prepare_apply(&mut e, regs, base + start, argc, at);
            if r.is_null() { return Value::UNBOUND; }
            let (target, count) = (e.apply_function.expect("the spread's function"), e.spread_end - offset);
            t2_dispatch(e, pc, target, offset - base, count)
        }
        // These use neither the site caches nor the caller's width.
        PrimitivePath::Escape | PrimitivePath::Lisp => invoke_full(e, pc, target, start, argc),
        PrimitivePath::Value => {
            enter_native::<false>(&mut e, pc, target, start, argc);
            let Some(value) = measured_primitive_value(&mut e, p, base + start, argc, crate::prim_call::legacy_call(p)) else { return Value::UNBOUND; };
            leave_native(&mut e);
            e.set_reg(pc.a(), value);
            if e.vm.mutator.deferred_writes.is_empty() { continue_at(e, Continue::After(pc)) } else { drain_after(e, pc) }
        }
    }
}
