//! Heap measurements, collection records and phase timings.
use crate::{Closure, HashSet, Slot, Value, annotations, bytes, char_table, data, slots::Slots, table::Table};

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

/// Bytes in the live slots of each table, in `GcTimes::marked` order.
pub(super) fn table_bytes([conses, closures, cells, objects]: [usize; 4]) -> usize {
    conses * size_of::<(Value, Value)>() + cells * size_of::<Value>()
        + closures * size_of::<Closure>() + objects * size_of::<data::Object>()
}

/// Storage held outside the table entries, used and reserved.
pub(super) fn payload_bytes(closures: &Table<Closure>, objects: &Table<data::Object>) -> (usize, usize) {
    let (mut live, mut capacity) = (0, 0);
    for c in closures.iter() {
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

/// A finished collection, for a real pause to name itself in the usage log
/// (lisp/session/romacs-usage-log.el). MS bounds what a key or command waited.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct CollectionRecord {
    /// Idle collection that finished without yielding to a key.
    pub(crate) idle: bool,
    /// Asked for by `garbage-collect` or the host.
    pub(crate) explicit: bool,
    /// A minor: only what was made since the last collection could go.
    pub(crate) minor: bool,
    /// Its pause in microseconds: a 120 Hz frame is 8.3 ms.
    pub(crate) us: u32,
    /// The command it ran in or at the end of, "anonymous" for a closure: a
    /// key ended the last idleness and nothing has begun another.
    pub(crate) command: Option<String>,
    /// Outside a command, a key press was queued when it ended.
    pub(crate) key: bool,
    /// In a prompt's redisplay, the host taken for the read: no key can be
    /// seen, and one pressed waits.
    pub(crate) redisplay: bool,
    /// When it ended, in seconds as `float-time` reads, if a clock timed it
    /// (`host::collection_clock`).
    pub(crate) at: Option<f64>,
    /// Private objects and their estimated size. Add the payload the last
    /// full mark summed to the table bytes, without walking the heap here.
    pub(crate) objects: usize,
    pub(crate) bytes: usize,
    /// Objects past the trigger at collection start (`collection_budget`).
    /// A minor counts bytes past `MINOR_BYTES` in 16-byte conses. A full
    /// counts objects plus payload. A lowered trigger or a released hold
    /// can push this high even when the poll ran promptly.
    pub(crate) late: f64,
}

/// The collections since `Vm::take_collections`, at most `COLLECTION_RECORDS`.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct CollectionLog {
    pub(super) records: Vec<CollectionRecord>,
    /// Collections past the limit.
    pub(super) dropped: u64,
    /// The running collection was asked for.
    pub(crate) explicit: bool,
}

impl CollectionLog {
    /// Consume the request even when the log is full. A dropped record
    /// needs no look at the command, host input or clock.
    pub(super) fn begin(&mut self, elapsed_ns: Option<u64>, idle: bool, minor: bool, late: f64) -> Option<CollectionRecord> {
        let explicit = std::mem::take(&mut self.explicit);
        if self.records.len() >= COLLECTION_RECORDS {
            self.dropped += 1;
            return None;
        }
        let us = (elapsed_ns.unwrap_or(0) / 1_000).min(u64::from(u32::MAX)) as u32;
        Some(CollectionRecord { idle, explicit, minor, us, late, ..CollectionRecord::default() })
    }
}

impl CollectionRecord {
    pub(super) fn kind(&self) -> &'static str {
        if self.minor { "minor" } else if self.idle { "idle" } else if self.explicit { "explicit" } else { "automatic" }
    }
    pub(super) fn met(&self) -> Option<&'static str> {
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
pub(crate) enum Phase { Setup, Roots, Mark, Weak, Retire, Census, Obarray, Sweep, Shrink, Settle, Rewrite }
/// The names `romacs--gc-phases' answers, by `Phase'.
pub(super) const PHASES: [&str; 11] = ["setup", "roots", "mark", "weak", "retire", "census", "obarray", "sweep", "shrink", "settle", "rewrite"];
/// Where the last completed collection's time went, in nanoseconds by
/// `Phase`: zero in a world build, whose heap never depends on a clock.
#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct GcTimes {
    pub(crate) ns: [u64; PHASES.len()],
    /// Entries marked, per table: conses, closures, cells, objects.
    pub(crate) marked: [usize; 4],
    /// Entries the collection found in each table.
    pub(crate) entries: [usize; 4],
    /// Image entries a full read as roots, per table (`Vm::image_roots`).
    pub(crate) remembered: [usize; 4],
}

/// A running phase clock (`GcTimes`).
pub(crate) struct Lap(pub(crate) Option<std::time::Instant>);
impl Lap {
    pub(crate) fn start() -> Self { Self(crate::host::collection_clock()) }
    /// Charge the time since the last lap to PHASE of TIMES.
    pub(crate) fn lap(&mut self, times: &mut GcTimes, phase: Phase) {
        let Some(at) = self.0 else { return };
        // HOST(Instant::now, pure): a collection's phase clock (`romacs--gc-phases'), running only once
        // `host::collection_clock' started it, which no builder does, its heap being the image
        let now = std::time::Instant::now();
        times.ns[phase as usize] += (now - at).as_nanos() as u64;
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
