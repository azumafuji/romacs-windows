//! The threaded interpreter. A native call or a parked turn enters at
//! `execute_args_inner`. Its handlers tail-dispatch through `next`.
//!
//! Safety boundary: only the Rust compiler constructs Op; lowering preserves its
//! register/branch bounds. Register storage grows at activation boundaries;
//! every live register pointer is rebased before dispatch resumes. Code arrays
//! and functions keep address-stable buffers; GC forwards their Value operands
//! only at wait points. No pointer escapes the VM's retained Program lifetime.
//! The hot handlers hold no `unsafe`: they run over the audited core's
//! capabilities (`threaded/audited.rs`, `threaded/hot.rs`), on code made only
//! by `code::validate` (`threaded/code.rs`), in files `Registers` owns.
use super::{
    Arc, Closure, Form, Function, Imm, NameMap, Op, Primitive, Result, Value, VariableRedirect, Vm,
    backtrace, coordinates, data, eval_depth, handle, hash, mutator, numbers, prim, regexp, sealed,
};
use crate::brand::{Gc, Plain, orchestrate};
use crate::gc::RootFrame;
#[cfg(test)]
use crate::registers::FILE_START;

// Program construction and the checked instruction set.
mod program;
mod code;
mod inst;
mod audited;
mod hot;
mod kernels;
mod traversal;
mod cold;

// Engine lifetime, safe points and access to Lisp across a collection.
mod entry;
mod frames;
mod lend;
mod poll;
mod trace;
mod unwind;
mod signal_handlers;

// Call sites, callees and continuations.
mod calls;
mod symbols;
mod closures;
mod apply;
mod slow_call;
mod primitives;
mod continuation;

use code::Code;
use inst::{lower, CallKind, Inst};
use lend::{Nested, Orch, Pc, Write};
use signal_handlers::{prepare_signal, release_control, speculative, DEBUGGER_HELPER};
use calls::{direct, direct_generic, invoke, slot_version_matches};
use cold::{bind_step, cold_dispatch_step, cold_lent, global_now, make_closure_at, set_global_now, unbind_step};
use continuation::{K_CODE, K_F, K_FUNCTION, K_PRIM, K_RES, K_SAVED, K_SAVED_N, k_count, take_step};
use entry::{Entry, TRAMPOLINE_ARITY};
use frames::{NO_MARK, UNLISTED, call_window, depth_room, file_limit, visit_code};
use kernels::{float_op, nconc2_value, point_op, quiet_insert, safe_half, sequence_read_value, through_op, type_pred};
use poll::{collect_explicit, collect_idle, drained, drained_after, park_or_block, poll_resume};
use primitives::{read_body, watched};
use program::{EntryCache, InlineBody, release_requests};
use slow_call::{Slow, retry_call};
use symbols::{SYMBOL_ENTRIES, SymbolEntry};
use trace::{pop_fast_frame, pop_slow_frame, ret_needs_slow, ret_slow};
use unwind::{Control, ControlKind, call_debugger, fail, native_stack_failure, raise, route_escape, routed, signal_hook};

pub(crate) use entry::{ParkedEngine, execute, execute_args, resume_parked};
pub(crate) use frames::{Frame, Suspended, WINDOW, register_tops};
pub(crate) use primitives::primitive_target;
pub(crate) use program::Program;
pub(crate) use unwind::Escape;

pub(crate) use signal_handlers::{Guarded, member as conditions_member, SignalHandler};
pub(crate) use lend::{
    Resize, bind_from, call_frame, call_frame_guarded, call_frame_keeping_escape, call_source,
    compile_rooted, eval_text, expand_toplevel, redisplay, resize, run_function, toplevel, unbind_to,
    unwind_replacing_to, unwind_to, write_from,
};
#[cfg(test)]
pub(crate) use lend::test_requests::collect_now;

/// A raw handler's engine: moved into its dispatch (`crate::brand`).
pub(super) type Eng<'x, 'a> = crate::brand::Eng<'x, Engine<'a>>;
type Handler = unsafe fn(Eng<'_, '_>, *mut Value, *const Inst) -> Value;

pub(super) struct Engine<'a> {
    pub(super) vm: &'a mut Vm,
    code: Vec<Code>,
    /// The highest slot of the file written since the last collection, or
    /// since the engine began: frame entry, a continuation's layout and
    /// `apply`'s spread raise it, and a collection lowers it to the engine's
    /// top after clearing above (`Vm::clear_dead_tails`).
    stack_used: usize,
    /// The furthest byte address covered by both the register file's room
    /// (`file_limit`) and `stack_used`, kept with both (`sync_used_limit`).
    used_limit: usize,
    /// The end of `apply`'s spread while it is pending, else 0: the top a
    /// collection traces covers it (`Suspended::top`).
    spread_end: usize,
    /// Nonzero while any engine-local rare call state is armed (`native_mark`,
    /// `apply_function`, `apply_mark`, `spread_end`), tested with `Vm::call_flags`.
    call_flags: u8,
    /// The first of `MutatorRest::frames` this engine owns: those below
    /// are suspended outer engines'.
    frames_base: usize,
    native_mark: Option<usize>,
    apply_function: Option<Value>,
    // Until entry, a spreader's calls have no physical callee to unwind them.
    apply_mark: Option<usize>,
    depth_base: usize,
    /// Frames of this engine GNU counts no eval level for: one per live
    /// `eval` request (`discount_level`).
    free_levels: usize,
    /// `depth_base - free_levels - frames_base + 1` modulo `usize`: adding
    /// `frames.len()` gives the next call's attempted eval depth in one
    /// instruction.
    depth_offset: usize,
    regs: *mut Value,
    function: usize,
    dynamic: usize,
    error: Option<String>,
    fatal_image_failure: bool,
    pub(super) escape: Option<Escape>,
    escape_hooked: bool,
    failed_eval_depth: Option<usize>,
    /// A site leaf's fault, on its way to `leaf_failed`.
    leaf_fault: Option<prim::Fault>,
    /// Lowest native stack address at which an activation may start (R193).
    native_floor: usize,
    /// This engine runs an `eval` form: an escape reaching its outermost frame
    /// is handed to the calling engine instead of becoming an error string.
    propagate: bool,
    // One side stack for all activations. Only [controls_base..] belongs to this one.
    controls: Vec<Control>,
    controls_base: usize,
    budget: i64,
    entries: Vec<EntryCache>,
    inline_bodies: Vec<Option<InlineBody>>,
    free_entries: Vec<usize>,
    /// Symbols' resolutions, remembered (`SymbolEntry`).
    symbol_entries: [SymbolEntry; SYMBOL_ENTRIES],
    /// A `Step::Park`'s wait, from its layout (`take_step`) until the engine
    /// parks or blocks on it (`park_or_block`).
    park: Option<crate::quit::WaitRecord>,
    #[cfg(debug_assertions)]
    resume: Option<(*mut Value, *const Inst)>,
}
/// `Engine::call_flags` bits mirroring the four engine-local rare call fields.
const CF_NATIVE: u8 = 1 << 0;
const CF_APPLY_FN: u8 = 1 << 1;
const CF_APPLY_MARK: u8 = 1 << 2;
const CF_SPREAD: u8 = 1 << 3;

impl Engine<'_> {
    /// Recompute `call_flags` from the four engine-local rare call fields.
    #[inline(always)]
    fn sync_call_flags(&mut self) {
        self.call_flags = (u8::from(self.native_mark.is_some()) * CF_NATIVE)
            | (u8::from(self.apply_function.is_some()) * CF_APPLY_FN)
            | (u8::from(self.apply_mark.is_some()) * CF_APPLY_MARK)
            | (u8::from(self.spread_end != 0) * CF_SPREAD);
    }
    /// Recompute `used_limit` after `stack_used` or the register file changes.
    #[inline]
    fn sync_used_limit(&mut self) {
        let file = &self.vm.mutator.stack;
        let high = (file.as_ptr() as usize)
            .saturating_add(self.stack_used.saturating_mul(std::mem::size_of::<Value>()));
        self.used_limit = file_limit(file).min(high);
    }
    /// Raise `stack_used` to cover END slots and refresh `used_limit`.
    #[inline]
    fn raise_stack_used(&mut self, end: usize) {
        if end > self.stack_used {
            self.stack_used = end;
            self.sync_used_limit();
        }
    }
    #[inline(always)]
    fn debug_check_call_state(&self) {
        debug_assert_eq!(
            self.call_flags,
            (u8::from(self.native_mark.is_some()) * CF_NATIVE)
                | (u8::from(self.apply_function.is_some()) * CF_APPLY_FN)
                | (u8::from(self.apply_mark.is_some()) * CF_APPLY_MARK)
                | (u8::from(self.spread_end != 0) * CF_SPREAD),
            "Engine::call_flags out of sync"
        );
        debug_assert_eq!(
            self.vm.call_flags,
            (u8::from(self.vm.profiler.active) * crate::CALL_PROFILER)
                | (u8::from(self.vm.mutator.backtrace.observing()) * crate::CALL_OBSERVING),
            "Vm::call_flags out of sync"
        );
    }
    /// Set GNU's eval depth to this engine's, giving the old one back.
    fn swap_eval_depth(&mut self) -> usize {
        let depth = self.depth();
        std::mem::replace(&mut self.vm.mutator.eval_depth, depth)
    }
    /// GNU's eval depth here: the levels below this engine and its frames'.
    fn depth(&self) -> usize {
        self.depth_base + self.frame_count() - self.free_levels
    }
    /// How many frames this engine owns (`frames_base`).
    #[inline(always)]
    fn frame_count(&self) -> usize {
        self.vm.mutator_rest.frames.len() - self.frames_base
    }
    /// This engine's innermost frame, if it has one.
    #[inline(always)]
    fn top_frame(&self) -> Option<&Frame> {
        if self.frame_count() == 0 { None } else { self.vm.mutator_rest.frames.last() }
    }
    /// Pop this engine's innermost frame, never an outer engine's.
    #[inline(always)]
    fn pop_frame(&mut self) -> Option<Frame> {
        if self.frame_count() == 0 { None } else { self.vm.mutator_rest.frames.pop() }
    }
    fn in_cleanup(&self) -> bool {
        self.controls.iter().any(Control::is_cleanup)
    }
    /// `Vm::safe_runner` from this running engine, its own cleanups included.
    fn safe_runner(&mut self) -> Option<Value> {
        if self.in_cleanup() { None } else { self.vm.safe_runner(1) }
    }
    #[cfg(test)]
    fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        visit_code(&mut self.code, visit);
        for entry in &mut self.entries {
            visit(&mut entry.target);
        }
        if let Some(function) = &mut self.apply_function { visit(function); }
        for control in &mut self.controls {
            control.visit_values(visit);
        }
        if let Some(exit) = &mut self.escape {
            exit.visit_values(visit);
        }
    }
}

// Out of line in every profile: the engine's driver, named in the dispatch
// lint (`dispatch_tests::DRIVER`), and called from both stack paths.
#[inline(never)]
fn execute_args_inner(vm: &mut Vm, entry: Entry<'_>, native_floor: usize, once: bool) -> Result<Value> {
    // SAFETY: an unconverted caller's entry: its file's census rows say what
    // it keeps across the run.
    let mut gc: crate::brand::Gc<'_, '_> = unsafe { crate::brand::Gc::unchecked() };
    vm.mutator.execution_fatal = false;
    let mut engine = Engine::empty(vm, native_floor);
    let (marks, mut next_frame, mut value) = match entry {
        Entry::Call(function, args) => {
            let marks = entry::start(&mut engine, function, args, once)?;
            let regs = engine.regs;
            let quit = entry::poll(&mut engine, gc.by_ref());
            let entry = engine.code[engine.function].entry();
            let next_frame = quit.is_none().then_some((regs, entry));
            (marks, next_frame, quit.unwrap_or(Value::NIL))
        }
        Entry::Resume(parked, woke) => {
            let marks = entry::resume(&mut engine, *parked, woke);
            let next_frame = Some((engine.regs, Pc::k_resume(&engine).get()));
            (marks, next_frame, Value::NIL)
        }
    };
    // Unoptimized Rust does not perform sibling-call elimination. Drive the
    // exact same handlers one at a time in dev builds, keeping debug safe.
    loop {
        while let Some((regs, pc)) = next_frame.take() {
            // SAFETY: at entry, REGS is the new engine's first frame and PC
            // its function's first instruction; at a resume, REGS is the
            // parked continuation activation and PC its `K_CODE[1]`; in debug
            // builds `engine.resume` holds the frame and instruction a handler
            // left (`next`); after an escape, routing returned the landing
            // frame and instruction.
            value = unsafe { ((*pc).handler)(Eng::lend(&mut engine, gc.by_ref()), regs, pc) };
            #[cfg(debug_assertions)]
            { next_frame = engine.resume.take(); }
        }
        // A park leaves with nothing unwound: its turn waits (`park.rs`).
        if engine.park.is_some() { break; }
        if engine.fatal_image_failure || (engine.error.is_none() && engine.escape.is_none()) { break; }
        // Routing holds aftermath once it starts unwinding (`route_escape'
        // takes the hold, this gives it back).
        let routed = orchestrate(Eng::lend(&mut engine, gc.by_ref()), (), route_escape, routed);
        engine.vm.mutator.unwinding -= 1;
        let Some(landing) = routed else { break };
        // A landing resumes as any instruction does: a handler's first tick
        // polls (`land` zeroed the budget), and a cleanup runs as it is.
        next_frame = Some(landing);
    }
    if let Some(wait) = engine.park.take() {
        entry::park(&mut engine, marks, wait);
        return Ok(Value::UNBOUND);
    }
    entry::finish(&mut engine, marks, value, gc)
}

#[inline(always)]
/// # Safety
/// R is the running engine's current frame (`Engine::regs`) and PC an
/// instruction of the function running in it: the registers and constants
/// its operands name lie in that frame and code, as lowering checked.
unsafe fn next(e: Eng<'_, '_>, r: *mut Value, pc: *const Inst) -> Value {
    // A tail call, or in a debug build a return to the driver's trampoline
    // (`Engine::resume`), since there the frames would pile up.
    #[cfg(debug_assertions)]
    {
        let mut e = e;
        e.resume = Some((r, pc));
        Value::UNBOUND
    }
    #[cfg(not(debug_assertions))]
    // SAFETY: R and PC as the function's contract (`# Safety`).
    unsafe {
        // No per-instruction stack probe: it tripled straight-line dispatch
        // cost. Native stack grows per Lisp activation (T2 callbacks, cold
        // non-tail handlers), so `depth_room` checks remaining bytes there.
        ((*pc).handler)(e, r, pc)
    }
}

/// Where a handler continues after a Step, as plain data in two words, the
/// registers the current frame's: a step's argument vectors are owned and
/// dropped inside the non-inlined helpers below, never live across `next`
/// (which would retain a native frame per callback), and an orchestration
/// returns one (`orchestrate`, `continue_at` its continuation).
enum Continue<'x> {
    At(Pc<'x>),
    Poll(Pc<'x>),
    /// Poll at the instruction after this one.
    PollAfter(Pc<'x>),
    /// The instruction after this one.
    After(Pc<'x>),
    /// A normal return at the instruction (`t_return`).
    Return(Pc<'x>),
    Stop,
    /// `garbage-collect` at the instruction (`collect_explicit`).
    Collect(Pc<'x>),
    /// `romacs--collect-idle` at the instruction (`collect_idle`).
    CollectIdle(Pc<'x>),
    /// A reading generated primitive (`read_body`): at the instruction, the
    /// primitive on the ARGC arguments at register offset START.
    Read(Box<(Pc<'x>, Imm, usize, usize)>),
    // Keep payloads pointer-sized. A small enum here forces a stack return
    // even in two words, preventing tail dispatch from cold_lent.
    ResumeLoad,
    UnwindLoad,
    RetryLoad,
    /// A call retried at the instruction (`retry`): the function rooted at
    /// the frame's first index, the START and ARGC arguments, and whether
    /// the call came from a continuation's activation.
    Retry(Box<(Pc<'x>, RootFrame, (usize, usize), bool)>),
    /// The instruction, after a native call's queued writes (`watchers.rs`),
    /// its outcome published (`drained`). The other continuations drain for
    /// themselves: `polled`, `collect_explicit`, `collect_idle`, `route_escape`.
    Drain(Pc<'x>),
    /// The instruction after this one, once queued writes drain (`drained_after`).
    DrainAfter(Pc<'x>),
    /// A `Step::Park` laid out as the current continuation activation, its
    /// wait in `Engine::park` (`park_or_block`).
    Park,
}
// SAFETY: instruction addresses (`Pc`), immediates, a root frame and indices.
unsafe impl Plain for Continue<'_> {}
/// Dispatch TO in the current frame.
#[inline(always)]
fn continue_at(e: Eng<'_, '_>, to: Continue<'_>) -> Value {
    // The plain dispatches first, as a copy: `to` (whose boxed variants have
    // drop glue) is gone before the call, which then can be a sibling call.
    let hot = match to.hot() {
        Ok(hot) => hot,
        Err(to) => return continue_lent(e, to),
    };
    dispatch_hot(e, hot)
}
/// Dispatch a plain continuation target in the current frame.
#[inline(always)]
fn dispatch_hot(mut e: Eng<'_, '_>, hot: Hot<'_>) -> Value {
    let r = e.regs;
    // UNSAFE(dispatching a validated Pc or lowered entry in the current frame, the threaded calling convention)
    // SAFETY: a `Pc` names an instruction of this engine's code (`Pc::new`),
    // `Hot::Enter` reads the validated entry of `e.function`, and `e.regs` is the frame it runs in.
    unsafe {
        match hot {
            Hot::At(pc) => next(e, r, pc.get()),
            Hot::Poll(pc) => poll_resume(e, pc),
            Hot::PollAfter(pc) => poll_resume(e, Pc::new(pc.get().add(1))),
            Hot::After(pc) => next(e, r, pc.get().add(1)),
            Hot::Return(pc) => audited::t_return(e, r, pc.get()),
            Hot::Enter => {
                let Some(code) = e.code.get(e.function).filter(|c| !c.is_none()) else {
                    return fail(&mut e, "unlowered function entry");
                };
                let pc = code.entry();
                if e.budget < 0 { poll_resume(e, Pc::new(pc)) } else { next(e, r, pc) }
            }
            Hot::Stop => Value::UNBOUND,
        }
    }
}
/// The continuations `continue_at` dispatches in place.
#[derive(Clone, Copy)]
enum Hot<'x> {
    At(Pc<'x>),
    Poll(Pc<'x>),
    PollAfter(Pc<'x>),
    After(Pc<'x>),
    Return(Pc<'x>),
    Enter,
    Stop,
}
impl<'x> Continue<'x> {
    /// The dispatch made in place, or the lend this is.
    #[inline(always)]
    fn hot(self) -> std::result::Result<Hot<'x>, Self> {
        Ok(match self {
            Continue::At(pc) => Hot::At(pc),
            Continue::Poll(pc) => Hot::Poll(pc),
            Continue::PollAfter(pc) => Hot::PollAfter(pc),
            Continue::After(pc) => Hot::After(pc),
            Continue::Return(pc) => Hot::Return(pc),
            Continue::Stop => Hot::Stop,
            to => return Err(to),
        })
    }
}
/// The continuations that are lends: collections, a reader body, and a call
/// retried after a load or a lambda list's compile.
#[cold]
#[inline(never)]
fn continue_lent(e: Eng<'_, '_>, to: Continue<'_>) -> Value {
    match to {
        Continue::Collect(pc) => orchestrate(e, pc, collect_explicit, continue_at),
        Continue::CollectIdle(pc) => orchestrate(e, pc, collect_idle, continue_at),
        Continue::Read(read) => orchestrate(e, read, read_body, continue_at),
        Continue::ResumeLoad => orchestrate(e, Some(false), lend::resume_load, continue_at),
        Continue::UnwindLoad => orchestrate(e, Some(true), lend::resume_load, continue_at),
        Continue::RetryLoad => orchestrate(e, None, lend::resume_load, continue_at),
        Continue::Retry(retry) => retry_call(e, retry),
        Continue::Drain(pc) => orchestrate(e, pc, drained, continue_at),
        Continue::DrainAfter(pc) => orchestrate(e, pc, drained_after, continue_at),
        Continue::Park => park_or_block(e),
        to => continue_at(e, to),
    }
}

#[cfg(test)]
thread_local! {
    /// The engine's polls (`poll_resume') on this thread, for tests.
    pub(crate) static POLLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The lowest native stack pointer a poll ran at on this thread: how deep
    /// handlers dispatch.
    pub(crate) static POLL_LOW: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    /// The slots each collection on this thread cleared above its engines' tops.
    pub(crate) static CLEARED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
mod apply_site_tests;
#[cfg(test)]
mod control_tests;
#[cfg(test)]
mod error_signal_tests;
#[cfg(test)]
mod general_entry_tests;
#[cfg(test)]
mod generated_entry_tests;
#[cfg(test)]
mod global_read_tests;
#[cfg(test)]
mod inline_tests;
#[cfg(test)]
mod k_entry_tests;
#[cfg(test)]
mod reader_gc_tests;
#[cfg(test)]
mod register_tests;
#[cfg(test)]
mod request_tests;
#[cfg(test)]
mod world_epoch_tests;
// The reading of machine code knows x86-64 alone.
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod dispatch_tests;
