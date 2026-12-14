//! Start from the VM's roots, let the workers trace, then settle undo,
//! finalizers and weak tables. The coordinator can still give way to a key
//! until all of these rounds finish.
use super::{KeptSymbols, Lap, MarkFor, MarkState, Marked, MarkedSet, Phase, traced};
#[cfg(test)]
use super::{shares_nodes, shares_storage};
use crate::{HashSet, Value, VariableRedirect, Vm, char_table, data, gc_mark, hash, source_cache, threaded};
use std::sync::atomic::AtomicBool;

/// Values an idle collection marks between its looks for a key press
/// (`Vm::collect_marked`): well under a millisecond of marking in memory,
/// and few enough page faults where the system swapped the heap out.
const KEY_POLL: usize = 2_048;

impl Vm {
    /// A mark twin's mark (phoenix M2), in a process forked for it: the
    /// collection's own mark from ROOTS and everything the VM holds, on one
    /// thread, its finalizers doomed and its weak rounds run, every weak entry
    /// kept when `KEEP_WEAK`, stopped before a collection drops anything or
    /// sweeps. The colours stay in the tables (`Table::marked`); the rest is
    /// returned.
    pub(crate) fn mark_only(&mut self, roots: &[Value], keep_weak: bool) -> MarkedSet {
        let in_obarray: Vec<_> = self.slots.iter().map(|s| s.home.reclaimable()).collect();
        let marked = self.mark_heap(roots, &in_obarray, MarkFor::Only { keep_weak }, 1, &mut Lap(None)).expect("no key ends it");
        let Marked { code_marks, state, .. } = marked;
        MarkedSet { code_marks, obarray_symbols_live: state.obarray_symbols_live.reached, region_marks: state.region_marks,
                    #[cfg(test)] weak_visits: state.weak_visits }
    }
    /// Mark from ROOTS and everything the VM holds, on N threads, for PURPOSE: what
    /// it reached, or None when a key press ended it, its marks left for the
    /// next mark to clear. Writes nothing but colours and its own state.
    pub(super) fn mark_heap(&mut self, roots: &[Value], in_obarray: &[bool], purpose: MarkFor, n: usize, lap: &mut Lap) -> Option<Marked> {
        let until_key = matches!(purpose, MarkFor::Collection { until_key: true });
        let keep_weak = matches!(purpose, MarkFor::Only { keep_weak: true });
        let undo_limits = self.undo_view();
        let minor = matches!(purpose, MarkFor::Minor);
        let mut pending = self.mark_roots(roots, in_obarray, minor);
        let (code_pending, code_marks) = self.code_roots(minor, &mut pending);
        lap.lap(&mut self.gc.times, Phase::Roots);
        let mut state = self.initial_mark_state(purpose, &mut pending);
        // GNU dooms finalizers once, after the roots and before the weak
        // tables' contents are marked.
        let mut finalizers_doomed = false;
        let mut doomed = Vec::new();
        // Until the sweep only MARKING may change the tables. A verification
        // mark takes over that role. Both scan and sweep check the same tables.
        // SAFETY: UNSAFE(the table API cannot lend disjoint entries by atomic claim) The tables stay fixed until the workers finish.
        let marking = unsafe { gc_mark::Marking::new(self, n, minor) };
        let mut own = gc_mark::Worker::default();
        // All a mark wants of the VM but to read it, while nothing else asks.
        let mut host = if until_key { self.ui.with(|ui| ui.host_input.take()).flatten() } else { None };
        // Lent to the mark, which visits an entry through `&mut`, and back
        // however it ends.
        let mut lists = std::mem::take(&mut self.lambda_lists);
        let this = &*self;
        let written_slots = minor.then(|| this.slots.written().collect());
        let view = this.mark_view(in_obarray, &code_marks, written_slots);
        let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| marking.crew(&view, || {
            marking.publish_roots(&view, std::mem::take(&mut pending), code_pending);
            // Here while the threads start on the rest: suspended engines'
            // lowered code.
            let changed = this.functions.changed().filter(|_| minor);
            this.lowered_roots(changed, &mut |v| if traced(v, in_obarray) { pending.push(v) });
            let mut key_pending = || host.as_mut().is_some_and(|host| host.key_pending());
            loop {
                own.add(&mut pending);
                let drained = marking.round(&view, &mut own, KEY_POLL,
                    &mut |handed, pending| this.mark_serial(handed, in_obarray, pending, &mut state), &mut key_pending);
                if !drained { return false; }
                // As garbage_collect: undo lists, then finalizers, then weak
                // tables. A buffer one of those reaches comes back here.
                if !state.undo_owners.is_empty() {
                    let owners = std::mem::take(&mut state.undo_owners);
                    if !this.undo_round(owners, &undo_limits, &marking, &mut pending, &mut state.undo, &mut key_pending) { return false; }
                    continue;
                }
                if !std::mem::replace(&mut finalizers_doomed, true) && this.aftermath.find_unreachable(&this.objects, &mut pending, &mut doomed) {
                    continue;
                }
                let Some(more) = this.weak_round(&mut state, &mut lists, keep_weak, &mut pending, &mut key_pending) else { return false };
                if !more { return true; }
            }
        })));
        // The host goes back however the mark ended: a session that lost it
        // would see no key at any later idle collection.
        if until_key { self.ui.with(|ui| ui.host_input = host); }
        self.lambda_lists = lists;
        let finished = finished.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        if !finished { return None; }
        let code_marks = code_marks.into_iter().map(AtomicBool::into_inner).collect();
        let payload = marking.marked_payload(&own);
        Some(Marked { marking, own, doomed, code_marks, payload, state })
    }
    /// A minor starts with all functions marked, except those written
    /// since the last collection. A full mark starts from live requests
    /// (only permanent ones at rest) and the source cache.
    fn code_roots(&mut self, minor: bool, values: &mut Vec<Value>) -> (Vec<usize>, Vec<AtomicBool>) {
        let mut marks: Vec<AtomicBool> = self.functions.iter().map(|_| minor.into()).collect();
        if minor {
            let changed = self.functions.changed().expect("a minor with the record lost promotes instead");
            for &id in changed {
                if let Some(mark) = marks.get_mut(id) { *mark.get_mut() = false; }
            }
            return (changed.to_vec(), marks);
        }
        let active = !self.mutator.stack.at_rest() || !self.owner_turns.none_parked();
        let mut pending: Vec<_> = self.request_code.live.iter().enumerate()
            .filter_map(|(id, &live)| (live && (active || self.request_code.permanent[id])).then_some(id))
            .collect();
        self.source_code_roots(&mut pending);
        // A minor already treats the whole image as old.
        self.image_roots(values, &mut pending, &mut marks);
        (pending, marks)
    }
    /// The running mutator's bindings as roots onto PENDING: each binding's
    /// saved and active values, buffer and symbol.
    fn binding_roots(&self, pending: &mut Vec<Value>) {
        // HOST(dynamic:saved): collector: marks the saved values
        for &(slot, old, buffer, _) in &self.mutator.dynamic {
            // Both saved and active values stay roots even if Lisp switches
            // away from their buffer during the dynamic extent.
            pending.extend([old, self.var(slot), buffer, Value::reference(slot + 1, 7)]);
        }
    }
    /// The roots a mark starts from outside the heap's own entries, those it
    /// traces (`traced`): ROOTS and the external ones, suspended
    /// engines', the finalizers doomed, permanent symbols, terminal bindings,
    /// the escape in flight, signal handlers, the backtrace and the profiler,
    /// GNU's C globals, the case tables, the command point and the charsets.
    fn mark_roots(&mut self, roots: &[Value], in_obarray: &[bool], minor: bool) -> Vec<Value> {
        let keep = |v: &Value| traced(*v, in_obarray);
        let mut pending: Vec<Value> = roots.iter().copied().filter(keep).collect();
        pending.extend_from_slice(&self.mutator.external_roots);
        pending.extend(self.mutator.parked_bases.iter().flatten());
        for engine in self.mutator_rest.suspended.iter_mut().chain(self.owner_turns.all_mut().flat_map(|turn| &mut turn.rest.suspended)) {
            engine.visit_state_values(&mut |v| if keep(v) { pending.push(*v) });
        }
        self.visit_turn_roots(&mut |v| if keep(v) { pending.push(*v) });
        pending.extend(self.aftermath.doomed());
        // The slots' names are read with the slots; nil's and t's have none.
        pending.extend(self.slots.constant_names.iter().copied().filter(|v| keep(v)));
        pending.extend(self.terminal_bindings.values());
        // The order holds its buffers itself: a name slot is a symbol Lisp
        // can set, so it is no root to rely on.
        self.buffer_order.visit_values(&mut |v| pending.push(*v));
        if let Some(escape) = &mut self.mutator.propagated_escape {
            escape.visit_values(&mut |v| if keep(v) { pending.push(*v) });
        }
        for handler in &mut self.mutator.signal_handlers {
            handler.visit_values(&mut |v| if keep(v) { pending.push(*v) });
        }
        self.mutator.backtrace.visit_values(&mut |v| if keep(v) { pending.push(*v) });
        self.profiler.visit_values(&mut |v| if keep(v) { pending.push(*v) });
        self.visit_runtime_tables(&mut |v| if keep(v) { pending.push(*v) });
        pending.extend_from_slice(&self.standard_case_tables);
        pending.push(self.mutator.command_point.1);
        self.charsets.trace(&mut pending);
        if minor {
            self.store_pool.mark_minor_roots(&mut pending);
        } else {
            self.mark_external_store_roots(&mut pending);
        }
        self.binding_roots(&mut pending);
        pending
    }
    /// Push `StorePool` roots held outside `vm.objects` buffers (`counts > vm_owned`)
    /// so external handles stay live while unreachable in-heap buffer cycles collect.
    pub(crate) fn mark_external_store_roots(&self, pending: &mut Vec<Value>) {
        if self.store_pool.allocated_slots() == 0 {
            return;
        }
        let mut seen = HashSet::default();
        let mut vm_owned = Vec::new();
        for i in 0..self.objects.len() {
            match self.objects.get(i) {
                Some(data::Object::Buffer(b)) if b.base == Value::NIL => {
                    self.store_pool.count_runs_handles(b.store().props(), &mut seen, &mut vm_owned);
                }
                Some(data::Object::ByteBuffer(b)) => {
                    self.store_pool.count_runs_handles(b.store().props(), &mut seen, &mut vm_owned);
                    if let Some(h) = &b.held {
                        self.store_pool.count_runs_handles(h.store().props(), &mut seen, &mut vm_owned);
                    }
                    if let Some(m) = b.shown() {
                        self.store_pool.count_runs_handles(m.store().props(), &mut seen, &mut vm_owned);
                    }
                }
                Some(data::Object::String(s) | data::Object::RawString(s)) => {
                    self.store_pool.count_runs_handles(s.properties.runs(), &mut seen, &mut vm_owned);
                }
                _ => {}
            }
        }
        self.store_pool.mark_external_roots(&vm_owned, pending);
    }
    /// Start with the executable image, the regions and symbols a minor
    /// keeps, and the char-table nodes held by traversal cursors.
    fn initial_mark_state(&mut self, purpose: MarkFor, pending: &mut Vec<Value>) -> MarkState {
        let untraced_lists = self.lambda_lists.keys().copied().collect();
        let undo_strong = matches!(purpose, MarkFor::Only { keep_weak: true } | MarkFor::Minor);
        let minor = matches!(purpose, MarkFor::Minor);
        let mut state = MarkState {
            region_marks: self.regions.initial_marks(minor),
            obarray_symbols_live: KeptSymbols { all: minor, ..KeptSymbols::default() },
            untraced_lists,
            nodes_since: self.allocation.since,
            whole: !minor,
            undo_strong,
            ..MarkState::default()
        };
        let since = if state.whole { 0 } else { state.nodes_since };
        self.map_cursors.collector_visit_values(&mut state.native_nodes, since, &mut |v| pending.push(*v));
        state
    }
    pub(super) fn retained_lowered_code(&self) -> usize {
        let engines = self.mutator_rest.suspended.iter()
            .chain(self.owner_turns.all().flat_map(|turn| &turn.rest.suspended));
        self.programs().map(threaded::Program::code_len).sum::<usize>()
            + engines.map(threaded::Suspended::code_len).sum::<usize>()
    }

    /// The lowered code a mark starts from: suspended engines', whole. A
    /// minor (CHANGED given) reads lowered code as it reads functions, that
    /// of the changed alone (`Suspended::minor_values`).
    fn lowered_roots(&self, changed: Option<&[usize]>, value: &mut impl FnMut(Value)) {
        for engine in self.mutator_rest.suspended.iter().chain(self.owner_turns.all().flat_map(|turn| &turn.rest.suspended)) {
            match changed {
                None => engine.code_values(value),
                Some(changed) => engine.minor_values(changed, value),
            }
        }
    }
    /// GNU `sweep_weak_table (h, false)`, run whenever the worklist drains:
    /// an entry whose keep rule already holds makes its other half live.
    /// LISTS, `lambda_lists` lent to the mark, is an ephemeron table too: a
    /// live list keeps what its entry holds. With `KEEP_ALL` (a mark twin's,
    /// `Vm::mark_only`), every weak hash table entry is kept, its key live
    /// from then on, so each table's entries go once, in the round after it
    /// is reached: a chain of weak tables costs its length. LISTS stays an
    /// ephemeron table, since a collection reads it only by a live list.
    /// Marking only grows, so the rounds reach a fixpoint; weak tables
    /// reached by the new marks join the next round. Whether anything was
    /// pushed, or None when `KEY_PRESSED`, asked every `KEY_POLL` entries,
    /// ended it.
    fn weak_round(
        &self,
        state: &mut MarkState,
        lists: &mut std::collections::HashMap<u64, source_cache::LambdaList>,
        keep_all: bool,
        pending: &mut Vec<Value>,
        key_pressed: &mut dyn FnMut() -> bool,
    ) -> Option<bool> {
        #[cfg(test)]
        { state.last_mark.0 += 1; }
        let (symbols, regions) = (&state.obarray_symbols_live, &state.region_marks);
        let from = if keep_all { state.weak_kept } else { 0 };
        let mut seen = 0usize;
        for &t in &state.weak_tables[from..] {
            let data::Object::HashTable(table) = &self.objects[t] else {
                unreachable!("weak table index");
            };
            #[cfg(test)]
            { state.weak_visits += 1; }
            for (_, key, value) in table.entries() {
                seen += 1;
                if seen.is_multiple_of(KEY_POLL) && key_pressed() { return None; }
                let (k, v) = (self.survives(symbols, regions, key), self.survives(symbols, regions, value));
                if keep_all || table.weakness.keep(k, v) {
                    if !k {
                        pending.push(key);
                    }
                    if !v {
                        pending.push(value);
                    }
                }
            }
        }
        if keep_all {
            state.weak_kept = state.weak_tables.len();
        }
        // Traced once: what an entry pushes stays marked.
        state.untraced_lists.retain(|&list| {
            let live = self.survives(symbols, regions, Value(list));
            if live && let Some(entry) = lists.get_mut(&list) {
                #[cfg(test)]
                { state.last_mark.1 += 1; }
                entry.visit_values(&mut |v| if !self.survives(symbols, regions, *v) { pending.push(*v) });
            }
            !live
        });
        Some(!pending.is_empty())
    }
    /// `ROMACS_GC_VERIFY`: mark again, alone, from nothing, and require the
    /// threads' answer: every colour, function, symbol and region, the doomed
    /// and the figures. A mark misses what a race loses, and a sweep then
    /// frees what is reachable; nothing else would show it.
    /// The re-mark's state goes on, its colours being these: the tables were
    /// last taken by it (`RawTable::holds`). It sweeps on the threads' N, so
    /// verify keeps the threaded sweep and its graves.
    pub(super) fn verify_mark(&mut self, threads: &Marked, n: usize, roots: &[Value], in_obarray: &[bool]) -> Marked {
        fn sorted<T: Ord + Clone>(list: &[T]) -> Vec<T> { let mut list = list.to_vec(); list.sort_unstable(); list }
        let colors = [self.conses.colors(), self.closures.colors(), self.cells.colors(), self.objects.colors()];
        self.clear_marks();
        let mut lap = Lap(None);
        let alone = self.mark_heap(roots, in_obarray, MarkFor::Collection { until_key: false }, 1, &mut lap).expect("no key ends it");
        let again = [self.conses.colors(), self.closures.colors(), self.cells.colors(), self.objects.colors()];
        for (table, (colors, again)) in ["conses", "closures", "cells", "objects"].iter().zip(colors.iter().zip(&again)) {
            if let Some(i) = colors.iter().zip(again).position(|(a, b)| a != b) {
                panic!("threads and one thread disagree on {table} entry {i}: {} against {}", colors[i], again[i]);
            }
        }
        assert_eq!(threads.state.undo.edits, alone.state.undo.edits, "threads and one thread decided different undo edits");
        assert_eq!(threads.code_marks, alone.code_marks, "threads and one thread reached different code");
        assert_eq!(threads.payload, alone.payload, "threads and one thread summed different payloads");
        assert_eq!(threads.doomed, alone.doomed, "threads and one thread doomed different finalizers");
        assert_eq!(threads.state.obarray_symbols_live, alone.state.obarray_symbols_live, "threads and one thread kept different symbols");
        assert_eq!(threads.state.region_marks, alone.state.region_marks, "threads and one thread kept different regions");
        assert_eq!(sorted(&threads.state.weak_tables), sorted(&alone.state.weak_tables), "threads and one thread found different weak tables");
        assert_eq!(sorted(&threads.state.live_obarrays), sorted(&alone.state.live_obarrays), "threads and one thread found different obarrays");
        assert_eq!(sorted(&threads.state.untraced_lists), sorted(&alone.state.untraced_lists), "threads and one thread kept different lambda lists");
        let mut alone = alone;
        alone.marking.sweep_on(n);
        alone
    }
    /// What the workers hand back, claimed: the kinds with `&mut` visitors,
    /// symbols of an obarray of their own, and frozen values. Only the entry
    /// is written, through HANDED, beside the workers' reads of others.
    fn mark_serial(&self, handed: gc_mark::Handed<'_>, in_obarray: &[bool], pending: &mut Vec<Value>, state: &mut MarkState) {
        let v = handed.value();
        if v.tag() == 7 {
            let slot = v.payload() - 1;
            if self.reclaimable(slot) && state.obarray_symbols_live.insert(slot) {
                let s = &self.slots[slot];
                pending.extend([self.slots.names()[slot], s.raw_value(), s.function, s.plist, s.macro_cell]);
                if let Some(Some(VariableRedirect::Alias(target))) = self.variable_redirects.get(slot) {
                    pending.push(Value::reference(target + 1, 7));
                }
            }
            return;
        }
        // A frozen value marks its region, whose symbols are then roots;
        // the region's own values are never traced (`frozen.rs`).
        if Self::image_value(v) {
            let id = crate::frozen::region_of(v.payload());
            if id != 0 && !std::mem::replace(&mut state.region_marks[id], true) {
                pending.extend_from_slice(self.regions.symbols(id));
            }
            return;
        }
        let i = v.payload() - 1;
        state.trace_object(i, handed.object(), &self.store_pool, &self.world_image, |value| {
            if traced(value, in_obarray) { pending.push(value); }
        });
    }
}

impl MarkState {
    /// A weak undo list waits for the mark's undo round.
    fn weak_undo(&mut self, i: usize, owns: bool) -> Option<u16> {
        if self.undo_strong || !owns { return None; }
        self.undo_owners.push(i);
        Some(crate::forwarded::UNDO_LIST_PLACE)
    }

    /// The coordinator owns these entries. Only values that pass the
    /// caller's tracing predicate go back to the workers.
    fn trace_object(&mut self, i: usize, object: &mut data::Object, pool: &crate::store_val::StorePool,
                    image: &crate::gc_image::WorldImage, mut push: impl FnMut(Value)) {
        #[cfg(test)]
        { self.holders_read[usize::from(shares_nodes(object))] += usize::from(shares_storage(object)); }
        let mut visit = |v: &mut Value| push(*v);
        let nodes_since = || if self.whole { image.nodes_since(i) } else { self.nodes_since };
        match object {
            data::Object::Window(w) => w.visit_values(&mut visit),
            data::Object::Obarray(t) => {
                self.live_obarrays.push(i);
                t.visit_values(&mut visit);
            }
            data::Object::Frame(f) => f.visit_values(&mut visit),
            data::Object::Terminal(t) => t.visit_values(&mut visit),
            data::Object::WindowConfiguration(c) => c.visit_values(&mut visit),
            data::Object::Treesit(t) => t.visit_values(&mut visit),
            data::Object::Process(p) => p.visit_values(&mut visit),
            data::Object::CharTable(t) => t.collector_visit_values(&mut self.native_nodes, nodes_since(), &mut visit),
            data::Object::SubCharTable(node) => char_table::collector_visit_node(node, &mut self.native_nodes, nodes_since(), &mut visit),
            data::Object::Buffer(t) => {
                let weak = self.weak_undo(i, t.owns_undo_list());
                t.visit_values_but(weak, &mut visit);
                if self.whole && t.base == Value::NIL {
                    pool.trace_runs_props(t.store().props(), t.has_uninterned_key, push);
                }
            }
            data::Object::ByteBuffer(t) => {
                let weak = self.weak_undo(i, t.owns_undo_list());
                t.visit_values_but(weak, &mut visit);
                if self.whole { pool.trace_byte_buffer_props(t, push); }
            }
            data::Object::Marker(m) => m.visit_values(&mut visit),
            data::Object::Overlay(o) => o.visit_values(&mut visit),
            data::Object::String(s) | data::Object::RawString(s) => {
                if self.whole { pool.trace_runs_props(s.properties.runs(), s.properties.has_uninterned_key(), push); }
            }
            // A strong table the workers trace (`gc_mark::Seen::Table`).
            data::Object::HashTable(t) => {
                debug_assert!(t.weakness != hash::Weakness::None, "a strong table handed over");
                self.weak_tables.push(i);
            }
            _ => unreachable!("a kind the workers trace"),
        }
    }
}
