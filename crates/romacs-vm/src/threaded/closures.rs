//! Closure calls, arguments, captures and frame entry.
use super::{
    CF_APPLY_MARK, CF_NATIVE, CF_SPREAD, Code, Eng, Engine, Frame, Function, Hot, Inst, K_CODE,
    K_F, K_FUNCTION, K_SAVED_N, NO_MARK, Pc, Value, Vm, WINDOW, depth_room, dispatch_hot,
    eval_depth, fail,
};
use super::calls::{GENERAL_ENTRY, live_code};
use super::continuation::{K_ARGS_N, k_width};
use super::frames::{DERIVED, frame_room};
use super::program::{EntryTarget, lower_function};
use super::symbols::{SymbolTarget, remember_symbol_entry};
use super::trace::{arm_debug_on_call, enter_native, trace_call};
use super::unwind::closure_arity_error;

/// Whether a frame ending END slots past R fits in depth, `used_limit`, and
/// `frames` capacity with no rare call flags armed.
#[inline(always)]
fn is_plain_frame(en: &Engine<'_>, r: *mut Value, end: usize) -> bool {
    let frames_len = en.vm.mutator_rest.frames.len();
    (en.call_flags | en.vm.call_flags) == 0
        && frames_len.wrapping_add(en.depth_offset) as u64 <= en.vm.forwarded.eval_limit_fast
        && eval_depth::stack_pointer() >= en.native_floor
        && (r as usize).wrapping_add(end * std::mem::size_of::<Value>()) <= en.used_limit
        && frames_len < en.vm.mutator_rest.frames.capacity()
}
/// Enter closure TARGET, whose FUNCTION is lowered, with the ARGC arguments
/// from register START, its frame WIDTH registers above `e.regs`: by copying
/// them alone when `SIMPLE_ARITY` is ARGC, else by the general path (arity
/// check, captures, optionals, `&rest`).
#[inline(always)]
#[expect(clippy::too_many_arguments, reason = "inlined closure entry: every operand stays in a register")]
pub(super) fn enter_closure(
    mut e: Eng<'_, '_>,
    pc: Pc<'_>,
    target: Value,
    function: usize,
    simple_arity: usize,
    width: usize,
    start: usize,
    argc: usize,
) -> Value {
    let en: &mut Engine<'_> = &mut e;
    en.debug_check_call_state();
    en.vm.record_expander_entry(function);
    if simple_arity != argc || argc > 3 {
        return enter_closure_slow(e, pc, target, start, argc);
    }
    let end = width + en.vm.functions[function].regs;
    if !is_plain_frame(en, en.regs, end) {
        return enter_closure_slow(e, pc, target, start, argc);
    }
    let base = en.frame_base();
    let (src, dst) = (base + start, base + width);
    let stack = &mut en.vm.mutator.stack;
    match argc {
        0 => {}
        1 => stack[dst] = stack[src],
        2 => { let (a, b) = (stack[src], stack[src + 1]); (stack[dst], stack[dst + 1]) = (a, b); }
        _ => { let (a, b, c) = (stack[src], stack[src + 1], stack[src + 2]); (stack[dst], stack[dst + 1], stack[dst + 2]) = (a, b, c); }
    }
    let new = stack.as_mut_ptr().wrapping_add(dst);
    en.vm.mutator.backtrace.bump_derived_token();
    let mark = en.vm.mutator.backtrace.frames.len() as u32 | DERIVED;
    en.vm.mutator_rest.frames.push(Frame {
        pc: pc.get().wrapping_add(1) as usize,
        regs: en.regs as usize,
        dest: pc.a() as u32,
        function: en.function as u32,
        dynamic: en.dynamic as u32,
        entry_dynamic: en.vm.mutator.dynamic.len() as u32,
        controls_base: en.controls_base as u32,
        mark,
    });
    finish_fast_frame(en, new, function);
    dispatch_hot(e, Hot::Enter)
}
/// Update engine state after a fast frame push and spend one budget tick.
#[inline(always)]
fn finish_fast_frame(en: &mut Engine<'_>, new: *mut Value, function: usize) {
    debug_assert!(en.vm.mutator_rest.frames.last().is_some_and(|frame| !frame.floor().is_some_and(|(_, derived)| derived) || frame.call().is_some()
        || frame.pc == &K_CODE[1] as *const Inst as usize),
        "a derived frame's call instruction decodes (`Frame::call`), or is an `eval' request's");
    en.controls_base = en.controls.len();
    en.regs = new;
    en.function = function;
    en.dynamic = en.vm.mutator.dynamic.len();
    en.budget -= 1;
}
/// The slow call path's mark when it does not need `trace_call`.
fn slow_derived_mark(en: &mut Engine<'_>) -> Option<usize> {
    if let Some(mark) = en.native_mark.take() {
        en.call_flags &= !CF_NATIVE;
        if mark != NO_MARK && en.vm.profiler.active { arm_debug_on_call(en, mark); }
        Some(mark)
    } else if en.apply_function.is_none() && !en.vm.profiler.active {
        en.vm.mutator.backtrace.derive_call().map(|mark| mark | DERIVED as usize)
    } else {
        None
    }
}
/// Copy arguments, captures, optionals, and `&rest` into the callee frame
/// starting WIDTH slots above `en.frame_base()`, returning the new frame pointer
/// and end slot.
fn populate_closure_frame(
    en: &mut Engine<'_>,
    target: Value,
    function: usize,
    simple: bool,
    width: usize,
    start: usize,
    argc: usize,
) -> (*mut Value, usize) {
    let base = en.frame_base();
    let (src, new_base) = (base + start, base + width);
    if simple {
        en.vm.mutator.stack.copy_within(src..src + argc, new_base);
    } else {
        let f = &en.vm.functions[function];
        let (arity, captures, has_rest) = (f.arity, f.captures, f.rest);
        let (dst, positional) = (new_base + captures, argc.min(arity));
        let rest = if has_rest && argc > positional && en.code[function].reads_rest() {
            rest_list_from_stack(en.vm, src + positional, argc - positional)
        } else {
            Value::NIL
        };
        en.vm.mutator.stack.copy_within(src..src + positional, dst);
        if captures != 0 {
            let c = &en.vm.closures[target.payload() as usize].captures;
            en.vm.mutator.stack[new_base..new_base + c.len()].copy_from_slice(c);
        }
        en.vm.mutator.stack[dst + positional..dst + arity].fill(Value::NIL);
        if has_rest { en.vm.mutator.stack[dst + arity] = rest; }
    }
    let callee_regs = en.vm.functions[function].regs;
    (en.vm.mutator.stack.as_mut_ptr().wrapping_add(new_base), new_base + callee_regs)
}
/// General and slow path of `enter_closure`: captures, optionals, `&rest`,
/// `argc > 3`, rare call flags, and depth/stack-used/frame-capacity growth.
/// Five register arguments so `enter_closure` tail-jumps here with zero
/// non-tail calls on its fast path.
#[inline(never)]
fn enter_closure_slow(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let en: &mut Engine<'_> = &mut e;
    let function = if target.tag_is(4) {
        en.vm.current_code(en.vm.closures[target.payload() as usize].function)
    } else if let EntryTarget::Lowered(function) = en.entries[pc.site()].cached {
        function
    } else {
        unreachable!("enter_closure_slow without a closure or lowered site")
    };
    let width = if en.function == K_FUNCTION {
        k_width(en.reg(K_SAVED_N), en.reg(K_ARGS_N))
    } else {
        en.vm.functions[en.function].regs.max(1)
    };
    let callee_regs = en.vm.functions[function].regs;
    let plain = is_plain_frame(en, en.regs, width + callee_regs);
    if !plain {
        if !depth_room(en) { return Value::UNBOUND; }
        if frame_room(en, en.regs, width + callee_regs).is_none() {
            return fail(en, "register storage overflow");
        }
    }
    let f = &en.vm.functions[function];
    let simple = simple_arity(f) == argc;
    if !simple && (argc < f.required || (!f.rest && argc > f.arity)) {
        enter_native::<false>(en, pc, target, start, argc);
        return closure_arity_error(en, function, argc);
    }
    let mark = if plain {
        en.vm.mutator.backtrace.bump_derived_token();
        en.vm.mutator.backtrace.frames.len() | DERIVED as usize
    } else {
        match slow_derived_mark(en) { Some(m) => m, None => trace_call::<true>(en, pc, target, start, argc) }
    };
    let (new, end_slot) = populate_closure_frame(en, target, function, simple, width, start, argc);
    push_frame_slow(en, plain, en.regs as usize, pc.get().wrapping_add(1) as usize, pc.a() as u32, new, function, mark, if plain { 0 } else { end_slot });
    dispatch_hot(e, Hot::Enter)
}
/// Finish a general or slow-path frame push: when `!plain`, raise
/// `stack_used`/`used_limit` and clear pending spread/apply marks; then push
/// `Frame`, update engine state, and spend one budget tick.
#[expect(clippy::too_many_arguments, reason = "keeps `enter_closure_slow` short and safe")]
fn push_frame_slow(
    en: &mut Engine<'_>,
    plain: bool,
    regs: usize,
    return_pc: usize,
    dest: u32,
    new: *mut Value,
    function: usize,
    mark: usize,
    end_slot: usize,
) {
    let frame_mark = if plain {
        mark as u32
    } else {
        debug_assert!(end_slot + WINDOW <= en.vm.mutator.stack.len(), "a window entered without room (`frame_room`)");
        en.raise_stack_used(end_slot);
        en.spread_end = 0;
        let frame_mark = en.apply_mark.take().unwrap_or(mark) as u32;
        en.call_flags &= !(CF_SPREAD | CF_APPLY_MARK);
        frame_mark
    };
    en.vm.mutator_rest.frames.push(Frame {
        pc: return_pc,
        regs,
        dest,
        function: en.function as u32,
        dynamic: en.dynamic as u32,
        entry_dynamic: en.vm.mutator.dynamic.len() as u32,
        controls_base: en.controls_base as u32,
        mark: frame_mark,
    });
    finish_fast_frame(en, new, function);
}
/// The arity at which a call of F only copies its arguments
/// (`enter_closure`): F's, when it has no captures, optionals or `&rest`.
pub(super) fn simple_arity(f: &Function) -> usize {
    if f.captures == 0 && !f.rest && f.required == f.arity { f.arity } else { GENERAL_ENTRY }
}
/// The list of stack slots `FROM..FROM+LEN`, a `&rest` binding. Out of line,
/// as a dispatching handler keeps no allocation inline. Allocation does not
/// collect, so the caller's registers stand.
#[inline(never)]
fn rest_list_from_stack(vm: &mut Vm, from: usize, len: usize) -> Value {
    let mut tail = Value::NIL;
    for i in (from..from + len).rev() {
        let arg = vm.mutator.stack[i];
        tail = vm.alloc_cons(arg, tail);
    }
    tail
}

/// A continuation's closure call: TARGET forced and lowered if need be, then
/// entered as `invoke` enters one, its frame after the activation; the
/// symbol the activation calls, `K_F`, remembered for the next (`SymbolEntry`)
/// when its cell holds TARGET.
#[inline(never)]
pub(super) fn t2_enter_closure(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let en: &mut Engine<'_> = &mut e;
    let Some(closure) = en.vm.closures.get(target.payload() as usize) else {
        return fail(en, "invalid closure reference");
    };
    // A lazy or stale function's width is fixed only once resolved, so the
    // room is made after, once resolving and lowering have fixed it.
    let Some(function) = live_code(en, closure.function) else {
        return Value::UNBOUND;
    };
    if en.code.get(function).is_none_or(Code::is_none)
        && let Err(error) = lower_function(
            en.vm,
            &mut en.code,
            &mut en.entries,
            &mut en.inline_bodies,
            &mut en.free_entries,
            function,
        )
    {
        en.fatal_image_failure = true;
        en.error = Some(error);
        return Value::UNBOUND;
    }
    let simple_arity = simple_arity(&en.vm.functions[function]);
    let k_f = en.reg(K_F);
    if !en.vm.needs_compile(function) {
        remember_symbol_entry(en, k_f, target, SymbolTarget::Closure(function), simple_arity);
    }
    let width = k_width(en.reg(K_SAVED_N), en.reg(K_ARGS_N));
    enter_closure(e, pc, target, function, simple_arity, width, start, argc)
}
