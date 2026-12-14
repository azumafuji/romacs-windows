//! Direct and generic dispatch, call-site resolution and cache versions.
use super::{
    CallKind, Eng, Engine, EntryCache, Hot, Pc, Primitive, Value, Vm, depth_room, dispatch_hot,
    fail, lend, prim,
};
use super::apply::{apply, apply_remembered};
use super::closures::{enter_closure, simple_arity};
use super::primitives::{cached_primitive, enter_generated, leaf_call, primitive};
use super::program::{EntryTarget, inline_body, lower_function};
use super::slow_call::{autoload, invoke_slow, lambda_list};
use super::symbols::{remember_leaf, remember_symbol, resolve_function, symbol_entry};
use super::unwind::{macro_changed, raise_called, uncallable_condition};

/// Whether SLOT's function-cell version still matches VERSION (`t_direct_kernel`).
#[inline]
pub(super) fn slot_version_matches(vm: &Vm, slot: usize, version: u64) -> bool {
    vm.slots.get(slot).is_some_and(|s| s.version == version)
}

#[inline]
#[cfg_attr(not(test), expect(unused_mut, reason = "test counters write e.vm.test_stats on direct hits and misses"))]
pub(super) fn direct(mut e: Eng<'_, '_>, pc: Pc<'_>) -> Value {
    let entry = e.entries[pc.site()];
    // Every entry this site remembers is good while no function cell has
    // been written since it was filled (`direct_site_version`).
    if entry.world_version != 0 && entry.world_version == e.vm.world_version {
        let argc = pc.d();
        match entry.cached {
            EntryTarget::Lowered(function) if entry.simple_arity == argc => {
                return enter_speculated(e, pc, entry.target, function);
            }
            EntryTarget::Leaf(leaf) if entry.simple_arity == LEAF_ENTRY + argc => {
                crate::stall_sample::set_leaf(entry.target.0);
                return leaf_call(e, pc, leaf, pc.c(), argc);
            }
            EntryTarget::Primitive(desc) if entry.simple_arity == PRIMITIVE_ENTRY => {
                return cached_primitive(e, pc, entry.target, desc, pc.c(), argc);
            }
            EntryTarget::None if entry.simple_arity == GENERATED_ENTRY => {
                #[cfg(test)]
                { e.vm.test_stats.generated_hits += 1; }
                return enter_generated(e, pc, entry.target, pc.c(), argc);
            }
            EntryTarget::Lowered(function) if entry.simple_arity == GENERAL_ENTRY => {
                #[cfg(test)]
                { e.vm.test_stats.general_hits += 1; }
                // The live cell, traced, never a Value kept in the entry.
                let target = e.vm.slots[pc.b()].function;
                let width = e.vm.functions[e.function].regs.max(1);
                return enter_closure(e, pc, target, function, GENERAL_ENTRY, width, pc.c(), argc);
            }
            _ => {}
        }
    }
    #[cfg(test)]
    if entry.world_version != 0 && entry.world_version != e.vm.world_version {
        e.vm.test_stats.speculative_misses += 1;
    }
    // `apply` has no entry of its own: its site's entry caches the
    // spread's callee. Its symbol's live cell says it is still `apply`.
    if e.vm.slots[pc.b()].function == Value::reference(Primitive::Apply as usize, 6) {
        #[cfg(test)]
        { e.vm.test_stats.apply_hits += 1; }
        // The entry holds the spread's callee: a leaf may run with no activation.
        if entry.simple_arity.wrapping_sub(LEAF_ENTRY) <= prim::LEAF_ARGUMENTS {
            return apply_remembered(e, pc, pc.c(), pc.d());
        }
        return apply(e, pc, pc.c(), pc.d());
    }
    // Jump-only deopt: no registers, frames, or control regions changed.
    direct_generic(e, pc)
}
/// A direct site's capture-free, exact-arity closure, whose entry is
/// current: its inline body if it has one, else a frame of the arguments
/// alone. A call-site safe point: every argument and the caller continuation
/// still have the generic layout. Check at EVERY speculative body entry; no
/// purity analysis discharges a check across arbitrary Lisp calls. Nothing
/// may allocate, collect, or invoke Lisp between here and entry.
#[inline]
fn enter_speculated(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, function: usize) -> Value {
    #[cfg(test)]
    { e.vm.test_stats.speculative_hits += 1; }
    let (start, argc) = (pc.c(), pc.d());
    if let Some(body) = e.inline_bodies[pc.site()].as_ref()
        && let Some(value) = body.evaluate(e.regs_slice(start, argc), e.vm.symbols_with_pos_enabled())
    {
        if !depth_room(&mut e) { return Value::UNBOUND; }
        e.vm.record_expander_entry(function);
        // Poll with the original argument layout, never a copied Value
        // across collection. Resume rechecks the epoch at this same pc.
        e.budget -= 1;
        if e.budget < 0 {
            return dispatch_hot(e, Hot::Poll(pc));
        }
        #[cfg(test)]
        { e.vm.test_stats.inline_hits += 1; }
        e.set_reg(pc.a(), value);
        return dispatch_hot(e, Hot::After(pc));
    }
    let width = e.vm.functions[e.function].regs.max(1);
    enter_closure(e, pc, target, function, argc, width, start, argc)
}
pub(super) fn direct_generic(mut e: Eng<'_, '_>, pc: Pc<'_>) -> Value {
    let en: &mut Engine<'_> = &mut e;
    let (slot_idx, start, argc) = (pc.b(), pc.c(), pc.d());
    // Function-cell equality is an authoritative guard, including redefinition
    // back to the original primitive; never assume a sealed symbol table.
    if macro_changed(en.vm, slot_idx) {
        return raise_called(en, "invalid-function", slot_idx);
    }
    let Some(slot) = en.vm.slots.get(slot_idx) else {
        return fail(en, "invalid symbol");
    };
    let target = en.vm.sympos_bare(slot.function);
    if target == Value::UNBOUND || target == Value::NIL {
        return raise_called(en, "void-function", slot_idx);
    }
    // An autoload cell is resolved from its symbol, which it must name; `t` is a symbol too.
    if target.tag_is(7) || target == Value::TRUE || target.tag_is(3) && (autoload(en, target) || lambda_list(en, target)) {
        return invoke_full(e, pc, Value::reference(slot_idx + 1, 7), start, argc);
    }
    // GNU eval.c:3158-3160 names the called SYMBOL, not its cell's value.
    if !(target.tag_is(4) || target.tag_is(6)) {
        let condition = uncallable_condition(en, target);
        return raise_called(en, condition, slot_idx);
    }
    // Direct closures always resolve/refresh here: `direct` already checked the
    // cached `world_version`, and `invoke` would miss when it is stale or zero.
    if target.tag_is(4) {
        return resolve_entry(e, pc, target, start, argc);
    }
    invoke_out(e, pc, target, start, argc)
}
#[inline(always)]
#[expect(clippy::inline_always, reason = "the gate otherwise adds a jump to each funcall and loses the handler's specialized argument loads")]
pub(super) fn invoke(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let en: &mut Engine<'_> = &mut e;
    let entry = en.entries[pc.site()];
    let (callee, function, simple_arity) = 'enter: {
        if !target.tag_is(4) {
            if entry.target == target {
                if entry.world_version == en.vm.world_version {
                    match entry.cached {
                        EntryTarget::Lowered(function) if entry.simple_arity == argc => {
                            break 'enter (Value::UNBOUND, function, argc);
                        }
                        EntryTarget::Leaf(leaf) if entry.simple_arity == SYMBOL_LEAF_ENTRY + argc => {
                            crate::stall_sample::set_leaf(en.vm.slots[target.payload() - 1].function.0);
                            return leaf_call(e, pc, leaf, start, argc);
                        }
                        EntryTarget::Lowered(function) => {
                            let callee = en.vm.slots[target.payload() - 1].function;
                            break 'enter (callee, function, entry.simple_arity);
                        }
                        _ => {}
                    }
                }
                match entry.cached {
                    EntryTarget::Primitive(desc) => return cached_primitive(e, pc, target, desc, start, argc),
                    EntryTarget::Leaf(leaf) if entry.simple_arity == LEAF_ENTRY + argc => {
                        crate::stall_sample::set_leaf(target.0);
                        return leaf_call(e, pc, leaf, start, argc);
                    }
                    EntryTarget::None if entry.simple_arity == GENERATED_ENTRY => {
                        #[cfg(test)]
                        { en.vm.test_stats.generated_hits += 1; }
                        return enter_generated(e, pc, target, start, argc);
                    }
                    _ => {}
                }
            }
            return resolve_entry(e, pc, target, start, argc);
        }
        let Some(closure) = en.vm.closures.get(target.payload()) else {
            return fail(en, "invalid closure reference");
        };
        let function = en.vm.current_code(closure.function);
        if !closure_hit(en.vm, entry, function) {
            return resolve_entry(e, pc, target, start, argc);
        }
        (target, function, entry.simple_arity)
    };
    let width = en.vm.functions[en.function].regs.max(1);
    enter_closure(e, pc, callee, function, simple_arity, width, start, argc)
}
/// An alias or apply has no direct-site stamp. Once lookup has
/// produced the same closure code, reuse its lowering if still fresh.
#[inline]
fn closure_hit(vm: &Vm, entry: EntryCache, function: usize) -> bool {
    matches!(entry.cached, EntryTarget::Lowered(id) if id == function)
        && (entry.world_version == vm.world_version || entry.world_version == 0 && !vm.needs_compile(function))
}

/// Resolve stable anchor FUNCTION to its live execution version from a running
/// engine: cheap `Vm::current_code` when fresh, else `deferred` compilation.
#[inline]
pub(super) fn live_code(e: &mut Engine<'_>, function: usize) -> Option<usize> {
    if e.vm.needs_compile(function) {
        lend::deferred(e, function)
    } else {
        Some(e.vm.current_code(function))
    }
}
/// Only ordinary value primitives can use a call site's descriptor.
/// Continuations also need to know which calls must return to the engine.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PrimitivePath {
    Apply,
    Escape,
    Lisp,
    Value,
}

#[inline]
pub(super) fn primitive_path(target: Value) -> PrimitivePath {
    if target == Value::reference(Primitive::Apply as usize, 6) {
        PrimitivePath::Apply
    } else if target == Value::reference(Primitive::Throw as usize, 6)
        || target == Value::reference(Primitive::Signal as usize, 6)
    {
        PrimitivePath::Escape
    } else if target == Value::reference(Primitive::Load as usize, 6)
        || target == Value::reference(Primitive::Require as usize, 6)
        || target == Value::reference(Primitive::Eval as usize, 6)
        || target == Value::reference(Primitive::MakeInterpretedClosure as usize, 6)
        || target == Value::reference(Primitive::Macroexpand as usize, 6)
        || target == Value::reference(Primitive::AutoloadDoLoad as usize, 6)
        || target == Value::reference(Primitive::ReadHostEvent as usize, 6)
        || target == Value::reference(Primitive::FormatModeLine as usize, 6)
        || target == Value::reference(Primitive::EvalToplevel as usize, 6)
    {
        PrimitivePath::Lisp
    } else {
        PrimitivePath::Value
    }
}

#[inline(never)]
fn resolve_entry(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let en: &mut Engine<'_> = &mut e;
    let site = pc.site();
    if target.tag_is(4) {
        return resolve_closure(e, pc, target, start, argc);
    }
    if let Some(d) = prim::generated(target) {
        let leaf = prim::site_leaf(d, argc);
        en.inline_bodies[site] = None;
        en.entries[site] = EntryCache {
            world_version: direct_site_version(en.vm, pc.call_kind() == CallKind::Direct, pc.b(), target),
            target,
            simple_arity: if leaf.is_some() { LEAF_ENTRY + argc } else { GENERATED_ENTRY },
            cached: leaf.map_or(EntryTarget::None, EntryTarget::Leaf),
        };
        if let Some(leaf) = leaf {
            crate::stall_sample::set_leaf(target.0);
            return leaf_call(e, pc, leaf, start, argc);
        }
        return enter_generated(e, pc, target, start, argc);
    }
    if target.tag_is(6) {
        let Some(p) = prim::legacy(target) else {
            return fail(en, "invalid primitive reference");
        };
        if primitive_path(target) == PrimitivePath::Value {
            let desc = crate::prim_call::legacy_call(p);
            en.inline_bodies[site] = None;
            en.entries[site] = EntryCache {
                world_version: direct_site_version(en.vm, pc.call_kind() == CallKind::Direct, pc.b(), target),
                target,
                simple_arity: PRIMITIVE_ENTRY,
                cached: EntryTarget::Primitive(desc),
            };
            return cached_primitive(e, pc, target, desc, start, argc);
        }
    }
    invoke_full(e, pc, target, start, argc)
}
/// Enter a closure `resolve_entry` just lowered into `e.entries[pc.site()]`,
/// out of line so `resolve_entry` keeps a tail call and `world_version == 0`
/// direct entries (aliases, `apply`, debugger) never bounce back to `invoke`.
#[inline(never)]
fn enter_resolved(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let entry = e.entries[pc.site()];
    let EntryTarget::Lowered(function) = entry.cached else {
        return fail(&mut e, "resolve_entry without a lowered closure");
    };
    let width = e.vm.functions[e.function].regs.max(1);
    enter_closure(e, pc, target, function, entry.simple_arity, width, start, argc)
}
/// `invoke` out of line, for the slow paths that end in it: they hand frame
/// addresses to calls, which would keep an inlined `invoke`'s dispatch
/// from being a tail call.
#[inline(never)]
fn invoke_out(e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    invoke(e, pc, target, start, argc)
}
#[inline(never)]
pub(super) fn invoke_full(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let function = e.vm.sympos_bare(target);
    // A remembered symbol's cell, else the alias walk out of line: its
    // address-taken scratch would stop every tail dispatch below, so a
    // funcall or apply in a loop grew the native stack.
    let Some(target) = resolve_function(&mut e, function) else {
        return Value::UNBOUND;
    };
    if symbol_entry(function) && matches!(pc.call_kind(), CallKind::Call | CallKind::Map) {
        if target.tag_is(4) {
            remember_symbol(&mut e, pc.site(), function, target);
        } else if let Some(leaf) = remember_leaf(&mut e, pc.site(), function, target, argc) {
            crate::stall_sample::set_leaf(target.0);
            return leaf_call(e, pc, leaf, start, argc);
        }
    }
    if target.tag_is(6) {
        match primitive_path(target) {
            PrimitivePath::Apply => apply(e, pc, start, argc),
            PrimitivePath::Escape => invoke_slow(e, pc, function, start, argc),
            PrimitivePath::Lisp => primitive(e, pc, target, start, argc),
            PrimitivePath::Value => invoke_out(e, pc, target, start, argc),
        }
    } else if target.tag_is(4) {
        invoke_out(e, pc, target, start, argc)
    } else {
        invoke_slow(e, pc, function, start, argc)
    }
}

/// Cache this closure's code and arity without retaining its environment.
#[inline]
fn resolve_closure(mut e: Eng<'_, '_>, pc: Pc<'_>, target: Value, start: usize, argc: usize) -> Value {
    let en: &mut Engine<'_> = &mut e;
    let site = pc.site();
    let Some(closure) = en.vm.closures.get(target.payload()) else {
        return fail(en, "invalid closure reference");
    };
    let Some(function) = live_code(en, closure.function) else {
        return Value::UNBOUND;
    };
    let simple_arity = simple_arity(&en.vm.functions[function]);
    let direct = pc.call_kind() == CallKind::Direct;
    let version = closure_site_version(en.vm, function, direct, pc.b(), target);
    if let Err(error) = lower_function(
        en.vm,
        &mut en.code,
        &mut en.entries,
        &mut en.inline_bodies,
        &mut en.free_entries,
        function,
    ) {
        en.fatal_image_failure = true;
        en.error = Some(error);
        return Value::UNBOUND;
    }
    en.inline_bodies[site] = if direct && version != 0 && simple_arity != GENERAL_ENTRY {
        #[cfg(test)]
        if en.vm.test_stats.disable_inline {
            None
        } else {
            inline_body(en.vm, function)
        }
        #[cfg(not(test))]
        inline_body(en.vm, function)
    } else {
        None
    };
    en.entries[site] = EntryCache {
        world_version: version,
        // A function id is stable through moving GC. Never retain one
        // particular environment as the cache key or copy its captures.
        target: Value::UNBOUND,
        simple_arity,
        cached: EntryTarget::Lowered(function),
    };
    enter_resolved(e, pc, target, start, argc)
}

/// `EntryCache::simple_arity` of a leaf site, plus its argument count; the
/// leaf's body is in `function` (`prim::site_leaf`).
pub(super) const LEAF_ENTRY: usize = usize::MAX / 2;
/// `EntryCache::simple_arity` of a generic site that remembered its symbol's
/// leaf (`remember_leaf`), plus its argument count.
pub(super) const SYMBOL_LEAF_ENTRY: usize = usize::MAX / 4;
/// `EntryCache::simple_arity` of a legacy primitive's site.
const PRIMITIVE_ENTRY: usize = usize::MAX - 1;
/// `EntryCache::simple_arity` of a generated primitive's site with no site
/// leaf (a T2 one, as `run-hook-with-args`): entered by `enter_generated`.
const GENERATED_ENTRY: usize = usize::MAX - 2;
/// `EntryCache::simple_arity` of a closure with captures, optionals or
/// `&rest`: at a direct site whose entry is current, `direct` enters the
/// closure its symbol's cell holds by `enter_closure`'s general path.
pub(super) const GENERAL_ENTRY: usize = usize::MAX;
/// The world version a primitive site's entry is good for: the current one
/// where `direct` may trust it (a direct call of a symbol whose own cell holds
/// TARGET, no macro, no `debug-on-next-call`), else 0, when every call
/// resolves the symbol again. Any later function-cell write advances the
/// version (`Vm::define_function`), aliases' and advice's included.
/// DIRECT is whether the site is an `Op::Direct` of SLOT's symbol.
// Kept out of line on `resolve_entry`'s cold fill path.
#[inline(never)]
fn direct_site_version(vm: &Vm, direct: bool, slot: usize, target: Value) -> u64 {
    // SLOT, the instruction's `b`, names a slot only at an `Op::Direct`.
    let current = direct && { let cell = &vm.slots[slot]; cell.function == target && !cell.is_macro() };
    if current && !vm.profiler.next_call {
        vm.world_version
    } else {
        0
    }
}
/// Expansion may itself redefine a cell. Run the selected code once,
/// but never stamp stale code with the epoch of its replacement.
fn closure_site_version(vm: &Vm, id: usize, direct: bool, slot: usize, target: Value) -> u64 {
    if vm.needs_compile(id) {
        0
    } else if direct {
        // A simple closure needs no environment from the head cell.
        // Any write along the alias chain invalidates the world stamp.
        let end = if vm.slots[slot].function.tag_is(7) && !vm.macros_inhibited
            && simple_arity(&vm.functions[id]) != GENERAL_ENTRY
        {
            vm.macro_alias_end(slot)
        } else {
            slot
        };
        direct_site_version(vm, true, end, target)
    } else {
        vm.world_version
    }
}
