//! Calls requiring a load, a lambda-list walk or a nested Lisp run.
use super::{
    Continue, Eng, Engine, Escape, Gc, Nested, Orch, Pc, Plain, Primitive, RootFrame, Value, Vm,
    continue_at, fail, lend, orchestrate, raise,
};
use super::calls::invoke_full;
use super::cold::bind_special;
use super::continuation::t2_dispatch;
use super::symbols::t2_resolve;
use super::trace::enter_native;
use super::unwind::uncallable_condition;

/// `invoke_full`'s slow targets: `throw` and `signal`, an autoload, a
/// lambda list, or no function at all. Out of line, so `invoke_full`'s own
/// frame takes no addresses; and what takes them here (a pair read, a root
/// frame, a lambda list's walk) is `slow_target`'s, so this frame's
/// continuation after a lend is a jump: a call there kept a native frame
/// per call of a lambda list in a loop.
#[cold]
#[inline(never)]
pub(super) fn invoke_slow(mut e: Eng<'_, '_>, pc: Pc<'_>, function: Value, start: usize, argc: usize) -> Value {
    match slow_target(&mut e, pc, function, start, argc) {
        Slow::Autoload(retry) => orchestrate(e, retry, autoload_call, continue_at),
        Slow::Lambda(retry) => orchestrate(e, retry, lambda_call, continue_at),
        Slow::Raise(raised) => orchestrate(e, raised, lambda_list_raise, continue_at),
        Slow::Done => Value::UNBOUND,
    }
}
/// What a slow target needs next, in two words.
pub(super) enum Slow<'x> {
    /// Load the autoload, then retry the call (`autoload_call`).
    Autoload(Box<(Pc<'x>, RootFrame, (usize, usize), bool)>),
    /// Call the lambda list (`lambda_call`).
    Lambda(Box<(Pc<'x>, RootFrame, (usize, usize), bool)>),
    /// Raise the lambda list's failure (`lambda_list_raise`).
    Raise(Box<(RootFrame, usize, usize, &'static str)>),
    /// Nothing: the call's escape or error is recorded.
    Done,
}
/// `invoke_slow`'s work up to its lend, out of line with the addresses it
/// takes.
#[inline(never)]
fn slow_target<'x>(e: &mut Engine<'_>, pc: Pc<'x>, function: Value, start: usize, argc: usize) -> Slow<'x> {
    let Some(target) = t2_resolve(e, function) else {
        return Slow::Done;
    };
    if target == Value::reference(Primitive::Throw as usize, 6)
        || target == Value::reference(Primitive::Signal as usize, 6)
    {
        enter_native::<false>(e, pc, target, start, argc);
        let signal = target == Value::reference(Primitive::Signal as usize, 6);
        if !(argc == 2 || (signal && argc == 1)) {
            fail(e, "wrong primitive arity");
            return Slow::Done;
        }
        if signal {
            // eval.c Fsignal/signal_or_quit: an error object with DATA
            // omitted re-signals itself; nil with non-list DATA is `error`.
            let data = if argc == 2 { e.reg(start + 1) } else { Value::NIL };
            let mut condition = e.reg(start);
            if condition.tag_is(3) && data == Value::NIL {
                let Ok((condition, data)) = e.vm.cons_pair(condition) else {
                    fail(e, "invalid error object");
                    return Slow::Done;
                };
                e.escape = Some(Escape::Signal(condition, data));
                return Slow::Done;
            }
            if condition == Value::NIL && !data.tag_is(3) {
                condition = e.vm.intern("error");
            }
            e.escape = Some(Escape::Signal(condition, data));
            if condition != Value::NIL
                && condition != Value::TRUE
                && (!condition.tag_is(7) || condition == Value::UNBOUND)
            {
                e.escape = None;
                crate::data::type_error(e, "symbolp", condition);
                return Slow::Done;
            }
            return Slow::Done;
        }
        e.escape = Some(Escape::Throw(e.reg(start), e.reg(start + 1)));
        return Slow::Done;
    }
    let lend = lend_target(e, pc, (function, target), (start, argc), false);
    if !matches!(lend, Slow::Done) {
        return lend;
    }
    // A closure went to `invoke_out` from `invoke_full`, and the cell has
    // not changed since: what is left cannot be called.
    debug_assert!(!target.tag_is(4), "invoke_full calls a closure itself");
    raise_uncallable(e, function, target);
    Slow::Done
}

/// The lend a call of TARGET (FUNCTION's value) needs when it is an
/// autoload or a lambda list, its root frame and box made here, out of line:
/// they take addresses that would keep the caller's dispatch a call. Done
/// when TARGET is neither. T2: the call is a continuation's (`retry_call`).
#[inline(never)]
pub(super) fn lend_target<'x>(e: &mut Engine<'_>, pc: Pc<'x>, (function, target): (Value, Value), (start, argc): (usize, usize), t2: bool) -> Slow<'x> {
    // eval.c:2760/3176/3530: an autoload loads its file, then the call is
    // retried from the original function (`goto retry`).
    if target.tag_is(3) && autoload(e, target) {
        enter_native::<false>(e, pc, target, start, argc);
        // The function first: the call is retried from it (`retry_call`).
        let retry = Box::new((pc, e.vm.root_frame(&[function, target]), (start, argc), t2));
        return Slow::Autoload(retry);
    }
    if lambda_list(e, target) {
        enter_native::<false>(e, pc, target, start, argc);
        let base = e.frame_base() + start;
        if let Some(failure) = lambda_list_failure(e.vm, target, base, argc) {
            return Slow::Raise(Box::new(lambda_list_frame(e.vm, failure)));
        }
        let retry = Box::new((pc, e.vm.root_frame(&[target]), (start, argc), t2));
        return Slow::Lambda(retry);
    }
    Slow::Done
}
/// Raise TARGET, FUNCTION's value, as not callable; out of line, as its
/// data's list takes an address.
#[cold]
#[inline(never)]
pub(super) fn raise_uncallable(e: &mut Engine<'_>, function: Value, target: Value) -> Value {
    let condition = uncallable_condition(e, target);
    raise(e, condition, &[function])
}

/// Call FUNCTION (the frame's first value) again from the instruction, as the
/// call site or the continuation would have.
#[inline(never)]
pub(super) fn retry_call(mut e: Eng<'_, '_>, retry: Box<(Pc<'_>, RootFrame, (usize, usize), bool)>) -> Value {
    let (pc, function, (start, argc), t2) = retry_target(&mut e, retry);
    if t2 { t2_dispatch(e, pc, function, start, argc) } else { invoke_full(e, pc, function, start, argc) }
}
/// RETRY's call, its frame released: out of line, so the box and the frame
/// are gone before `retry_call`'s dispatch.
#[inline(never)]
#[expect(clippy::boxed_local, reason = "a one-word handoff keeps `retry_call`'s frame free for its sibling call")]
fn retry_target<'x>(e: &mut Engine<'_>, retry: Box<(Pc<'x>, RootFrame, (usize, usize), bool)>) -> (Pc<'x>, Value, (usize, usize), bool) {
    let (pc, frame, call, t2) = *retry;
    let function = e.vm.rooted(&frame, 0);
    e.vm.drop_frame(frame);
    (pc, function, call, t2)
}

/// eval.c `Fautoload_do_load (FUNDEF, FUNCTION, Qnil)` for a call site, then
/// the call retried from FUNCTION (`goto retry`): FUNCTION and FUNDEF rooted
/// in the frame across the load.
#[inline(never)]
pub(super) fn autoload_call<'x, 'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, retry: Box<(Pc<'x>, RootFrame, (usize, usize), bool)>) -> Continue<'x> {
    if m.leaf((), |e, ()| e.vm.may_park()) {
        return m.leaf(retry, lend::autoload_step);
    }
    let loaded = nested_then(&mut m, gc.by_ref(), Nested::Autoload(&retry.1), (), |_, (), _| {});
    retried(&mut m, loaded, retry)
}
/// The call RETRY names, when the run before it succeeded; else its frame
/// released and the run's escape pending.
fn retried<'x>(m: &mut Orch<'_, '_, '_>, ok: bool, retry: Box<(Pc<'x>, RootFrame, (usize, usize), bool)>) -> Continue<'x> {
    if ok {
        return Continue::Retry(retry);
    }
    let (_, frame, _, _) = *retry;
    m.leaf(frame, |e, frame| e.vm.drop_frame(frame));
    Continue::Stop
}
/// eval.c `funcall_lambda` of a `(lambda ARGS . BODY)` list: GNU interprets
/// it with dynamic binding (lexenv nil). Romacs evaluates the list in that
/// dialect, as `(function LIST)`, and calls the closure, compiled once
/// while the list is unchanged (`Vm::lambda_list_closure`); the list itself
/// stays the function. The list is rooted in the frame, then its closure.
#[inline(never)]
pub(super) fn lambda_call<'x, 'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, retry: Box<(Pc<'x>, RootFrame, (usize, usize), bool)>) -> Continue<'x> {
    // Compiling the list is Romacs's own work, which GNU's interpreter does
    // not do: `debug-on-next-call' waits for the lambda's activation.
    m.leaf((), |e, ()| e.vm.profiler.held += 1);
    let compiled = nested_then(&mut m, gc.by_ref(), Nested::LambdaList(&retry.1), &retry.1, |e, frame, closure| e.vm.set_rooted(frame, 0, closure));
    m.leaf((), |e, ()| e.vm.profiler.held -= 1);
    retried(&mut m, compiled, retry)
}

/// A lambda list's failed walk: the bindings made before it failed,
/// then the condition and its data.
type LambdaListFailure = (Vec<(Value, Value)>, &'static str, Vec<Value>);
/// eval.c `funcall_lambda`'s argument walk for a `(lambda ARGS . BODY)`
/// list called with ARGC registers from BASE. Each parameter takes its
/// argument and is bound (dynamically: a list function has no lexenv). A
/// parameter that is not a symbol or a misplaced &optional or &rest is
/// invalid-function, binding nil, t or a keyword is setting-constant, and
/// a missing or excess argument is wrong-number-of-arguments, with the list
/// itself as the function datum. Returns the walk's failure, if any.
fn lambda_list_failure(vm: &mut Vm, list: Value, base: usize, argc: usize) -> Option<LambdaListFailure> {
    enum Parameter { Required, Optional, Rest, AfterRest }
    let symbol = |vm: &mut Vm, name: &str| Value::reference(vm.slot(name) + 1, 7);
    let (and_rest, and_optional) = (symbol(vm, "&rest"), symbol(vm, "&optional"));
    let constant = |vm: &Vm, param: Value| param == Value::NIL || param == Value::TRUE || {
        let slot = param.index_if(7).map(|i| i - 1);
        slot.is_some_and(|slot| vm.symbol_names[slot].starts_with(':') && vm.names.get(&vm.symbol_names[slot]) == Some(&slot))
    };
    let (_, tail) = vm.cons_pair(list).ok()?;
    let (mut params, _) = vm.cons_pair(tail).ok()?;
    let invalid = || Some(("invalid-function", vec![list]));
    let arity = || Some(("wrong-number-of-arguments", vec![list, Value::expect_fixnum(argc)]));
    let mut bindings = Vec::new();
    let mut remaining = base..base + argc;
    let mut parameter = Parameter::Required;
    let failure = loop {
        let Ok((next, more)) = vm.cons_pair(params) else {
            if params != Value::NIL || matches!(parameter, Parameter::Rest) { break invalid() }
            break if remaining.is_empty() { None } else { arity() };
        };
        if !next.tag_is(7) && next != Value::NIL && next != Value::TRUE { break invalid() }
        if next == and_rest {
            if matches!(parameter, Parameter::Rest | Parameter::AfterRest) { break invalid() }
            parameter = Parameter::Rest;
        } else if next == and_optional {
            if !matches!(parameter, Parameter::Required) { break invalid() }
            parameter = Parameter::Optional;
        } else {
            let arg = if matches!(parameter, Parameter::Rest) {
                parameter = Parameter::AfterRest;
                let rest = std::mem::take(&mut remaining);
                super::closures::rest_list_from_stack(vm, rest.start, rest.len())
            } else if let Some(i) = remaining.next() {
                vm.mutator.stack[i]
            } else if matches!(parameter, Parameter::Required) {
                break arity();
            } else {
                Value::NIL
            };
            if constant(vm, next) { break Some(("setting-constant", vec![next])) }
            bindings.push((next, arg));
        }
        params = more;
    };
    let (condition, data) = failure?;
    Some((bindings, condition, data))
}
/// Make a failed walk's bindings, with the caller's own argument objects,
/// then signal its condition; the handler's unwinding undoes the bindings,
/// so their variable watchers see the let and the unlet. The frame roots the
/// condition's DATA values, then each parameter and argument, read back
/// per binding while watchers run Lisp.
#[inline(never)]
#[expect(clippy::boxed_local, reason = "an orchestration's input fits two words (`orchestrate`), so its caller keeps its sibling calls")]
pub(super) fn lambda_list_raise<'x, 'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, failure: Box<(RootFrame, usize, usize, &'static str)>) -> Continue<'x> {
    let (frame, data, bindings, condition) = *failure;
    for k in 0..bindings {
        let at = data + 2 * k;
        let slot = m.leaf((&frame, at), |e, (frame, at)| e.vm.rooted(frame, at).index_if(7).map_or(0, |i| i - 1));
        if let Err(error) = bind_special(&mut m, gc.by_ref(), slot, &frame, at + 1) {
            m.leaf((frame, error), |e, (frame, error)| {
                e.vm.drop_frame(frame);
                if e.escape.is_none() { e.error = Some(error) }
            });
            return Continue::Stop;
        }
    }
    m.leaf((frame, data, condition), |e, (frame, data, condition)| {
        let values = e.vm.rooted_values(&frame)[..data].to_vec();
        e.vm.drop_frame(frame);
        raise(e, condition, &values);
    });
    Continue::Stop
}
/// A failed lambda list walk's values, rooted for `lambda_list_raise`.
fn lambda_list_frame(vm: &mut Vm, (bindings, condition, mut data): LambdaListFailure) -> (RootFrame, usize, usize, &'static str) {
    let (payload, count) = (data.len(), bindings.len());
    data.extend(bindings.into_iter().flat_map(|(param, arg)| [param, arg]));
    (vm.root_frame(&data), payload, count, condition)
}
/// Whether TARGET is an autoload object (`Vm::autoload_object`).
// Out of line: its pair read returns through a pointer into the frame.
#[inline(never)]
pub(super) fn autoload(e: &Engine<'_>, target: Value) -> bool {
    e.vm.autoload_object(target)
}
/// GNU `(lambda ...)` list functions: a list headed by `lambda` whose cdr
/// is a cons (`funcall_lambda` signals `invalid-function` otherwise).
// Out of line, as `autoload`.
#[inline(never)]
pub(super) fn lambda_list(e: &mut Engine<'_>, target: Value) -> bool {
    target.tag_is(3) && {
        let lambda = Value::reference(e.vm.slot("lambda") + 1, 7);
        e.vm.cons_pair(target).is_ok_and(|(head, tail)| head == lambda && tail.tag_is(3))
    }
}
/// Run CALL, which may load and compile Lisp, from a call site with this
/// engine suspended: its depth and propagation set around it, its escape
/// carried back. THEN gets its value. False with its condition pending, or
/// with the registers out of room.
pub(super) fn nested_then<'a, 'b, B: Plain>(m: &mut Orch<'_, 'b, 'a>, gc: Gc<'_, 'b>, call: Nested<'_>, b: B,
    then: impl FnOnce(&mut Engine<'a>, B, Value) + Copy + 'static) -> bool {
    let saved_depth = m.leaf((), |e, ()| {
        e.vm.mutator.execution_fatal = false;
        e.vm.mutator.propagated_escape = None;
        e.vm.mutator.propagated_eval_depth = None;
        e.vm.loader.propagate += 1;
        e.swap_eval_depth()
    });
    lend::nested(m, gc, call, (b, saved_depth), move |e, (b, saved_depth), result| {
        e.vm.loader.propagate -= 1;
        e.vm.mutator.eval_depth = saved_depth;
        e.fatal_image_failure |= e.vm.mutator.execution_fatal;
        match result {
            Ok(value) => {
                then(e, b, value);
                true
            }
            Err(error) => {
                carry_escape(e, error);
                false
            }
        }
    })
}
/// A nested run's failure, as the call site's: its own escape crosses back
/// unchanged; else its message is this engine's error.
fn carry_escape(e: &mut Engine<'_>, error: String) {
    if !e.take_propagated_escape() {
        e.error = Some(error);
    }
}
