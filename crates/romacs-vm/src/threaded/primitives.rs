//! Generated and legacy primitive calls, leaf failures and loader entry.
use super::{
    CF_APPLY_MARK, CF_NATIVE, Code, Continue, Eng, Engine, EntryCache, Escape, Gc, Hot, Imm, K_F,
    Nested, Orch, Pc, Primitive, Result, Value, Vm, continue_at, dispatch_hot, hash, inst, lend,
    orchestrate, prim, regexp, take_step,
};
use super::calls::{PrimitivePath, primitive_path};
use super::poll::{after_if, drain_after};
use super::trace::{enter_native, leave_native};
use crate::prim_call::{Adapter, Kernel};

/// Enter a generated primitive from a call site (a caller's instruction or
/// `K_CODE[0]`, when the callback is itself a generated primitive).
#[cold]
#[inline(never)]
pub(super) fn enter_generated(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let to = generated_step(&mut e, pc, target, start, argc);
    continue_at(e, to)
}
#[inline(never)]
fn generated_step<'x>(e: &mut Engine<'_>, pc: Pc<'x>, target: Value, start: usize, argc: usize) -> Continue<'x> {
    enter_native::<false>(e, pc, target, start, argc);
    let base = e.frame_base();
    // A reading primitive runs Lisp: a lend, which the dispatch makes.
    if matches!(prim::generated(target), Some(prim::PrimDesc { body: prim::Body::Reader(_), .. })) {
        return Continue::Read(Box::new((pc, Imm::new(e.vm, target).expect("a primitive"), base + start, argc)));
    }
    // Nested Lisp inherits the engine's depth for the duration of the leaf.
    let saved_depth = e.swap_eval_depth();
    let step = {
        let _native = crate::stall_sample::NativeGuard::enter(target.0);
        e.vm.call_generated(target, base + start, argc)
    };
    e.vm.mutator.eval_depth = saved_depth;
    // Every exit reaches `leave_native`, which handles any requested poll.
    take_step(e, pc, target, step)
}
/// A reading generated primitive (`read`, `read-from-string`): its body
/// runs with this engine's code suspended and its registers in place, as
/// the reader may call Lisp; its step then continues the call.
#[inline(never)]
#[expect(clippy::boxed_local, reason = "an orchestration's input fits two words (`orchestrate`), so its caller keeps its sibling calls")]
pub(super) fn read_body<'x, 'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, read: Box<(Pc<'x>, Imm, usize, usize)>) -> Continue<'x> {
    let (pc, target, start, argc) = *read;
    let saved_depth = m.leaf((), |e, ()| {
        e.vm.mutator.propagated_escape = None;
        e.vm.mutator.propagated_escape_hooked = false;
        e.vm.mutator.propagated_eval_depth = None;
        e.swap_eval_depth()
    });
    lend::read(&mut m, gc.by_ref(), (target, start, argc), (pc, target, saved_depth), |e, (pc, target, saved_depth), step| {
        e.vm.mutator.eval_depth = saved_depth;
        e.fatal_image_failure |= e.vm.mutator.execution_fatal;
        e.code.resize_with(e.vm.functions.len(), Code::none);
        if e.take_propagated_escape() { return Continue::Stop; }
        take_step(e, pc, target.get(), step)
    })
}

// Resolve the ordinary primitive family once per call site. Each cached call
// enters its Rust kernel directly instead of walking Vm::primitive's chain.
pub(crate) fn primitive_target(p: Primitive) -> Kernel {
    use Primitive as Op;
    match p {
        Op::ClosureMetadata | Op::ClosureDocument | Op::MakeInterpretedClosure => Vm::interpreted_closure_primitive,
        // Their own entry, which raises a poll's escape (`primitive_value`).
        Op::DeepEqual => |vm, p, start, n| vm.inside_quit_scope(|vm| vm.eval_data_primitive(p, start, n)),
        // Granting their quit scope at their first chunk boundary
        // (`Vm::kernel_poll`), as Nreverse below.
        Op::Append => |vm, _, start, n| vm.append_values::<true>(start, n),
        Op::Min => |vm, _, start, n| vm.min_max::<true>(start, n, std::cmp::Ordering::Less),
        Op::Max => |vm, _, start, n| vm.min_max::<true>(start, n, std::cmp::Ordering::Greater),
        Op::TempBuffer | Op::GetBuffer | Op::SwitchToBuffer | Op::EmacsLispMode | Op::MenuBarMode
        | Op::ForceModeLineUpdate | Op::LocateLibrary | Op::Daemonp | Op::DaemonInitialized => {
            Vm::eval_buffer_primitive
        }
        p if (p as usize) >= Op::SymbolValue as usize => Vm::variable_primitive,
        Op::MakeObsolete | Op::MakeObsoleteVariable | Op::SetAdvertisedCallingConvention => {
            Vm::metadata_primitive
        }
        Op::Fset => Vm::bootstrap_primitive,
        Op::Consp | Op::CarSafe | Op::Symbolp | Op::Integerp | Op::Fixnump | Op::Bignump => Vm::surface_primitive,
        // Never invoked: `primitive_value` routes these through their signal adapter.
        p if hash::is_hash_primitive(p) => Vm::hash_primitive_result,
        p if regexp::is_regexp_primitive(p) => Vm::regexp_primitive_result,
        p if (p as usize) >= Op::DefineKey as usize => Vm::keymap_primitive,
        p if (p as usize) >= Op::DisplayDefineFace as usize => Vm::display_primitive,
        Op::Add => Vm::add_primitive,
        Op::Sub | Op::Mul | Op::Div | Op::Abs | Op::Less | Op::Equal | Op::Inc | Op::Dec => Vm::numeric_primitive,
        Op::Vector | Op::Aref | Op::Aset => Vm::data_primitive,
        // A list's copy grants its quit scope at its first chunk boundary
        // (`Vm::kernel_poll`), as Nreverse below; nothing else here polls.
        Op::CopySequence => |vm, p, start, n| if n == 1 && vm.mutator.stack[start].tag() == 3 { vm.copy_list::<true>(vm.mutator.stack[start]) } else { vm.data_primitive(p, start, n) },
        // Its own entry, granting its quit scope at its first chunk
        // boundary (`Vm::kernel_poll`): a shorter call never enters one.
        Op::Nreverse => |vm, _, start, n| if n == 1 { vm.core_nreverse::<true>(vm.mutator.stack[start]) } else { Err("wrong primitive arity".into()) },
        Op::EncodeUtf8 => |vm, _, start, n| if n == 1 { vm.string_as_unibyte::<true>(vm.mutator.stack[start]) } else { Err("wrong primitive arity".into()) },
        Op::CacheStats | Op::CacheClear | Op::CacheEntries => |vm, p, _, n| vm.cache_primitive(p, n),
        Op::ProcessLines => |vm, _, start, n| vm.process_lines(start, n),
        Op::Format => |vm, _, start, n| vm.inside_quit_scope(|vm| vm.format_polled(start, n)),
        // Traversal and Message retain their ordinary arity/error adapter.
        Op::Car | Op::Cdr | Op::Null | Op::Eq | Op::Memq | Op::Assq | Op::Nth | Op::Setcar | Op::Setcdr => {
            Vm::traversal_primitive
        }
        Op::Message => Vm::primitive,
        // The other loader primitives never come here: the engine lends them
        // (`loader_body`). These two run no Lisp.
        Op::Provide | Op::Featurep => feature_call,
        Op::Load | Op::Require | Op::Eval | Op::Macroexpand | Op::AutoloadDoLoad | Op::ReadHostEvent | Op::FormatModeLine | Op::EvalToplevel => |_, _, _, _| {
            Err("a loader primitive is lent from its engine (`loader_body`), never called here".into())
        },
        Op::Get | Op::Put | Op::RawPropertiesAt | Op::GetCharProperty | Op::BufferSubstring
        | Op::InsertInherit | Op::KillNew | Op::CurrentKill | Op::YankPart | Op::YankFinalize | Op::YankPropertyRun
        | Op::YankFontLockFace | Op::YankCategory | Op::GetProperty => Vm::annotation_primitive,
        p if (Op::List as usize..=Op::Memq as usize).contains(&(p as usize)) => Vm::bootstrap_primitive,
        p if (p as usize) >= Op::Insert as usize => Vm::buffer_primitive,
        _ => Vm::primitive,
    }
}
fn feature_call(vm: &mut Vm, p: Primitive, start: usize, argc: usize) -> Result<Value> {
    let args = vm.mutator.stack[start..start + argc].to_vec();
    vm.feature_primitive(p, &args)
}

/// Attribute the whole legacy primitive call on both dispatch paths,
/// including an error return.
#[inline]
pub(super) fn measured_primitive_value(e: &mut Engine<'_>, p: Primitive, start: usize, argc: usize, desc: &crate::prim_call::CallDesc) -> Option<Value> {
    let _native = crate::stall_sample::NativeGuard::enter(Value::reference(p as usize, 6).0);
    crate::gap_probe::enter(e.vm, move || crate::legacy_primitive_name(p));
    let value = primitive_value(e, p, start, argc, desc.adapter, desc.kernel);
    crate::gap_probe::exit(e.vm);
    value
}

// The Result out-pointer and diagnostic allocations stay in this non-threaded
// helper, so no escaped native stack address prevents the next tail dispatch.
// Pass the kernel by value. A call through the first word of a descriptor
// looks exactly like a call through an instruction's handler slot.
#[inline(never)]
fn primitive_value(
    e: &mut Engine<'_>,
    p: Primitive,
    start: usize,
    argc: usize,
    adapter: Adapter,
    kernel: Kernel,
) -> Option<Value> {
    e.vm.bare_symbol_argument(p, start, argc);
    if adapter == Adapter::DisplayError {
        display_error(e, start, argc);
        return None;
    }
    if matches!(adapter, Adapter::Condition | Adapter::Hash | Adapter::Regexp) {
        let mut signal = None;
        let result = match adapter {
            Adapter::Regexp => e.vm.regexp_call(p, start, argc, &mut e.error, &mut signal),
            Adapter::Hash => e.vm.hash_call(p, start, argc, &mut e.error, &mut signal),
            _ => e.vm.condition_call(p, start, argc, &mut e.error, &mut signal),
        };
        if let Some((condition, data)) = signal {
            e.escape = Some(Escape::Signal(condition, data));
        }
        return result;
    }
    match kernel(e.vm, p, start, argc) {
        Ok(value) => Some(value),
        Err(error) => {
            // A `defvar` watcher's own signal travels behind the write's text,
            // as GNU's read-only error does with its object behind a frozen
            // write's (`frozen.rs`). A `set`, `makunbound` or
            // `defalias-fset-function` escape comes through the queue's drain
            // instead: this engine runs, so those writes wait for its
            // completion (`Vm::write_from_native`).
            let propagated = (p == Primitive::DefvarSetDefault || error == crate::frozen::READ_ONLY || error == crate::quit::ESCAPED)
                && e.take_propagated_escape();
            if !propagated && let Some((condition, data)) = e.vm.primitive_condition(p, start, argc, &error) {
                e.escape = Some(Escape::Signal(condition, data));
            }
            e.error = Some(error);
            None
        }
    }
}

/// GNU `Ferror` signals `error` with the formatted message in its data list.
/// Keep user text out of `route_escape`'s diagnostic classifier, where
/// "x required" would otherwise become a `wrong-type-argument` signal.
/// No collection runs between formatting the message and consing the data.
fn display_error(e: &mut Engine<'_>, start: usize, argc: usize) {
    if argc < 1 {
        e.error = Some("wrong primitive arity".into());
        return;
    }
    let message = match e.vm.format_string(start, argc) {
        Ok(message) => message,
        Err(fault) => {
            e.error = Some(fault);
            return;
        }
    };
    // Taken before the data list is built, for the unhandled-signal
    // diagnostic, which still reports the author's text.
    e.error = e.vm.source_string(message).ok().map(ToOwned::to_owned);
    let condition = e.vm.intern("error");
    let data = e.vm.list_value(&[message]);
    e.escape = Some(Escape::Signal(condition, data));
}

/// Resolve the primitive `Value` a `leaf_call` runs for cold paths
/// (`watched`, `gap_probe`, `leaf_failed`): `K_F` for `K_CODE[0]` (`inst::K_SITE`),
/// else `entries[site].target`, following any symbol cells.
#[cold]
#[inline(never)]
fn leaf_target(vm: &Vm, entries: &[EntryCache], site: usize, k_f: Value) -> Value {
    let mut v = if site == inst::K_SITE { k_f } else { entries[site].target };
    while v.tag_is(7) && v != Value::UNBOUND {
        v = vm.slots[v.payload() as usize - 1].function;
    }
    v
}
/// Run a site leaf on up to `LEAF_ARGUMENTS` values copied from the current
/// frame, keeping stack addresses out of dispatching callers.
#[inline(never)]
pub(super) fn invoke_leaf_body(en: &mut Engine<'_>, pc: Pc<'_>, leaf: prim::LeafBody, start: usize, argc: usize) -> Value {
    let mut args = [Value::NIL; prim::LEAF_ARGUMENTS];
    args[..argc].copy_from_slice(en.regs_slice(start, argc));
    en.vm.mutator_rest.site_leaf = (pc.get() as usize, en.regs as usize);
    #[cfg(feature = "safepoint-gap-probe")]
    {
        let site = pc.site();
        let k_f = if site == inst::K_SITE { en.reg(K_F) } else { Value::NIL };
        let target = leaf_target(en.vm, &en.entries, site, k_f);
        crate::gap_probe::enter(en.vm, move || prim::generated(target).map_or("(site leaf)", |d| d.name));
    }
    let value = en.vm.leaf_value(leaf, &args[..argc], &mut en.leaf_fault);
    crate::gap_probe::exit(en.vm);
    crate::stall_sample::clear_leaf();
    en.vm.mutator_rest.site_leaf = (0, 0);
    value
}
/// A leaf through its site or continuation (`K_CODE[0]`): no activation unless
/// it fails, as nothing can see one while it runs. Whatever watches calls keeps
/// the full path. Five register arguments, for the reason `cached_primitive` gives.
pub(super) fn leaf_call(mut e: Eng<'_, '_>, pc: Pc<'_>, leaf: prim::LeafBody, start: usize, argc: usize) -> Value {
    let en: &mut Engine<'_> = &mut e;
    if watched(en) {
        crate::stall_sample::clear_leaf();
        let site = pc.site();
        let k_f = if site == inst::K_SITE { en.reg(K_F) } else { Value::NIL };
        let target = leaf_target(en.vm, &en.entries, site, k_f);
        return enter_generated(e, pc, target, start, argc);
    }
    let value = invoke_leaf_body(en, pc, leaf, start, argc);
    if value == Value::UNBOUND && en.leaf_fault.is_some() {
        let site = pc.site();
        let k_f = if site == inst::K_SITE { en.reg(K_F) } else { Value::NIL };
        let target = leaf_target(en.vm, &en.entries, site, k_f);
        return leaf_failed(e, pc, target, start, argc);
    }
    if en.vm.poll_requested() && en.vm.may_collect(1) {
        en.budget = 0;
    }
    en.set_reg(pc.a(), value);
    if e.vm.mutator.deferred_writes.is_empty() { dispatch_hot(e, Hot::After(pc)) } else { drain_after(e, pc) }
}
/// The call a failed leaf made, recorded now: its arguments are where they
/// were, and the fault is reported once, as if the activation had been there.
#[cold]
#[inline(never)]
fn leaf_failed_step<'x>(e: &mut Engine<'_>, pc: Pc<'x>, target: Value, start: usize, argc: usize) -> Continue<'x> {
    enter_native::<false>(e, pc, target, start, argc);
    let fault = e.leaf_fault.take().expect("a failed leaf's fault");
    // The leaf read its arguments in place, where they still are.
    let args = e.regs_slice(start, argc).to_vec();
    let step = e.vm.leaf_step(fault, target, &args);
    take_step(e, pc, target, step)
}
pub(super) fn leaf_failed(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let to = leaf_failed_step(&mut e, pc, target, start, argc);
    continue_at(e, to)
}
/// Whether something watches calls: a pending `apply` or native frame, a
/// profiler, a startup observer or tracking. A call it watches records its
/// activation: `leaf_call` and a `NO_ACTIVATION` primitive take the full path.
#[inline(always)]
pub(super) fn watched(e: &Engine<'_>) -> bool {
    ((e.call_flags & (CF_NATIVE | CF_APPLY_MARK)) | e.vm.call_flags) != 0 || e.vm.tracking.is_some()
}
/// A primitive through the site's entry cache, which holds its call. Six
/// register arguments: a seventh on the stack would stop every caller from
/// tail-calling it, so each funcall or apply of a primitive kept a frame.
pub(super) fn cached_primitive(
    mut e: Eng<'_, '_>,
    pc: Pc<'_>,
    target: Value,
    desc: &'static crate::prim_call::CallDesc,
    start: usize,
    argc: usize,
) -> Value {
    let p = prim::legacy(target).expect("legacy primitive");
    let base = e.frame_base();
    // A `NO_ACTIVATION' primitive runs as `leaf_call' runs a leaf: no
    // frame unless it fails, when it is recorded before its fault is
    // raised, as if it had been there all along.
    if desc.flags & crate::prim_call::NO_ACTIVATION != 0 && !watched(&e) {
        e.vm.mutator_rest.site_leaf = (pc.get() as usize, e.regs as usize);
        let value = measured_primitive_value(&mut e, p, base + start, argc, desc);
        e.vm.mutator_rest.site_leaf = (0, 0);
        let Some(value) = value else {
            enter_native::<false>(&mut e, pc, target, start, argc);
            return Value::UNBOUND;
        };
        if e.vm.poll_requested() && e.vm.may_collect(1) {
            e.budget = 0;
        }
        e.set_reg(pc.a(), value);
        if e.vm.mutator.deferred_writes.is_empty() {
            return dispatch_hot(e, Hot::After(pc));
        }
        return drain_after(e, pc);
    }
    enter_native::<false>(&mut e, pc, target, start, argc);
    let Some(value) = measured_primitive_value(&mut e, p, base + start, argc, desc) else {
        return Value::UNBOUND;
    };
    leave_native(&mut e);
    e.set_reg(pc.a(), value);
    if e.vm.mutator.deferred_writes.is_empty() { dispatch_hot(e, Hot::After(pc)) } else { drain_after(e, pc) }
}
/// A call of a primitive that runs Lisp (`load`, `eval`, ...), as a lend;
/// the call resumes after it (`loader_body`).
#[cold]
pub(super) fn primitive(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let en: &mut Engine<'_> = &mut e;
    enter_native::<false>(en, pc, target, start, argc);
    let base = en.frame_base();
    let p = prim::legacy(target).expect("legacy primitive");
    debug_assert!(
        primitive_path(target) == PrimitivePath::Lisp,
        "invoke_full sends only the primitives that run Lisp here"
    );
    // Fautoload_do_load returns FUNDEF itself unless it is an autoload:
    // `macroexpand-1` asks it of every head it expands, and none of
    // them needs the lend.
    if p == Primitive::AutoloadDoLoad && (1..=3).contains(&argc) {
        let fundef = en.vm.mutator.stack[base + start];
        if !en.vm.autoload_object(fundef) {
            leave_native(en);
            en.set_reg(pc.a(), fundef);
            if en.vm.mutator.deferred_writes.is_empty() {
                return continue_at(e, Continue::After(pc));
            }
            return drain_after(e, pc);
        }
    }
    orchestrate(e, (pc, Box::new((p, base + start, argc))), loader_body, continue_at)
}

// eval, load, require, macroexpand, autoload-do-load and the host read run
// Lisp with this frame suspended (`call_suspended`). The work, and the copy of
// ARGS it owns, live in `reentrant_step`, so this handler keeps its sibling-call
// dispatch: a frame kept here per call grew the native stack with every `eval`
// a Lisp loop made (eval-buffer's readevalloop, one per top-level form).
/// Run a native Lisp caller with this frame suspended and its arguments rooted.
#[inline(never)]
fn loader_body<'x, 'b>(mut m: Orch<'_, 'b, '_>, mut gc: Gc<'_, 'b>, (pc, call): (Pc<'x>, Box<(Primitive, usize, usize)>)) -> Continue<'x> {
    let (p, start, argc) = *call;
    if matches!(p, Primitive::EvalToplevel | Primitive::Load | Primitive::Require | Primitive::AutoloadDoLoad) && m.leaf((), |e, ()| e.vm.may_park()) {
        return lend::start_load(&mut m, gc, pc, p, start, argc);
    }
    let (frame, saved_depth) = m.leaf((start, argc), |e, (start, argc)| {
        let args = e.vm.mutator.stack[start..start + argc].to_vec();
        let frame = e.vm.root_frame(&args);
        e.vm.mutator.execution_fatal = false;
        // Only an escape produced by THIS operation may be re-raised below.
        e.vm.mutator.propagated_escape = None;
        e.vm.mutator.propagated_eval_depth = None;
        e.vm.loader.propagate += 1;
        (frame, e.swap_eval_depth())
    });
    let _native = crate::stall_sample::NativeGuard::enter(Value::reference(p as usize, 6).0);
    let ok = lend::nested(&mut m, gc.by_ref(), Nested::Loader(p, &frame), (pc.a(), p, (start, argc), saved_depth),
        |e, (dest, p, (start, argc), saved_depth), result| {
        e.vm.loader.propagate -= 1;
        e.vm.mutator.eval_depth = saved_depth;
        e.fatal_image_failure |= e.vm.mutator.execution_fatal;
        match result {
            Ok(value) => {
                leave_native(e);
                e.set_reg(dest, value);
                true
            }
            Err(error) => {
                lend::loader_error(e, p, start, argc, error);
                false
            }
        }
    });
    m.leaf(frame, |e, frame| e.vm.drop_frame(frame));
    after_if(ok, pc)
}
