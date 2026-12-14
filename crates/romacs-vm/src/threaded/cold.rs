//! Cold instructions, variable access and watched bindings.
use super::{
    Closure, Continue, Eng, Engine, Escape, Gc, Op, Orch, Pc, Result, RootFrame, Value,
    VariableRedirect, Vm, Write, continue_at, lend, orchestrate, raise,
};
use super::poll::after_if;
use super::unwind::{cold_exit_control, cold_push_control, unbind_lent, unbind_now};

// Like GNU bytecode.c:638-646, a plain, bound symbol takes the slot read,
// and a global object or Boolean built-in its storage
// (`Forwarded::read_now`) or a stream cell its current stream's: GNU's
// `SYMBOL_FORWARDED` read, `do_symval_forwarding`, is as direct. An
// integer built-in (a fallible fixnum conversion), a per-buffer one (the
// buffer to resolve), a localized or tracked one, an alias and a lazily
// made initial value go cold, by the one cold call a dispatch keeps a jump
// with. Inspect the live set-only redirect on every entry: localization need
// not publish a function-world epoch, and can happen inside a cached callee.
// No Value or slot pointer is retained across a safepoint or allocation.
#[inline]
pub(super) fn global_now(vm: &Vm, slot: usize) -> Value {
    match vm.variable_redirects.get(slot) {
        Some(Some(VariableRedirect::PlainWritable)) => vm.var(slot),
        Some(Some(VariableRedirect::Plain))
            if slot != vm.known_captured(crate::known::Known::EnableMultibyteCharacters)
                && !vm.lazy_automatic_slot(slot) => vm.var(slot),
        Some(Some(VariableRedirect::Forwarded(crate::forwarded::Fwd::Stream(cell)))) => {
            vm.streams().cell(vm.stream(), *cell)
        }
        Some(Some(VariableRedirect::Forwarded(fwd))) => vm.forwarded.read_now(*fwd),
        _ => Value::UNBOUND,
    }
}

/// The value of SLOT's variable, void signalling as GNU's `eval_sub` does.
fn global_value(e: &mut Engine<'_>, slot: usize) -> Result<Value> {
    let v = e.vm.variable_value(slot)?;
    if v == Value::UNBOUND {
        raise(e, "void-variable", &[Value::reference(slot + 1, 7)]);
        return Err("unbound variable".into());
    }
    Ok(v)
}

/// Store directly when SLOT holds a writable plain variable. A plain
/// `let` saves the old value and leaves the current one in the slot.
#[inline(always)]
pub(super) fn set_global_now(e: &mut Engine<'_>, slot: usize, value: Value) -> bool {
    if !matches!(e.vm.variable_redirects.get(slot), Some(Some(VariableRedirect::PlainWritable))) {
        return false;
    }
    e.vm.try_set_var(slot, value)
}

/// None leaves a watched write for `set_global_lent`.
#[cold]
fn set_global_checked(e: &mut Engine<'_>, slot: usize, reg: usize) -> Option<Result<()>> {
    if e.vm.protected_variable_slot(slot) {
        raise(e, "setting-constant", &[Value::reference(slot + 1, 7)]);
        return Some(Err("setting constant".into()));
    }
    if e.vm.variable_trapped(e.vm.indirect_variable(slot)) {
        return None;
    }
    let value = e.reg(reg);
    // REENTRY(set_variable_value, clean): only a variable no watcher hears gets here: it runs no Lisp
    let outcome = e.vm.set_variable_value(slot, value);
    let value = e.reg(reg);
    Some(write_failed(e, outcome, value))
}
/// A watched set of SLOT to register REG of the current frame, read again
/// after the watchers.
fn set_global_lent<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, slot: usize, reg: usize) -> Result<()> {
    lend::watched(m, gc, Write::Set(slot, reg), reg, |e, reg, outcome| {
        let value = e.reg(reg);
        write_failed(e, outcome, value)
    })
}
/// A variable write's failure: a variable watcher's own signal, else a
/// forwarded store fault on VALUE, pending.
fn write_failed(e: &mut Engine<'_>, outcome: Result<()>, value: Value) -> Result<()> {
    outcome.inspect_err(|error| {
        if let Some(escape) = e.vm.mutator.propagated_escape.take() {
            e.escape = Some(escape);
        } else if let Some((condition, data)) = e.vm.forwarded_condition(error, value) {
            e.escape = Some(Escape::Signal(condition, data));
        }
    })
}

/// A late binding lives in a shared cell or, when unboxed, the register itself.
fn late_value(e: &Engine<'_>, reg: usize) -> Value {
    let v = e.reg(reg);
    if v.tag_is(5) { e.vm.read_capture_cell(v.payload() as usize) } else { v }
}
fn late_store(e: &mut Engine<'_>, reg: usize, value: Value) {
    let v = e.reg(reg);
    if v.tag_is(5) { e.vm.write_capture_cell(v.payload() as usize, value) } else { e.set_reg(reg, value) }
}

/// specbind of SLOT to VALUE from compiled code or a call site when no
/// watcher can run: a protected variable (most-positive-fixnum,
/// enable-multibyte-characters, ...) is setting-constant, else the binding
/// is made; on failure a forwarded store fault is left pending. None, with
/// nothing done, when the variable is watched (`bind_special`).
fn bind_special_now(e: &mut Engine<'_>, slot: usize, value: Value) -> Option<Result<()>> {
    if e.vm.protected_variable_slot(slot) {
        raise(e, "setting-constant", &[Value::reference(slot + 1, 7)]);
        return Some(Err("setting constant".into()));
    }
    if e.vm.variable_trapped(e.vm.indirect_variable(slot)) {
        return None;
    }
    // REENTRY(bind_variable, clean): only a variable no watcher hears gets here: it runs no Lisp
    let outcome = e.vm.bind_variable(slot, value);
    Some(write_failed(e, outcome, value))
}
/// specbind of SLOT to the value rooted in FRAME at I, from orchestration:
/// a watched variable's watchers may collect, and the value is read back
/// for a fault's data.
pub(super) fn bind_special<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, slot: usize, frame: &RootFrame, i: usize) -> Result<()> {
    let now = m.leaf((slot, frame, i), |e, (slot, frame, i)| {
        let value = e.vm.rooted(frame, i);
        bind_special_now(e, slot, value)
    });
    now.unwrap_or_else(|| lend::watched(m, gc, Write::Bind(slot, frame, i), (frame, i), |e, (frame, i), outcome| {
        let value = e.vm.rooted(frame, i);
        write_failed(e, outcome, value)
    }))
}

/// Run the non-lending step of a cold or slow-path instruction (`t_cold`).
/// Takes `pc: Pc` (one register) rather than `Op` by value so `t_cold` and
/// `audited::slow` keep zero stack-address locals and tail-dispatch.
#[inline(never)]
pub(super) fn cold_dispatch_step(e: &mut Engine<'_>, pc: Pc<'_>) -> Option<bool> {
    match e.op(pc) {
        Op::SetGlobal(slot, reg) => assign_global_step(e, slot, reg),
        Op::Bind(slot, reg) => bind_step(e, slot, e.reg(reg)),
        Op::Unbind(n) => unbind_step(e, n),
        _ => cold_step(e, pc),
    }
}
/// Run a cold or slow-path instruction's watched lend through orchestration.
#[cold]
#[inline(never)]
pub(super) fn cold_lent(e: Eng<'_, '_>, pc: Pc<'_>) -> Value {
    let lent = match e.op(pc) {
        Op::BindLate(..) => bind_late_lent,
        Op::UnbindLate(..) => unbind_late_lent,
        Op::SetGlobal(..) => assign_lent,
        Op::Bind(..) => bind_lent,
        Op::Unbind(..) => unbind_lent_at,
        _ => write_late_lent,
    };
    orchestrate(e, pc, lent, continue_at)
}
/// Allocate a closure capturing from frame address `REGS_ADDR` at SITE.
#[inline(never)]
pub(super) fn make_closure_at(e: &mut Engine<'_>, regs_addr: usize, function: usize, site: usize) -> Value {
    let base = regs_addr.wrapping_sub(e.vm.mutator.stack.as_ptr() as usize) / std::mem::size_of::<Value>();
    let captures = e.vm.functions[e.function].sites[site].iter().map(|&reg| e.vm.mutator.stack[base + reg]).collect();
    e.vm.alloc_closure(Closure { function, captures, metadata: vec![], document: Value::NIL })
}
/// A step's outcome as dispatch wants it: an error or an escape stops.
fn stepped(e: &mut Engine<'_>, outcome: Result<()>) -> bool {
    match outcome {
        Ok(()) => e.escape.is_none(),
        Err(error) => {
            e.error = Some(error);
            false
        }
    }
}
/// A `bind` of SLOT to VALUE when no watcher hears it (`bind_special_now`).
#[inline(never)]
pub(super) fn bind_step(e: &mut Engine<'_>, slot: usize, value: Value) -> Option<bool> {
    bind_special_now(e, slot, value).map(|outcome| stepped(e, outcome))
}
/// An `unbind` of N bindings when no watcher hears it (`unbind_now`).
#[inline(never)]
pub(super) fn unbind_step(e: &mut Engine<'_>, n: usize) -> Option<bool> {
    if n > e.vm.mutator.dynamic.len() - e.dynamic {
        return Some(stepped(e, Err("invalid image dynamic binding depth".into())));
    }
    let signal = unbind_now(e, n)?;
    if let Some(signal) = signal {
        e.escape = Some(signal);
    }
    Some(e.escape.is_none())
}
/// Keep the checked write's `Result` return slot off the dispatcher's stack.
#[cold]
#[inline(never)]
fn assign_global_step(e: &mut Engine<'_>, slot: usize, reg: usize) -> Option<bool> {
    set_global_checked(e, slot, reg).map(|outcome| stepped(e, outcome))
}
#[inline(never)]
fn assign_lent<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    let (slot, reg) = pc.set_global();
    let outcome = set_global_lent(&mut m, gc.by_ref(), slot, reg);
    after_if(m.leaf(outcome, |e, outcome| stepped(e, outcome)), pc)
}
#[inline(never)]
fn bind_lent<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    let (slot, reg) = pc.bind();
    let frame = m.leaf(reg, |e, reg| { let value = e.reg(reg); e.vm.root_frame(&[value]) });
    let outcome = bind_special(&mut m, gc.by_ref(), slot, &frame, 0);
    after_if(m.leaf((frame, outcome), |e, (frame, outcome)| {
        e.vm.drop_frame(frame);
        stepped(e, outcome)
    }), pc)
}
#[inline(never)]
fn unbind_lent_at<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    unbind_lent(&mut m, gc.by_ref(), pc.unbind_count());
    after_if(m.leaf((), |e, ()| e.escape.is_none()), pc)
}

// Owned result/error/control payloads must be dropped before tail dispatch.
// Keeping them in `cold_step` avoids retaining one native frame per cold
// instruction even when the Lisp program's activation depth stays constant.
#[cold]
#[inline(never)]
fn cold_step(e: &mut Engine<'_>, pc: Pc<'_>) -> Option<bool> {
    let op = e.op(pc);
    // A watched write leaves the instruction to `cold_lent`.
    let outcome = match op {
        Op::Global(reg, slot) => global_value(e, slot).map(|value| e.set_reg(reg, value)),
        Op::BindLate(slot, cell) => bind_late_now(e, slot, cell)?,
        Op::UnbindLate(cell) => unbind_late_now(e, cell)?,
        Op::ReadLate(reg, cell, slot) => {
            let value = late_value(e, cell);
            let result = if value == Value::UNBOUND { global_value(e, slot) } else { Ok(value) };
            result.map(|value| e.set_reg(reg, value))
        }
        Op::WriteLate(cell, reg, slot) => {
            let value = e.reg(reg);
            if late_value(e, cell) != Value::UNBOUND {
                late_store(e, cell, value);
                Ok(())
            } else if set_global_now(e, slot, value) {
                Ok(())
            } else {
                set_global_checked(e, slot, reg)?
            }
        }
        Op::Catch(..) | Op::Condition(..) | Op::Protect(..) => {
            cold_push_control(e, op);
            Ok(())
        }
        Op::LeaveProtect(..) | Op::ResumeExit | Op::PopHandlers(..) => cold_exit_control(e, op),
        Op::Define(slot, reg) | Op::DefineMacro(slot, reg) => {
            // A native defun records a defalias in the autoload queue.
            e.vm.autoload_note_defalias(slot);
            let value = e.reg(reg);
            let kind = if matches!(op, Op::DefineMacro(..)) { crate::symbols::MacroCell::Made } else { crate::symbols::MacroCell::No };
            e.vm.define_function(slot, value, kind)
        }
        Op::Const(..) | Op::Move(..) | Op::Cell(..) | Op::SetGlobal(..) | Op::Bind(..)
        | Op::Unbind(..) | Op::Closure(..) | Op::ReadCell(..) | Op::WriteCell(..)
        | Op::LateForwarded(..) | Op::Jump(..) | Op::Unless(..) | Op::Return(..)
        | Op::Call(..) | Op::MapCall(..) | Op::MapNext(..) | Op::Direct(..)
        | Op::Sealed(..) => unreachable!("lowering assigns hot handlers"),
    };
    Some(stepped(e, outcome))
}

/// A late binding becomes dynamic when its symbol is now special.
/// Set the cell to forward only after the binding succeeds.
fn bind_late_now(e: &mut Engine<'_>, slot: usize, cell: usize) -> Option<Result<()>> {
    if !e.vm.slot_is_special(slot) { return Some(Ok(())); }
    let bound = late_value(e, cell);
    let outcome = bind_special_now(e, slot, bound)?;
    if outcome.is_ok() { late_store(e, cell, Value::UNBOUND); }
    Some(outcome)
}

fn unbind_late_now(e: &mut Engine<'_>, cell: usize) -> Option<Result<()>> {
    if late_value(e, cell) != Value::UNBOUND { return Some(Ok(())); }
    if e.vm.mutator.dynamic.len() <= e.dynamic {
        return Some(Err("invalid late dynamic binding depth".into()));
    }
    if let Some(signal) = unbind_now(e, 1)? {
        e.escape = Some(signal);
    }
    Some(Ok(()))
}

/// `Op::BindLate`'s watched binding: the slot bound to the late binding's
/// cell value, then the cell forwarding to the dynamic value.
#[inline(never)]
fn bind_late_lent<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    let (slot, cell) = pc.late_bind();
    let frame = m.leaf(cell, |e, cell| { let value = late_value(e, cell); e.vm.root_frame(&[value]) });
    let outcome = bind_special(&mut m, gc.by_ref(), slot, &frame, 0);
    after_if(m.leaf((frame, outcome, cell), |e, (frame, outcome, cell)| {
        e.vm.drop_frame(frame);
        if outcome.is_ok() {
            late_store(e, cell, Value::UNBOUND);
        }
        stepped(e, outcome)
    }), pc)
}
/// `Op::UnbindLate`'s watched unbinding.
#[inline(never)]
fn unbind_late_lent<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    unbind_lent(&mut m, gc.by_ref(), 1);
    after_if(m.leaf((), |e, ()| e.escape.is_none()), pc)
}
/// `Op::WriteLate`'s watched set of its slot.
#[inline(never)]
fn write_late_lent<'x, 'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, pc: Pc<'x>) -> Continue<'x> {
    let (slot, reg) = pc.late_write();
    let outcome = set_global_lent(&mut m, gc.by_ref(), slot, reg);
    after_if(m.leaf(outcome, |e, outcome| stepped(e, outcome)), pc)
}
