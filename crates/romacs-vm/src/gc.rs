//! A strand's collector stops at wait points and compacts on request.
//! `accounting` decides when to collect, `stress` forces collections for tests,
//! `roots` protects native frames, `mark` finds the live graph and `compact`
//! forwards it. A normal sweep leaves live entries in place. `metrics`
//! measures the heap and `aftermath` queues work for Lisp.
use super::{Arc, Function, HashSet, Value, Vm, data, gc_mark, undo};

mod accounting;
mod aftermath;
mod compact;
mod dead;
mod mark;
mod metrics;
mod roots;
mod stress;

pub(crate) use accounting::{Accounting, Allocation, Consed};
pub(crate) use aftermath::Aftermath;
pub(crate) use dead::Dead;
pub(crate) use roots::RootFrame;
pub use metrics::HeapStats;
pub(crate) use metrics::Census;
use metrics::{Lap, Phase};
#[cfg(test)]
pub(crate) use metrics::assert_no_retention_growth;
#[cfg(test)]
pub(crate) use metrics::COLLECTION_RECORDS;
#[cfg(test)]
pub(crate) use stress::Faults;

/// What a completed mark holds, for the rest of the collection.
struct Marked {
    marking: gc_mark::Marking,
    own: gc_mark::Worker,
    doomed: Vec<Value>,
    code_marks: Vec<bool>,
    /// The payload (`data::payload_bytes`) of everything it marked.
    payload: usize,
    state: MarkState,
}

/// What a mark is for: a collection, which a key press ends while it marks
/// when `UNTIL_KEY`; or a mark alone (`Vm::mark_only`), which keeps every weak
/// entry when `KEEP_WEAK`.
#[derive(Clone, Copy)]
enum MarkFor {
    Collection { until_key: bool },
    Only { keep_weak: bool },
    /// A minor's mark: of the functions, it reads those changed since the
    /// last collection.
    Minor,
}

/// What a mark twin's mark found beside the tables' colours (`Vm::mark_only`):
/// what `check_reachable` compares a mark with.
#[cfg_attr(windows, expect(dead_code, reason = "used by Unix mark twin"))]
pub(crate) struct MarkedSet {
    pub(crate) code_marks: Vec<bool>,
    pub(crate) obarray_symbols_live: HashSet<usize>,
    pub(crate) region_marks: Vec<bool>,
    /// Weak tables the weak rounds looked through, one per table per round.
    #[cfg(test)]
    pub(crate) weak_visits: usize,
}

/// The symbols of obarrays of their own a mark keeps: those it reached, or
/// every one, to a minor, which reclaims none.
#[derive(Default, Debug, PartialEq, Eq)]
struct KeptSymbols {
    all: bool,
    reached: HashSet<usize>,
}

impl KeptSymbols {
    fn contains(&self, slot: usize) -> bool {
        self.all || self.reached.contains(&slot)
    }
    /// Keep SLOT: whether the mark has it to read now, first met.
    fn insert(&mut self, slot: usize) -> bool {
        !self.all && self.reached.insert(slot)
    }
}

/// What the coordinator gathers while marking.
#[derive(Default)]
struct MarkState {
    native_nodes: HashSet<usize>,
    /// How this mark reads shared char-table nodes (`crate::epoch`): a minor
    /// reads nodes written since the last collection; anything else reads whole.
    nodes_since: u64,
    whole: bool,
    /// Weak hash tables reached; their entries are not traced until
    /// `weak_round` (the ephemeron fixpoint) decides which survive.
    weak_tables: Vec<usize>,
    /// How many of `weak_tables` a mark that keeps every weak entry has
    /// kept: their entries are pushed once, so they need no later round.
    weak_kept: usize,
    /// Obarrays reached: each drops its removed entries of dead symbols.
    live_obarrays: Vec<usize>,
    obarray_symbols_live: KeptSymbols,
    /// Frozen regions reached (`frozen.rs`); region 0 is the executable
    /// image, always live.
    region_marks: Vec<bool>,
    /// Buffers reached whose undo list `Vm::undo_round` has yet to look at.
    undo_owners: Vec<usize>,
    /// What it decided, for once the mark can no longer be abandoned.
    undo: undo::UndoDecided,
    /// A mark that keeps every weak entry (a mark twin's) holds undo lists
    /// whole too: what it leaves unmarked must be dead while Lisp runs on,
    /// and no list is cut for it.  So does a minor's: it applies no undo
    /// edits, and the next full collection decides the lists.
    undo_strong: bool,
    /// `lambda_lists` keys whose entry is not traced yet: each is traced
    /// once, by the round that finds its list live, and those left at the
    /// fixpoint are the dead lists.
    untraced_lists: Vec<u64>,
    /// Weak tables looked through, one per table per round (`MarkedSet`).
    #[cfg(test)]
    weak_visits: usize,
    /// Buffers and node holders read (`Stress::minor_holders_read`).
    #[cfg(test)]
    holders_read: [usize; 2],
    /// Weak rounds run and `lambda_lists` entries traced (`Stress::last_mark`).
    #[cfg(test)]
    last_mark: (usize, usize),
}

/// What a freed cons or cell holds under `ROMACS_GC_VERIFY`: a primitive
/// index no table has, which no operation accepts.
pub(crate) const POISON: Value = Value(((u32::MAX as u64) << 3) | 6);

/// alloc.c:7508, the C initializer of `memory-signal-data`. Romacs has no such
/// variable, so GNU's startup.el:1738 rewrite is not observable (VM2-FR5-2).
pub(crate) const MEMORY_FULL: &str = "Memory exhausted--use M-x save-some-buffers then exit and restart Emacs";
/// Whether the mark must visit V: a heap reference, or a symbol interned in
/// an obarray of its own, the only symbols a collection reclaims. Anything
/// else the mark would pop and discard.
#[inline]
pub(crate) fn traced(v: Value, in_obarray: &[bool]) -> bool {
    match v.tag() {
        0 => v != Value::NIL,
        3..=5 => true,
        7 => v.payload() >= 1 && in_obarray.get(v.payload() - 1).copied().unwrap_or(false),
        _ => false,
    }
}
/// Whether OBJECT keeps storage whose writes no store into its entry
/// colours: buffer text and char-table nodes, each with its own record of
/// what was written since (`crate::epoch`), which a full reads of every
/// such image entry (`Vm::make_image_permanent`). A minor reads fewer
/// (`shares_nodes`).
pub(crate) fn shares_storage(object: &data::Object) -> bool {
    matches!(object, data::Object::Buffer(_) | data::Object::ByteBuffer(_)) || shares_nodes(object)
}
/// Whether OBJECT holds char-table nodes, which a table, its sub tables
/// and a keymap cursor share: a write through one of them changes what
/// the others hold, and no entry's colour shows it. A buffer's text,
/// shared with its indirect buffers, needs no such holder at a minor:
/// whichever buffer was written through is dirty, and each reads the
/// text's record of its writes then (`AnnotatedBuffer::visit_values_but`).
pub(crate) fn shares_nodes(object: &data::Object) -> bool {
    matches!(object, data::Object::CharTable(_) | data::Object::SubCharTable(_))
}
/// Charge an idle mark for the work it did between input checks.
pub(super) fn poll_after(budget: usize, mut key: impl FnMut() -> bool) -> impl FnMut(usize) -> bool {
    let mut left = budget;
    move |work| {
        left = left.saturating_sub(work);
        if left > 0 { return false; }
        left = budget;
        key()
    }
}
/// Pages of a table an idle collection reads between its looks for a key
/// press before its sweep (`Vm::fault_in_sweep`).
const FAULT_POLL: usize = 64;
/// Every Value FUNCTION's code, lazy body and pending body hold, to rewrite
/// or mark: the table's functions.
pub(crate) fn visit_function_values(function: &mut Function, f: &mut impl FnMut(&mut Value)) {
    for op in &mut function.code {
        op.visit_values(&mut |v| f(v));
    }
    for lazy in function.lazy.iter_mut().chain(&mut function.source) {
        f(&mut Arc::get_mut(lazy).expect("lazy body is private at a wait point").body);
    }
    if let Some(body) = &mut function.pending {
        body.values.iter_mut().for_each(f);
    }
}

impl Vm {
    /// The runtime's own tables of Values, roots outside every value cell:
    /// GNU's C globals and `buffer_defaults` (forwarded.rs; per-buffer
    /// values are traced with their buffer), the input streams and the key
    /// reads in progress (`command_loop/stream.rs`), and the shared empty JSON vector.
    pub(super) fn visit_runtime_tables(&mut self, visit: &mut impl FnMut(&mut Value)) {
        self.forwarded.visit_values(visit);
        self.streams_mut().visit_values(visit);
        self.reads.visit_values(visit);
        visit(&mut self.json_empty_vector);
    }
    /// The slots of the symbols the collector reclaims once unreached.
    pub(crate) fn own_symbols(&self) -> Vec<usize> {
        self.slots.iter().enumerate().filter(|(_, s)| s.home.reclaimable()).map(|(slot, _)| slot).collect()
    }
    /// Whether a Value is retained by the current mark: immediates, symbols,
    /// primitives and executable-image objects always survive; a frozen
    /// value survives iff its region is marked (REGIONS).
    fn survives(&self, symbols: &KeptSymbols, regions: &[bool], v: Value) -> bool {
        if Self::image_value(v) {
            let id = crate::frozen::region_of(v.payload());
            return id == 0 || regions.get(id).copied().unwrap_or(false);
        }
        let i = v.payload();
        match v.tag() {
            0 if v != Value::NIL => self.objects.marked(i - 1),
            3 => self.conses.marked(i),
            4 => self.closures.marked(i),
            5 => self.cells.marked(i),
            7 if v != Value::UNBOUND && !symbols.all && self.reclaimable(i - 1) => symbols.contains(i - 1),
            _ => true,
        }
    }
    /// A mark twin names entries by where they are. Ask whether they
    /// will move without consuming the request (`twin.rs`).
    pub(crate) fn will_compact(&self) -> bool {
        self.gc.stress.compacts(self.allocation.compact)
    }
    /// A collection stopped: the tables hold no marks.
    pub(crate) fn clear_marks(&mut self) {
        self.conses.clear_marks();
        self.closures.clear_marks();
        self.cells.clear_marks();
        self.objects.clear_marks();
    }
    /// Every table as a completed collection leaves it, its entries old and
    /// its log empty, without collecting: what a world image holds, since to
    /// the process that restores it the image is the old generation.
    pub(crate) fn settle_generations(&mut self) {
        self.store_pool.settle_minor();
        self.conses.settle_old();
        self.closures.settle_old();
        self.cells.settle_old();
        self.objects.settle_old();
        self.settle_writes();
    }
    /// Whether every table is as a completed collection leaves it: its
    /// entries old and clean, its log empty.
    #[cfg(test)]
    pub(crate) fn generations_settled(&self) -> bool {
        self.conses.settled() && self.closures.settled() && self.cells.settled() && self.objects.settled() && self.functions.settled() && self.slots.settled()
    }
    /// Under verify, after a collection: every entry in use is exactly old
    /// and no log holds anything, or the next collection would start from
    /// generations this one did not leave.
    fn check_settled(&self) {
        for (table, settled) in [("conses", self.conses.settled()), ("closures", self.closures.settled()), ("cells", self.cells.settled()), ("objects", self.objects.settled())] {
            assert!(settled, "a collection left {table} with a young or dirty entry, or a log");
        }
        self.check_cell_pairs();
    }
    /// Under verify: the lexical pairs' two maps agree, and name only cells
    /// in use and live conses.
    pub(super) fn check_cell_pairs(&self) {
        self.cell_pairs.check(
            |i| !self.cells.is_free(i),
            |pair| self.cons_pair(pair).is_ok() && pair.index_if(3).is_none_or(|i| i >= self.conses.len() || !self.conses.is_free(i)),
        );
    }
    /// Reset the slots of the obarray symbols OWN, those LIVE leaves out, and
    /// free them.
    fn reclaim_obarray_symbols(&mut self, own: &[usize], live: &HashSet<usize>) {
        for &slot in own.iter().filter(|slot| !live.contains(slot)) {
            self.slots.collector_reclaim_symbol(slot);
            self.symbol_names[slot].clear();
            self.symbol_names[slot].shrink_to_fit();
            if let Some(redirect) = self.variable_redirects.get_mut(slot) { *redirect = None; }
        }
    }
    /// Release grossly oversized tables and free lists, but retain modest
    /// slack for allocation.
    fn shrink_tables(&mut self) {
        let budget = accounting::table_slack(self.collection_budget().1);
        self.objects.shrink(1024, budget);
        self.conses.shrink(16384, budget);
        self.cells.shrink(1024, budget);
        self.closures.shrink(1024, budget);
    }
    /// Read every page of the tables a sweep writes, looking for a key press
    /// every `FAULT_POLL` pages: what the system swapped out while Romacs
    /// was idle comes back while an idle collection can still give way to a
    /// key, not in the sweep, which cannot. Whether no key came.
    fn fault_in_sweep(&mut self) -> bool {
        for table in 0..4 {
            let mut at = 0;
            loop {
                let (next, len) = match table {
                    0 => (self.conses.fault_in(at, FAULT_POLL, |pair| pair.0 == Value::NIL), self.conses.len()),
                    1 => (self.closures.fault_in(at, FAULT_POLL, |c| c.captures.is_empty()), self.closures.len()),
                    2 => (self.cells.fault_in(at, FAULT_POLL, |v| *v == Value::NIL), self.cells.len()),
                    _ => (self.objects.fault_in(at, FAULT_POLL, |o| matches!(o, data::Object::Free)), self.objects.len()),
                };
                if next >= len { break; }
                if self.host_key_pending() { return false; }
                at = next;
            }
        }
        true
    }
    /// Collect at a strand wait point. All externally retained Values must be in
    /// `roots`; compaction rewrites them. Never share private Values across VMs.
    /// Runtime register, global, binding and inline-cache roots are added here.
    /// With `UNTIL_KEY`, a key press queued while it marks ends it: nothing is
    /// collected, and the heap is as it was (marking writes only caches and
    /// local marks, and an undo list's cut waits for the end of the mark).
    /// Whether it collected.
    pub(super) fn collect_at_wait(&mut self, roots: &mut [Value], until_key: bool) -> bool {
        let _native = crate::stall_sample::NativeGuard::enter(crate::stall_sample::GC);
        crate::gap_probe::within(self, move || "(gc)", |vm| vm.collect_marked(roots, until_key))
    }
    fn collect_marked(&mut self, roots: &mut [Value], until_key: bool) -> bool {
        // Only a lend can suspend a raw engine. Never collect under a hold.
        debug_assert!(self.mutator_rest.suspended.len() <= self.mutator.running_engines, "suspended engines outnumber running ones");
        if !self.may_collect(0) { return false; }
        self.clear_dead_tails();
        self.release_obsolete_bodies();
        let mut lap = Lap::start();
        let before = self.heap_objects();
        self.clear_collection_caches();
        // Membership by slot, tested for every symbol and slot visited below.
        let own_symbols = self.own_symbols();
        let mut in_obarray = vec![false; self.slots.len()];
        for &slot in &own_symbols { in_obarray[slot] = true; }
        lap.lap(&mut self.gc.times, Phase::Setup);
        let n = gc_mark::threads(self.gc.stress.threads);
        let Some(mut marked) = self.mark_heap(roots, &in_obarray, MarkFor::Collection { until_key }, n, &mut lap) else { return false };
        // From here the collection changes the heap: the last point a key
        // press ends it. The pages its sweep writes come in first, while a
        // key can still end it.
        if until_key && (!self.fault_in_sweep() || self.host_key_pending()) { return false; }
        if self.gc.stress.verify && n > 1 {
            marked = self.verify_mark(&marked, n, roots, &in_obarray);
        }
        let pads = self.commit_full_mark(roots, &mut marked, before, &mut lap);
        // Both taken here, by the collection they were planted for.
        #[cfg(test)]
        let fault = std::mem::take(&mut self.gc.stress.faults.allocate);
        #[cfg(test)]
        if fault.before_scan {
            let _ = self.alloc_cons(Value::NIL, Value::NIL);
        }
        lap.lap(&mut self.gc.times, Phase::Weak);
        self.retire_unmarked(&marked, &mut lap);
        let compacting = self.gc.stress.compacts(std::mem::take(&mut self.allocation.compact));
        lap.lap(&mut self.gc.times, Phase::Census);
        if !compacting {
            self.reclaim_obarray_symbols(&own_symbols, &marked.state.obarray_symbols_live.reached);
            lap.lap(&mut self.gc.times, Phase::Obarray);
            #[cfg(test)]
            if fault.before_sweep {
                let _ = self.alloc_cons(Value::NIL, Value::NIL);
            }
            self.cell_pairs.retain(|i| self.cells.marked(i));
            self.sweep_in_place(&marked.marking, marked.own, &self.whole_tables());
            self.store_pool.reclaim_dead();
            lap.lap(&mut self.gc.times, Phase::Sweep);
            self.finish_full_collection(before, &mut lap);
            return true;
        }
        // The dead with side effects end before their entries move: markers
        // leave their buffers (a sweep in place finds them itself).
        let dead = marked.marking.dead_objects(self);
        self.unanchor(&dead);
        // Compaction: every live entry moves down, every reference is
        // rewritten, and no entry is left free. Past here a panic leaves the
        // references half rewritten, which nothing can undo.
        // Stress fillers go only where live objects would move past them,
        // and the image's entries never move (`Table::compaction_map`).
        self.compact_heap(roots, &own_symbols, &mut marked.state, pads);
        lap.lap(&mut self.gc.times, Phase::Rewrite);
        self.finish_full_collection(before, &mut lap);
        true
    }

    /// Apply a mark once no key can interrupt it. Queue finalizers before
    /// dropping weak references and save the stress padding for compaction.
    fn commit_full_mark(&mut self, roots: &[Value], marked: &mut Marked, before: usize, lap: &mut Lap) -> usize {
        let state = &mut marked.state;
        // Before the reference walk, which follows the lists this leaves.
        self.apply_undo_edits(std::mem::take(&mut state.undo.edits));
        if self.gc.stress.verify {
            self.check_reachable(roots, &marked.code_marks, &state.region_marks, &state.obarray_symbols_live.reached);
        }
        #[cfg(test)]
        { self.gc.stress.last_mark = state.last_mark; }
        lap.lap(&mut self.gc.times, Phase::Mark);
        self.gc.marked_payload = marked.payload;
        self.settle_cell_pairs(None);
        self.gc.times.entries = [self.conses.len(), self.closures.len(), self.cells.len(), self.objects.len()];
        self.aftermath.doom(false, &marked.doomed);
        self.gc.stats.allocations += before.saturating_sub(self.gc.retained) as u64;
        let pads = self.gc.stress.take_pads();
        let untraced_lists = std::mem::take(&mut state.untraced_lists);
        self.drop_weak(&state.weak_tables, untraced_lists, &state.obarray_symbols_live, &state.region_marks);
        pads
    }

    fn retire_unmarked(&mut self, marked: &Marked, lap: &mut Lap) {
        let Marked { code_marks, state, .. } = marked;
        for program in self.programs_mut() {
            program.retire_code(code_marks);
        }
        self.request_code.retire_unmarked(&mut self.functions, code_marks);
        lap.lap(&mut self.gc.times, Phase::Retire);
        // The code this collection traced, for the next one's pacing.
        self.gc.code = code_marks.iter().zip(&self.functions).filter(|&(&live, _)| live).map(|(_, f)| f.code.len()).sum::<usize>()
            + self.retained_lowered_code();
        // An active engine pins all code. Parked turns name only their own
        // roots, so a full collection between requests pays the code debt.
        if self.mutator.stack.at_rest() {
            self.request_code.reset_count();
        }
        // Unmarked regions go now: no surviving value names one, and no weak
        // entry into one is left (swept above), so their ids can be reused.
        self.regions.sweep(&state.region_marks);
        self.allocation.collect_full = false;
        for &i in &state.live_obarrays {
            if let data::Object::Obarray(t) = &mut self.objects.collector_entries_mut()[i] {
                t.reclaim_removed(&state.obarray_symbols_live.reached);
            }
        }
    }

    fn finish_full_collection(&mut self, before: usize, lap: &mut Lap) {
        self.shrink_tables();
        lap.lap(&mut self.gc.times, Phase::Shrink);
        self.settle_collection(before);
        lap.lap(&mut self.gc.times, Phase::Settle);
        if self.gc.stress.verify { self.check_settled(); }
    }

    /// A lexical pair's cell takes its value, which marking only read.
    /// In a minor, only new pairs and old conses stored into can differ
    /// from their cells. The latter include direct Lisp `setcdr` writes.
    fn settle_cell_pairs(&mut self, changed: Option<&[Value]>) {
        let mut pairs = Vec::new();
        let mut record = |(i, pair)| {
            if self.cells.marked(i) {
                pairs.push((i, self.cons_pair(pair).expect("live lexical pair").1));
            }
        };
        match changed {
            None => self.cell_pairs.iter().for_each(record),
            Some(conses) => for &pair in conses {
                if let Some(i) = self.cell_pairs.cell_of(pair) { record((i, pair)); }
            },
        }
        for (i, value) in pairs {
            self.cells.collector_entries_mut()[i] = value;
            // An edge into the image no store recorded.
            self.cells.remember(i);
        }
    }
    /// What a completed mark drops before anything is freed: the weak
    /// references to what it did not reach, SYMBOLS and REGIONS being the
    /// obarray symbols and frozen regions it kept.
    fn drop_weak(&mut self, weak_tables: &[usize], untraced_lists: Vec<u64>, symbols: &KeptSymbols, regions: &[bool]) {
        // A throw's no-catch mark is weak: an error object nothing else
        // reaches is carried by no escape, so its mark goes.
        let thrown = std::mem::take(&mut self.mutator.thrown_no_catch);
        self.mutator.thrown_no_catch = thrown
            .into_iter()
            .filter(|&object| self.survives(symbols, regions, object))
            .collect();
        let mut turns = std::mem::take(&mut self.owner_turns);
        for turn in turns.all_mut() {
            turn.mutator.thrown_no_catch.retain(|&object| self.survives(symbols, regions, object));
        }
        self.owner_turns = turns;
        // GNU `sweep_weak_table (h, true)`: drop entries the rule rejects
        // before forwarding, which asserts that every rewritten Value is live.
        for &t in weak_tables {
            let dead: Vec<_> = match &self.objects[t] {
                data::Object::HashTable(table) => table
                    .entries()
                    .filter(|&(_, key, value)| {
                        !(self.survives(symbols, regions, key)
                          && self.survives(symbols, regions, value))
                    })
                    .map(|(slot, _, _)| slot)
                    .collect(),
                _ => unreachable!("weak table index"),
            };
            if let data::Object::HashTable(table) = &mut self.objects.collector_entries_mut()[t] {
                for slot in dead {
                    table.sweep(slot);
                }
                table.compact_local_bindings();
            }
        }
        // A cache entry goes when what it is keyed by dies: a list's
        // compiled closure with the list (`weak_round`).
        for list in untraced_lists { self.lambda_lists.remove(&list); }
    }
    /// The dead markers of DEAD leave their buffers.
    fn unanchor(&mut self, dead: &Dead) {
        for i in dead.iter() {
            if let data::Object::Marker(m) = &self.objects[i] && let Some(anchor) = m.anchor {
                let buffer = m.buffer;
                let Ok(index) = buffer.index(0) else { continue };
                match self.objects.collector_entries_mut().get_mut(index.saturating_sub(1)) {
                    Some(data::Object::Buffer(b)) => { let _ = crate::text::apply_store_marker(b.store_mut(), anchor, None); }
                    Some(data::Object::ByteBuffer(b)) => { let _ = crate::text::apply_store_marker(b.store_mut(), anchor, None); }
                    _ => {}
                }
            }
        }
    }
    /// Every table as one run, what a full sweeps.
    fn whole_tables(&self) -> [Vec<std::ops::Range<usize>>; 4] {
        [self.conses.whole(), self.closures.whole(), self.cells.whole(), self.objects.whole()]
    }
    /// Free in place what MARKING left unmarked in the tables' RUNS, a
    /// full's each whole, a minor's set cards: every survivor is left old
    /// and clean, and the logs empty.
    fn sweep_in_place(&mut self, marking: &gc_mark::Marking, mut own: gc_mark::Worker, runs: &[Vec<std::ops::Range<usize>>; 4]) {
        let verify = self.gc.stress.verify;
        own.keep_strings(self.string_pool_room());
        let gc_mark::Swept { tables: swept, dead } = marking.sweep(self, &mut own, runs);
        // The dead with side effects, still where they were, end here, on
        // this thread, before the books may cut a table's dead tail: markers
        // leave their buffers, the referrers index lets them go, and the
        // rest are dropped. (A panic in the sweep leaves them so, free and
        // anchored; the VM is used again only after `promote_all`.)
        self.unanchor(&dead);
        if let Some(referrers) = &mut self.referrers { referrers.forget(dead.iter(), &self.objects); }
        for i in dead.iter() {
            self.objects.collector_entries_mut()[i] = data::Object::Free;
        }
        self.conses.swept(swept[0], verify, &runs[0]);
        self.closures.swept(swept[1], verify, &runs[1]);
        self.cells.swept(swept[2], verify, &runs[2]);
        self.objects.swept(swept[3], verify, &runs[3]);
        let kept = own.kept_strings();
        self.keep_strings(kept);
        marking.finish(own);
        #[cfg(test)]
        { self.gc.stress.buried += marking.buried.load(std::sync::atomic::Ordering::Acquire); }
    }
    /// A minor collection: what was made since the last collection and is
    /// no longer reached is freed, and nothing old is read but what may name
    /// the young. To its mark every old entry counts as reached
    /// (`Table::raw`), so the mark, the weak rounds and the sweep are a full
    /// collection's over the young alone. Read again, whatever their age: the entries stored into since
    /// the last collection; every buffer and char table, for the text
    /// properties and nodes written since, which no entry's colour records
    /// (`crate::epoch`); the symbol slots written since (`Slots`), those of
    /// obarrays of their own included; the functions changed since
    /// (`Functions`), new lexical pairs, replacements in the lambda cache and the other roots.
    /// Nothing a full reclaims beside
    /// table entries and the regions attached since goes: no code is retired, no older
    /// region, obarray symbol or local binding freed, and nothing moves (a table's dead tail stays,
    /// for the next young: a full cuts it). Like a full it has spare programs forget their
    /// lowered code first. With a log or the functions' record lost, it
    /// promotes everything instead.
    /// Whether it collected.
    pub(crate) fn collect_minor(&mut self, roots: &[Value]) -> bool {
        let _native = crate::stall_sample::NativeGuard::enter(crate::stall_sample::GC);
        crate::gap_probe::within(self, move || "(gc minor)", |vm| vm.collect_minor_probed(roots))
    }
    fn collect_minor_probed(&mut self, roots: &[Value]) -> bool {
        if !self.may_collect(0) {
            return false;
        }
        if [self.conses.log_lost(), self.closures.log_lost(), self.cells.log_lost(), self.objects.log_lost(), self.functions.changed().is_none()].contains(&true) {
            // Counted as a collection: idle registers end clear, as after any.
            self.clear_dead_tails();
            self.promote_all();
        } else {
            self.minor(roots);
        }
        self.gc.stats.collections += 1;
        true
    }
    /// Promote all: every entry in use becomes old and clean, and every
    /// record of what changed since the last collection is emptied (the put
    /// logs, the functions changed, the slot cards, the epoch that text and
    /// char-table storage is stamped against). Nothing is freed, doomed or
    /// dropped. With no young entry left no old one names a young one, so
    /// it is sound wherever a collection may start, whatever was traced
    /// before: a minor's way to give up, the recovery of a collection a
    /// panic stopped (`restore_nesting`), and the generations' commit point
    /// for whoever needs one. A record a later slice adds is emptied here,
    /// or in what this calls.
    pub(crate) fn promote_all(&mut self) {
        self.settle_generations();
        self.settle_minor();
    }
    /// `collect_minor`, once it is known to run. One that a panic stops
    /// has made old entries young, and may have swept part of a table: the
    /// VM is used again only through `Vm::catching`, which promotes all.
    fn minor(&mut self, roots: &[Value]) {
        self.clear_dead_tails();
        let mut lap = Lap::start();
        self.clear_collection_caches();
        if self.gc.stress.verify {
            self.conses.check_cards("cons");
            self.closures.check_cards("closure");
            self.cells.check_cards("cell");
            self.objects.check_cards("object");
        }
        let mut again: Vec<Value> = roots.to_vec();
        // The set cards, found once: what is read again and swept.
        let runs = [self.conses.touched(), self.closures.touched(), self.cells.touched(), self.objects.touched()];
        let start = again.len();
        again.extend(self.conses.read_again(&runs[0]).into_iter().map(|i| Value::reference(i, 3)));
        // A new mapping, even of an old clean cell, roots its pair for
        // this minor. Keep it even if the young cell itself dies.
        again.extend(self.cell_pairs.added());
        let changed_conses = start..again.len();
        again.extend(self.closures.read_again(&runs[1]).into_iter().map(|i| Value::reference(i, 4)));
        again.extend(self.cells.read_again(&runs[2]).into_iter().map(|i| Value::reference(i, 5)));
        let objects = self.objects.read_again(&runs[3]);
        // Old, and marked as the young are: what they hold is no growth.
        let old_payload: usize = objects.iter().map(|&i| data::payload_bytes(&self.objects[i])).sum();
        again.extend(objects.into_iter().map(|i| Value::reference(i + 1, 0)));
        for table in [self.conses.logged(), self.closures.logged(), self.cells.logged(), self.objects.logged()] {
            again.extend_from_slice(table);
        }
        // No symbol is reclaimed: those of obarrays of their own are roots
        // like the rest, read with their names by the slots' cards.
        #[cfg(test)]
        assert!(!std::mem::take(&mut self.gc.stress.faults.minor_panics), "a planted fault");
        // Setup is the old marked and what is read again gathered; Roots and
        // Mark as a full's; Weak, all that is dropped; then the sweep.
        lap.lap(&mut self.gc.times, Phase::Setup);
        let Some(marked) = self.mark_heap(&again, &[], MarkFor::Minor, 1, &mut lap) else { unreachable!("no key ends a minor") };
        lap.lap(&mut self.gc.times, Phase::Mark);
        if self.gc.stress.verify {
            self.check_minor(roots, &marked.state.region_marks);
        }
        let Marked { marking, own, doomed, payload: marked_payload, state, .. } = marked;
        #[cfg(test)]
        { self.gc.stress.minor_holders_read = state.holders_read; }
        let MarkState { weak_tables, untraced_lists, obarray_symbols_live: symbols, region_marks: regions, .. } = state;
        self.settle_cell_pairs(Some(&again[changed_conses]));
        self.cell_pairs.retain_added(|i| self.cells.marked(i));
        self.aftermath.doom(true, &doomed);
        self.drop_weak(&weak_tables, untraced_lists, &symbols, &regions);
        // No weak entry into a young region is left (above).
        self.regions.sweep_young(&regions);
        lap.lap(&mut self.gc.times, Phase::Weak);
        self.gc.times.entries = [self.conses.len(), self.closures.len(), self.cells.len(), self.objects.len()];
        self.sweep_in_place(&marking, own, &runs);
        self.gc.retain_young_payload(marked_payload, old_payload);
        lap.lap(&mut self.gc.times, Phase::Sweep);
        self.gc.times.marked = self.live_counts();
        if self.gc.stress.verify { self.check_settled(); }
        self.settle_minor();
    }
    /// Every promotion clears the code and symbol write sets and commits
    /// the epoch used by text and shared char-table storage.
    fn settle_writes(&mut self) {
        self.cell_pairs.settle();
        self.aftermath.settle();
        self.lambda_list_writes = HashSet::default();
        self.functions.settle();
        self.slots.settle();
        self.allocation.since = crate::epoch::commit_point();
    }
    /// Start a new nursery. The last full collection remains the baseline
    /// so promoted objects count toward the next full.
    fn settle_minor(&mut self) {
        // A forced collection is over (a full's takes its fillers with it).
        self.gc.stress.shift = false;
        // What a minor did not free, or a promote-all kept, is old now.
        self.regions.age();
        self.gc.promote_payload();
        self.store_pool.settle_minor();
        self.settle_writes();
        self.allocation.collected();
    }
    /// Settle a full collection that found BEFORE objects.
    fn settle_collection(&mut self, before: usize) {
        self.settle_writes();
        self.gc.settle_full(self.heap_objects());
        self.allocation.collected();
        if self.gc.job_budget.is_some() { self.gc.measure_retained_payload(&self.objects); }
        // The one place a job child's growth is measured, whatever asked for
        // the collection: past its budget it ends now, natively, and its
        // spawner replies for the job (VM2-ISOLATE-MEMORY).
        if self.gc.job_over_budget() { crate::isolate::job_memory_exit(); }
        self.gc.stats.reclaimed += before.saturating_sub(self.gc.retained) as u64;
        self.gc.stats.collections += 1;
        self.gc.times.marked = self.live_counts();
    }
    /// What a collection drops before it marks, and a mark twin's parent
    /// before it forks (phoenix M1): the caches that name objects by value
    /// without rooting them, so none still names one the mark finds dead.
    pub(crate) fn clear_collection_caches(&mut self) {
        // Buffers move (`Places`).
        self.forwarded.collection_epoch = self.forwarded.collection_epoch.wrapping_add(1);
        self.forget_fzf();
        self.mutator.resolved_buffer = None;
        // Patterns kept for a table name it by a Value this may move.
        self.forget_table_bound_patterns();
        // A view's rows are the Values of its table's entries.
        self.flat_tables.forget();
        // Finished nested runs' programs are caches: relowering what is used
        // again costs less than tracing, retiring and forwarding every copy.
        for program in &mut self.mutator_rest.spare_programs {
            program.forget_code();
        }
        for turn in self.owner_turns.all_mut() {
            turn.mutator.resolved_buffer = None;
            turn.rest.regexp_cache = crate::regexp::PatternCache::default();
            for program in &mut turn.rest.spare_programs { program.forget_code(); }
        }
        for rest in &mut self.owner_turns.spare {
            rest.regexp_cache = crate::regexp::PatternCache::default();
            for program in &mut rest.spare_programs { program.forget_code(); }
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod catching_tests;
#[cfg(test)]
mod side_table_tests;
