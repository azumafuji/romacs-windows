//! Escapes, handlers and unwinding across control regions and frames.
use super::{
    DEBUGGER_HELPER, Eng, Engine, Form, Gc, Inst, K_CODE, K_FUNCTION, Nested, Op, Orch, Result,
    SignalHandler, Value, Vm, data, handle, lend, prepare_signal, prim, release_control,
    speculative,
};
use super::poll::drain_writes;
use super::trace::{leave_call, leave_native};

#[derive(romacs_snapshot::Snapshot)]
pub(crate) enum Escape {
    Normal(Value),
    Throw(Value, Value),
    Signal(Value, Value),
    Error { condition: Value, object: Value, conditions: Value, target: Option<usize> },
}
impl Engine<'_> {
    /// Carry a nested escape back with its handler-search state. Leave this
    /// engine's own escape untouched when the nested call supplied none.
    pub(super) fn take_propagated_escape(&mut self) -> bool {
        let Some(escape) = self.vm.mutator.propagated_escape.take() else { return false };
        self.escape = Some(escape);
        self.escape_hooked = std::mem::take(&mut self.vm.mutator.propagated_escape_hooked);
        self.failed_eval_depth = self.vm.mutator.propagated_eval_depth.take();
        true
    }
}

impl Escape {
    /// The outcome passed to `romacs-turn-end`. An uncaught throw has
    /// already become a `no-catch` error by this point.
    pub(crate) fn outcome(&self, cx: &mut prim::Leaf<'_>) -> Value {
        let quit = cx.known_symbol(crate::known::Known::Quit);
        let error = match *self {
            Self::Throw(tag, value) => {
                let head = cx.known_symbol(crate::known::Known::Throw);
                return cx.list(&[head, tag, value]);
            }
            Self::Signal(condition, _) | Self::Error { condition, .. } if condition == quit => return cx.list(&[quit]),
            Self::Signal(condition, data) => cx.cons(condition, data),
            Self::Error { object, .. } => object,
            Self::Normal(_) => Value::NIL,
        };
        let head = cx.known_symbol(crate::known::Known::Error);
        cx.list(&[head, error])
    }

    pub(crate) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        match self {
            Self::Normal(v) => visit(v),
            Self::Throw(a, b) | Self::Signal(a, b) => { visit(a); visit(b); }
            Self::Error { condition, object, conditions, .. } => {
                visit(condition); visit(object); visit(conditions);
            }
        }
    }
}
pub(super) enum ControlKind {
    HandlerBind { mark: usize },
    Catch(Value),
    Condition(Value),
    Protect {
        end: usize,
    },
    /// MARKS: the quit marks as the cleanup found them, which its resume restores.
    Resume { exit: Escape, diagnostic: Option<String>, marks: crate::mutator::QuitMarks },
}
impl Control {
    pub(super) fn is_cleanup(&self) -> bool {
        matches!(self.kind, ControlKind::Resume { .. })
    }
}
pub(super) struct Control {
    pub(super) kind: ControlKind,
    pub(super) dest: usize,
    pub(super) target: usize,
    pub(super) dynamic: usize,
    pub(super) registry: Option<usize>,
}
impl Control {
    pub(super) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        match &mut self.kind {
            ControlKind::Catch(v) | ControlKind::Condition(v) => visit(v),
            ControlKind::Resume { exit, .. } => exit.visit_values(visit),
            ControlKind::Protect { .. } | ControlKind::HandlerBind { .. } => {}
        }
    }
}
/// Unbind N bindings when no variable is trapped: no watcher runs, so no
/// Lisp, and nothing can collect. The first restore that signals is consumed
/// and its escape returned, like `unbind_to`'s pop. None, with nothing done,
/// when a trapped variable makes the unbinding a lend (`unbind_lent`).
pub(super) fn unbind_now(e: &mut Engine<'_>, n: usize) -> Option<Option<Escape>> {
    if n > 0 && !e.vm.trapped.is_empty() {
        return None;
    }
    for _ in 0..n {
        // REENTRY(unbind_one, clean): only with no watchers at all: it runs no Lisp
        if e.vm.unbind_one().is_err() {
            return Some(e.vm.mutator.propagated_escape.take());
        }
    }
    Some(None)
}
/// `unbind_now`'s lend: the unlet watchers may collect. True when a restore
/// signalled; its escape is then the pending one.
pub(super) fn unbind_lent<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, n: usize) -> bool {
    // REENTRY(unbind, suspended): `lend::unbind', which takes the permission
    lend::unbind(m, gc, n, (), |e, (), signal| signal.map(|signal| e.escape = Some(signal)).is_some())
}
/// Unbind N from orchestration: in a leaf when nothing is trapped, else lent.
/// True when a restore signalled; its escape is then the pending one.
#[inline]
fn unbind_from<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, n: usize) -> bool {
    let done = m.leaf(n, |e, n| unbind_now(e, n).map(|signal| signal.map(|signal| e.escape = Some(signal)).is_some()));
    match done {
        Some(signalled) => signalled,
        None => unbind_lent(m, gc, n),
    }
}
/// GNU `signal_or_quit`: call the edebug hook before unwinding, borrowing at
/// most twenty levels from the reserve, on the pending signal's CONDITION
/// and DATA. Whether its escape replaced the pending one.
#[cold]
#[inline(never)]
pub(super) fn signal_hook<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, failed_depth: Option<usize>) -> bool {
    let form = m.leaf((), |e, ()| {
        let Some(&Escape::Signal(condition, data)) = e.escape.as_ref() else { return None };
        let slot = e.vm.slot("signal-hook-function");
        let hook = e.vm.variable_value(slot).ok()?;
        if hook == Value::NIL || hook == Value::UNBOUND || speculative(e, condition) { return None; }
        Some(Form::List(vec![Form::Sym("funcall".into()), quoted(e.vm, hook), quoted(e.vm, condition), quoted(e.vm, data)]))
    });
    form.is_some_and(|form| run_in_signal(m, gc, &form, 20, failed_depth).is_err())
}

/// GNU `maybe_call_debugger` and `call_debugger` past the tests
/// `debugger_wanted` makes, on the pending error's CONDITIONS and OBJECT:
/// the Lisp half tests them, then `debugger` runs under `call_debugger`'s
/// bindings, borrowing two hundred levels. The form is the signal path's
/// own, so the debugger's frame sits on the signalling one, as GNU's C
/// leaves it. Whether its escape replaced the pending one.
#[cold]
#[inline(never)]
pub(super) fn call_debugger<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, failed_depth: Option<usize>) -> bool {
    let (test, call) = m.leaf((), |e, ()| {
        let Some(&Escape::Error { conditions, object, .. }) = e.escape.as_ref() else { unreachable!("a pending error") };
        let sym = |name: &str| Form::Sym(name.into());
        let bind = |name: &str, value: &str| Form::List(vec![sym(name), sym(value)]);
        let helper = Form::List(vec![sym(DEBUGGER_HELPER), quoted(e.vm, conditions), quoted(e.vm, object)]);
        let call = Form::List(vec![sym("funcall"), sym("debugger"), Form::List(vec![sym("quote"), sym("error")]), quoted(e.vm, object)]);
        let bindings = Form::List(vec![bind("debugger-may-continue", "t"), bind("inhibit-redisplay", "nil"),
                                       bind("inhibit-debugger", "t"), bind("inhibit-changing-match-data", "nil")]);
        // GNU tests eligibility in C: a failure of the helper's (a broken autoload) enters no debugger, which would call it again, and its calls are
        // no stops for a `debug-on-next-call' (debug-on-event's). The debugger runs after the hold, so it may arm the variable again (`d').
        let test = Form::List(vec![sym("let"), Form::List(vec![bind("inhibit-debugger", "t")]), helper]);
        e.vm.profiler.held += 1;
        (test, Form::List(vec![sym("let"), bindings, call]))
    });
    let wanted = run_in_signal(m, gc.by_ref(), &test, 200, failed_depth);
    m.leaf((), |e, ()| e.vm.profiler.held -= 1);
    match wanted {
        Err(()) => true,
        Ok(false) => false,
        Ok(true) => run_in_signal(m, gc, &call, 200, failed_depth).is_err(),
    }
}

/// VALUE as a quoted, rooted form object.
pub(super) fn quoted(vm: &Vm, value: Value) -> Form {
    Form::List(vec![Form::Sym("quote".into()), Form::Object(handle::FormObject::new(vm, value))])
}

/// Run FORM on the signal path, before unwinding, borrowing ROOM levels; the
/// escape it leaves replaces the pending one (Err). Its objects are rooted
/// handles, and the pending escape is engine state the suspension traces.
/// Ok(whether its value is non-nil), read at once.
fn run_in_signal<'a, 'b>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, form: &Form, room: i64, failed_depth: Option<usize>) -> std::result::Result<bool, ()> {
    let around = m.leaf((room, failed_depth), |e, (room, failed_depth)| {
        let saved_depth = e.vm.mutator.eval_depth;
        // A refused activation has already incremented GNU's depth, even though
        // no register frame was installed for it.
        e.vm.mutator.eval_depth = failed_depth.unwrap_or(e.depth());
        let token = e.vm.max_ensure_room(room);
        e.vm.mutator.propagated_escape = None;
        e.vm.mutator.propagated_eval_depth = None;
        e.vm.mutator.propagated_escape_hooked = false;
        (saved_depth, token)
    });
    lend::nested(m, gc, Nested::Form(form), around, |e, (saved_depth, token), result| {
        let replacement = e.vm.mutator.propagated_escape.take();
        if let Some(old) = token { e.vm.restore_stack_limits(old); }
        e.vm.mutator.eval_depth = saved_depth;
        match (result, replacement) {
            (_, Some(escape)) => {
                e.escape = Some(escape);
                Err(())
            }
            (Err(error), None) => {
                let message = e.vm.make_lisp_string(error.into_bytes(), true);
                let data = e.vm.list_value(&[message]);
                e.escape = Some(Escape::Signal(e.vm.intern("error"), data));
                Err(())
            }
            (Ok(value), None) => Ok(value != Value::NIL),
        }
    })
}
/// The escape an engine error leaves, when no escape is pending: its
/// message's condition, with the message as data for a plain `error`.
fn unrouted(e: &mut Engine<'_>, original: Option<&str>) -> Escape {
        let text = original.unwrap_or("error");
        let condition = if text.contains("unbound variable") {
            "void-variable"
        } else if text.contains("file missing") {
            "file-missing"
        } else if text.contains("file error") {
            "file-error"
        } else if text.contains("invalid function") {
            "invalid-function"
        } else if text.contains("non-function") {
            "void-function"
        } else if text.contains("arity") || text.contains("number of arguments") {
            "wrong-number-of-arguments"
        } else if text.contains("index out of range") {
            "args-out-of-range"
        } else if text.contains("overflow") || text.contains("arithmetic error") {
            "arith-error"
        } else if text.contains("circular") {
            "circular-list"
        } else if text.contains("required") || text.contains("value type") {
            "wrong-type-argument"
        } else {
            "error"
        };
        let slot = e.vm.slot(condition);
        // A plain error keeps its message as data, as GNU's `error' does.
        let data = match original {
            Some(message) if condition == "error" => {
                let message = e.vm.make_lisp_string(message.as_bytes().to_vec(), true);
                e.vm.list_value(&[message])
            }
            _ => Value::NIL,
        };
        Escape::Signal(Value::reference(slot + 1, 7), data)
}
/// Pop the innermost control and land the pending escape there if it takes
/// it, Some(the target in this activation's code): a protect region's
/// cleanup keeps the exit (with ORIGINAL, the diagnostic) in its resume
/// record; a catch or condition case takes the payload into its register,
/// and its handler's first tick polls (lisp-speed 13.4).
#[inline]
fn land(e: &mut Engine<'_>, original: &Option<String>) -> Option<usize> {
    let control = e.controls.pop().unwrap();
    let matches = match (&control.kind, e.escape.as_ref().expect("a routed escape")) {
        (ControlKind::Protect { .. }, _) => true,
        (ControlKind::Catch(tag), Escape::Throw(wanted, _)) => {
            *tag != Value::NIL && tag == wanted
        }
        (ControlKind::Condition(_), Escape::Error { target, .. }) => {
            control.registry.is_some() && control.registry == *target
        }
        _ => false,
    };
    release_control(e, &control);
    if !matches { return None; }
    let escape = e.escape.take().unwrap();
    match control.kind {
        ControlKind::Protect { end } => {
            // Its cleanup runs until `Op::ResumeExit' pops the record.
            let marks = e.vm.mutator.cleanup_begins();
            e.controls.push(Control {
                kind: ControlKind::Resume { exit: escape, diagnostic: original.clone(), marks },
                dest: control.dest, target: end, dynamic: control.dynamic, registry: None,
            });
        }
        ControlKind::Catch(_) | ControlKind::Condition(_) => {
            // Caught: a quit from C-g unwinding to here ends here,
            // and a throw's no-catch caught here retires its mark.
            e.vm.mutator.quit_unwinding = false;
            if let Escape::Error { object, .. } = &escape {
                e.vm.retire_thrown_no_catch(*object);
            }
            if matches!(control.kind, ControlKind::Condition(_)) {
                while e.controls.len() > e.controls_base
                    && e.controls.last().is_some_and(|previous| {
                        previous.dest == control.dest
                            && matches!(previous.kind, ControlKind::Condition(_))
                    })
                {
                    let sibling = e.controls.pop().unwrap();
                    release_control(e, &sibling);
                }
            }
            let payload = match escape {
                Escape::Throw(_, value) => value,
                Escape::Error { object, .. } => object,
                Escape::Signal(_, _) => unreachable!("signal search normalizes errors"),
                Escape::Normal(_) => unreachable!(),
            };
            e.set_reg(control.dest, payload);
            // What a poll here would take (a due collection, aftermath, a
            // pending quit) the handler's first tick takes, a back-jump or a
            // Lisp entry; a handler of primitives only leaves them to its
            // engine's next tick, the next engine entry or the request's end.
            // A cleanup's entry takes nothing: its resume record is on top
            // (gc-smooth 4.12, invariant 5).
            e.budget = 0;
        }
        ControlKind::Resume { .. } | ControlKind::HandlerBind { .. } => unreachable!(),
    }
    Some(control.target)
}
/// Leave this activation for its caller's (true), or end the engine with the
/// escape as its error, or as the escape it propagates to an `eval` caller.
fn leave_frame(e: &mut Engine<'_>, original: &Option<String>) -> bool {
    if let Some(frame) = e.pop_frame() {
        leave_call(e, frame.mark as usize);
        e.regs = frame.regs as *mut Value;
        e.function = frame.function as usize;
        e.dynamic = frame.dynamic as usize;
        e.controls_base = frame.controls_base as usize;
        return true;
    }
    let escape = e.escape.take().expect("a routed escape");
    let mut original = original.clone();
    if let Escape::Error { condition, object, .. } = &escape {
        let (_, data) = e.vm.cons_pair(*object).unwrap();
        let name = e.vm.display(*condition).unwrap_or_default();
        if name == "excessive-lisp-nesting" {
            original = Some(format!("Lisp nesting exceeds `max-lisp-eval-depth': {}", e.vm.display(data).unwrap_or_default()));
        }
        // GNU's printed error, (CONDITION . DATA), whenever no
        // message was recorded: a condition re-raised across a
        // nested load (`require') keeps its data. void-* always do.
        if matches!(name.as_str(), "void-function" | "void-variable") || original.is_none() {
            let values = e.vm.display(data).unwrap_or_default();
            original = Some(format!("({name}{})", values.strip_prefix('(').and_then(|s| s.strip_suffix(')')).filter(|s| !s.is_empty()).map(|s| format!(" {s}")).unwrap_or_default()));
        }
    }
    if e.propagate {
        e.error = Some(original.unwrap_or_else(|| "escape propagated to the eval caller".into()));
        e.vm.mutator.propagated_escape = Some(escape);
        e.vm.mutator.propagated_escape_hooked = true;
        e.vm.mutator.propagated_eval_depth = None;
        return false;
    }
    e.error = Some(original.unwrap_or_else(|| match escape {
        Escape::Throw(_, _) => "no-catch".into(),
        Escape::Signal(condition, _) | Escape::Error { condition, .. } => format!("unhandled signal {}",
            e.vm.display(condition).unwrap_or_else(|_| "invalid condition".into())),
        Escape::Normal(_) => unreachable!(),
    }));
    false
}
/// A throw no catch takes becomes GNU's `no-catch` signal (true). A
/// top-level request's engine hands it to its Rust caller as a throw
/// instead, unless a condition case or `handler-bind` in reach could see
/// the signal: a primitive's chain (`prim::Step`) running Lisp in that
/// engine, as the command loop's step does, sees it as GNU's would.
#[inline]
fn no_catch(e: &mut Engine<'_>) -> bool {
    let Some(Escape::Throw(tag, value)) = e.escape else { return false };
    let mut reach = e.vm.mutator.signal_handlers.iter().rev().take_while(|h| !matches!(h, SignalHandler::Boundary));
    if reach.clone().any(|h| matches!(h, SignalHandler::Catch(wanted) if *wanted != Value::NIL && *wanted == tag))
        || (e.propagate && e.depth_base <= 1
            && !reach.any(|h| matches!(h, SignalHandler::Condition { .. } | SignalHandler::Bind { .. })))
    {
        return false;
    }
    let slot = e.vm.slot("no-catch");
    let data = e.vm.list_value(&[tag, value]);
    e.escape = Some(Escape::Signal(Value::reference(slot + 1, 7), data));
    true
}

fn begin_unwind(e: &mut Engine<'_>, (): ()) {
    e.vm.mutator.unwinding += 1;
    leave_native(e);
    e.apply_function = None;
    if let Some(mark) = e.apply_mark.take() { e.vm.trace_leave(mark); }
    e.call_flags = 0;
}

/// Regions belong to register activations. Unwinding consumes those same frames;
/// no record copies a frame pointer, register pointer, or function identity.
/// The instruction in this activation's code that the escape lands at, or
/// None as the engine ends. The escape stays the pending one,
/// traced, across every restore and handler that runs Lisp on the way.
#[inline(never)]
pub(super) fn route_escape<'a, 'b>(mut m: Orch<'_, 'b, 'a>, mut gc: Gc<'_, 'b>, (): ()) -> Option<usize> {
    // What the native call that escaped queued came before its escape.
    drain_writes(&mut m, gc.by_ref());
    let (mut original, failed_depth, hooked) = m.leaf((), |e, ()| {
        let original = e.error.take();
        if e.escape.is_none() {
            e.escape = Some(unrouted(e, original.as_deref()));
        }
        (original, e.failed_eval_depth.take(), std::mem::take(&mut e.escape_hooked))
    });
    if prepare_signal(&mut m, gc.by_ref(), hooked, failed_depth) { original = None; }
    // Marked a throw only if no handler-bind or debugger replaced it.
    if m.leaf((), |e, ()| no_catch(e)) && !prepare_signal(&mut m, gc.by_ref(), false, None) {
        m.leaf((), |e, ()| if let Some(Escape::Error { object, .. }) = e.escape { e.vm.mutator.thrown_no_catch.push(object) });
    }
    // From here routing holds aftermath (`Vm::unwinding`; the driver
    // gives it back): the watchers its restores run, and the hooks and
    // handlers it calls while unwinding, start none. The signal-time calls
    // above come before any control is popped, so an escape from them only
    // replaces the signal, and a debugger they enter holds nothing back.
    m.leaf((), begin_unwind);
    loop {
        // Unwind while each intervening handler is still live: restoring
        // a saved integer forwarding can replace the pending escape.
        while let Some(n) = m.leaf((), |e, ()| (e.controls.len() > e.controls_base).then(|| e.vm.mutator.dynamic.len() - e.controls.last().unwrap().dynamic)) {
            if unbind_from(&mut m, gc.by_ref(), n) {
                prepare_signal(&mut m, gc.by_ref(), false, None);
                original = None;
                continue;
            }
            if let Some(landing) = m.leaf(&original, |e, original| land(e, original)) {
                return Some(landing);
            }
        }
        // A normal region completion must never cross a call boundary.
        let normal = m.leaf((), |e, ()| {
            let normal = matches!(e.escape, Some(Escape::Normal(_)));
            if normal {
                e.escape = None;
                e.error = Some("invalid image protect depth".into());
            }
            normal
        });
        if normal {
            return None;
        }
        let n = m.leaf((), |e, ()| e.vm.mutator.dynamic.len() - e.dynamic);
        if unbind_from(&mut m, gc.by_ref(), n) {
            prepare_signal(&mut m, gc.by_ref(), false, None);
            original = None;
            continue;
        }
        if !m.leaf(&original, |e, original| leave_frame(e, original)) {
            return None;
        }
    }
}
/// The driver's continuation of `route_escape`: the registers and
/// instruction to resume at.
pub(super) fn routed(e: Eng<'_, '_>, landing: Option<usize>) -> Option<(*mut Value, *const Inst)> {
    let target = landing?;
    // A protected call's landing is its continuation activation's
    // (`K_CAUGHT`), which runs no function's code.
    let at = if e.function == K_FUNCTION { K_CODE.get(target).map(|inst| inst as *const Inst) } else { e.code[e.function].at(target) };
    let at = at.expect("a landing inside its activation's code");
    Some((e.regs, at))
}

#[cold]
#[inline(never)]
pub(super) fn native_stack_failure(e: &mut Engine<'_>, message: &str) -> Value {
    let value = e.vm.make_lisp_string(message.as_bytes().to_vec(), true);
    e.error = Some(message.to_owned());
    raise(e, "error", &[value])
}
#[cold]
#[inline(always)]
/// The symbol a call of SLOT names: nil and t themselves for the interned
/// slots of those names, else the slot's own symbol (an uninterned one too).
fn called_symbol(e: &Engine<'_>, slot: usize) -> Value {
    match e.vm.names.get(e.vm.symbol_names[slot].as_str()) {
        Some(&interned) if interned == slot && e.vm.symbol_names[slot] == "nil" => Value::NIL,
        Some(&interned) if interned == slot && e.vm.symbol_names[slot] == "t" => Value::TRUE,
        _ => Value::reference(slot + 1, 7),
    }
}
/// Whether SLOT names a macro not being expanded, a cached call's refusal:
/// out of line, as `expanding.contains` takes its key by address.
#[cold]
#[inline(never)]
pub(super) fn macro_changed(vm: &Vm, slot: usize) -> bool {
    vm.is_macro(slot) && !vm.mutator.expanding.contains(&slot)
}
/// Signal CONDITION with the called symbol of SLOT as its data: out of line,
/// so no handler's frame holds the data's array, whose address would keep
/// the handler's dispatch from being a tail call.
#[cold]
#[inline(never)]
pub(super) fn raise_called(e: &mut Engine<'_>, condition: &str, slot: usize) -> Value {
    let symbol = called_symbol(e, slot);
    raise(e, condition, &[symbol])
}
pub(super) fn raise(e: &mut Engine<'_>, condition: &str, values: &[Value]) -> Value {
    let slot = e.vm.slot(condition);
    let data = e.vm.list_value(values);
    e.escape = Some(Escape::Signal(Value::reference(slot + 1, 7), data));
    Value::UNBOUND
}
#[cold]
#[inline(always)]
pub(super) fn wrong_type(e: &mut Engine<'_>, predicate: &str, value: Value) -> Value {
    data::type_error(e, predicate, value)
}
/// GNU bytecode.c:538-541: a compiled function called with the wrong count
/// signals `(wrong-number-of-arguments (MANDATORY . NONREST) COUNT)`; NONREST
/// counts required and optional parameters even when there is a &rest.
/// Allocates only after every argument is read.
#[cold]
#[inline(never)]
pub(super) fn closure_arity_error(e: &mut Engine<'_>, function: usize, argc: usize) -> Value {
    let f = &e.vm.functions[function];
    let min = Value::integer(f.required as i64).unwrap();
    let max = Value::integer(f.arity as i64).unwrap();
    let arity = e.vm.alloc_cons(min, max);
    raise(e, "wrong-number-of-arguments", &[arity, Value::integer(argc as i64).unwrap()])
}
/// GNU eval.c `funcall_general`: a function cell that resolves to nothing is
/// `void-function`; any other non-function object (a string, a number, a
/// vector, a cons that is not a lambda list) is `invalid-function`.
#[cold]
pub(super) fn uncallable_condition(_e: &mut Engine<'_>, target: Value) -> &'static str {
    if target == Value::UNBOUND || target == Value::NIL || target == Value::TRUE {
        return "void-function";
    }
    "invalid-function"
}
#[cold]
pub(super) fn fail(e: &mut Engine<'_>, message: &str) -> Value {
    e.error = Some(message.into());
    std::hint::black_box(Value::UNBOUND)
}

/// Push a `catch`, `condition-case`, or `unwind-protect` control region.
pub(super) fn cold_push_control(e: &mut Engine<'_>, op: Op) {
    match op {
        Op::Catch(dest, tag, target) => {
            let tag_value = e.reg(tag);
            let registry = e.vm.mutator.signal_handlers.len();
            e.vm.mutator.signal_handlers.push(SignalHandler::Catch(tag_value));
            e.controls.push(Control {
                kind: ControlKind::Catch(tag_value), dest, target,
                dynamic: e.vm.mutator.dynamic.len(), registry: Some(registry),
            });
        }
        Op::Condition(dest, conditions, target) => {
            let registry = e.vm.mutator.signal_handlers.len();
            e.vm.mutator.signal_handlers.push(SignalHandler::Condition { choices: conditions, debug: false });
            e.controls.push(Control {
                kind: ControlKind::Condition(conditions), dest, target,
                dynamic: e.vm.mutator.dynamic.len(), registry: Some(registry),
            });
        }
        Op::Protect(dest, target, end) => e.controls.push(Control {
            kind: ControlKind::Protect { end }, dest, target,
            dynamic: e.vm.mutator.dynamic.len(), registry: None,
        }),
        _ => unreachable!("non-push control op"),
    }
}
/// Leave or pop a control region (`LeaveProtect`, `ResumeExit`, `PopHandlers`).
pub(super) fn cold_exit_control(e: &mut Engine<'_>, op: Op) -> Result<()> {
    match op {
        Op::LeaveProtect(reg) => {
            if e.controls.len() == e.controls_base
                || !matches!(e.controls.last().map(|c| &c.kind), Some(ControlKind::Protect { .. }))
            {
                return Err("invalid image protect depth".into());
            }
            e.escape = Some(Escape::Normal(e.reg(reg)));
        }
        Op::ResumeExit => {
            if e.controls.len() == e.controls_base {
                return Err("invalid image resume depth".into());
            }
            let Some(control) = e.controls.pop() else {
                return Err("invalid image resume depth".into());
            };
            let ControlKind::Resume { exit, diagnostic, marks } = control.kind else {
                return Err("invalid image resume region".into());
            };
            e.vm.mutator.cleanup_ends(marks);
            match exit {
                Escape::Normal(value) => {
                    e.set_reg(control.dest, value);
                    if e.vm.aftermath_pending() && !e.in_cleanup() && !e.vm.aftermath_held() { e.budget = 0; }
                }
                exit => {
                    e.escape = Some(exit);
                    e.escape_hooked = true;
                    e.error = diagnostic;
                }
            }
        }
        Op::PopHandlers(n) => {
            let keep = e.controls.len().checked_sub(n).filter(|&keep| keep >= e.controls_base)
                .ok_or("invalid image handler depth")?;
            if e.controls[keep..].iter().any(|c| !matches!(c.kind, ControlKind::Catch(_) | ControlKind::Condition(_))) {
                return Err("invalid image handler region".into());
            }
            while e.controls.len() > keep {
                let control = e.controls.pop().unwrap();
                release_control(e, &control);
            }
        }
        _ => unreachable!("non-exit control op"),
    }
    Ok(())
}
