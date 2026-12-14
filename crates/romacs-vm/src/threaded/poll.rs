//! Safepoints, quit, blocking waits, queued writes and collection.
use super::*;
use super::continuation::step_at;
use super::trace::{debug_on_call, nested_with_room};

#[cold]
#[inline(never)]
pub(super) fn poll_resume(mut e: Eng<'_, '_>, pc: Pc<'_>) -> Value {
    e.budget = 10_000;
    #[cfg(test)]
    POLLS.with(|polls| polls.set(polls.get() + 1));
    #[cfg(test)]
    POLL_LOW.with(|low| low.set(low.get().min(eval_depth::stack_pointer())));
    // R193: the dispatch below must be a sibling call or every poll keeps a
    // frame: gdb on the gate-built (non-LTO) romacs-gnu-ert adapter showed
    // 74,600 poll_resume frames and SIGABRT under `(while t)` when the
    // collection's Vec lived in this frame. Collection is therefore out of
    // line (`polled`, its every local plain), and the engine's native floor
    // still refuses recoverably should a build keep the frame anyway.
    if eval_depth::stack_pointer() < e.native_floor {
        return native_stack_failure(&mut e, "native stack exhausted during Lisp evaluation");
    }
    // Before the debugger and collection: an inspection changes nothing and
    // answers from any engine, nested or not.
    if crate::host::inspect_pending() { e.vm.inspect_capture(); }
    if e.vm.profiler.debug_call {
        return debug_on_call(e, pc);
    }
    // Due but held (a nested engine): the request stays for the engine
    // that may collect.
    let collect = if e.vm.collection_due() { e.vm.may_collect(1) } else {
        e.vm.settle_poll();
        false
    };
    orchestrate(e, (pc, collect), polled, continue_at)
}
/// `poll_resume`'s collection, a collection's aftermath and
/// the quit test, then the instruction it resumes.
#[inline(never)]
fn polled<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, (pc, collect): (Pc<'x>, bool)) -> Continue<'x> {
    // A step that polls next; and a native return that forgot is not lost.
    if !drain_writes(&mut m, gc.by_ref()) {
        return Continue::Stop;
    }
    if collect {
        lend::collect(&mut m, gc.by_ref(), false);
    }
    // GNU's garbage_collect ends with its finalizers and `post-gc-hook':
    // here, whatever collection left them, where the gate allows. The cheap
    // test first: most polls find neither, and a handler landing is one.
    let runner = m.leaf((), |e, ()| {
        if !e.vm.aftermath_flagged() { return None; }
        let runner = e.safe_runner();
        plain_runner(e.vm, runner)
    });
    if let Some(runner) = runner && !aftermath(&mut m, gc.by_ref(), runner) {
        return Continue::Stop;
    }
    let word = m.leaf((), |e, ()| e.vm.mutator.quit.poll_word());
    if m.leaf(word, poll_quit) { return Continue::Stop; }
    Continue::At(m.leaf(pc, |e, pc| pc.after_poll(e)))
}

#[inline]
fn poll_quit(e: &mut Engine<'_>, word: u32) -> bool {
    // GNU's maybe_quit: a host's C-g (quit.rs), a debug event, or an
    // isolate's interrupt (SIGUSR1, `isolate.rs`) is `quit` at this
    // safepoint unless `inhibit-quit' is bound.
    crate::gap_probe::safepoint(Some(e.vm));
    if word & crate::quit::TURN_EXIT != 0 && !e.in_cleanup() && !e.vm.aftermath_held() {
        if word & crate::quit::TURN_CLOSED != 0 { e.vm.note_owner_terminal_closed(); }
        e.vm.mutator.mark_quit();
        raise(e, "quit", &[]);
        return true;
    }
    (e.vm.process_safepoint_pending() || e.vm.quit_poll_with(word)) && interrupt_quit(e).is_some()
}
/// GNU maybe_quit at a safepoint: an isolate's pending interrupt as a
/// `quit` signal, else the host's C-g or `quit-flag' (`Vm::maybe_quit').
/// Either is held while `inhibit-quit' is non-nil, for a later safepoint.
#[cold]
#[inline(never)]
pub(super) fn interrupt_quit(e: &mut Engine<'_>) -> Option<Value> {
    if e.vm.process_interrupt_pending() && e.vm.isolate_quit_taken() {
        // A signal, not an engine failure: `condition-case' catches it.
        e.vm.mutator.mark_quit();
        return Some(raise(e, "quit", &[]));
    }
    let escape = e.vm.maybe_quit()?;
    e.escape = Some(escape);
    Some(Value::UNBOUND)
}

/// Record why a wait blocks in place. Keep the `WaitRecord` temporary
/// out of `park_or_block` so it can tail-dispatch.
#[inline(never)]
fn should_block_parked(e: &mut Engine<'_>) -> bool {
    if e.vm.may_park() {
        if e.park.as_ref().is_some_and(|wait| wait.site == crate::owner_turn::WaitSite::Prompt) { return false; }
        let Some(site) = e.vm.turn_blocks_at() else { return false };
        e.park = e.park.take().map(|wait| wait.at(site));
    }
    true
}
/// A `Step::Park`: the engine stops for its turn to wait off the native
/// stack where it may (`Vm::may_park`, `park_exit`), else it waits here and
/// its continuation runs on what woke it.
#[cold]
#[inline(never)]
pub(super) fn park_or_block(mut e: Eng<'_, '_>) -> Value {
    if !should_block_parked(&mut e) {
        return Value::UNBOUND;
    }
    orchestrate(e, (), block_parked, continue_at)
}
/// The wait a parked step blocks on in place, its continuation (`K_CODE[1]`)
/// then run on what woke it. As around a reading primitive's body
/// (`read_body`): an escape the wait left is this engine's.
#[inline(never)]
fn block_parked<'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, (): ()) -> Continue<'static> {
    let saved_depth = m.leaf((), |e, ()| {
        e.vm.mutator.propagated_escape = None;
        e.vm.mutator.propagated_escape_hooked = false;
        e.vm.mutator.propagated_eval_depth = None;
        e.swap_eval_depth()
    });
    let woke = lend::block_engine(&mut m, gc.by_ref());
    m.leaf((woke, saved_depth), |e, (woke, saved_depth)| {
        e.vm.mutator.eval_depth = saved_depth;
        e.fatal_image_failure |= e.vm.mutator.execution_fatal;
        e.code.resize_with(e.vm.functions.len(), Code::none);
        if e.take_propagated_escape() { return Continue::Stop; }
        let value = crate::park::woke_value(e.vm, woke);
        e.set_reg(K_RES, value);
        step_at(e, Pc::k_resume(e))
    })
}
/// A native call's queued writes, then the instruction.
#[inline(never)]
pub(super) fn drained<'x, 'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    if drain_writes(&mut m, gc.by_ref()) { Continue::At(pc) } else { Continue::Stop }
}
/// A native call's queued writes, then the instruction after PC.
#[inline(never)]
pub(super) fn drained_after<'x, 'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    if drain_writes(&mut m, gc.by_ref()) { Continue::After(pc) } else { Continue::Stop }
}
/// The writes the native call that just returned queued, in order, each a lend
/// (`watchers.rs`). The call's outcome is already in registers, handler storage
/// or `e.escape`. Whether all were made: a watcher's escape replaces any pending
/// one and drops the rest, as it would have ended the call first.
#[inline]
pub(super) fn drain_writes<'b>(m: &mut Orch<'_, 'b, '_>, gc: Gc<'_, 'b>) -> bool {
    m.leaf((), |e, ()| e.vm.mutator.deferred_writes.is_empty()) || make_queued_writes(m, gc)
}
#[cold]
#[inline(never)]
fn make_queued_writes<'b>(m: &mut Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>) -> bool {
    let Some((frame, writes)) = m.leaf((), |e, ()| e.vm.take_deferred()) else { return true };
    let made = (0..writes).all(|i| lend::deferred_write(m, gc.by_ref(), (&frame, i), (), write_made));
    m.leaf(frame, |e, frame| e.vm.drop_frame(frame));
    made
}
fn write_made(e: &mut Engine<'_>, (): (), outcome: std::result::Result<(), prim::Fault>) -> bool {
    let Err(fault) = outcome else { return true };
    if !e.take_propagated_escape() {
        let (condition, data) = e.vm.fault(fault);
        e.escape = Some(Escape::Signal(condition, data));
    }
    false
}
/// The instruction after PC, once queued writes drain (`watchers.rs`).
#[cold]
#[inline(never)]
pub(super) fn drain_after(e: Eng<'_, '_>, pc: Pc<'_>) -> Value {
    continue_lent(e, Continue::DrainAfter(pc))
}

/// GNU garbage_collect's end in this engine: RUNNER
/// (`romacs--run-finalizers') runs the doomed finalizers and
/// `post-gc-hook' (`Vm::run_aftermath'), borrowing room near the depth
/// limit, as GNU's handlers have. False with an escape pending.
fn aftermath<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, runner: Imm) -> bool {
    nested_with_room(m, gc, Nested::Aftermath(runner), (), |_, (), _| {})
}
/// An aftermath runner as plain data: it is a symbol of the initial obarray.
fn plain_runner(vm: &Vm, runner: Option<Value>) -> Option<Imm> {
    runner.map(|runner| Imm::new(vm, runner).expect("the aftermath runner is an interned symbol"))
}
/// `garbage-collect' (`Step::Collect'): collect now; its statistics, or nil
/// when collection is held (GNU's garbage_collection_inhibited), in the
/// call's register; then the aftermath, at once (`Vm::finalizer_runner').
#[inline(never)]
pub(super) fn collect_explicit<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    if !drain_writes(&mut m, gc.by_ref()) {
        return Continue::Stop;
    }
    let explicit = m.leaf((), |e, ()| std::mem::replace(&mut e.vm.gc.collection_log.explicit, true));
    let collected = lend::collect(&mut m, gc.by_ref(), false);
    let runner = m.leaf((pc.a(), collected, explicit), |e, (dest, collected, explicit)| {
        if !collected {
            e.vm.gc.collection_log.explicit = explicit;
            e.set_reg(dest, Value::NIL);
            return None;
        }
        let statistics = e.vm.garbage_collect_statistics();
        e.set_reg(dest, statistics);
        let runner = e.vm.finalizer_runner();
        plain_runner(e.vm, runner)
    });
    collected_then(&mut m, gc, pc, runner)
}
/// `romacs--collect-idle' (`Step::CollectIdle'): collect unless a key press
/// comes first; whether it did, in the call's register; then the aftermath
/// through the gate (a wait for input).
#[inline(never)]
pub(super) fn collect_idle<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    if !drain_writes(&mut m, gc.by_ref()) {
        return Continue::Stop;
    }
    let collected = lend::collect(&mut m, gc.by_ref(), true);
    let runner = m.leaf((pc.a(), collected), |e, (dest, collected)| {
        e.set_reg(dest, if collected { Value::TRUE } else { Value::NIL });
        let runner = if collected { e.safe_runner() } else { None };
        plain_runner(e.vm, runner)
    });
    collected_then(&mut m, gc, pc, runner)
}
/// After a collection a call asked for: RUNNER's aftermath, then the
/// instruction after PC.
fn collected_then<'x, 'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, pc: Pc<'x>, runner: Option<Imm>) -> Continue<'x> {
    after_if(runner.is_none_or(|runner| aftermath(m, gc, runner)), pc)
}
/// The instruction after PC when OK, else the pending escape's way out.
pub(super) fn after_if(ok: bool, pc: Pc<'_>) -> Continue<'_> {
    if ok { Continue::After(pc) } else { Continue::Stop }
}
impl Vm {
    /// One run of a collection's aftermath: RUNNER (`romacs--run-finalizers`)
    /// through the trampoline, holding aftermath until it returns, so that an
    /// automatic collection inside it defers to its loop or a later safe
    /// point, never nesting. With
    /// PROPAGATE its escape is the caller's.
    pub(crate) fn run_aftermath(&mut self, runner: Value, propagate: bool) -> Result<Value> {
        let trampoline = self.reader_trampoline(0)?;
        self.mutator.aftermath_runs += 1;
        self.mutator.propagate_next = propagate;
        // REENTRY(execute_args, clean): the runner is an interned symbol and nothing else is held
        let outcome = execute_args(self, trampoline, &[runner]);
        self.mutator.propagate_next = false;
        self.mutator.aftermath_runs -= 1;
        outcome
    }
}
