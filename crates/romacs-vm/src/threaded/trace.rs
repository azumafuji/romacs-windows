//! Call and return bookkeeping for backtraces, hooks and the debugger.
use super::{
    CF_APPLY_FN, CF_APPLY_MARK, CF_NATIVE, CF_SPREAD, CallKind, Continue, Eng, Engine, Form, Frame,
    Gc, Inst, K_F, NO_MARK, Nested, Orch, Pc, Plain, Value, Vm, audited, backtrace, continue_at,
    fail, orchestrate,
};
use super::frames::{DERIVED, EXIT_FLAG};
use super::slow_call::nested_then;
use super::unwind::{quoted, unbind_lent, unbind_now};

// Keep metadata allocation and cleanup out of threaded callers so optimized
// non-LTO builds can tail-dispatch after the operation completes.
#[inline(never)]
pub(super) fn leave_native(e: &mut Engine<'_>) {
    if let Some(mark) = e.native_mark.take() && mark != NO_MARK { e.vm.trace_leave(mark); }
    // A native target of `apply` has read its spread.
    e.spread_end = 0;
    e.call_flags &= !(CF_NATIVE | CF_SPREAD);
    // Native code allocated another step, or a poll was asked for: poll, and
    // collect if due, at the next tick. The request stays until a poll
    // settles it; an engine that may not collect (nested, or held) leaves it
    // to the one it returns to, polling at its own pace meanwhile.
    if e.vm.poll_requested() && e.vm.may_collect(1) { e.budget = 0; }
}
#[inline(never)]
pub(super) fn leave_call(e: &mut Engine<'_>, mark: usize) {
    if mark < DERIVED as usize {
        e.vm.trace_leave(mark);
    } else if mark != NO_MARK && (e.vm.profiler.active || mark & EXIT_FLAG as usize != 0) {
        leave_derived(e, mark);
    }
}
/// A derived call's leave with a hook armed: the profilers sample, and its
/// debug-on-exit flag drops with it.
#[cold]
#[inline(never)]
fn leave_derived(e: &mut Engine<'_>, mark: usize) {
    if e.vm.profiler.active { e.vm.profile_boundary(); }
    if mark & EXIT_FLAG as usize != 0 {
        e.vm.mutator_rest.flagged_frames -= 1;
        e.vm.debug_hooks_changed();
    }
}
/// A normal return's leave: `ret` has run the hooks.
#[inline(never)]
fn leave_return(e: &mut Engine<'_>, mark: usize) {
    if mark < DERIVED as usize {
        e.vm.mutator.backtrace.leave(mark);
    } else if mark & EXIT_FLAG as usize != 0 {
        // A flagged derived call returning with the hooks off (another
        // owner's turn reset them): its flag leaves with it.
        leave_derived(e, mark);
    }
}
/// A call's backtrace entry, the common case: its arguments in the caller's
/// registers, no hook armed, room in the activations. It makes no call, so
/// it saves no registers; any other case jumps to `trace_call_slow`.
#[inline(never)]
pub(super) fn trace_call<const LISP: bool>(e: &mut Engine<'_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> usize {
    // The callee the entry names: the symbol of a named call, the value
    // a `funcall` was given, else TARGET.
    let function = if pc.is_k(0) {
        e.reg(K_F)
    } else {
        match pc.call_kind() {
            CallKind::Direct | CallKind::Sealed => Value::reference(pc.b() + 1, 7),
            CallKind::Call | CallKind::Map => e.reg(pc.b()),
            CallKind::None => target,
        }
    };
    if e.apply_function.is_some() || e.vm.profiler.active || !e.vm.mutator.backtrace.has_room() {
        let base = e.frame_base() + start;
        return trace_call_slow::<LISP>(e, function, base, argc);
    }
    let offset = e.frame_base() + start;
    let arguments = backtrace::Arguments::Registers { stack: e.vm.mutator.stack.depth(), offset, count: argc };
    e.vm.mutator.backtrace.enter_within(function, arguments, e.vm.mutator.dynamic.len())
}
/// `trace_call`'s other cases: a spread's callee, a hook armed, or no room
/// in the activations. Arguments sit at `OFFSET..OFFSET+ARGC` in the running file.
#[inline(never)]
fn trace_call_slow<const LISP: bool>(e: &mut Engine<'_>, function: Value, offset: usize, argc: usize) -> usize {
    // The spreader carries the final original function through nested
    // apply calls. Reading the outer call's first argument loses aliases
    // and can mislabel a real failing callee as apply itself.
    let spread = e.apply_function.take();
    e.call_flags &= !CF_APPLY_FN;
    let function = spread.unwrap_or(function);
    // GNU records a pointer to the caller's pushed arguments; so does this,
    // as an offset into the register stack. `apply`'s spread is the
    // exception: the callee's frame overwrites it, so those are copied.
    let arguments = if spread.is_some() {
        let m = &mut e.vm.mutator;
        m.backtrace.copied(&m.stack[offset..offset + argc])
    } else {
        backtrace::Arguments::Registers { stack: e.vm.mutator.stack.depth(), offset, count: argc }
    };
    // One test for every call boundary hook; the hooked path is cold.
    if e.vm.profiler.active {
        return hooked_call::<LISP>(e, function, arguments);
    }
    e.vm.mutator.backtrace.enter(function, arguments, e.vm.mutator.dynamic.len())
}
/// A call's backtrace entry while a hook is armed: the profilers sample the
/// stack it is entered from, and a Lisp call may stop for
/// `debug-on-next-call`.
#[cold]
#[inline(never)]
fn hooked_call<const LISP: bool>(e: &mut Engine<'_>, function: Value, args: backtrace::Arguments) -> usize {
    e.vm.profile_boundary();
    let mark = e.vm.mutator.backtrace.enter(function, args, e.vm.mutator.dynamic.len());
    if LISP { arm_debug_on_call(e, mark); }
    mark
}
/// GNU `do_debug_on_call` for the Lisp call MARK enters, when
/// `debug-on-next-call` is set: clear it, flag the call debug-on-exit, and
/// stop at the call's first poll, its frame in place (`debug_on_call`).
/// Primitives are no stops (DIVERGENCES DBG-NEXT-CALL); the variable stays
/// set through them.
#[cold]
#[inline(never)]
pub(super) fn arm_debug_on_call(e: &mut Engine<'_>, mark: usize) {
    if !e.vm.profiler.next_call || e.vm.profiler.held != 0 { return; }
    e.vm.forwarded.clear_debug_on_next_call();
    let token = e.vm.mutator.backtrace.frames[mark].token;
    e.vm.mutator.backtrace.set_debug_on_exit(token, true);
    e.vm.debug_hooks_changed();
    e.vm.profiler.debug_call = true;
    e.budget = 0;
}
/// GNU `call_debugger`'s form: `debugger` on ARGS under its bindings. Run as
/// the engine's own code, it adds no frame under the debugger's.
fn debugger_form(vm: &Vm, args: &[Value]) -> Form {
    let sym = |name: &str| Form::Sym(name.into());
    let bind = |name: &str, value: &str| Form::List(vec![sym(name), sym(value)]);
    let mut call = vec![sym("funcall"), sym("debugger")];
    call.extend(args.iter().map(|&arg| quoted(vm, arg)));
    let bindings = Form::List(vec![bind("debugger-may-continue", "t"), bind("inhibit-redisplay", "nil"),
                                   bind("inhibit-debugger", "t"), bind("inhibit-changing-match-data", "nil")]);
    let note = Form::List(vec![sym("setq"), sym("debug-on-next-call"), sym("nil"),
                               sym("internal-when-entered-debugger"), sym("num-nonmacro-input-events")]);
    Form::List(vec![sym("progn"), note, Form::List(vec![sym("let"), bindings, Form::List(call)])])
}
/// `nested_then`, with two hundred levels borrowed. The reserve is taken at
/// the engine's depth, which `eval_depth` learns only at a nested boundary.
pub(super) fn nested_with_room<'a, 'b, B: Plain>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, call: Nested<'_>, b: B,
    then: impl FnOnce(&mut Engine<'a>, B, Value) + Copy + 'static) -> bool {
    let token = m.leaf((), |e, ()| {
        let saved_depth = e.swap_eval_depth();
        let token = e.vm.max_ensure_room(200);
        e.vm.mutator.eval_depth = saved_depth;
        token
    });
    let out = nested_then(m, gc, call, b, then);
    m.leaf(token, |e, token| if let Some(old) = token { e.vm.restore_stack_limits(old) });
    out
}
/// Run the debugger's FORM (`debugger_form`) with this activation
/// suspended, borrowing two hundred levels; its value goes to the
/// destination register of the instruction at DEST, when given. False with
/// its escape pending.
fn debugger_lent<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, form: &Form, dest: Option<Pc<'_>>) -> bool {
    nested_with_room(m, gc, Nested::Form(form), dest.map(super::lend::Pc::a), |e, dest, value| {
        if let Some(dest) = dest { e.set_reg(dest, value); }
    })
}
/// `debug-on-next-call`'s stop, at the first poll of the call it armed.
#[cold]
#[inline(never)]
pub(super) fn debug_on_call(mut e: Eng<'_, '_>, pc: Pc<'_>) -> Value {
    let form = entry_form(&mut e);
    orchestrate(e, (pc, form), debugged_call, continue_at)
}
/// An entry stop's work before its lend: `debug-on-next-call` disarmed,
/// and the debugger's form, `(lambda)`. Out of line, with every address it
/// takes, so the stop's frame takes none and its continuation is a jump: a
/// stop can repeat in a loop.
#[inline(never)]
#[expect(clippy::unnecessary_box_returns, reason = "a Form returned by value would come back through the stop's frame, whose continuation must stay a jump")]
fn entry_form(e: &mut Engine<'_>) -> Box<Form> {
    e.vm.profiler.debug_call = false;
    let code = e.vm.intern("lambda");
    Box::new(debugger_form(e.vm, &[code]))
}
/// An exit stop's work before its lend, as `entry_form`: the activation's
/// exit flags from MARK dropped, and the debugger's form, `(exit VALUE)`.
#[inline(never)]
#[expect(clippy::unnecessary_box_returns, reason = "a Form returned by value would come back through the stop's frame, whose continuation must stay a jump")]
fn exit_form(e: &mut Engine<'_>, mark: usize, value: Value) -> Box<Form> {
    if mark >= DERIVED as usize {
        // The returning frame is the innermost.
        if e.vm.mutator_rest.frames.last_mut().is_some_and(|frame| frame.set_exit_flag(false)) {
            e.vm.mutator_rest.flagged_frames -= 1;
        }
    } else {
        e.vm.mutator.backtrace.drop_exit_flags_from(mark);
    }
    e.vm.debug_hooks_changed();
    let exit = e.vm.intern("exit");
    Box::new(debugger_form(e.vm, &[exit, value]))
}
#[inline(never)]
fn debugged_call<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, (pc, form): (Pc<'x>, Box<Form>)) -> Continue<'x> {
    if debugger_lent(&mut m, gc.by_ref(), &form, None) { Continue::Poll(pc) } else { Continue::Stop }
}
/// GNU funcall's debug-on-exit: the debugger gets `(exit VALUE)` as a
/// flagged activation returns normally, and its value is returned instead.
#[cold]
#[inline(never)]
fn debug_on_exit(mut e: Eng<'_, '_>, pc: Pc<'_>, mark: usize) -> Value {
    let value = e.reg(pc.a());
    let form = exit_form(&mut e, mark, value);
    orchestrate(e, (pc, form), debugged_exit, continue_at)
}
#[inline(never)]
fn debugged_exit<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, (pc, form): (Pc<'x>, Box<Form>)) -> Continue<'x> {
    if debugger_lent(&mut m, gc.by_ref(), &form, Some(pc)) { Continue::Return(pc) } else { Continue::Stop }
}
/// The backtrace mark of a native entry of TARGET: the native activation's,
/// or, APPLY, the one its spread's callee keeps (`apply_mark`).
#[inline(never)]
pub(super) fn enter_native<const APPLY: bool>(e: &mut Engine<'_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) {
    let mark = if let Some(mark) = e.native_mark.take() {
        mark
    } else {
        trace_call::<false>(e, pc, target, start, argc)
    };
    if APPLY {
        // A callee's physical activation owns its whole native apply chain.
        // This keeps genuine apply operations visible until the final callee
        // leaves.
        e.apply_mark.get_or_insert(mark);
        e.call_flags = (e.call_flags & !CF_NATIVE) | CF_APPLY_MARK;
    } else {
        e.native_mark = Some(e.apply_mark.take().unwrap_or(mark));
        e.call_flags = (e.call_flags & !CF_APPLY_MARK) | CF_NATIVE;
    }
}

/// Whether `Op::Return` must take `ret_slow` (dynamic bindings, control
/// regions, profiler hooks, or a non-derived / exit-flagged caller mark).
#[inline]
pub(super) fn ret_needs_slow(en: &Engine<'_>) -> bool {
    if en.vm.mutator.dynamic.len() != en.dynamic
        || en.controls.len() != en.controls_base
        || en.vm.profiler.active
    {
        return true;
    }
    let frames = &en.vm.mutator_rest.frames;
    let len = frames.len();
    len > en.frames_base && frames[len - 1].mark.cast_signed() < DERIVED.cast_signed()
}
/// Restore FRAME's engine state, store VALUE in its destination register, and
/// return its continuation PC.
#[inline]
fn restore_caller_frame(en: &mut Engine<'_>, frame: &Frame, value: Value) -> *const Inst {
    let regs = frame.regs as *mut Value;
    en.function = frame.function as usize;
    en.dynamic = frame.dynamic as usize;
    en.controls_base = frame.controls_base as usize;
    en.regs = regs;
    en.set_reg(frame.dest as usize, value);
    frame.pc as *const Inst
}
/// Pop a derived caller frame for `t_return` (null when returning out of the
/// engine's top activation).
#[inline]
pub(super) fn pop_fast_frame(en: &mut Engine<'_>, value: Value) -> *const Inst {
    let frames = &mut en.vm.mutator_rest.frames;
    if frames.len() <= en.frames_base { return std::ptr::null(); }
    let Some(frame) = frames.pop() else { return std::ptr::null(); };
    restore_caller_frame(en, &frame, value)
}
/// Pop a caller frame on `ret_slow`, leaving its native activation and
/// storing VALUE into the caller's destination register.
#[inline(never)]
pub(super) fn pop_slow_frame(en: &mut Engine<'_>, value: Value) -> *const Inst {
    let Some(frame) = en.pop_frame() else { return std::ptr::null(); };
    leave_return(en, frame.mark as usize);
    restore_caller_frame(en, &frame, value)
}
#[cold]
#[inline(never)]
pub(super) fn ret_slow(mut e: Eng<'_, '_>, pc: Pc<'_>) -> Value {
    let en: &mut Engine<'_> = &mut e;
    if en.vm.mutator.dynamic.len() != en.dynamic {
        let n = en.vm.mutator.dynamic.len() - en.dynamic;
        match return_unbind_now(en, n) {
            Some(true) => return Value::UNBOUND,
            Some(false) => return continue_at(e, Continue::Return(pc)),
            None => return orchestrate(e, (pc, n), return_lent, continue_at),
        }
    }
    if en.controls.len() != en.controls_base {
        return fail(en, "invalid image return through control region");
    }
    // The return's one hook test, in place of `trace_leave`'s.
    if en.vm.profiler.active
        && let Some(frame) = en.top_frame()
        && frame.mark as usize != NO_MARK
    {
        let mark = frame.mark as usize;
        if mark >= DERIVED as usize {
            // A derived call: its own flag, and no native activation to leave.
            if mark & EXIT_FLAG as usize != 0 {
                return debug_on_exit(e, pc, mark);
            }
            en.vm.profile_boundary();
        } else {
            if en.vm.profiler.exit_flags && en.vm.mutator.backtrace.exit_flagged_from(mark) {
                return debug_on_exit(e, pc, mark);
            }
            en.vm.hooked_leave(mark);
        }
    }
    let value = en.reg(pc.a());
    audited::return_popped(e, value)
}
/// `unbind_now` for a return, its signal made the pending escape: whether
/// one signalled, or None for a lend. Out of line, and a register's worth:
/// the escape returned through the frame kept `return_unbind`'s `ret` a call.
#[inline(never)]
fn return_unbind_now(e: &mut Engine<'_>, n: usize) -> Option<bool> {
    unbind_now(e, n).map(|signal| signal.map(|signal| e.escape = Some(signal)).is_some())
}
/// A return's unbinding with unlet watchers, which may collect; the return
/// value is read from its register after.
#[inline(never)]
fn return_lent<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, (pc, n): (Pc<'x>, usize)) -> Continue<'x> {
    if unbind_lent(&mut m, gc.by_ref(), n) { Continue::Stop } else { Continue::Return(pc) }
}
