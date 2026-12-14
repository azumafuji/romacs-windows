//! GNU-compatible Lisp hash tables (`src/fns.c` at the pinned GNU revision).
//!
//! Slot model: GNU keeps entries in a `key_and_value` slot array with a LIFO
//! free list, and `maphash` walks slot indices (`DOHASH_SAFE`). Iteration
//! order and mutation during iteration are therefore functions of the slot
//! model alone, which is reproduced exactly: growth sizes, free-list order
//! and the `clrhash` reset (only when the table has entries).
//!
//! Moving collection: a key's hash may read a private heap index, which
//! compaction changes. Such entries carry a `moving` bit; the collector
//! rewrites every key and value and marks the table stale when a moving key's
//! bits change, and the bucket index is rebuilt before the next lookup.
//! Content-hashed keys (numbers, symbols, strings, trees of those) are never
//! re-hashed. Slot indices never move, so iteration order is independent of
//! collection. No borrowed `&Value` outlives a single primitive call.
use super::{Primitive, Result, Value, Vm, data, prim};
use crate::table::Stores;

mod equal;
mod keys;
mod primitives;

#[cfg(test)]
#[path = "fixnum_hash_tests.rs"]
mod fixnum_tag_tests;
#[cfg(test)]
mod slot_tests;
#[path = "hash_walk.rs"]
mod walk;
#[path = "hash_kinds.rs"]
mod kinds;
pub(super) use kinds::{Native, Test, Weakness};

#[cfg(feature = "test-hooks")]
thread_local! {
    /// Stores into declaration tables (`Vm::declaration_hash_put` and
    /// `Vm::declaration_hash_remove`) this thread's VMs made.
    static DECLARATION_STORES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
/// The stores into declaration tables this thread's VMs have made: tables
/// that are no one buffer's, so a store into one is a store every buffer
/// shares (`tests/locals_shared_stores.rs`). Only under the `test-hooks`
/// feature, which only test targets enable.
#[cfg(feature = "test-hooks")]
pub fn declaration_stores() -> u64 {
    DECLARATION_STORES.with(std::cell::Cell::get)
}
#[inline]
fn count_declaration_store() {
    #[cfg(feature = "test-hooks")]
    DECLARATION_STORES.with(|stores| stores.set(stores.get() + 1));
}

/// Marks an unused slot. `UNBOUND` is never a Lisp-visible value, and tag 7
/// is neither marked nor rewritten by the collector.
pub(super) const UNUSED: Value = Value::UNBOUND;
const END: u32 = u32::MAX;

#[inline]
fn immediate_identity_key(key: Value) -> bool {
    key.0 & 3 == 1 || symbol_identity_key(key)
}
#[inline]
fn symbol_identity_key(key: Value) -> bool {
    key.0 & 7 == 7 || key == Value::NIL || key == Value::TRUE
}

#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: hash table accessors
pub(super) struct HashTable {
    pub(super) test: Test,
    pub(super) weakness: Weakness,
    /// Private buffer-local tables can compact their unobservable slot layout.
    pub(super) local_bindings: bool,
    /// GNU `table_size`: observable through `hash-table-size` and growth.
    size: usize,
    /// Materialized slots `0..keys.len()`; slots beyond are untouched and free.
    keys: Vec<Value>,
    values: Vec<Value>,
    hashes: Vec<u64>,
    moving: Vec<bool>,
    next: Vec<u32>,
    buckets: Vec<u32>,
    /// Freed slots, most recently freed last (GNU's free-list head).
    free: Vec<u32>,
    count: usize,
    stale: bool,
}
impl HashTable {
    pub(super) fn new(test: Test, weakness: Weakness, size: usize) -> Self {
        Self {
            test,
            weakness,
            local_bindings: false,
            size,
            keys: vec![],
            values: vec![],
            hashes: vec![],
            moving: vec![],
            next: vec![],
            buckets: vec![END; 8],
            free: vec![],
            count: 0,
            stale: false,
        }
    }
    pub(super) fn new_local_bindings() -> Self {
        let mut table = Self::new(Test::Eq, Weakness::Key, 65);
        table.local_bindings = true;
        table
    }
    /// Sweeping removes edges but ordinary GNU tables retain their slot array.
    /// Only private local tables shed dead slots and capacity after collection.
    pub(super) fn compact_local_bindings(&mut self) {
        if !self.local_bindings || self.count == self.keys.len() {
            return;
        }
        let mut compact = Self::new_local_bindings();
        for (i, key, value) in self.entries() {
            compact.insert(key, value, self.hashes[i], self.moving[i]);
        }
        // Existing hashes may refer to pre-compaction buffer indices. Preserve
        // invalidation until the normal lazy rehash can recompute them.
        compact.stale = self.stale;
        *self = compact;
    }
    pub(super) fn count(&self) -> usize {
        self.count
    }
    pub(super) fn size(&self) -> usize {
        self.size
    }
    /// The free list as later inserts observe it, the slot the next one
    /// takes last. A bottom run that continues the fresh slot order, the
    /// last materialized slot down, is dropped: such a table takes the same
    /// slots as one that never materialized them. With the count it fixes
    /// where later entries iterate.
    pub(super) fn free_slots(&self) -> &[u32] {
        let len = self.keys.len();
        let fresh = self.free.iter().enumerate().take_while(|&(k, &slot)| slot as usize + k + 1 == len).count();
        &self.free[fresh..]
    }
    /// The hash slot I's lookups compare, which a key mutated since its
    /// insertion no longer has; None when it read a heap index, which a
    /// collection moves.
    pub(super) fn content_hash(&self, i: usize) -> Option<u64> {
        (!self.moving[i]).then(|| self.hashes[i])
    }
    pub(super) fn entry(&self, i: usize) -> Option<(Value, Value)> {
        let key = *self.keys.get(i)?;
        (key != UNUSED).then(|| (key, self.values[i]))
    }
    pub(super) fn entries(&self) -> impl Iterator<Item = (usize, Value, Value)> + '_ {
        self.keys
            .iter()
            .zip(&self.values)
            .enumerate()
            .filter(|(_, (k, _))| **k != UNUSED)
            .map(|(i, (k, v))| (i, *k, *v))
    }
    /// First used slot at or after `from` (one `DOHASH_SAFE` step).
    pub(super) fn next_used(&self, from: usize) -> Option<usize> {
        (from..self.keys.len()).find(|&i| self.keys[i] != UNUSED)
    }
    fn bucket(&self, hash: u64) -> usize {
        let bits = mix(hash);
        let word = usize::try_from(bits).unwrap_or_else(|_| crate::repr::low_word(bits) as usize);
        word & (self.buckets.len() - 1)
    }
    /// Head of the collision chain for `hash`; END when empty.
    fn chain(&self, hash: u64) -> u32 {
        debug_assert!(!self.stale, "hash table lookup through a stale index");
        self.buckets[self.bucket(hash)]
    }
    #[inline]
    fn identity_slot(&self, key: Value, hash: u64) -> Option<usize> {
        let mut at = self.chain(hash);
        while at != END {
            let slot = at as usize;
            if self.keys[slot] == key {
                return Some(slot);
            }
            at = self.next[slot];
        }
        None
    }
    /// Every native test handles fixnums by identity, as do `eq` and
    /// `eql` for symbols. Request the arena's barrier after the lookup.
    #[inline]
    pub(super) fn put_immediate_key<'a, const FIXNUM_KEY: bool>(
        &mut self, key: Value, value: Value, outside_image: bool,
        stores: impl FnOnce() -> Stores<'a>,
    ) -> bool {
        if self.stale || !FIXNUM_KEY && !matches!(self.test, Test::Eq | Test::Eql) {
            return false;
        }
        let found = self.identity_slot(key, key.0);
        if let Some(slot) = found
            && outside_image
            && self.weakness == Weakness::None
            && value.0 & 3 == 1
        {
            self.values[slot] = value;
        } else {
            self.put(stores(), found, key, value, key.0, false);
        }
        true
    }
    /// `puthash` after a lookup that found slot FOUND, or none. Every table
    /// tells its stores, weak ones too: a key-weak table holds its value while
    /// the key lives, so a generational collector needs the edge, and the
    /// barrier's slow path decides what a store means for the table it is in.
    #[inline]
    fn put(&mut self, mut stores: Stores<'_>, found: Option<usize>, key: Value, value: Value, hash: u64, moving: bool) {
        if let Some(slot) = found {
            stores.stored(value);
            self.values[slot] = value;
        } else {
            stores.stored(key);
            stores.stored(value);
            self.insert(key, value, hash, moving);
        }
    }
    /// GNU `hash_put` after a failed lookup, including `maybe_resize_hash_table`.
    fn insert(&mut self, key: Value, value: Value, hash: u64, moving: bool) {
        assert!(!self.stale && key != UNUSED);
        if self.free.is_empty() && self.keys.len() == self.size {
            let base = self.size.max(6);
            self.size = if self.size == 0 {
                6
            } else if base <= 64 {
                base * 4
            } else {
                base * 2
            };
        }
        let index = if let Some(slot) = self.free.pop() {
            let i = slot as usize;
            self.keys[i] = key;
            self.values[i] = value;
            self.hashes[i] = hash;
            self.moving[i] = moving;
            i
        } else {
            let i = self.keys.len();
            assert!(i < END as usize, "hash table has no free slot indices");
            self.keys.push(key);
            self.values.push(value);
            self.hashes.push(hash);
            self.moving.push(moving);
            self.next.push(END);
            i
        };
        self.count += 1;
        if self.keys.len() * 2 > self.buckets.len() {
            self.rebuild();
        } else {
            self.link(index, hash);
        }
    }

    /// Slots enter the table below END and never move. Bucket chains and
    /// the free list both store that same 32-bit slot number.
    fn slot(index: usize) -> u32 {
        debug_assert!(index < END as usize);
        crate::repr::low_word(index as u64)
    }

    fn link(&mut self, index: usize, hash: u64) {
        let bucket = self.bucket(hash);
        self.next[index] = std::mem::replace(&mut self.buckets[bucket], Self::slot(index));
    }

    /// GNU `hash_remove_from_table` for a slot found by lookup.
    fn remove(&mut self, i: usize) {
        assert!(!self.stale);
        let bucket = self.bucket(self.hashes[i]);
        let successor = self.next[i];
        let mut link = &mut self.buckets[bucket];
        while *link as usize != i {
            let previous = *link as usize;
            link = &mut self.next[previous];
        }
        *link = successor;
        self.release(i);
    }
    fn release(&mut self, i: usize) {
        self.keys[i] = UNUSED;
        self.values[i] = Value::NIL;
        self.moving[i] = false;
        self.next[i] = END;
        self.free.push(Self::slot(i));
        self.count -= 1;
    }
    /// GNU `hash_clear`: a table with no entries keeps its free-list order.
    fn clear(&mut self) {
        if self.count == 0 {
            return;
        }
        self.keys.clear();
        self.values.clear();
        self.hashes.clear();
        self.moving.clear();
        self.next.clear();
        self.free.clear();
        self.buckets = vec![END; 8];
        self.count = 0;
        self.stale = false;
    }
    /// Collector removal of a dead weak entry; the chain is rebuilt lazily.
    pub(super) fn sweep(&mut self, i: usize) {
        self.release(i);
        self.stale = true;
    }
    fn rebuild(&mut self) {
        let wanted = (self.keys.len() * 2).next_power_of_two().max(8);
        self.buckets.clear();
        self.buckets.resize(wanted, END);
        for i in 0..self.keys.len() {
            if self.keys[i] == UNUSED {
                self.next[i] = END;
            } else {
                self.link(i, self.hashes[i]);
            }
        }
    }
    /// A strong table's slots, its keys and its values in step, which the
    /// mark reads in parts; None for a weak one, whose entries the mark's
    /// rounds decide. A free slot's key is `UNUSED`.
    pub(super) fn strong_slots(&self) -> Option<(&[Value], &[Value])> {
        (self.weakness == Weakness::None).then_some((&self.keys, &self.values))
    }
    /// Strong edges. Weak tables are visited by the collector's fixpoint.
    pub(super) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        for i in 0..self.keys.len() {
            if self.keys[i] != UNUSED {
                visit(&mut self.keys[i]);
                visit(&mut self.values[i]);
            }
        }
    }
    /// Compaction forwarding. A moved index-hashed key invalidates the index.
    pub(super) fn forward(&mut self, rewrite: &mut impl FnMut(&mut Value)) {
        for i in 0..self.keys.len() {
            if self.keys[i] == UNUSED {
                continue;
            }
            let old = self.keys[i];
            rewrite(&mut self.keys[i]);
            rewrite(&mut self.values[i]);
            if self.moving[i] && self.keys[i] != old {
                self.stale = true;
            }
        }
    }
    pub(super) fn storage_bytes(&self, capacity: bool) -> usize {
        let per = 2 * size_of::<Value>() + size_of::<u64>() + size_of::<bool>() + 4;
        size_of::<Self>()
            + if capacity {
                self.keys.capacity() * per + self.buckets.capacity() * 4 + self.free.capacity() * 4
            } else {
                self.keys.len() * per + self.buckets.len() * 4 + self.free.len() * 4
            }
    }
}

/// splitmix64 finalizer, for bucket selection only. Hashes are not Lisp-visible.
fn mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}
/// Lisp-visible failures, converted to GNU-shaped signals at the boundary.
pub(super) enum HashFault {
    Error(&'static str, Option<Value>),
    Wrong(&'static str, Value),
    Arity(Primitive, usize),
    Internal(String),
    /// A polled `equal` walk its quit probe stopped (`Walk::polled`).
    Stopped,
}
type Hashed<T> = std::result::Result<T, HashFault>;

struct Lookup<T> {
    index: usize,
    found: Option<T>,
    hash: u64,
    moving: bool,
}

pub(super) fn is_hash_primitive(p: Primitive) -> bool {
    (Primitive::MakeHashTable as usize..=Primitive::HashValueAt as usize).contains(&(p as usize))
}

impl Vm {
    /// GNU's read-only error for an already checked frozen table.
    fn check_table_writable(v: Value) -> Hashed<()> {
        if Self::image_value(v) {
            return Err(HashFault::Error(crate::frozen::READ_ONLY, Some(v)));
        }
        Ok(())
    }
    /// The table V, private or frozen, for reading.
    fn table(&self, v: Value) -> Hashed<&HashTable> {
        match self.object_if(v) {
            Some(data::Object::HashTable(t)) => Ok(t),
            _ => Err(HashFault::Wrong("hash-table-p", v)),
        }
    }
    /// A table of TEST over ENTRIES, hashed by this VM: how a frozen table
    /// is built at attachment and a thawed one on its copy (`frozen.rs`).
    pub(crate) fn table_from_entries(&self, test: Test, entries: &[(Value, Value)]) -> HashTable {
        let mut table = HashTable::new(test, Weakness::None, entries.len().max(1));
        for &(key, value) in entries {
            let (hash, moving) = self.hash_key(test, key);
            table.insert(key, value, hash, moving);
        }
        table
    }
    /// Build an ordinary JSON hash table before publishing it. Its values
    /// have no older owner, so insertion into these local vectors cannot
    /// need a write barrier. An equal key keeps its slot and spelling.
    pub(super) fn table_from_json(&self, entries: &[[Value; 2]]) -> Hashed<HashTable> {
        let mut table = HashTable::new(Test::Equal, Weakness::None, entries.len());
        // Small objects fit without growing. Cap the reservation because a
        // document can mention the same key any number of times.
        let capacity = entries.len().min(8);
        table.keys.reserve_exact(capacity);
        table.values.reserve_exact(capacity);
        table.hashes.reserve_exact(capacity);
        table.moving.reserve_exact(capacity);
        table.next.reserve_exact(capacity);
        if capacity > 4 {
            table.buckets.resize(16, END);
        }
        for &[key, value] in entries {
            let (hash, moving) = self.hash_key(Test::Equal, key);
            if let Some(slot) = self.table_key_slot(&table, key, hash)? {
                table.values[slot] = value;
            } else {
                table.insert(key, value, hash, moving);
            }
        }
        Ok(table)
    }

    fn table_mut(&mut self, i: usize) -> (&mut HashTable, Stores<'_>) {
        self.objects.hash_mut(i).expect("checked hash table")
    }
    /// Compute replacement hashes while the old table is still borrowed.
    #[cold]
    fn moving_hashes(&self, t: &HashTable) -> Vec<(usize, (u64, bool))> {
        t.entries()
            .filter(|(slot, _, _)| t.moving[*slot])
            .map(|(slot, key, _)| (slot, self.hash_key(t.test, key)))
            .collect()
    }
    /// The same keys and values, in new chains: nothing is stored.
    #[cold]
    fn fresh_table(&mut self, i: usize, hashes: Vec<(usize, (u64, bool))>) {
        let (table, _) = self.table_mut(i);
        for (slot, (hash, moving)) in hashes {
            table.hashes[slot] = hash;
            table.moving[slot] = moving;
        }
        table.rebuild();
        table.stale = false;
    }
    /// Rehash TABLE if a collection left it stale, so that lookups in it
    /// are indexed again. Frozen tables never become stale.
    pub(super) fn freshen_table(&mut self, table: Value) {
        let Ok(t) = self.table(table) else { return };
        if !t.stale { return; }
        let Some(index) = table.index_if(0).and_then(|i| i.checked_sub(1)) else { return };
        if t.test == Test::Eq {
            // An `eq` hash is its key's own: rehashed in place, nothing copied.
            let (t, _) = self.table_mut(index);
            for slot in 0..t.keys.len() {
                if t.keys[slot] != UNUSED && t.moving[slot] {
                    (t.hashes[slot], t.moving[slot]) = Self::identity_hash(t.keys[slot]);
                }
            }
            t.rebuild();
            t.stale = false;
        } else {
            let hashes = self.moving_hashes(t);
            self.fresh_table(index, hashes);
        }
    }
    /// GNU `hash_find`: `eq` first, then the stored hash and the test.
    fn table_lookup<T>(
        &mut self,
        table: Value,
        key: Value,
        hit: impl FnOnce(&HashTable, usize) -> T,
    ) -> Hashed<Lookup<T>> {
        let t = self.table(table)?;
        let index = table.payload() - 1;
        let t = if t.stale {
            self.freshen_table(table);
            self.table(table)?
        } else {
            t
        };
        let (hash, moving, slot) = if matches!(t.test, Test::Eq | Test::Eql) && immediate_identity_key(key) {
            (key.0, false, t.identity_slot(key, key.0))
        } else {
            let (hash, moving) = self.hash_key(t.test, key);
            (hash, moving, self.table_key_slot(t, key, hash)?)
        };
        let found = slot.map(|slot| hit(t, slot));
        Ok(Lookup { index, found, hash, moving })
    }
    #[inline]
    fn table_key_slot(&self, table: &HashTable, key: Value, hash: u64) -> Hashed<Option<usize>> {
        let mut at = table.chain(hash);
        while at != END {
            let slot = at as usize;
            let stored = table.keys[slot];
            if key == stored || table.hashes[slot] == hash && self.keys_match(table.test, key, stored)? {
                return Ok(Some(slot));
            }
            at = table.next[slot];
        }
        Ok(None)
    }
    #[inline]
    fn hash_put(&mut self, table: Value, key: Value, value: Value) -> Hashed<Value> {
        if key.0 & 3 == 1
            && let Some(index) = table.index_if(0)
            && self.objects.put_hash_immediate_key::<true>(index.wrapping_sub(1), key, value)
        {
            return Ok(value);
        }
        self.hash_put_general(table, key, value)
    }
    #[inline(never)]
    fn hash_put_general(&mut self, table: Value, key: Value, value: Value) -> Hashed<Value> {
        // Bare in `eq` and `eql` tables while the flag is set, found by its symbol; an `equal` table keeps it, weak keys stay collectable.
        let key = if matches!(self.table(table)?.test, Test::Eq | Test::Eql) { self.sympos_bare(key) } else { key };
        if symbol_identity_key(key)
            && let Some(index) = table.index_if(0)
            && self.objects.put_hash_immediate_key::<false>(index.wrapping_sub(1), key, value)
        {
            return Ok(value);
        }
        let Lookup { index, found, hash, moving } = self.table_lookup(table, key, |_, slot| slot)?;
        Self::check_table_writable(table)?;
        let (table, stores) = self.table_mut(index);
        table.put(stores, found, key, value, hash, moving);
        Ok(value)
    }
    fn hash_remove(&mut self, table: Value, key: Value) -> Hashed<Value> {
        let Lookup { index, found, .. } = self.table_lookup(table, key, |_, slot| slot)?;
        Self::check_table_writable(table)?;
        if let Some(slot) = found {
            self.table_mut(index).0.remove(slot);
        }
        Ok(Value::NIL)
    }
    pub(super) fn hash_call(
        &mut self,
        p: Primitive,
        start: usize,
        n: usize,
        error: &mut Option<String>,
        signal: &mut Option<(Value, Value)>,
    ) -> Option<Value> {
        let fault = match self.hash_primitive(p, start, n) {
            Ok(v) => return Some(v),
            Err(fault) => fault,
        };
        match self.hash_fault_signal(fault) {
            Ok((name, condition, data)) => {
                *error = Some(name.into());
                *signal = Some((condition, data));
            }
            Err(message) => *error = Some(message),
        }
        None
    }
    /// Ordinary `Result` adapter for callers without a signal channel.
    pub(super) fn hash_primitive_result(
        &mut self,
        p: Primitive,
        start: usize,
        n: usize,
    ) -> Result<Value> {
        let (mut error, mut signal) = (None, None);
        self.hash_call(p, start, n, &mut error, &mut signal)
            .ok_or_else(|| error.unwrap_or_else(|| "hash table error".into()))
    }
    /// The `eq` table TABLE's value for KEY, read without rehashing: a
    /// table a moving collection left stale is scanned instead.
    pub(super) fn eq_hash_get(&self, table: Value, key: Value) -> Option<Value> {
        let t = self.table(table).ok()?;
        if t.stale || t.test != Test::Eq {
            return t.entries().find(|(_, k, _)| *k == key).map(|(_, _, v)| v);
        }
        t.identity_slot(key, key.0).map(|slot| t.values[slot])
    }
    pub(super) fn declaration_hash_get(
        &mut self,
        table: Value,
        key: Value,
    ) -> Result<Option<Value>> {
        self.table_lookup(table, key, |t, slot| t.values[slot])
            .map(|found| found.found)
            .map_err(|_| "hash table required".into())
    }

    pub(crate) fn completion_hash_find(&mut self, table: Value, key: Value) -> std::result::Result<Option<(Value, Value)>, prim::Fault> {
        let found = self.table_lookup(table, key, |t, slot| (t.keys[slot], t.values[slot])).map_err(|fault| match fault {
            HashFault::Wrong(predicate, value) => prim::Fault::Wrong(predicate, value),
            HashFault::Error(message, value) => match value {
                Some(value) if message == "circular-list" => prim::Fault::Circular(value),
                _ => prim::Fault::Error(message.into()),
            },
            HashFault::Internal(message) => prim::Fault::Error(message),
            HashFault::Arity(_, _) | HashFault::Stopped => unreachable!(),
        })?;
        Ok(found.found)
    }
    pub(super) fn declaration_hash_entries(&self, table: Value) -> Result<Vec<(Value, Value)>> {
        let table = self.table(table).map_err(|_| "hash table required")?;
        Ok(table.entries().map(|(_, key, value)| (key, value)).collect())
    }
    pub(super) fn declaration_hash_remove(&mut self, table: Value, key: Value) -> Result<()> {
        count_declaration_store();
        self.hash_remove(table, key).map(|_| ()).map_err(|_| "hash table required".into())
    }
    pub(super) fn declaration_hash_put(
        &mut self,
        table: Value,
        key: Value,
        value: Value,
    ) -> Result<()> {
        count_declaration_store();
        self.hash_put(table, key, value).map(|_| ()).map_err(|_| "hash table required".into())
    }
    #[inline]
    pub(crate) fn hash_get(&mut self, table: Value, key: Value, default: Value) -> Hashed<Value> {
        let found = self.table_lookup(table, key, |t, slot| t.values[slot])?;
        Ok(found.found.unwrap_or(default))
    }
}
