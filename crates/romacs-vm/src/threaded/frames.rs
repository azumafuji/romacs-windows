//! Suspended roots, activation records and register file growth.
use super::{
    Arc, CallKind, Code, Control, Engine, EntryCache, Escape, Function, Inst, K_CODE, K_F,
    K_FUNCTION, K_SAVED, K_SAVED_N, Pc, Value, Vm, eval_depth, mutator, native_stack_failure, raise,
};
use super::continuation::{K_ARGS_N, K_THEN, free_level_packed};

/// A suspended engine's own state, moved here while a nested call or a
/// collection runs (`MutatorRest::suspended`) and moved back as it resumes. The Vm owns
/// it for that long, so the collector reads and rewrites it in place, with no
/// pointer into the engine's frame and no copy. The instruction and entry
/// buffers themselves do not move, so the addresses a suspended handler holds
/// stay good; its registers stay where they are in `Mutator::stack` (`Registers`).
/// It holds no address: the engine keeps its frames, and its registers are a
/// slot, so the record is `Send`.
pub(crate) struct Suspended {
    pub(super) code: Vec<Code>,
    pub(super) entries: Vec<EntryCache>,
    pub(super) apply_function: Option<Value>,
    pub(super) controls: Vec<Control>,
    pub(super) escape: Option<Escape>,
    /// Where its registers are: file FILE of `Mutator::stack` (`Registers::file`),
    /// the current one until something sets them aside.
    pub(super) file: usize,
    /// The running activation's function, or `K_FUNCTION` in a continuation.
    pub(super) function: usize,
    /// The running activation's first register, a slot of file FILE.
    pub(super) regs: usize,
    /// The highest slot of its file written since the last collection: what
    /// `Vm::clear_dead_tails` clears down to the top.
    pub(super) stack_used: usize,
    pub(super) spread_end: usize,
}
// The record holds no address (a step toward a `Send` Vm).
const _: fn() = || { fn send<T: Send>() {} send::<Suspended>(); };
impl Suspended {
    /// The end of the registers this engine still uses in FILE: its running
    /// activation's window, and a pending spread's. A continuation's width is
    /// its layout's, from its header; anything unreadable is the whole file,
    /// so a fault costs retention, never a root.
    fn top(&self, file: &[Value], functions: &[Arc<Function>]) -> usize {
        let start = self.regs;
        let width = if self.function == K_FUNCTION {
            let count = |at: usize| file.get(start + at).and_then(|v| v.integer_value()).and_then(|n| usize::try_from(n).ok());
            count(K_SAVED_N).zip(count(K_ARGS_N)).map(|(saved, args)| K_SAVED + saved + args)
        } else {
            functions.get(self.function).map(|f| f.regs)
        };
        debug_assert!(width.is_some(), "a suspended activation's width is readable");
        match width {
            Some(width) if start <= file.len() => start.saturating_add(width).max(self.spread_end).min(file.len()),
            _ => file.len(),
        }
    }
    pub(crate) fn code_len(&self) -> usize {
        self.code.iter().map(|code| code.len()).sum()
    }
    /// The Values its code and entry caches hold, each instruction read on a
    /// copy: what a mark's threads may do while they work.
    pub(crate) fn code_values(&self, value: &mut impl FnMut(Value)) {
        for (_, cold) in self.code.iter().flat_map(Code::each) {
            let mut copy = *cold;
            copy.visit_values(&mut |v| value(*v));
        }
        for entry in &self.entries {
            value(entry.target);
        }
    }
    /// What a minor collection reads of its lowered code: that of the
    /// functions CHANGED since the last collection, the rest naming only
    /// what a collection promoted. An entry cache names no heap entry: a
    /// call fills one with a primitive, or with nothing for a closure
    /// (`resolve_entry`), or with a symbol no collection reclaims
    /// (`remember_symbol`), so a minor reads none. Verify's reference walk
    /// reads them all, and reports one that names what a minor freed.
    pub(crate) fn minor_values(&self, changed: &[usize], value: &mut impl FnMut(Value)) {
        for (_, cold) in changed.iter().filter_map(|&id| self.code.get(id)).flat_map(Code::each) {
            let mut copy = *cold;
            copy.visit_values(&mut |v| value(*v));
        }
    }
    /// Whether a cleanup of this engine is running: an escape's or a normal
    /// exit's, its record not yet popped (`Op::ResumeExit`).
    pub(crate) fn in_cleanup(&self) -> bool {
        self.controls.iter().any(Control::is_cleanup)
    }
    /// Every Value but its code's and entry caches'.
    pub(crate) fn visit_state_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        if let Some(function) = &mut self.apply_function { visit(function); }
        for control in &mut self.controls {
            control.visit_values(visit);
        }
        if let Some(exit) = &mut self.escape {
            exit.visit_values(visit);
        }
    }
    /// Every Value it holds, for a compaction's rewrite.
    pub(crate) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        visit_code(&mut self.code, visit);
        for entry in &mut self.entries {
            visit(&mut entry.target);
        }
        self.visit_state_values(visit);
    }
}
impl Vm {
    /// Drop the frames from BASE up with the debug-on-exit flags they hold:
    /// an engine's at its end, all of them after a caught panic.
    pub(crate) fn drop_frames(&mut self, base: usize) {
        let rest = &mut self.mutator_rest;
        if rest.flagged_frames != 0 {
            rest.flagged_frames -= rest.frames.get(base..).unwrap_or(&[]).iter().filter(|frame| frame.exit_flag()).count();
            self.debug_hooks_changed();
        }
        self.mutator_rest.frames.truncate(base);
    }
    /// Each register file's traced end, in file order (`Registers::files`):
    /// its engine's top, or the whole file for one no engine owns (a
    /// kernel's, or the stack outside any engine). Read while every engine is
    /// suspended, as in a collection (`may_collect(0)`).
    pub(crate) fn register_tops(&self) -> Vec<usize> {
        register_tops(&self.mutator, &self.mutator_rest, &self.functions)
    }
    /// All active and parked register roots, through each engine's live top.
    pub(crate) fn register_roots(&self) -> Vec<&[Value]> {
        std::iter::once((&self.mutator, &self.mutator_rest))
            .chain(self.owner_turns.all().map(|turn| (&turn.mutator, &turn.rest)))
            .flat_map(|(m, rest)| m.stack.files().zip(register_tops(m, rest, &self.functions)).map(|(f, t)| &f[..t]))
            .collect()
    }
    /// Before marking: NIL over every slot an engine wrote above its top since
    /// the last collection, and its `stack_used` down to the top, and over
    /// what idle programs' last runs left in their registers, so no stale
    /// register keeps an object alive and none is traced later as a root.
    pub(crate) fn clear_dead_tails(&mut self) {
        let whole = self.gc.stress.verify || cfg!(debug_assertions);
        clear_registers(&mut self.mutator, &mut self.mutator_rest, &self.functions, whole);
        for turn in self.owner_turns.all_mut() {
            clear_registers(&mut turn.mutator, &mut turn.rest, &self.functions, whole);
        }
        // Idle programs' registers are not traced: what their last runs left
        // goes before anything moves (`Program::dirty`). Every idle program
        // must be reached here (`programs_mut`): one held anywhere else
        // across a collection would keep stale references.
        for program in self.programs_mut() {
            program.clear_registers(whole);
        }
    }
    /// Every suspended engine's running activation, oldest engine first, as
    /// Lisp data: ((ENGINE running FUNCTION FILE START)...). FUNCTION is nil in
    /// a continuation (`K_CODE`), which runs no function's code. FILE and START
    /// say where its registers are. The frames an engine saved below its
    /// running activation are not listed: they are `MutatorRest::frames`,
    /// whose calls the backtrace names.
    pub(crate) fn suspended_activations(&mut self) -> Value {
        let number = |n: usize| Value::integer(i64::try_from(n).expect("an index fits i64")).expect("an index fits a fixnum");
        let running = self.intern("running");
        let rows: Vec<[Value; 5]> = self.mutator_rest.suspended.iter().enumerate().map(|(engine, record)| {
            let function = if record.function == K_FUNCTION { Value::NIL } else { number(record.function) };
            [number(engine), running, function, number(record.file), number(record.regs)]
        }).collect();
        let rows: Vec<Value> = rows.iter().map(|row| self.list_value(row)).collect();
        self.list_value(&rows)
    }
}
pub(crate) fn register_tops(m: &mutator::Mutator, rest: &mutator::MutatorRest, functions: &[Arc<Function>]) -> Vec<usize> {
    let mut tops = vec![None; m.stack.depth() + 1];
    for record in &rest.suspended {
        debug_assert!(tops[record.file].is_none(), "one engine to a register file");
        tops[record.file] = Some(record.top(m.stack.file(record.file), functions));
    }
    tops.into_iter().enumerate().map(|(i, top)| top.unwrap_or(m.stack.file(i).len())).collect()
}

fn clear_registers(m: &mut mutator::Mutator, rest: &mut mutator::MutatorRest, functions: &[Arc<Function>], whole: bool) {
    #[cfg(test)]
    let mut cleared = 0;
    for record in &mut rest.suspended {
        let file = m.stack.file_mut(record.file);
        let top = record.top(file, functions);
        let end = record.stack_used.clamp(top, file.len());
        file[top..end].fill(Value::NIL);
        #[cfg(test)]
        { cleared += end - top; }
        record.stack_used = top;
        // Above `stack_used` a file holds NIL already: a missed raise of
        // it fails here, over a window in every build (a stale slot there
        // would outlive this collection's moves), the whole file under verify.
        let above = &file[end..(end + WINDOW).min(file.len())];
        assert!(above.iter().all(|&v| v == Value::NIL), "a register file holds a value above its engine's extent");
        if whole {
            assert!(file[top..].iter().all(|&v| v == Value::NIL), "a register file holds a value above its engine's top");
        }
    }
    #[cfg(test)]
    super::CLEARED.with(|log| log.borrow_mut().push(cleared));
}

pub(super) fn visit_code(code: &mut [Code], visit: &mut impl FnMut(&mut Value)) {
    for code in code {
        code.visit_values(visit);
    }
}
/// One record per call: the suspended caller's resume state, and the
/// backtrace entry the entered activation gives back when it leaves. Five
/// words (`frame_is_40_bytes_without_drop`): register and function ids,
/// binding and control depths and the mark are narrow. Kept in `MutatorRest::frames`, each engine owning the frames from
/// its `frames_base`. The caller's instruction and registers are addresses
/// (`Send`, as `MutatorRest::site_leaf`): a register file never moves under
/// a frame but by `grow_registers`, which rebases them.
// Not `Copy`: a frame's addresses are good only while it is in
// `MutatorRest::frames` (`Frame::call`).
pub(crate) struct Frame {
    pub(super) pc: usize,
    pub(super) regs: usize,
    pub(super) dest: u32,
    pub(super) function: u32,
    /// The caller's binding base.
    pub(super) dynamic: u32,
    /// The callee's binding base at entry: its backtrace entry's depth.
    pub(super) entry_dynamic: u32,
    // Suspended caller's floor; the callee's floor is the shared stack length at entry.
    pub(super) controls_base: u32,
    /// The activation's backtrace entry, or `NO_MARK`. A physical activation
    /// can own several real calls (an apply chain); a continuation
    /// activation (`K_CODE`) owns its primitive's.
    pub(super) mark: u32,
}
/// A frame's indices, depths and marks already fit its 32-bit fields.
/// Check that invariant in debug builds, off the optimized call path.
#[inline]
#[expect(clippy::cast_possible_truncation, reason = "the debug check enforces frame width without five branches on every optimized call")]
fn frame_word(n: usize) -> u32 {
    debug_assert!(u32::try_from(n).is_ok());
    n as u32
}
impl Engine<'_> {
    /// Save this caller before a closure or continuation takes its registers.
    /// A step can bind variables before entry, so the callee supplies its
    /// binding base separately from the caller's saved one.
    #[inline]
    pub(super) fn enter_frame(&mut self, pc: Pc<'_>, regs: *mut Value, function: usize, dynamic: usize, mark: usize) {
        self.vm.mutator_rest.frames.push(Frame {
            pc: pc.get().wrapping_add(1) as usize,
            regs: self.regs as usize,
            dest: frame_word(pc.a()),
            function: frame_word(self.function),
            dynamic: frame_word(self.dynamic),
            entry_dynamic: frame_word(dynamic),
            controls_base: frame_word(self.controls_base),
            mark: frame_word(mark),
        });
        self.controls_base = self.controls.len();
        self.regs = regs;
        self.function = function;
        self.dynamic = dynamic;
    }
}
/// A frame's mark (`Frame::mark`): the index of the native activation its
/// call recorded, below `DERIVED`; `NO_MARK` for a continuation's frame,
/// which lists nothing; or, for a call that recorded none, `DERIVED` with
/// the count of native activations below it, its entry read from the frame
/// (`Frame::call`). `EXIT_FLAG` is such a call's debug-on-exit flag.
/// Putting `NO_MARK` at `EXIT_FLAG - 1` keeps both plain derived marks and
/// `NO_MARK` at or above `DERIVED` as signed `i32`, so `ret` tests for any
/// `leave_return` work (`< DERIVED` native mark or `EXIT_FLAG` bit 31) in
/// one signed compare.
pub(super) const UNLISTED: u32 = EXIT_FLAG - 1;
pub(super) const NO_MARK: usize = UNLISTED as usize;
pub(super) const DERIVED: u32 = 1 << 30;
pub(super) const EXIT_FLAG: u32 = 1 << 31;
impl Frame {
    /// The natives made before this frame's call (its own, above which no derived frame below was entered,
    /// if it recorded one), and whether it recorded none, its entry read by `call`; None for a continuation's.
    #[inline]
    pub(crate) fn floor(&self) -> Option<(usize, bool)> {
        (self.mark != UNLISTED).then_some(((self.mark & !(DERIVED | EXIT_FLAG)) as usize, self.mark & DERIVED != 0))
    }
    /// The callee's binding base when it was entered.
    pub(crate) fn entry_dynamic(&self) -> usize {
        self.entry_dynamic as usize
    }
    /// A derived call's debug-on-exit flag.
    pub(crate) fn exit_flag(&self) -> bool {
        self.mark & EXIT_FLAG != 0
    }
    /// Set a derived call's debug-on-exit flag to ON: whether it changed.
    pub(crate) fn set_exit_flag(&mut self, on: bool) -> bool {
        let was = self.exit_flag();
        self.mark = if on { self.mark | EXIT_FLAG } else { self.mark & !EXIT_FLAG };
        was != on
    }
    /// The call that entered this frame's callee (`call_window`). Only a
    /// frame in `MutatorRest::frames` is asked: nothing outside this module
    /// can hold one popped, as a frame is not `Copy` and `pop_frame` is the
    /// engine's.
    pub(crate) fn call(&self) -> Option<(Value, &[Value])> {
        call_window::<false>(self.pc, self.regs)
    }
    /// Whether the backtrace lists this derived frame: every call but an `eval` request's
    /// (`call_window`), whose closure Lisp must not hold past its entry's release.
    #[inline]
    pub(crate) fn listed(&self) -> bool {
        call_window::<true>(self.pc, self.regs).is_some()
    }
}
/// The call made by the instruction before AFTER, read from REGS: function and
/// arguments slice (for `&K_CODE[1]`, `K_F` and args after saved regs). None
/// for non-calls and `eval` requests (`Frame::listed`). When `LISTED_ONLY`,
/// skips callee/slice loads. Safe only with addresses a live frame or site keeps.
#[inline]
pub(super) fn call_window<'a, const LISTED_ONLY: bool>(after: usize, regs: usize) -> Option<(Value, &'a [Value])> {
    let r = regs as *const Value;
    // SAFETY: as the function's contract: AFTER is one past a call
    // instruction of live lowered code (or `&K_CODE[1]`) and REGS its
    // caller's registers, rebased whenever its file grows; nothing writes
    // them while the callee runs, and a call's operands lie in that
    // frame, as lowering checked.
    // UNSAFE(a frame's saved instruction and register addresses, the threaded calling convention)
    unsafe {
        let (function, start, argc) = if after == (&raw const K_CODE[1]) as usize {
            let count = |at: usize| (*r.add(at)).index_value();
            if free_level_packed(count(K_THEN)?) { return None; }
            let (saved, argc) = (count(K_SAVED_N)?, count(K_ARGS_N)?);
            if LISTED_ONLY { return Some((Value::NIL, &[])); }
            (*r.add(K_F), K_SAVED + saved, argc)
        } else {
            let inst = &*(after as *const Inst).sub(1);
            if LISTED_ONLY { return (inst.call_kind() != CallKind::None).then_some((Value::NIL, &[])); }
            let (start, argc) = inst.call_window()?;
            let callee = inst.b as usize;
            let function = if matches!(inst.call_kind(), CallKind::Direct | CallKind::Sealed) { Value::reference(callee + 1, 7) } else { *r.add(callee) };
            (function, start, argc)
        };
        Some((function, std::slice::from_raw_parts(r.add(start), argc)))
    }
}

/// Check the prospective activation, independently of register storage.
/// The common case (limit >= 100, depth and native stack within bounds) is
/// two compares; everything else, including GNU's clamp, takes the cold path.
#[inline]
pub(super) fn depth_room(e: &mut Engine<'_>) -> bool {
    let attempted = e.vm.mutator_rest.frames.len().wrapping_add(e.depth_offset);
    if attempted as u64 <= e.vm.forwarded.eval_limit_fast && eval_depth::stack_pointer() >= e.native_floor {
        return true;
    }
    depth_room_cold(e, attempted)
}
#[cold]
#[inline(never)]
fn depth_room_cold(e: &mut Engine<'_>, attempted: usize) -> bool {
    // R193: refuse on remaining native BYTES, independently of the Lisp
    // counter, while there is still room to build and unwind a Lisp error.
    if eval_depth::stack_pointer() < e.native_floor {
        native_stack_failure(e, "native stack exhausted during Lisp evaluation");
        return false;
    }
    let saved = e.vm.mutator.eval_depth;
    e.vm.mutator.eval_depth = attempted;
    let fits = e.vm.check_eval_depth().is_ok();
    e.vm.mutator.eval_depth = saved;
    if !fits {
        e.failed_eval_depth = Some(attempted);
        raise(e, "excessive-lisp-nesting", &[Value::integer(attempted).expect("depth")]);
    }
    fits
}
/// Slots kept free above every window: a callee's arguments, a spread or a
/// continuation's layout is written in the file before anything covers it,
/// and a 256-register view of a window never leaves it.
pub(crate) const WINDOW: usize = 256;
/// The address `WINDOW` slots before FILE's end: the furthest a window may end.
pub(super) fn file_limit(file: &[Value]) -> usize {
    (file.as_ptr() as usize + std::mem::size_of_val(file)).saturating_sub(WINDOW * std::mem::size_of::<Value>())
}
/// Make room for a window ending END slots past R, the running engine's
/// current frame, and `WINDOW` more: grow the file on a cold boundary,
/// rebasing every activation pointer. Returns R, rebased if the file moved.
#[inline]
pub(super) fn frame_room(e: &mut Engine<'_>, r: *mut Value, end: usize) -> Option<*mut Value> {
    let slot = std::mem::size_of::<Value>();
    // A window's width fits in 32 bits, so this cannot wrap.
    if (r as usize).wrapping_add(end * slot) <= file_limit(&e.vm.mutator.stack) {
        Some(r)
    } else {
        let at = (r as usize).wrapping_sub(e.vm.mutator.stack.as_ptr() as usize) / slot;
        grow_registers(e, r, at.checked_add(end)?.checked_add(WINDOW)?)
    }
}

/// Grow the engine's register file to at least NEED slots, doubling, and
/// rebase every frame pointer and `e.regs`, by their offsets in the file.
/// Nothing runs Lisp or allocates Lisp objects here, so no collection can
/// observe the move. Returns R rebased, or None when the size overflows. R
/// and every frame pointer are offsets into the file, so the rebase needs no
/// dereference.
#[cold]
#[inline(never)]
pub(super) fn grow_registers(e: &mut Engine<'_>, r: *mut Value, need: usize) -> Option<*mut Value> {
    let size = need.max(e.vm.mutator.stack.len().checked_mul(2)?).checked_next_power_of_two()?;
    let old_base = e.vm.mutator.stack.as_ptr() as usize;
    let offset = |p: *mut Value| (p as usize).wrapping_sub(old_base) / std::mem::size_of::<Value>();
    let current = offset(r);
    let regs = offset(e.regs);
    let slot = |p: usize| p.wrapping_sub(old_base) / std::mem::size_of::<Value>();
    e.vm.mutator.stack.grow(size);
    e.sync_used_limit();
    let base = e.vm.mutator.stack.as_mut_ptr();
    // Only this engine's frames: those below `frames_base` are suspended
    // outer engines', in files growth does not move.
    let frames_base = e.frames_base;
    for frame in &mut e.vm.mutator_rest.frames[frames_base..] {
        frame.regs = base.wrapping_add(slot(frame.regs)) as usize;
    }
    e.regs = base.wrapping_add(regs);
    Some(base.wrapping_add(current))
}
