//! Heap measurements, collection records and phase timings.
use super::{Accounting, accounting};
use crate::{Closure, HashSet, Slot, Value, Vm, annotations, bytes, char_table, data, gc_mark, slots::Slots, table::Table};

#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub struct HeapStats {
    pub collections: u64,
    pub allocations: u64,
    pub reclaimed: u64,
    pub live_objects: usize,
    pub live_bytes: usize,
    pub capacity_bytes: usize,
    /// Wall time spent collecting, every collection included (GNU's
    /// `gc-elapsed` reports it).
    pub elapsed_ns: u64,
}

impl Accounting {
    /// Measure the payload the heap holds now, for `job_live`: a zygote's
    /// baseline, a child's after each collection. One pass over the objects.
    pub(crate) fn measure_retained_payload(&mut self, objects: &Table<data::Object>) {
        self.retained_payload = objects.iter().map(crate::data::payload_bytes).sum();
    }
}

/// Bytes in the live slots of each table, in `GcTimes::marked` order.
fn table_bytes([conses, closures, cells, objects]: [usize; 4]) -> usize {
    conses * size_of::<(Value, Value)>() + cells * size_of::<Value>()
        + closures * size_of::<Closure>() + objects * size_of::<data::Object>()
}

/// Storage held outside the table entries, used and reserved.
fn payload_bytes(closures: &Table<Closure>, objects: &Table<data::Object>) -> (usize, usize) {
    let (mut live, mut capacity) = (0, 0);
    for c in closures {
        live += (c.captures.len() + c.metadata.len()) * size_of::<Value>();
        capacity += (c.captures.capacity() + c.metadata.capacity()) * size_of::<Value>();
    }
    // Count nodes shared by tables and suspended cursors once per measurement.
    let mut nodes = HashSet::default();
    let mut measure = |spare| {
        nodes.clear();
        objects.iter().map(|o| object_storage_bytes(o, spare, &mut nodes)).sum::<usize>()
    };
    (live + measure(false), capacity + measure(true))
}

fn object_storage_bytes(o: &data::Object, capacity: bool, native_nodes: &mut HashSet<usize>) -> usize {
    match o {
        data::Object::Float(_) | data::Object::Finalizer(_) | data::Object::SymbolWithPos(..) | data::Object::Backing(_) | data::Object::Free => 0,
        data::Object::Bignum(n) => size_of_val(n.limbs()),
        data::Object::Window(w) => w.storage_bytes(),
        data::Object::Frame(f) => f.storage_bytes(),
        data::Object::Terminal(t) => t.storage_bytes(),
        data::Object::WindowConfiguration(c) => c.storage_bytes(),
        data::Object::Sqlite(h) => h.storage_bytes(),
        data::Object::Treesit(t) => t.storage_bytes(),
        data::Object::Process(p) => p.storage_bytes(),
        data::Object::String(v) | data::Object::RawString(v) => v.storage_bytes(capacity),
        data::Object::Bytes(v) => if capacity { v.capacity() } else { v.len() },
        data::Object::FileChunks(piece) => piece.storage_bytes(capacity),
        data::Object::BoolVector(v) => size_of::<data::BoolVector>() + if capacity { v.bytes.capacity() } else { v.bytes.len() },
        data::Object::ByteBuffer(b) => size_of::<bytes::ByteBuffer>() + b.storage_bytes(capacity),
        data::Object::Marker(_) => size_of::<annotations::Marker>(),
        data::Object::Overlay(o) => size_of::<annotations::Overlay>() + (if capacity { o.properties.capacity() } else { o.properties.len() }) * size_of::<(Value, Value)>(),
        data::Object::Vector(v) | data::Object::Record(v) => (if capacity { v.capacity() } else { v.len() }) * size_of::<Value>(),
        data::Object::CharTable(t) => t.storage_bytes_seen(capacity, native_nodes),
        data::Object::SubCharTable(node) => char_table::CharTableNode::storage_bytes(node, capacity, native_nodes),
        data::Object::Buffer(t) => size_of::<annotations::AnnotatedBuffer>() + t.storage_bytes(capacity),
        data::Object::SyntaxTable(t) => size_of_val(t) + t.len() * size_of::<(u32, romacs_regex::SyntaxClass)>(),
        data::Object::HashTable(t) => t.storage_bytes(capacity),
        data::Object::Obarray(t) => t.storage_bytes(capacity),
    }
}

/// Records a session keeps between its usage log's writes: at one a minute
/// or so, this holds a burst; past it collections are only counted.
pub(crate) const COLLECTION_RECORDS: usize = 256;

/// Why a collection ran. The requests can overlap, so the log reports
/// them in priority order (`CollectionRecord::kind`).
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(super) struct Trigger {
    /// Idle collection that finished without yielding to a key.
    idle: bool,
    /// Asked for by `garbage-collect` or the host.
    explicit: bool,
    /// A minor: only what was made since the last collection could go.
    pub(super) minor: bool,
}

/// A finished collection, for a real pause to name itself in the usage log
/// (lisp/romacs/session/romacs-usage-log.el). MS bounds what a key or command waited.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(super) struct CollectionRecord {
    pub(super) trigger: Trigger,
    /// Its pause in microseconds: a 120 Hz frame is 8.3 ms.
    us: u32,
    /// The command it ran in or at the end of, "anonymous" for a closure: a
    /// key ended the last idleness and nothing has begun another.
    command: Option<String>,
    /// Outside a command, a key press was queued when it ended.
    key: bool,
    /// In a prompt's redisplay, the host taken for the read: no key can be
    /// seen, and one pressed waits.
    redisplay: bool,
    /// When it ended, in seconds as `float-time` reads, if a clock timed it
    /// (`host::collection_clock`).
    at: Option<f64>,
    /// Private objects and their estimated size. Add the payload the last
    /// full mark summed to the table bytes, without walking the heap here.
    objects: usize,
    bytes: usize,
    /// Objects past the trigger at collection start (`collection_budget`).
    /// A minor counts bytes past `MINOR_BYTES` in 16-byte conses. A full
    /// counts objects plus payload. A lowered trigger or a released hold
    /// can push this high even when the poll ran promptly.
    pub(super) late: f64,
}

/// The collections since `Vm::take_collections`, at most `COLLECTION_RECORDS`.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct CollectionLog {
    pub(super) records: Vec<CollectionRecord>,
    /// Collections past the limit.
    dropped: u64,
    /// The running collection was asked for.
    pub(crate) explicit: bool,
}

impl CollectionLog {
    /// Consume the request even when the log is full. A dropped record
    /// needs no look at the command, host input or clock.
    fn begin(&mut self, elapsed_ns: Option<u64>, idle: bool, minor: bool, late: f64) -> Option<CollectionRecord> {
        let explicit = std::mem::take(&mut self.explicit);
        if self.records.len() >= COLLECTION_RECORDS {
            self.dropped += 1;
            return None;
        }
        let us = u32::try_from(elapsed_ns.unwrap_or(0) / 1_000).unwrap_or(u32::MAX);
        let trigger = Trigger { idle, explicit, minor };
        Some(CollectionRecord { trigger, us, late, ..CollectionRecord::default() })
    }
}

impl CollectionRecord {
    fn kind(&self) -> &'static str {
        let Trigger { minor, idle, explicit } = self.trigger;
        if minor { "minor" } else if idle { "idle" } else if explicit { "explicit" } else { "automatic" }
    }
    fn met(&self) -> Option<&'static str> {
        match (&self.command, self.key, self.redisplay) {
            (Some(_), ..) => Some("command"),
            (None, true, _) => Some("key"),
            (None, false, true) => Some("redisplay"),
            (None, false, false) => None,
        }
    }
}

/// What a collection does, in order.
#[derive(Clone, Copy)]
pub(super) enum Phase { Setup, Roots, Mark, Weak, Retire, Census, Obarray, Sweep, Shrink, Settle, Rewrite }
/// The names `romacs--gc-phases' answers, by `Phase'.
pub(super) const PHASES: [&str; 11] = ["setup", "roots", "mark", "weak", "retire", "census", "obarray", "sweep", "shrink", "settle", "rewrite"];
/// Where the last completed collection's time went, in nanoseconds by
/// `Phase`: zero in a world build, whose heap never depends on a clock.
#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct GcTimes {
    ns: [u64; PHASES.len()],
    /// Entries marked, per table: conses, closures, cells, objects.
    pub(crate) marked: [usize; 4],
    /// Entries the collection found in each table.
    pub(crate) entries: [usize; 4],
    /// Image entries a full read as roots, per table (`Vm::image_roots`).
    pub(crate) remembered: [usize; 4],
}

/// A running phase clock (`GcTimes`).
pub(super) struct Lap(pub(super) Option<std::time::Instant>);
impl Lap {
    pub(super) fn start() -> Self { Self(crate::host::collection_clock()) }
    /// Charge the time since the last lap to PHASE of TIMES.
    pub(super) fn lap(&mut self, times: &mut GcTimes, phase: Phase) {
        let Some(at) = self.0 else { return };
        // HOST(Instant::now, pure): a collection's phase clock (`romacs--gc-phases'), running only once
        // `host::collection_clock' started it, which no builder does, its heap being the image
        let now = std::time::Instant::now();
        let elapsed = now - at;
        let ns = elapsed.as_secs().wrapping_mul(1_000_000_000).wrapping_add(u64::from(elapsed.subsec_nanos()));
        times.ns[phase as usize] += ns;
        self.0 = Some(now);
    }
}

/// What the objects table holds live, by `garbage-collect`'s statistics'
/// kinds: counted by a walk when they are asked for (`Vm::live_census`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Census {
    pub(crate) strings: usize,
    pub(crate) string_bytes: usize,
    pub(crate) vectors: usize,
    /// Slots of vectors and records.
    pub(crate) vector_slots: usize,
    pub(crate) vector_free: usize,
    pub(crate) floats: usize,
    pub(crate) buffers: usize,
}

/// Name, entry size, used entries and optional free entries.
type Row = (&'static str, usize, usize, Option<usize>);

impl Census {
    pub(crate) fn add(&mut self, other: &Self) {
        self.strings += other.strings;
        self.string_bytes += other.string_bytes;
        self.vectors += other.vectors;
        self.vector_slots += other.vector_slots;
        self.vector_free += other.vector_free;
        self.floats += other.floats;
        self.buffers += other.buffers;
    }

    /// Object arenas share spare storage: no typed free string/float/buffer pools.
    /// Text properties are runs in the text's store, no interval objects, so
    /// GNU's `intervals` row, which memory-report reads, counts none.
    pub(super) fn rows(self, conses: &Table<(Value, Value)>, slots: &Slots) -> [Row; 9] {
        let Census { strings, string_bytes, vectors, vector_slots, vector_free, floats, buffers } = self;
        [
            ("conses", size_of::<(Value, Value)>(), conses.live(), Some(conses.capacity() - conses.live())),
            ("symbols", size_of::<Slot>(), slots.len() - slots.free_slots().len(), Some(slots.free_slots().len())),
            ("strings", size_of::<data::Object>() + size_of::<data::LispString>(), strings, Some(0)),
            ("string-bytes", 1, string_bytes, None),
            ("vectors", size_of::<data::Object>(), vectors, None),
            ("vector-slots", size_of::<Value>(), vector_slots, Some(vector_free)),
            ("floats", size_of::<data::Object>(), floats, Some(0)),
            ("intervals", 0, 0, Some(0)),
            ("buffers", size_of::<data::Object>(), buffers, None),
        ]
    }
}

impl Vm {
    /// Heap statistics include unreachable allocations until collection.
    /// Only the object count includes the weight of frozen regions.
    pub fn heap_stats(&self) -> HeapStats {
        let mut stats = self.gc.stats;
        stats.live_objects = self.heap_objects();
        stats.allocations += (stats.live_objects - self.gc.retained) as u64;
        let (live, capacity) = payload_bytes(&self.closures, &self.objects);
        stats.live_bytes = table_bytes(self.live_counts()) + live;
        stats.capacity_bytes = self.conses.capacity_bytes() + self.cells.capacity_bytes()
            + self.closures.capacity_bytes() + self.objects.capacity_bytes() + capacity;
        stats
    }

    /// Live entries in the same order as `GcTimes::marked`.
    pub(crate) fn live_counts(&self) -> [usize; 4] {
        [self.conses.live(), self.closures.live(), self.cells.live(), self.objects.live()]
    }

    /// The live objects by kind, counted by a walk of the objects table:
    /// the image's permanent entries as they are, each other one a
    /// collection left. Right after a full, what its mark reached.
    pub(crate) fn live_census(&self) -> Census {
        let mut census = Census::default();
        for object in &self.objects { census.add(&gc_mark::census_of(object)); }
        census
    }
    /// Snapshot before constructing the result, just as GNU snapshots gcstat.
    pub(crate) fn garbage_collect_statistics(&mut self) -> Value {
        let rows = self.live_census().rows(&self.conses, &self.slots);
        let mut result = Value::NIL;
        let count = |n: usize| Value::integer(n).expect("heap count fits fixnum");
        for (name, size, used, free) in rows.into_iter().rev() {
            let tail = match free {
                Some(free) => self.list_value(&[count(size), count(used), count(free)]),
                None => self.list_value(&[count(size), count(used)]),
            };
            let symbol = self.intern(name);
            let row = self.alloc_cons(symbol, tail);
            result = self.alloc_cons(row, result);
        }
        result
    }

    /// Keep a finished collection's record, `elapsed_ns` long if a clock timed
    /// it, IDLE as in `collect_until_key`. One look at the host and one at the
    /// command variable, per collection: a key pays nothing.
    pub(crate) fn note_collection(&mut self, elapsed_ns: Option<u64>, idle: bool, minor: bool, late: f64) {
        let Some(mut record) = self.gc.collection_log.begin(elapsed_ns, idle, minor, late) else { return };
        if self.ui.idle_since.is_none() && !idle { record.command = self.command_name(); }
        record.redisplay = record.command.is_none() && self.ui.idle_since.is_some() && !self.ui.has_keyboard();
        record.key = record.command.is_none() && self.host_key_pending();
        record.at = elapsed_ns
            .and_then(|_| crate::host::clock().duration_since(std::time::UNIX_EPOCH).ok())
            .map(|since| since.as_secs_f64());
        record.objects = self.private_objects();
        record.bytes = table_bytes(self.live_counts()) + self.gc.marked_payload;
        self.gc.collection_log.records.push(record);
    }

    /// The records since the last call, emptied: (DROPPED RECORD...), each
    /// RECORD (KIND MS MET COMMAND T OBJECTS BYTES LATE), KIND `minor`, `idle`,
    /// `explicit` or `automatic`, MS a float, the pause in milliseconds to the microsecond,
    /// MET `command`, `key`, `redisplay` or nil, COMMAND a string or nil,
    /// T when it ended as `float-time` reads, or nil if nothing timed it,
    /// OBJECTS and BYTES what it left live (BYTES an estimate that does not walk),
    /// LATE a float, how far past its trigger it began (`CollectionRecord::late`).
    pub(crate) fn take_collections(&mut self) -> Value {
        let CollectionLog { records, dropped, .. } = std::mem::take(&mut self.gc.collection_log);
        let mut result = Value::NIL;
        for record in records.into_iter().rev() {
            let kind = record.kind();
            let met = record.met().map_or(Value::NIL, |name| self.intern(name));
            let command = record.command.map_or(Value::NIL, |name| self.make_lisp_string(name.into_bytes(), true));
            let kind = self.intern(kind);
            let ms = self.allocate_object(data::Object::Float(f64::from(record.us) / 1000.0));
            let at = record.at.map_or(Value::NIL, |at| self.allocate_object(data::Object::Float(at)));
            let size = |n: usize| Value::integer(i64::try_from(n).expect("a heap's size fits i64")).expect("a heap's size fits fixnum");
            let late = self.allocate_object(data::Object::Float(record.late));
            let row = self.list_value(&[kind, ms, met, command, at, size(record.objects), size(record.bytes), late]);
            result = self.alloc_cons(row, result);
        }
        self.alloc_cons(Value::integer(dropped.cast_signed()).expect("a count fits fixnum"), result)
    }

    /// The running command's name, or the last one's in the command loop's
    /// tail (`romacs--command-loop-top` has cleared the running one).
    fn command_name(&mut self) -> Option<String> {
        let mut bound = |name: &str| {
            let slot = self.names.get(name).copied()?;
            // Through the variable: `real-last-command' is keyboard-local.
            self.variable_value(slot).ok().filter(|&value| value != Value::NIL && value != Value::UNBOUND)
        };
        let binding = bound("real-this-command").or_else(|| bound("real-last-command"))?;
        Some(binding.index(7).ok().and_then(|i| self.symbol_names.get(i.saturating_sub(1)).cloned()).unwrap_or_else(|| "anonymous".into()))
    }

    /// The last completed collection: ((PHASE . SECONDS)...), then
    /// (marked CONSES CLOSURES CELLS OBJECTS) and (entries ...) likewise; then
    /// (image ...), the restored image's entries, and (remembered ...), those
    /// of them the last full read. Finally (store-pool ALLOCATED LIVE).
    pub(crate) fn gc_phases(&mut self) -> Value {
        let times = self.gc.times;
        let counts = |vm: &mut Vm, name: &str, row: [usize; 4]| {
            let list = vm.list_value(&row.map(|n| Value::integer(n).expect("a count fits fixnum")));
            let symbol = vm.intern(name);
            vm.alloc_cons(symbol, list)
        };
        let entries = counts(self, "entries", times.entries);
        let marked = counts(self, "marked", times.marked);
        let image = counts(self, "image", self.world_image.entries);
        let remembered = counts(self, "remembered", times.remembered);
        let pool_live = Value::integer(self.store_pool.live_slots()).unwrap_or(Value::NIL);
        let pool_alloc = Value::integer(self.store_pool.allocated_slots()).unwrap_or(Value::NIL);
        let pool_tail = self.list_value(&[pool_alloc, pool_live]);
        let pool_sym = self.intern("store-pool");
        let store_pool = self.alloc_cons(pool_sym, pool_tail);
        let mut result = self.list_value(&[marked, entries, image, remembered, store_pool]);
        for (name, ns) in PHASES.iter().zip(times.ns).rev() {
            let symbol = self.intern(name);
            let seconds = self.allocate_object(data::Object::Float(accounting::metric(ns) / 1e9));
            let row = self.alloc_cons(symbol, seconds);
            result = self.alloc_cons(row, result);
        }
        result
    }
}

/// What a retention probe measured at each workload size.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub struct RetentionReport {
    pub sizes: Vec<usize>,
    pub objects: Vec<usize>,
    pub bytes: Vec<usize>,
    pub collections: u64,
}

/// Run WORKLOAD at ascending SIZES. Each run must leave the same logical
/// state, so both object and byte counts must be flat after collection.
/// A growing buffer-local table once kept five objects while its storage
/// doubled twice. Conversely a fixed allocation can hide leaked objects.
#[cfg(test)]
pub fn assert_no_retention_growth(
    vm: &mut Vm,
    sizes: &[usize],
    mut workload: impl FnMut(&mut Vm, usize),
) -> RetentionReport {
    assert!(
        sizes.len() >= 3,
        "a retention probe needs at least three sizes to distinguish flat from growing, got {sizes:?}"
    );
    let before = vm.heap_stats().collections;
    let mut report = RetentionReport::default();
    for &n in sizes {
        workload(vm, n);
        vm.collect(&mut []);
        let s = vm.heap_stats();
        report.sizes.push(n);
        report.objects.push(s.live_objects);
        report.bytes.push(s.live_bytes);
        eprintln!(
            "retention size={n} collections={} objects={} bytes={} capacity={}",
            s.collections, s.live_objects, s.live_bytes, s.capacity_bytes
        );
    }
    report.collections = vm.heap_stats().collections - before;
    assert_eq!(
        report.collections,
        sizes.len() as u64,
        "each size must be measured after exactly one counted collection: {report:?}"
    );
    let flat = |v: &[usize]| v.iter().all(|x| *x == v[0]);
    assert!(
        flat(&report.objects),
        "retained OBJECTS grew with workload size -- an object leak: sizes={:?} objects={:?} bytes={:?}",
        report.sizes,
        report.objects,
        report.bytes
    );
    assert!(
        flat(&report.bytes),
        "retained BYTES grew while objects stayed flat -- a container that drops \
         entries without reclaiming storage: sizes={:?} objects={:?} bytes={:?}",
        report.sizes,
        report.objects,
        report.bytes
    );
    report
}

#[cfg(test)]
mod tests {
    use super::{COLLECTION_RECORDS, CollectionLog};

    #[test]
    fn overlapping_collection_requests_are_consumed_in_priority_order() {
        let mut log = CollectionLog::default();
        for (minor, idle, explicit, kind) in [
            (true, true, true, "minor"),
            (false, true, true, "idle"),
            (false, false, true, "explicit"),
            (false, false, false, "automatic"),
        ] {
            log.explicit = explicit;
            let record = log.begin(Some(u64::MAX), idle, minor, 0.0);
            assert_eq!(record.map(|r| (r.kind(), r.us)), Some((kind, u32::MAX)));
            assert!(!log.explicit);
        }
        log.explicit = true;
        log.records.resize_with(COLLECTION_RECORDS, Default::default);
        assert!(log.begin(None, false, false, 0.0).is_none());
        assert!(!log.explicit);
        assert_eq!(log.dropped, 1);
    }
}
