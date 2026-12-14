//! Counted handles for Lisp values stored inside `romacs-store`.
//!
//! `StoreVal` implements `romacs_store::Value`. Immediates (`nil`, fixnums) and
//! store-synthesized sticky key lists need no pool slot; every other Lisp
//! `Value` is deduplicated by `eq` into a slot of `StorePool`. Reference counts
//! live in an append-only `CountPool` behind an `Arc`, so `Clone` and `Drop`
//! work from any thread without touching the VM heap.
//!
//! Minor GC only traces slots added or revived since the last collection
//! (`added_since_gc`), keeping minor-GC work O(newly added) rather than O(pool
//! size). Dead slots from `added_since_gc` are reclaimed at `settle_minor`; all
//! dead slots are reclaimed at full collections before compaction rewrites live
//! values and rebuilds the `eq` table.

use crate::{HashMap, Value, Vm};
use romacs_store::{Key, PropSet, Runs, Typed};
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

/// A shared cache of unset span offsets: (generation, start, end).
// CELL(Plain): caches unset span offsets and generation only; holds no Lisp Value.
type UnsetCell = std::cell::Cell<(u64, usize, usize)>;

const CHUNK_SHIFT: u32 = 10;
const CHUNK_LEN: usize = 1 << CHUNK_SHIFT;
const CHUNK_MASK: usize = CHUNK_LEN - 1;
const MAX_CHUNKS: usize = 2048;

/// Append-only backing chunks for `CountPool`; fresh copies start empty so
/// copied handles recount themselves into the snapshot's pool.
#[derive(Debug, romacs_snapshot::Snapshot)]
struct CountChunks {
    // CELL(Plain): atomic refcounts only, holds no Lisp Value.
    chunks: Box<[OnceLock<Box<[AtomicU32; CHUNK_LEN]>>]>,
}

impl Default for CountChunks {
    fn default() -> Self {
        let chunks = (0..MAX_CHUNKS).map(|_| OnceLock::new()).collect::<Vec<_>>().into_boxed_slice();
        Self { chunks }
    }
}

/// Append-only atomic reference counts shared by all `StoreVal::Handle`s of one VM.
#[derive(Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct CountPool {
    /// A snapshot starts with zero counts; each copied `Handle` increments its
    /// slot on this shared copy so counts match live snapshot handles even when
    /// background readers hold clones of the source.
    #[snapshot(fresh)]
    inner: CountChunks,
}

impl CountPool {
    fn chunk(&self, idx: u32) -> &[AtomicU32; CHUNK_LEN] {
        let c = (idx as usize) >> CHUNK_SHIFT;
        self.inner.chunks[c].get_or_init(|| Box::new(std::array::from_fn(|_| AtomicU32::new(0))))
    }

    fn inc(&self, idx: u32) -> u32 {
        self.chunk(idx)[(idx as usize) & CHUNK_MASK].fetch_add(1, Ordering::Relaxed)
    }

    fn dec(&self, idx: u32) {
        self.chunk(idx)[(idx as usize) & CHUNK_MASK].fetch_sub(1, Ordering::Release);
    }

    pub(crate) fn load(&self, idx: u32) -> u32 {
        self.inner.chunks[(idx as usize) >> CHUNK_SHIFT]
            .get()
            .map_or(0, |c| c[(idx as usize) & CHUNK_MASK].load(Ordering::Acquire))
    }
}

/// Counted reference to one deduplicated slot of a VM's `StorePool`.
#[derive(Debug, romacs_snapshot::Snapshot)]
#[snapshot(copied = Handle::after_copy)]
pub(crate) struct Handle {
    idx: u32,
    counts: Arc<CountPool>,
}

impl Handle {
    #[inline] pub(crate) fn slot(&self) -> u32 { self.idx }
    fn after_copy(self) -> Self { self.counts.inc(self.idx); self }
}
impl Clone for Handle {
    fn clone(&self) -> Self { self.counts.inc(self.idx); Self { idx: self.idx, counts: Arc::clone(&self.counts) } }
}
impl Drop for Handle {
    fn drop(&mut self) { self.counts.dec(self.idx); }
}
impl PartialEq for Handle {
    fn eq(&self, other: &Self) -> bool { self.idx == other.idx && Arc::ptr_eq(&self.counts, &other.counts) }
}
impl Eq for Handle {}

/// A Lisp value stored in `romacs-store`.
#[derive(Clone, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum StoreVal { Nil, Int(i64), KeyList(Arc<Vec<Key>>), Handle(Handle) }

impl romacs_store::Value for StoreVal {
    fn is_nil(&self) -> bool { matches!(self, Self::Nil) }
    fn key_list(keys: &[Key]) -> Self { if keys.is_empty() { Self::Nil } else { Self::KeyList(Arc::new(keys.to_vec())) } }
    fn fixnum(n: u64) -> Self { Self::Int(n.cast_signed()) }
}

/// VM-owned pool deduplicating `eq` Lisp objects stored in `romacs-store`.
#[derive(Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct StorePool {
    /// Slot table; `Value::NIL` marks a free slot (since `nil` is inline).
    values: Vec<Value>,
    /// Deduplication map from `Value` bit pattern to pool slot index.
    by_value: HashMap<u64, u32>,
    /// Free slot indices available for reuse.
    free: Vec<u32>,
    /// Slots allocated or revived since the last collection (minor-GC roots).
    added_since_gc: Vec<u32>,
    /// Shared atomic reference counts for all handles issued by this pool.
    counts: Arc<CountPool>,
}

impl StorePool {
    /// Intern `value` into a counted `StoreVal`, deduplicating by `eq`.
    pub(crate) fn intern(&mut self, value: Value) -> StoreVal {
        if value == Value::NIL {
            return StoreVal::Nil;
        }
        if let Some(n) = value.integer_value() {
            return StoreVal::Int(n);
        }
        if let Some(&idx) = self.by_value.get(&value.0) {
            if self.counts.inc(idx) == 0 {
                self.added_since_gc.push(idx);
            }
            return StoreVal::Handle(Handle { idx, counts: Arc::clone(&self.counts) });
        }
        let idx = self.alloc_slot(value);
        self.by_value.insert(value.0, idx);
        self.counts.inc(idx);
        self.added_since_gc.push(idx);
        StoreVal::Handle(Handle { idx, counts: Arc::clone(&self.counts) })
    }

    fn alloc_slot(&mut self, value: Value) -> u32 {
        if let Some(idx) = self.free.pop() {
            self.values[idx as usize] = value;
            return idx;
        }
        let max_slots = MAX_CHUNKS * CHUNK_LEN;
        let idx = match u32::try_from(self.values.len()) {
            Ok(idx) if self.values.len() < max_slots => idx,
            _ => panic!("StorePool capacity exceeded ({max_slots} distinct objects)"),
        };
        self.values.push(value);
        idx
    }

    /// Resolve a `StoreVal` that needs no cons allocation (`None` only for `KeyList`).
    pub(crate) fn resolve_immediate(&self, val: &StoreVal) -> Option<Value> {
        match val {
            StoreVal::Nil => Some(Value::NIL),
            StoreVal::Int(n) => Value::fixnum(*n),
            StoreVal::Handle(h) => {
                debug_assert!(Arc::ptr_eq(&h.counts, &self.counts), "StoreVal resolved against another VM's pool");
                Some(self.values[h.idx as usize])
            }
            StoreVal::KeyList(_) => None,
        }
    }

    /// Resolve a VM-stored `StoreVal` back to its Lisp `Value` without mutation.
    #[inline]
    pub(crate) fn resolve(&self, val: &StoreVal) -> Value {
        match self.resolve_immediate(val) {
            Some(v) => v,
            None => unreachable!("VM buffer props hold only immediate/handle Values"),
        }
    }

    /// Trace live pool roots for minor GC (only `added_since_gc`, O(newly added)).
    pub(crate) fn mark_minor_roots(&self, out: &mut Vec<Value>) {
        for &idx in &self.added_since_gc {
            let v = self.values[idx as usize];
            if v != Value::NIL && self.counts.load(idx) > 0 {
                out.push(v);
            }
        }
    }

    /// Trace pool slots held outside `vm.objects` buffers (`counts > vm_owned`),
    /// so external handles (Rust locals, background snapshots) stay rooted while
    /// unreachable in-heap buffer cycles can be collected.
    pub(crate) fn mark_external_roots(&self, vm_owned: &[u32], out: &mut Vec<Value>) {
        for (i, &v) in (0..).zip(&self.values) {
            if v != Value::NIL && self.counts.load(i) > vm_owned.get(i as usize).copied().unwrap_or(0) {
                out.push(v);
            }
        }
    }

    /// Count handles owned by RUNS's property sets (each distinct `PropSet` `Arc`
    /// counted once via `SEEN_SETS`) into `VM_OWNED`.
    pub(crate) fn count_runs_handles(
        &self,
        runs: &Runs<PropSet<StoreVal>>,
        seen_sets: &mut crate::HashSet<usize>,
        vm_owned: &mut Vec<u32>,
    ) {
        if runs.props_is_empty() {
            return;
        }
        if vm_owned.len() < self.values.len() {
            vm_owned.resize(self.values.len(), 0);
        }
        for (_, set) in runs.iter(0..runs.len()) {
            if let Some(ptr) = set.arc_ptr()
                && seen_sets.insert(ptr)
            {
                for p in set.props() {
                    if let StoreVal::Handle(h) = &p.value {
                        vm_owned[h.slot() as usize] += 1;
                    }
                }
            }
        }
    }

    /// Trace every live property value (and uninterned keys when UNINTERNED) of
    /// RUNS during full GC or `gc_check`.
    pub(crate) fn trace_runs_props(
        &self,
        runs: &Runs<PropSet<StoreVal>>,
        uninterned: bool,
        mut push: impl FnMut(Value),
    ) {
        if runs.props_is_empty() {
            return;
        }
        let mut seen = crate::HashSet::default();
        for (_, set) in runs.iter(0..runs.len()) {
            let Some(ptr) = set.arc_ptr() else { continue };
            if !seen.insert(ptr) {
                continue;
            }
            for p in set.props() {
                if let StoreVal::Handle(h) = &p.value {
                    push(self.values[h.slot() as usize]);
                }
                if uninterned {
                    push(key_from_store(p.key).symbol());
                }
            }
        }
    }

    /// Trace all store property pools owned by a `ByteBuffer` (its main store,
    /// any held multibyte buffer, and its display mirror).
    pub(crate) fn trace_byte_buffer_props(
        &self,
        b: &crate::bytes::ByteBuffer,
        mut push: impl FnMut(Value),
    ) {
        self.trace_runs_props(b.store().props(), b.has_uninterned_key, &mut push);
        if let Some(h) = &b.held {
            self.trace_runs_props(h.store().props(), h.has_uninterned_key, &mut push);
        }
        if let Some(m) = b.shown() {
            self.trace_runs_props(m.store().props(), m.has_uninterned_key, &mut push);
        }
    }

    /// Reclaim any slot added since the last collection whose count fell to 0, O(newly added).
    pub(crate) fn settle_minor(&mut self) {
        let mut added = std::mem::take(&mut self.added_since_gc);
        for idx in added.drain(..) { self.reclaim_slot(idx); }
        self.added_since_gc = added;
    }
    /// Reclaim all slots whose reference count is 0 and clear `added_since_gc`.
    pub(crate) fn reclaim_dead(&mut self) {
        self.added_since_gc.clear();
        for i in (0..).take(self.values.len()) { self.reclaim_slot(i); }
    }
    fn reclaim_slot(&mut self, idx: u32) {
        let slot = &mut self.values[idx as usize];
        if *slot != Value::NIL && self.counts.load(idx) == 0 {
            let old = std::mem::replace(slot, Value::NIL);
            self.by_value.remove(&old.0);
            self.free.push(idx);
        }
    }
    /// Rewrite live values after compaction and rebuild the `eq` dedup map.
    pub(crate) fn rewrite(&mut self, rewrite: &mut impl FnMut(&mut Value)) {
        self.by_value.clear();
        for (i, slot) in (0..).zip(&mut self.values) {
            if *slot != Value::NIL { rewrite(slot); self.by_value.insert(slot.0, i); }
        }
    }
    pub(crate) fn allocated_slots(&self) -> usize { self.by_value.len() }
    pub(crate) fn live_slots(&self) -> usize {
        (0..).zip(&self.values).filter(|&(i, &v)| v != Value::NIL && self.counts.load(i) > 0).count()
    }
}

/// Encode a VM property key (`nil`, `t`, or symbol) bijectively into a store `Key`.
#[inline]
pub(crate) fn store_key(key: crate::properties::Key) -> Key {
    match key.symbol() {
        Value::NIL => Key(0),
        Value::TRUE => Key(1),
        symbol => {
            let Some(slot) = symbol.index_if(7).and_then(|i| u32::try_from(i).ok()?.checked_add(1)) else {
                unreachable!("property key must fit the store");
            };
            Key(slot)
        }
    }
}

/// Decode a store `Key` back into the VM property key it came from.
#[inline]
pub(crate) fn key_from_store(key: Key) -> crate::properties::Key {
    let v = match key.0 { 0 => Value::NIL, 1 => Value::TRUE, n => Value::reference(n as usize - 1, 7) };
    crate::properties::Key::of(v).unwrap_or_else(|| unreachable!("store key decodes to valid property key"))
}

/// `Plist` view over one store property run at a byte offset (`display.rs`).
pub(crate) struct StoreRunAt<'a> { set: Option<&'a PropSet<StoreVal>>, pool: &'a StorePool, end: usize }

impl<'a> StoreRunAt<'a> {
    pub(crate) fn new(store: &'a romacs_store::Buffer<StoreVal>, pool: &'a StorePool, at: usize, limit: usize) -> Self {
        match store.props_ref_at(at) {
            Some((set, run)) => Self { set: Some(set), pool, end: run.end.min(limit) },
            None => Self { set: None, pool, end: limit },
        }
    }
    #[inline] pub(crate) fn end(&self) -> usize { self.end }
}

impl crate::properties::Plist for StoreRunAt<'_> {
    fn property(&self, key: crate::properties::Key) -> Option<Value> {
        self.set?.get(store_key(key)).map(|p| self.pool.resolve(&p.value))
    }
}

/// Cached single-key reader over `Runs<PropSet<StoreVal>>` (`syntax_scan`, `regexp_syntax`).
pub(crate) struct StoreKeyReader<'a> {
    runs: &'a Runs<PropSet<StoreVal>>,
    pool: &'a StorePool,
    key: Key,
    // CELL(Passing): A reader borrowing its runs, so no collection runs while it holds the run it read.
    cached: std::cell::Cell<(usize, usize, Option<Value>)>,
    // CELL(Plain): caches unset span offsets and generation only; holds no Lisp Value.
    shared_unset: Option<(&'a UnsetCell, u64)>,
}

impl<'a> StoreKeyReader<'a> {
    pub(crate) fn new(runs: &'a Runs<PropSet<StoreVal>>, pool: &'a StorePool, key: crate::properties::Key) -> Self {
        Self::with_cache(runs, pool, key, None)
    }

    pub(crate) fn new_cached(
        runs: &'a Runs<PropSet<StoreVal>>,
        pool: &'a StorePool,
        key: crate::properties::Key,
        shared: (&'a UnsetCell, u64),
    ) -> Self {
        Self::with_cache(runs, pool, key, Some(shared))
    }

    fn with_cache(
        runs: &'a Runs<PropSet<StoreVal>>,
        pool: &'a StorePool,
        key: crate::properties::Key,
        shared_unset: Option<(&'a UnsetCell, u64)>,
    ) -> Self {
        let key = store_key(key);
        let initial = if runs.has_prop_key(key) {
            shared_unset.and_then(|(cell, generation)| {
                let (saved, start, end) = cell.get();
                (saved == generation && start < end).then_some((start, end, None))
            }).unwrap_or((0, 0, None))
        } else {
            (0, usize::MAX, None)
        };
        Self { runs, pool, key, cached: std::cell::Cell::new(initial), shared_unset }
    }

    #[inline]
    pub(crate) fn get(&self, byte: usize) -> Option<Value> {
        let (start, end, val) = self.cached.get();
        if byte >= start && byte < end { return val; }
        if self.unset_until(byte) > byte { None } else { self.cached.get().2 }
    }

    #[inline]
    pub(crate) fn unset_until(&self, byte: usize) -> usize {
        let (start, end, val) = self.cached.get();
        if byte >= start && byte < end {
            return if val.is_some() { byte } else { end };
        }
        let len = self.runs.len();
        if byte >= len {
            self.cached.set((len, usize::MAX, None));
            return usize::MAX;
        }
        let bit = romacs_store::props::key_bit(self.key);
        let exact = romacs_store::props::key_is_exact_bit(self.key);
        let keyed = |s: &PropSet<StoreVal>| exact || s.get(self.key).is_some();
        // A read behind the last stretch is a backward scan's: its stretch
        // reaches back to the key's run before it, so the next reads hit it.
        let next_unset = |until: usize| {
            let from = if byte < start { self.runs.find_last_in(0..byte, bit, keyed).map_or(0, |(r, _)| r.end) } else { byte };
            self.cached.set((from, until, None));
            if let Some((cell, epoch)) = self.shared_unset { cell.set((epoch, from, until)); }
            until
        };
        match self.runs.find_first_in(byte..len, bit, keyed) {
            None => next_unset(usize::MAX),
            Some((r, _)) if r.start > byte => next_unset(r.start),
            Some((r, set)) => {
                self.cached.set((r.start, r.end, set.get(self.key).map(|p| self.pool.resolve(&p.value))));
                byte
            }
        }
    }
}

/// Merge PAIRS under own properties on RANGE in STORE; with `OWN_WINS` own keys
/// take precedence (category defaults), else PAIRS wins on collisions (sticky inherit).
pub(crate) fn merge_sticky_props(
    store: &mut romacs_store::Buffer<StoreVal>,
    range: Range<usize>,
    pairs: &[(crate::properties::Key, StoreVal)],
    own_wins: bool,
) -> bool {
    let base_pairs: Vec<_> = pairs.iter().map(|(k, v)| (store_key(*k), v.clone(), Typed::None)).collect();
    let base_set = PropSet::from_pairs(&base_pairs);
    let mut changed = false;
    store.map_props_direct(range, |_, own| {
        let next = if own.is_empty() {
            base_set.clone()
        } else {
            let extra: Vec<_> = own
                .props()
                .iter()
                .filter(|p| own_wins || base_set.get(p.key).is_none())
                .map(|p| (p.key, p.value.clone(), p.typed.clone()))
                .collect();
            if extra.is_empty() { base_set.clone() } else { base_set.put_many(&extra) }
        };
        changed |= &next != own;
        next
    });
    changed
}

impl Vm {
    /// Whether KEY is a collectible (uninterned or private-obarray) symbol.
    #[inline]
    pub(crate) fn is_uninterned_key(&self, key: crate::properties::Key) -> bool {
        !key.is_builtin()
            && key.symbol().index_if(7).is_some_and(|slot| self.reclaimable(slot - 1))
    }

    /// Intern a Lisp value into a counted `StoreVal`.
    pub(crate) fn intern_store_val(&mut self, value: Value) -> StoreVal {
        self.store_pool.intern(value)
    }

    /// Resolve a `StoreVal` back to a Lisp `Value`, allocating a list for `KeyList`.
    #[cfg_attr(not(test), expect(dead_code, reason = "Allocating fallback for store-synthesized KeyList"))]
    pub(crate) fn resolve_store_val(&mut self, val: &StoreVal) -> Value {
        if let Some(v) = self.store_pool.resolve_immediate(val) {
            return v;
        }
        let StoreVal::KeyList(keys) = val else {
            return Value::NIL;
        };
        let mut list = Value::NIL;
        for &key in keys.iter().rev() {
            let sym = key_from_store(key).symbol();
            list = self.alloc_cons(sym, list);
        }
        list
    }
}

#[cfg(test)]
#[path = "store_val/pool_tests.rs"]
mod tests;
