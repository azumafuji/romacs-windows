//! Function-cell resolution and the symbol cache for continuation calls.
use super::{Engine, EntryCache, Value, Vm, fail, prim};
use super::calls::SYMBOL_LEAF_ENTRY;
use super::program::EntryTarget;

/// What a `SymbolEntry` remembers for a symbol's cell, without keeping a `Value`.
#[derive(Clone, Copy, Default)]
pub(super) enum SymbolTarget {
    #[default]
    None,
    Closure(usize),
    Leaf(prim::LeafBody),
}
/// A symbol's resolution, remembered so the next call through it is one
/// step: SLOT's own cell, no alias, macro or private obarray's symbol
/// (`remember_symbol`'s terms), held what it resolved to at `WORLD_VERSION`;
/// every function cell write advances the version, and a hit reads the
/// cell again. Plain data alone, so it holds no Value across a lend.
#[derive(Clone, Copy, Default)]
pub(super) struct SymbolEntry {
    pub(super) slot: usize,
    pub(super) world_version: u64,
    pub(super) simple_arity: usize,
    pub(super) target: SymbolTarget,
}
/// The `SymbolEntry`s an engine keeps: two for the symbols whose slot is
/// the same modulo `SYMBOL_ENTRIES / 2`, so two that meet there both stay,
/// as a hook's two members or an apply and the function it applies do.
pub(super) const SYMBOL_ENTRIES: usize = 16;
/// The slot of the symbol TARGET and its `SymbolEntry` when its resolution
/// is remembered.
#[inline(always)]
pub(super) fn remembered_slot(e: &Engine<'_>, target: Value) -> Option<(usize, SymbolEntry)> {
    let slot = target.index_if(7)?.checked_sub(1)?;
    let set = slot % (SYMBOL_ENTRIES / 2) * 2;
    let current = |entry: &SymbolEntry| entry.slot == slot && entry.world_version == e.vm.world_version;
    e.symbol_entries[set..set + 2].iter().find(|entry| current(entry)).map(|&entry| (slot, entry))
}
/// Remember a continuation call's generated leaf in `SymbolEntry` and return
/// its `LeafBody`. Out of line to keep `t2_dispatch` free of escaping locals.
#[inline(never)]
pub(super) fn t2_remember_leaf(e: &mut Engine<'_>, function: Value, target: Value, argc: usize) -> Option<prim::LeafBody> {
    let leaf = prim::generated(target).and_then(|d| prim::site_leaf(d, argc))?;
    if symbol_entry(function) && !e.vm.profiler.next_call {
        remember_symbol_entry(e, function, target, SymbolTarget::Leaf(leaf), SYMBOL_LEAF_ENTRY + argc);
    }
    Some(leaf)
}
/// TARGET with its symbol function indirections followed: a remembered
/// symbol's cell, else `t2_resolve`'s walk, remembered for the next call.
/// `None` after recording the fault.
#[inline(always)]
pub(super) fn resolve_function(e: &mut Engine<'_>, target: Value) -> Option<Value> {
    if !symbol_entry(target) && target != Value::TRUE {
        return Some(target);
    }
    let Some((slot, _)) = remembered_slot(e, target) else {
        return resolve_and_remember(e, target);
    };
    #[cfg(test)]
    {
        e.vm.test_stats.symbol_entry_hits += 1;
    }
    e.vm.slots.get(slot).map(|cell| cell.function)
}
/// `t2_resolve`, its answer remembered (`SymbolEntry`).
#[inline(never)]
fn resolve_and_remember(e: &mut Engine<'_>, target: Value) -> Option<Value> {
    let resolved = t2_resolve(e, target)?;
    remember_symbol_entry(e, target, resolved, SymbolTarget::None, 0);
    Some(resolved)
}
/// Remember that SYMBOL's own cell holds RESOLVED with TARGET and `SIMPLE_ARITY`
/// (`SymbolEntry`). Out of line, so its caller's dispatch stays a tail call.
#[inline(never)]
pub(super) fn remember_symbol_entry(e: &mut Engine<'_>, symbol: Value, resolved: Value, target: SymbolTarget, simple_arity: usize) {
    let Some(slot) = symbol.index_if(7).and_then(|i| i.checked_sub(1)) else { return };
    if e.vm.slots.get(slot).is_none_or(|cell| cell.function != resolved || cell.is_macro || cell.home.reclaimable()) {
        return;
    }
    // The set's newer entry, unless it is SLOT's own, becomes its older.
    let set = slot % (SYMBOL_ENTRIES / 2) * 2;
    if e.symbol_entries[set].slot != slot {
        e.symbol_entries[set + 1] = e.symbol_entries[set];
    }
    e.symbol_entries[set] = SymbolEntry { slot, world_version: e.vm.world_version, simple_arity, target };
}

// t2_dispatch must stay free of address-taken locals: one escaping alloca stops
// LLVM marking any of its calls `tail`, so every callback through it would keep
// a native frame. Without LTO, as under the gate profile, `HashSet::contains`
// is not inlined and takes `&slot`. The helpers below keep that scratch, and
// the prepare_apply Result with its error drop, out of the dispatching frame.
/// Whether TARGET is a symbol a call site may remember (`remember_symbol`).
#[inline]
pub(super) fn symbol_entry(target: Value) -> bool {
    target.tag_is(7) && target != Value::UNBOUND
}
/// Remember at the generic call SITE (`Op::Call`) that SYMBOL's function is
/// CLOSURE, so `invoke` enters it without resolving SYMBOL again for as long
/// as no function cell is written: every write advances `world_version`
/// (`Vm::define_function`), and the site's entry then misses. Only where the
/// site already enters CLOSURE's function, and SYMBOL's own cell holds
/// CLOSURE: an alias, a macro and an autoload are resolved on every call. A
/// symbol of a private obarray is not remembered: the entry is traced, and
/// would keep a symbol alive that the collector may reclaim. The call still
/// names SYMBOL in the backtrace, read from its register (`trace_call`).
#[inline(never)]
pub(super) fn remember_symbol(e: &mut Engine<'_>, site: usize, symbol: Value, closure: Value) {
    let Some(orig) = closure.index_if(4).and_then(|i| e.vm.closures.get(i)).map(|closure| closure.function) else { return };
    let function = e.vm.current_code(orig);
    let Some(&entry) = e.entries.get(site) else { return };
    if entry.world_version != e.vm.world_version
        || !matches!(entry.cached, EntryTarget::Lowered(cached) if cached == function)
    {
        return;
    }
    let Some(slot) = symbol.index_if(7).and_then(|i| i.checked_sub(1)) else { return };
    if e.vm.slots.get(slot).is_none_or(|cell| cell.function != closure || cell.is_macro || cell.home.reclaimable()) {
        return;
    }
    e.entries[site].target = symbol;
}
/// Remember at the generic call SITE that SYMBOL's function is the leaf
/// TARGET, which the site may run with ARGC arguments (`prim::site_leaf`), as
/// `remember_symbol` remembers a closure and on the same terms: a `funcall`
/// or `mapcar` of a primitive's symbol then calls its leaf without resolving
/// the symbol again. Returns the leaf body when remembered.
#[inline(never)]
pub(super) fn remember_leaf(e: &mut Engine<'_>, site: usize, symbol: Value, target: Value, argc: usize) -> Option<prim::LeafBody> {
    let leaf = prim::generated(target).and_then(|d| prim::site_leaf(d, argc))?;
    let slot = symbol.index_if(7).and_then(|i| i.checked_sub(1))?;
    if e.vm.profiler.next_call
        || e.vm.slots.get(slot).is_none_or(|cell| cell.function != target || cell.is_macro || cell.home.reclaimable())
        || site >= e.entries.len()
    {
        return None;
    }
    e.inline_bodies[site] = None;
    e.entries[site] = EntryCache {
        world_version: e.vm.world_version,
        target: symbol,
        simple_arity: SYMBOL_LEAF_ENTRY + argc,
        cached: EntryTarget::Leaf(leaf),
    };
    Some(leaf)
}
/// Follow symbol function indirections; `None` after recording the fault.
#[inline(never)]
pub(super) fn t2_resolve(e: &mut Engine<'_>, target: Value) -> Option<Value> {
    let mut target = target;
    let mut aliases = 0;
    while let Some(slot) = called_slot(e.vm, target) {
        let Some(entry) = e.vm.slots.get(slot) else {
            fail(e, "invalid symbol");
            return None;
        };
        if entry.is_macro && !e.vm.mutator.expanding.contains(&slot) {
            fail(e, &format!("invalid function: macro {} is not callable", e.vm.symbol_names[slot]));
            return None;
        }
        target = e.vm.sympos_bare(entry.function);
        aliases += 1;
        if aliases > e.vm.slots.len() {
            fail(e, "cyclic function indirection");
            return None;
        }
    }
    Some(target)
}
/// The slot whose function cell a call of TARGET reads: a symbol's, and
/// `t`'s, which is no slot reference, by its name (`Leaf::cell_slot`).
fn called_slot(vm: &Vm, target: Value) -> Option<usize> {
    if target == Value::TRUE { return vm.names.get("t").copied(); }
    (target.tag_is(7) && target != Value::UNBOUND).then(|| target.payload() as usize - 1)
}
