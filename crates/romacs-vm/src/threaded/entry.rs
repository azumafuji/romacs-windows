//! Native entry, register file ownership, parking and return to the caller.
use super::{
    Code, Eng, Engine, Escape, Form, Gc, InlineBody, Inst, K_FUNCTION, K_RES, NameMap, Orch,
    Program, Result, SYMBOL_ENTRIES, SymbolEntry, Value, Vm, WINDOW, backtrace, call_window,
    eval_depth, execute_args_inner, file_limit, lend, orchestrate,
};
use super::poll::interrupt_quit;
use super::program::lower_function;

/// Arguments a native call into Lisp passes in registers; more go to
/// `apply` as one list (`Vm::reader_trampoline`).
pub(super) const TRAMPOLINE_ARITY: usize = 8;

impl Vm {
    /// Call FUNCTION with ARGS from native code, the caller's register stack
    /// set aside (traced, its allocation unmoved for suspended engines' raw
    /// pointers). FUNCTION and ARGS are rooted in the trampoline's registers;
    /// the caller keeps nothing else across the call unless it is rooted.
    pub(crate) fn reader_call(&mut self, function: Value, args: &[Value]) -> Result<Value> {
        // Compiling a trampoline allocates nothing that can collect.
        let trampoline = self.reader_trampoline(args.len())?;
        // On the stack: the entry copies them into its registers before
        // anything can collect, as it would a heap copy.
        let mut array = [Value::NIL; TRAMPOLINE_ARITY + 1];
        let spread;
        let registers: &[Value] = if args.len() <= TRAMPOLINE_ARITY {
            array[0] = function;
            array[1..=args.len()].copy_from_slice(args);
            &array[..=args.len()]
        } else {
            spread = [function, self.list_value(args)];
            &spread
        };
        // A leaf's Lisp comes here, by pending variables, `safe_call' and
        // watchers: it sees the leaf's frame, whichever way it came.
        // REENTRY(leaf_lisp, rooted): FUNCTION and ARGS, on the native stack, become the trampoline's registers at its entry, before anything can collect
        self.leaf_lisp(|vm| {
            vm.mutator.propagate_next = true;
            // REENTRY(execute_args_once, suspended): the caller set its engine aside; ARGS become the callee's registers before it can collect
            let result = execute_args_once(vm, trampoline, registers);
            vm.mutator.propagate_next = false;
            result
        })
    }
    /// RUN, which runs Lisp for the leaf a site is running: the caller's
    /// register stack set aside meanwhile (traced, its allocation unmoved),
    /// with no escape pending from before, so what RUN's Lisp signals is
    /// the one `propagated_escape` holds after it. RUN sees the leaf's frame.
    pub(crate) fn leaf_lisp<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        self.with_site_leaf(|vm| {
            let out = vm.with_suspended_stack(|vm| {
                vm.mutator.propagated_escape = None;
                vm.mutator.propagated_escape_hooked = false;
                vm.mutator.propagated_eval_depth = None;
                run(vm)
            });
            vm.end_nested_execution();
            out
        })
    }
    /// BODY, with the activation recorded of any leaf a site is running with
    /// none: what BODY runs or publishes sees that frame.
    pub(crate) fn with_site_leaf<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let site = std::mem::take(&mut self.mutator_rest.site_leaf);
        let mark = self.record_site_leaf(site);
        let result = body(self);
        if let Some(mark) = mark {
            self.trace_leave(mark);
        }
        self.mutator_rest.site_leaf = site;
        result
    }
    /// The activation `trace_call` would have made for the leaf at SITE.
    fn record_site_leaf(&mut self, site: (usize, usize)) -> Option<usize> {
        if site.0 == 0 {
            return None;
        }
        // `leaf_call' set SITE and is still running: the instruction and its
        // registers are live, and nothing has widened them.
        let (function, args) = call_window::<false>(site.0 + std::mem::size_of::<Inst>(), site.1)?;
        let slot = std::mem::size_of::<Value>();
        let offset = (args.as_ptr() as usize - self.mutator.stack.as_ptr() as usize) / slot;
        let args = backtrace::Arguments::Registers { stack: self.mutator.stack.depth(), offset, count: args.len() };
        Some(self.mutator.backtrace.enter(function, args, self.mutator.dynamic.len()))
    }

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

    /// The permanent function a native call of N arguments enters:
    /// `(lambda (f a1 .. aN) (funcall f a1 .. aN))`, or for more than
    /// `TRAMPOLINE_ARITY` `(lambda (f args) (apply f args))`. Its own `Call`
    /// does what any Lisp call does (captures, arity, `&rest`, autoload,
    /// escapes), so no native call compiles a request form. Lexical and
    /// eager whatever is being compiled or evaluated now, its parameters
    /// uninterned: the callee sees no binding of its own.
    fn reader_trampoline(&mut self, n: usize) -> Result<usize> {
        let index = n.min(TRAMPOLINE_ARITY + 1);
        if let Some(&Some(id)) = self.reader_trampolines.get(index) {
            return Ok(id);
        }
        let spread = index > TRAMPOLINE_ARITY;
        let parameter = || Form::Generated(crate::expand::generated_id());
        let params: Vec<Form> = (0..if spread { 2 } else { index + 1 }).map(|_| parameter()).collect();
        let head = if spread { "apply" } else { "funcall" };
        let body = Form::List(std::iter::once(Form::Sym(head.into())).chain(params.iter().cloned()).collect());
        let scope = std::mem::replace(&mut self.mutator.dynamic_scope, false);
        let regime = std::mem::replace(&mut self.mutator.lazy_regime, false);
        let compiled = self.compile_permanent(|vm| vm.function(&params, &[crate::node::Node::F(&body)], &NameMap::default(), &crate::LocalSpecials::default()));
        self.mutator.lazy_regime = regime;
        self.mutator.dynamic_scope = scope;
        let (id, _) = compiled?;
        if self.reader_trampolines.len() <= index {
            self.reader_trampolines.resize(index + 1, None);
        }
        self.reader_trampolines[index] = Some(id);
        Ok(id)
    }

    /// Give a nested run its own registers while the caller's stay traced.
    pub(super) fn with_suspended_stack<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        self.mutator.stack.suspend();
        let out = run(self);
        self.mutator.stack.resume();
        out
    }

    /// After a nested engine run, whose program the suspended engine does not
    /// own: keep it, its registers as the run left them and lowered code intact, for the
    /// next nested run instead of reallocating, refilling and relowering.
    pub(super) fn end_nested_execution(&mut self) {
        // A run that ends its nesting at once gave its spare back itself
        // (`execute_args_once`): nothing is here.
        if self.mutator_rest.execution.registers.is_empty() && self.mutator_rest.execution.holds_nothing() {
            return;
        }
        let program = std::mem::take(&mut self.mutator_rest.execution);
        if !program.registers.is_empty() {
            self.mutator_rest.spare_programs.push(program);
        }
    }
    /// Every retained program: the current one and the nested spares.
    pub(crate) fn programs(&self) -> impl Iterator<Item = &Program> {
        std::iter::once(&self.mutator_rest)
            .chain(self.owner_turns.all().map(|turn| &turn.rest))
            .chain(&self.owner_turns.spare)
            .flat_map(|rest| std::iter::once(&rest.execution).chain(&rest.spare_programs))
    }

    pub(crate) fn programs_mut(&mut self) -> impl Iterator<Item = &mut Program> {
        std::iter::once(&mut self.mutator_rest)
            .chain(self.owner_turns.waiting.values_mut().map(|turn| &mut turn.rest))
            .chain(&mut self.owner_turns.spare)
            .flat_map(|rest| std::iter::once(&mut rest.execution).chain(&mut rest.spare_programs))
    }

    pub(crate) fn pending_eval_escape(&self) -> Option<(Value, Value)> {
        match self.mutator.propagated_escape.as_ref() {
            Some(Escape::Signal(condition, data)) => Some((*condition, *data)),
            Some(Escape::Error { condition, object, .. }) => self.cons_pair(*object).ok().map(|(_, data)| (*condition, data)),
            _ => None,
        }
    }
}

pub(crate) fn execute(vm: &mut Vm, function: usize) -> Result<Value> {
    // REENTRY(execute_args, clean): a tail call
    execute_args(vm, function, &[])
}
pub(crate) fn execute_args(vm: &mut Vm, function: usize, args: &[Value]) -> Result<Value> {
    execute_args_as(vm, function, args, false)
}
/// `execute_args` for a run its caller ends the nesting of at once
/// (`Vm::reader_call`, whose `end_nested_execution` follows): a spare it runs
/// on goes straight back to the spares. Any other run on a spare leaves it
/// the current program, as the next run of a nesting (a load's next form)
/// takes it, and a collection keeps its code.
fn execute_args_once(vm: &mut Vm, function: usize, args: &[Value]) -> Result<Value> {
    execute_args_as(vm, function, args, true)
}
fn execute_args_as(vm: &mut Vm, function: usize, args: &[Value], once: bool) -> Result<Value> {
    execute_entry(vm, Entry::Call(function, args), once)
}
/// Resume PARKED on what woke its wait (`park.rs`): `Value::UNBOUND` when
/// it parked again (`MutatorRest::parked_engine`).
pub(crate) fn resume_parked(vm: &mut Vm, parked: Box<ParkedEngine>, woke: std::result::Result<Vec<i16>, i32>) -> Result<Value> {
    execute_entry(vm, Entry::Resume(parked, woke), false)
}
fn execute_entry(vm: &mut Vm, entry: Entry<'_>, once: bool) -> Result<Value> {
    // Native reentry (eval/load/macro expansion) shares the Lisp budget, but
    // receives another native stack segment before Rust can exhaust it: as
    // `stacker::maybe_grow`, with the room read once, the engine's native
    // floor taken from it. On a new segment the engine reads its own.
    match stacker::remaining_stack() {
        Some(room) if room >= 256 * 1024 => execute_args_on(vm, entry, eval_depth::native_stack_floor_from(room), once),
        _ => stacker::grow(2 * 1024 * 1024, || execute_args_on(vm, entry, eval_depth::native_stack_floor(), once)),
    }
}
/// `execute_args` on a native stack segment with room: an engine there
/// refuses to run below FLOOR (`Engine::native_floor`).
fn execute_args_on(vm: &mut Vm, entry: Entry<'_>, floor: usize, once: bool) -> Result<Value> {
    let saved = vm.mutator.eval_depth;
    vm.mutator.eval_depth = saved.saturating_add(1);
    let result = if vm.check_eval_depth().is_err() {
        let condition = vm.intern("excessive-lisp-nesting");
        let data = vm.list_value(&[Value::integer(vm.mutator.eval_depth).expect("representable eval depth")]);
        vm.mutator.propagated_escape = Some(Escape::Signal(condition, data));
        vm.mutator.propagated_escape_hooked = false;
        vm.mutator.propagated_eval_depth = Some(vm.mutator.eval_depth);
        Err("Lisp nesting exceeds `max-lisp-eval-depth'".into())
    } else {
        // An entry runs: no world is captured (`world_quiescent`). A caught
        // panic's count is `Vm::catching`'s to put back, as `eval_depth` is.
        vm.mutator.entries += 1;
        let _lisp = crate::stall_sample::NativeGuard::enter(0);
        let result = vm.outside_quit_scope(|vm| execute_args_inner(vm, entry, floor, once));
        vm.mutator.entries -= 1;
        result
    };
    vm.mutator.eval_depth = saved;
    result
}
/// Obtain the register file and lowered code for this entry: the VM's
/// current program, or, in a run nested in one (whose registers are set
/// aside), a spare (true), which a single-entry run gives straight back
/// (`execute_args_once`).
/// A failed lowering returns the program to the VM for its next entry.
fn lower_entry_program(vm: &mut Vm, function: usize) -> Result<(Program, bool)> {
    let rest = &mut vm.mutator_rest;
    let (mut program, spare) = if rest.execution.registers.is_empty() && let Some(spare) = rest.spare_programs.pop() {
        // An idle program left here (a failed lowering's) goes, as one
        // taken over it did.
        if !rest.execution.holds_nothing() {
            rest.execution = Program::default();
        }
        (spare, true)
    } else {
        (std::mem::take(&mut rest.execution), false)
    };
    program.code.resize_with(vm.functions.len(), Code::none);
    if let Err(error) = lower_function(
        vm,
        &mut program.code,
        &mut program.entries,
        &mut program.inline_bodies,
        &mut program.free_entries,
        function,
    ) {
        vm.mutator.execution_fatal = true;
        vm.mutator_rest.execution = program;
        return Err(error);
    }
    Ok((program, spare))
}

/// What an engine run starts from: FUNCTION called on ARGS, or an engine
/// parked at a `Step::Park` resumed on what woke its wait (`park.rs`).
pub(super) enum Entry<'x> {
    Call(usize, &'x [Value]),
    Resume(Box<ParkedEngine>, std::result::Result<Vec<i16>, i32>),
}
/// What the driver marks at an engine's entry and gives back as it ends.
#[derive(Clone, Copy)]
pub(super) struct Marks {
    dynamic: usize,
    handlers: usize,
    backtrace: usize,
    frames_base: usize,
    /// Whether its program is a spare, given straight back when ONCE.
    spare: bool,
    once: bool,
    rooted_write: bool,
}
/// An engine that left its driver at a `Step::Park` without unwinding
/// (`lend::park_engine`): its code and its registers' place are the
/// suspended record on top of `MutatorRest::suspended`, and its frames,
/// bindings and registers stay in its turn's mutator pair, which moves as a
/// whole (`Vm::take_turn`). The rest is here, all plain.
pub(crate) struct ParkedEngine {
    marks: Marks,
    pub(crate) wait: crate::quit::WaitRecord,
    inline_bodies: Vec<Option<InlineBody>>,
    free_entries: Vec<usize>,
    native_mark: Option<usize>,
    apply_mark: Option<usize>,
    depth_base: usize,
    free_levels: usize,
    dynamic: usize,
    controls_base: usize,
    budget: i64,
    propagate: bool,
}

impl<'a> Engine<'a> {
    /// Build in the driver so an entry never copies the engine, including
    /// its symbol cache, across a helper call.
    #[inline]
    pub(super) fn empty(vm: &'a mut Vm, native_floor: usize) -> Self {
        Self {
            vm,
            native_floor,
            frames_base: 0,
            depth_base: 0,
            free_levels: 0,
            depth_offset: 1,
            stack_used: 0,
            used_limit: 0,
            spread_end: 0,
            call_flags: 0,
            code: Vec::new(),
            native_mark: None,
            apply_function: None,
            apply_mark: None,
            regs: std::ptr::null_mut(),
            function: K_FUNCTION,
            dynamic: 0,
            error: None,
            fatal_image_failure: false,
            escape: None,
            escape_hooked: false,
            failed_eval_depth: None,
            leaf_fault: None,
            propagate: false,
            controls: Vec::new(),
            controls_base: 0,
            budget: 10_000,
            entries: Vec::new(),
            inline_bodies: Vec::new(),
            free_entries: Vec::new(),
            symbol_entries: [SymbolEntry::default(); SYMBOL_ENTRIES],
            park: None,
            #[cfg(debug_assertions)]
            resume: None,
        }
    }

    fn set_depth(&mut self, frames_base: usize, depth_base: usize, free_levels: usize) {
        self.frames_base = frames_base;
        self.depth_base = depth_base;
        self.free_levels = free_levels;
        self.depth_offset = depth_base.wrapping_sub(free_levels).wrapping_sub(frames_base).wrapping_add(1);
    }
}

/// Lower the callee and enter its register file before the first poll.
pub(super) fn start(engine: &mut Engine<'_>, function: usize, args: &[Value], once: bool) -> Result<Marks> {
    let vm = &mut *engine.vm;
    vm.request_code.require_live(function)?;
    let function = lend::entry_code(vm, function)?;
    vm.record_expander_entry(function);
    if let Err(error) = vm.functions.materialize_pending(function, vm.slots.len()) {
        vm.mutator.execution_fatal = true;
        return Err(error);
    }
    let (mut program, spare) = lower_entry_program(vm, function)?;
    let width = vm.functions[function].regs;
    debug_assert!(args.len() <= width.max(1), "an entry passes at most its function's registers");
    let live = width.max(args.len());
    let size = live.checked_add(WINDOW).ok_or("register storage overflow")?.next_power_of_two();
    vm.mutator.stack.enter(std::mem::take(&mut program.registers), size, args, live.min(program.dirty));
    let regs = vm.mutator.stack.as_mut_ptr();
    let stack_used = live.max(program.dirty);
    let used_limit = file_limit(&vm.mutator.stack)
        .min((regs as usize).saturating_add(stack_used.saturating_mul(std::mem::size_of::<Value>())));
    let marks = Marks {
        dynamic: vm.mutator.dynamic.len(),
        handlers: vm.mutator.signal_handlers.len(),
        backtrace: vm.mutator.backtrace.frames.len(),
        frames_base: vm.mutator_rest.frames.len(),
        spare,
        once,
        // This engine holds collection until it suspends; a writer's rooted
        // watcher notification does not extend into it.
        rooted_write: std::mem::take(&mut vm.mutator.rooted_write),
    };
    let depth_base = vm.mutator.eval_depth;
    engine.set_depth(marks.frames_base, depth_base, 0);
    engine.propagate = std::mem::take(&mut engine.vm.mutator.propagate_next);
    engine.stack_used = stack_used;
    engine.used_limit = used_limit;
    engine.code = program.code;
    engine.regs = regs;
    engine.function = function;
    engine.dynamic = marks.dynamic;
    engine.entries = program.entries;
    engine.inline_bodies = program.inline_bodies;
    engine.free_entries = program.free_entries;
    engine.vm.mutator.running_engines += 1;
    Ok(marks)
}

pub(super) fn poll(engine: &mut Engine<'_>, mut gc: Gc<'_, '_>) -> Option<Value> {
    if engine.vm.gc.stress.due() && engine.vm.may_collect(1) {
        orchestrate(Eng::lend(engine, gc.by_ref()), (), entry_collect, done);
    }
    // A poll allocation asked for (`Allocation::poll_requested`) outlives the engine
    // that asked: an entry collects if one is due, so forms run an engine
    // each (a loaded file's) collect between them, as GNU's eval_sub does,
    // and the first tick takes the rest (aftermath, a quit). With nothing
    // due it settles here, as a poll would, so engines that never tick do
    // not each look again; an engine that may not collect leaves the request
    // to one that may, as `leave_native` does.
    if engine.vm.engine_poll_requested() {
        if engine.vm.collection_due() {
            orchestrate(Eng::lend(engine, gc.by_ref()), (), entry_collect, done);
        } else if !engine.vm.aftermath_pending() {
            engine.vm.allocation.settle_poll();
        }
        engine.budget = 0;
    }
    // GNU's eval_sub and funcall run maybe_quit before the body: a quit
    // already due ends the entry before its first instruction.
    crate::gap_probe::safepoint(Some(engine.vm));
    if engine.vm.process_safepoint_pending() || engine.vm.quit_due() {
        engine.budget = 0;
        interrupt_quit(engine)
    } else {
        None
    }
}

pub(super) fn resume(engine: &mut Engine<'_>, parked: ParkedEngine, woke: std::result::Result<Vec<i16>, i32>) -> Marks {
    engine.set_depth(parked.marks.frames_base, parked.depth_base, parked.free_levels);
    engine.native_mark = parked.native_mark;
    engine.apply_mark = parked.apply_mark;
    engine.dynamic = parked.dynamic;
    engine.propagate = parked.propagate;
    engine.controls_base = parked.controls_base;
    engine.budget = parked.budget;
    engine.inline_bodies = parked.inline_bodies;
    engine.free_entries = parked.free_entries;
    lend::restore_parked(engine);
    let rooted_write = std::mem::take(&mut engine.vm.mutator.rooted_write);
    engine.vm.mutator.running_engines += 1;
    // Its continuation runs on what woke it, as after a wait in place
    // (`block_parked`).
    let woke = crate::park::woke_value(engine.vm, woke);
    engine.set_reg(K_RES, woke);
    Marks { rooted_write, ..parked.marks }
}

pub(super) fn park(engine: &mut Engine<'_>, marks: Marks, wait: crate::quit::WaitRecord) {
    debug_assert!(engine.error.is_none() && engine.escape.is_none(), "a park leaves with no escape");
    let parked = ParkedEngine {
        marks,
        wait,
        inline_bodies: std::mem::take(&mut engine.inline_bodies),
        free_entries: std::mem::take(&mut engine.free_entries),
        native_mark: engine.native_mark,
        apply_mark: engine.apply_mark,
        depth_base: engine.depth_base,
        free_levels: engine.free_levels,
        dynamic: engine.dynamic,
        controls_base: engine.controls_base,
        budget: engine.budget,
        propagate: engine.propagate,
    };
    lend::park_engine(engine);
    engine.vm.mutator.rooted_write = marks.rooted_write;
    engine.vm.mutator.running_engines -= 1;
    engine.vm.mutator_rest.parked_engine = Some(Box::new(parked));
}

pub(super) fn finish(engine: &mut Engine<'_>, marks: Marks, mut value: Value, mut gc: Gc<'_, '_>) -> Result<Value> {
    // A normal return has already unbound through return_unbind. With a
    // variable trapped, the restores' watchers may collect: VALUE is rooted.
    let n = engine.vm.mutator.dynamic.len() - marks.dynamic;
    if n > 0 && !engine.vm.trapped.is_empty() {
        let frame = engine.vm.root_frame(&[value]);
        orchestrate(Eng::lend(engine, gc.by_ref()), n, unwind_lent, done);
        [value] = engine.vm.release_frame(frame);
    } else {
        // REENTRY(unwind, clean): taken only with nothing to pop or no watchers at all, so it runs no Lisp; the other branch roots VALUE
        engine.vm.unwind(n);
    }
    engine.vm.mutator.signal_handlers.truncate(marks.handlers);
    engine.vm.trace_leave(marks.backtrace);
    // A fatal image failure ends the engine with frames left; they point
    // into the file it gives back.
    debug_assert!(engine.fatal_image_failure || engine.frame_count() == 0, "an engine ends with its frames popped");
    debug_assert!(engine.fatal_image_failure || engine.free_levels == 0, "an engine ends with its eval levels counted again");
    engine.vm.drop_frames(marks.frames_base);
    put_back_program(engine, marks.spare && marks.once);
    engine.vm.mutator.execution_fatal = engine.fatal_image_failure;
    engine.vm.mutator.rooted_write = marks.rooted_write;
    // Aftermath it left pending is polled for soon by the engine it returns to.
    if engine.vm.aftermath_pending() { engine.vm.allocation.request_poll(); }
    engine.vm.mutator.running_engines -= 1;
    match engine.error.take() {
        Some(error) => Err(error),
        None => Ok(value),
    }
}

/// The program a finished engine ran, its file given back with how far its
/// run wrote (`Program::dirty`, cleared by the next collection): back among
/// the spares when it ends its nesting at once (`give_back`,
/// `execute_args_once`), else the VM's current program.
fn put_back_program(engine: &mut Engine<'_>, give_back: bool) {
    // Every write raises `stack_used` (frames, continuation layouts, apply's
    // spreads): the file goes back with that extent (`Registers::leave`).
    let (registers, dirty) = engine.vm.mutator.stack.leave(engine.stack_used);
    let program = Program {
        code: std::mem::take(&mut engine.code),
        entries: std::mem::take(&mut engine.entries),
        inline_bodies: std::mem::take(&mut engine.inline_bodies),
        free_entries: std::mem::take(&mut engine.free_entries),
        registers,
        dirty,
    };
    if give_back {
        engine.vm.mutator_rest.spare_programs.push(program);
    } else {
        engine.vm.mutator_rest.execution = program;
    }
}
/// A collection at an engine's entry: a stress one, or one allocation asked
/// for and found due.
#[inline(never)]
fn entry_collect<'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, (): ()) {
    lend::collect(&mut m, gc.by_ref(), false);
}
/// The driver's continuation of a lend that leaves nothing to do.
fn done(_: Eng<'_, '_>, (): ()) {}
/// The engine's exit unwinding, its unlet watchers free to collect.
#[inline(never)]
fn unwind_lent<'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, n: usize) {
    // REENTRY(unwind, suspended): `lend::unwind', which takes the permission
    lend::unwind(&mut m, gc.by_ref(), n);
}
