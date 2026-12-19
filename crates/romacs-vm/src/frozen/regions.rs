//! Region storage, placement and collection. A decoded graph is placed
//! either in an immutable region or as a private copy in the VM's arenas.
use super::{
    Arc, Decoded, DecodedObject, Edge, FreezeError, IMAGE, INDEX_MASK, INLINE_LIMIT,
    MAX_REGIONS, Object, READ_ONLY, REGION_SHIFT, Result, Taken, Value, Vm,
    char_table, code, data, decode, hash, pressure, prim, region_of,
};
use crate::threaded;

/// The encoded bytes a region was made from, kept for forwarding.
#[derive(Clone)]
pub(crate) enum Backing {
    Inline(Arc<Vec<u8>>),
    /// A memfd sealed against writes, shrinking and growing.
    Sealed(Arc<std::fs::File>),
}

impl Backing {
    pub(super) fn bytes(&self) -> std::io::Result<std::borrow::Cow<'_, [u8]>> {
        match self {
            Backing::Inline(bytes) => Ok(std::borrow::Cow::Borrowed(bytes)),
            Backing::Sealed(file) => crate::host::read_sealed(file).map(std::borrow::Cow::Owned),
        }
    }
    pub(crate) fn len(&self) -> usize {
        match self {
            Backing::Inline(bytes) => bytes.len(),
            Backing::Sealed(file) => crate::host::file_metadata(file).ok().and_then(|m| usize::try_from(m.len()).ok()).unwrap_or(0),
        }
    }
    /// BYTES as a backing: a sealed memfd from a page up on Linux, else inline.
    pub(crate) fn new(bytes: Vec<u8>) -> std::io::Result<Self> {
        if cfg!(target_os = "linux") && bytes.len() >= INLINE_LIMIT {
            Ok(Backing::Sealed(Arc::new(crate::host::sealed_memfd(&bytes)?)))
        } else {
            Ok(Backing::Inline(Arc::new(bytes)))
        }
    }
}

/// Frozen regions by id. Slot zero is reserved for the executable image
/// and stays empty. A new or restored VM starts with that slot alone.
///
/// The table grows to the most regions ever live at once and is never
/// truncated, so a sum over its slots costs every slot ever used. What
/// the attached regions add up to is kept as regions are placed and
/// removed instead: `Vm::list_limit` reads their conses on every list walk,
/// and the collector's pacing their weight at every poll.
/// `Deref` exposes the slots for scans. Only this module writes them.
pub(crate) struct Regions {
    slots: Vec<Option<Box<Region>>>,
    totals: Totals,
    /// Ids of slots emptied by a collection, for reuse.
    free: Vec<usize>,
    /// The regions placed since the last collection, which a minor frees
    /// when it does not reach them (`Regions::sweep_young`).
    young: Vec<usize>,
    /// The live regions at which an attachment asks for a full collection.
    collect_at: usize,
}

/// What the attached regions add up to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Totals {
    pub(super) regions: usize,
    pub(super) conses: usize,
    /// The pressure they put on the collector, in objects (`Region::weight`).
    pub(super) weight: usize,
}

impl Totals {
    fn of(region: &Region) -> Self {
        Totals { regions: 1, conses: region.conses.len(), weight: region.weight() }
    }
}

impl std::ops::Add for Totals {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Totals { regions: self.regions + o.regions, conses: self.conses + o.conses, weight: self.weight + o.weight }
    }
}

impl std::ops::Sub for Totals {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Totals { regions: self.regions - o.regions, conses: self.conses - o.conses, weight: self.weight - o.weight }
    }
}

impl Default for Regions {
    fn default() -> Self {
        Self { slots: vec![None], totals: Totals::default(), free: Vec::new(), young: Vec::new(), collect_at: pressure::COLLECT_AT }
    }
}

impl Regions {
    /// An empty slot's id, a freed one first, or None when the table is full.
    fn take_id(&mut self) -> Option<usize> {
        self.free.pop().or_else(|| (self.slots.len() < MAX_REGIONS).then(|| {
            self.slots.push(None);
            self.slots.len() - 1
        }))
    }

    /// ID, taken and left empty, back for reuse.
    fn give_back(&mut self, id: usize) {
        self.free.push(id);
    }

    /// Put REGION in the empty slot ID: young until the next collection.
    fn place(&mut self, id: usize, region: Box<Region>) {
        debug_assert!(self.slots[id].is_none(), "region {id} placed over a live one");
        self.totals = self.totals + Totals::of(&region);
        self.slots[id] = Some(region);
        self.young.push(id);
        self.check();
    }

    /// Drop the region at ID, if one is there, and keep ID for reuse.
    fn release(&mut self, id: usize) {
        if let Some(region) = self.slots.get_mut(id).and_then(Option::take) {
            self.totals = self.totals - Totals::of(&region);
            self.free.push(id);
            self.check();
        }
    }

    /// The executable image always lives. A minor also keeps every
    /// region older than this collection interval.
    pub(crate) fn initial_marks(&self, minor: bool) -> Vec<bool> {
        let mut marks = vec![minor; self.slots.len()];
        marks[0] = true;
        if minor {
            for &id in &self.young { marks[id] = false; }
        }
        marks
    }

    /// Drop every unmarked region, returning its id for reuse.
    pub(crate) fn sweep(&mut self, live: &[bool]) {
        for id in (1..self.slots.len()).filter(|&id| !live.get(id).copied().unwrap_or(false)) {
            self.release(id);
        }
        self.age();
        self.collect_at = pressure::collect_at(self.live());
    }

    /// A minor read every store that could name a young region. Only a
    /// full collection can decide whether an older region is dead.
    pub(crate) fn sweep_young(&mut self, live: &[bool]) {
        for i in 0..self.young.len() {
            let id = self.young[i];
            if !live.get(id).copied().unwrap_or(false) { self.release(id); }
        }
        self.age();
    }

    /// Object indices start at one. Region zero belongs to the executable image.
    pub(crate) fn object(&self, payload: usize) -> Option<&Object> {
        let id = region_of(payload);
        if id == 0 { return None; }
        let region = self.slots.get(id)?.as_deref()?;
        region.objects.get((payload & INDEX_MASK).checked_sub(1)?)
    }

    pub(crate) fn cons_pair(&self, payload: usize) -> Result<(Value, Value)> {
        let region = self.slots.get(region_of(payload)).and_then(Option::as_deref)
            .ok_or("frozen region is not attached")?;
        region.conses.get(payload & INDEX_MASK).copied().ok_or_else(|| "frozen cons index out of range".into())
    }

    /// The symbols a live region keeps alive are roots for the collector.
    pub(crate) fn symbols(&self, id: usize) -> &[Value] {
        self.slots.get(id).and_then(|r| r.as_deref()).map_or(&[], |r| &r.symbols)
    }

    /// A region can be forwarded without re-encoding only from its root.
    fn rooted_at(&self, v: Value) -> Option<&Region> {
        if !v.is_frozen() { return None; }
        self.slots.get(region_of(v.payload()))?.as_deref().filter(|r| r.root == v)
    }

    /// The regions placed since the last collection.
    pub(crate) fn young(&self) -> &[usize] {
        &self.young
    }

    /// A collection is over: every region left is old.
    pub(crate) fn age(&mut self) {
        self.young.clear();
    }

    /// Replace object I of the region at ID: a hash table filled once its
    /// keys can be read. The region's totals do not change.
    fn set_object(&mut self, id: usize, i: usize, object: Object) {
        self.slots[id].as_mut().expect("placed region").objects[i] = object;
    }

    pub(crate) fn none_attached(&self) -> bool {
        self.live() == 0
    }

    /// Attached regions, excluding empty slots and the executable image.
    pub(super) fn live(&self) -> usize {
        self.totals.regions
    }

    /// The pressure all attached regions put on the collector (`Region::weight`).
    pub(crate) fn weight(&self) -> usize {
        self.totals.weight
    }

    pub(crate) fn conses(&self) -> usize {
        self.totals.conses
    }

    /// What the attached regions add up to, kept as regions come and go.
    #[cfg(test)]
    pub(super) fn totals(&self) -> Totals {
        self.totals
    }

    /// The same, summed over every slot: what `totals` keeps.
    pub(super) fn summed(&self) -> Totals {
        self.slots.iter().flatten().fold(Totals::default(), |t, r| t + Totals::of(r))
    }

    /// Debug builds hold the kept totals to the sum where the table
    /// changes, never where they are read.
    fn check(&self) {
        debug_assert_eq!(self.totals, self.summed(), "frozen regions' totals drifted");
    }
}

impl std::ops::Deref for Regions {
    type Target = [Option<Box<Region>>];
    fn deref(&self) -> &Self::Target {
        &self.slots
    }
}

/// A region attached to this VM: decoded once, never written again.
pub(crate) struct Region {
    pub(crate) conses: Vec<(Value, Value)>,
    pub(crate) objects: Vec<Object>,
    /// The VM's symbol for each descriptor, interned or made at attachment.
    symbols: Vec<Value>,
    root: Value,
    /// Encoded length: the pressure the region puts on the collector.
    pub(crate) bytes: usize,
    pub(super) backing: Backing,
}

impl Region {
    /// The pressure the region puts on the collector, in objects: its
    /// conses and objects, plus one per 16 encoded bytes.
    fn weight(&self) -> usize {
        self.conses.len() + self.objects.len() + self.bytes / 16
    }
}

/// A frozen value: `tag` 3 (cons) or 0 (object) in REGION at INDEX (objects
/// one-based, as private objects are).
fn frozen_value(region: usize, index: usize, tag: u64) -> Value {
    Value::reference(IMAGE | (region << REGION_SHIFT) | index, tag)
}

/// These entries can be resolved immediately, but hashing a key can read
/// the graph. Build each index only after publishing the objects.
struct PendingTable {
    index: usize,
    test: hash::Test,
    entries: Vec<(Value, Value)>,
}

struct Placed {
    conses: Vec<(Value, Value)>,
    objects: Vec<Object>,
    tables: Vec<PendingTable>,
}

/// Where decoded objects are placed: a region, or the private heap at the
/// bases its arenas had when decoding began (nothing collects meanwhile).
#[derive(Clone, Copy)]
enum Place { Region(usize), Private { conses: usize, objects: usize } }

impl Place {
    fn value(self, edge: Edge, symbols: &[Value]) -> Value {
        match (self, edge) {
            (_, Edge::Immediate(v)) => v,
            (_, Edge::Symbol(i)) => symbols[i],
            (Place::Region(id), Edge::Cons(i)) => frozen_value(id, i, 3),
            (Place::Region(id), Edge::Object(i)) => frozen_value(id, i + 1, 0),
            (Place::Private { conses, .. }, Edge::Cons(i)) => Value::reference(conses + i, 3),
            (Place::Private { objects, .. }, Edge::Object(i)) => Value::reference(objects + i + 1, 0),
            (_, Edge::Unbound) => Value::UNBOUND,
            (_, Edge::Closure(_) | Edge::Cell(_) | Edge::Subr(_)) => unreachable!("a data graph's edges parse with no code counts"),
        }
    }
}

impl Vm {
    /// GNU's `CHECK_IMPURE` error for a write to a frozen object: the signal
    /// is left pending and the text returned for the refusing primitive.
    pub(crate) fn refuse_read_only(&mut self, object: Value) -> String {
        let (condition, data) = self.read_only_signal(object);
        self.mutator.propagated_escape = Some(threaded::Escape::Signal(condition, data));
        READ_ONLY.into()
    }

    /// The same signal as a leaf's fault, for writers that return one.
    pub(crate) fn read_only_fault(&mut self, object: Value) -> prim::Fault {
        let (condition, data) = self.read_only_signal(object);
        prim::Fault::Signal(condition, data)
    }

    pub(crate) fn read_only_signal(&mut self, object: Value) -> (Value, Value) {
        let message = self.allocate_object(Object::String(Box::new(data::LispString::new(READ_ONLY))));
        let condition = self.intern("error");
        (condition, self.list_value(&[message, object]))
    }

    /// Freeze ROOT: the same value when it is a region's root already, else
    /// an immutable copy in a new region.
    pub(crate) fn freeze(&mut self, root: Value) -> std::result::Result<Value, FreezeError> {
        if self.regions.rooted_at(root).is_some() { return Ok(root); }
        if matches!(root.tag(), 1) || root == Value::NIL || root == Value::TRUE { return Ok(root); }
        let bytes = self.encode_frozen(root).map_err(FreezeError::Refused)?;
        let backing = Backing::new(bytes).map_err(|e| FreezeError::Failed(e.to_string()))?;
        self.attach(backing).map_err(FreezeError::Failed)
    }

    /// Thaw ROOT: a private, mutable copy of a frozen graph; a private value
    /// is returned as it is.
    pub(crate) fn thaw(&mut self, root: Value) -> std::result::Result<Value, FreezeError> {
        if !root.is_frozen() { return Ok(root); }
        let bytes = self.encode_frozen(root).map_err(FreezeError::Refused)?;
        let decoded = decode(&bytes).map_err(FreezeError::Failed)?;
        let symbols = self.resolve_symbols(&decoded);
        let place = Place::Private { conses: self.conses.len(), objects: self.objects.len() };
        let value = |edge: Edge| place.value(edge, &symbols);
        let root = value(decoded.root);
        self.place_private(decoded, &value).map_err(FreezeError::Failed)?;
        Ok(root)
    }

    /// Place DECODED's conses and objects in the private heap, appended to
    /// its arenas, VALUE resolving each edge (its conses and objects at the
    /// arenas' lengths now): a private copy, charged as one allocation.
    pub(super) fn place_private(&mut self, decoded: Decoded, value: &dyn Fn(Edge) -> Value) -> Result<()> {
        let base = self.objects.len();
        let Placed { conses, objects, tables } = self.place(decoded, value)?;
        let mut profiled = conses.len() * size_of::<(Value, Value)>();
        let mut payload = 0;
        self.allocation.consed.conses += conses.len() as u64;
        self.conses.extend(conses);
        for object in &objects {
            // A syntax table can inherit any char table. Its new private
            // descriptors can be watched only once their conses are in place.
            if let Object::CharTable(table) = object {
                self.watch_syntax_cons(table.default());
                for entry in table.entry_values() { self.watch_syntax_cons(entry); }
            }
            profiled += data::profiled_bytes(object);
            payload += data::payload_bytes(object);
            self.allocation.consed.count(object);
        }
        self.allocation.allocated += profiled as u64;
        self.gc.charge_payload(payload);
        self.objects.extend(objects);
        for PendingTable { index, test, entries } in tables {
            let table = self.table_from_entries(test, &entries);
            // Its placeholder was charged empty (above).
            let empty = match &self.objects[base + index] { Object::HashTable(t) => t.storage_bytes(false), _ => 0 };
            let filled = table.storage_bytes(false).saturating_sub(empty);
            self.allocation.allocated += filled as u64;
            self.allocation.consed.vector_cells += (filled / size_of::<Value>()) as u64;
            *self.objects.entry_mut(base + index) = Object::HashTable(Box::new(table));
        }
        Ok(())
    }

    /// Attach BACKING as a new region and return its root. Signals when
    /// every id is live. The collector counts the region through
    /// `Regions::weight` at the next budget poll, so the region itself
    /// needs no allocation charge or extra poll.
    pub(super) fn attach(&mut self, backing: Backing) -> Result<Value> {
        let bytes = backing.bytes().map_err(|e| e.to_string())?;
        let decoded = decode(&bytes)?;
        let length = bytes.len();
        drop(bytes);
        self.attach_decoded(decoded, length, backing).map_err(|(Taken::Full(e) | Taken::Malformed(e))| e)
    }

    /// What a frame's BACKING is taken as (O7m §4.2): a data graph
    /// attached as a region, a code graph placed as private copies
    /// (`code.rs`); a full region table, which a later take may find room
    /// in; or malformed bytes, which no take ever reads.
    pub(crate) fn take_backing(&mut self, backing: &Backing) -> std::result::Result<Value, Taken> {
        let bytes = backing.bytes().map_err(|e| Taken::Malformed(e.to_string()))?;
        if code::is_code(&bytes) {
            let bytes = match backing {
                Backing::Inline(bytes) => Arc::clone(bytes),
                Backing::Sealed(_) => Arc::new(bytes.into_owned()),
            };
            return self.place_code(&bytes).map_err(Taken::Malformed);
        }
        let decoded = decode(&bytes).map_err(Taken::Malformed)?;
        let length = bytes.len();
        drop(bytes);
        self.attach_decoded(decoded, length, backing.clone())
    }

    fn attach_decoded(&mut self, decoded: Decoded, length: usize, backing: Backing) -> std::result::Result<Value, Taken> {
        let Some(id) = self.regions.take_id() else {
            return Err(Taken::Full(format!("Too many frozen regions {}", MAX_REGIONS - 1)));
        };
        let place = Place::Region(id);
        let symbols = self.resolve_symbols(&decoded);
        let root = place.value(decoded.root, &symbols);
        let Placed { conses, objects, tables } = match self.place(decoded, &|edge| place.value(edge, &symbols)) {
            Ok(placed) => placed,
            Err(e) => { self.regions.give_back(id); return Err(Taken::Malformed(e)); }
        };
        self.regions.place(id, Box::new(Region { conses, objects, symbols, root, bytes: length, backing }));
        for PendingTable { index, test, entries } in tables {
            let table = self.table_from_entries(test, &entries);
            self.regions.set_object(id, index, Object::HashTable(Box::new(table)));
        }
        if self.regions.live() >= self.regions.collect_at { self.allocation.request_full_collection(); }
        Ok(root)
    }

    /// This VM's symbol for each of DECODED's descriptors: interned by
    /// name, or one fresh uninterned symbol per descriptor.
    fn resolve_symbols(&mut self, decoded: &Decoded) -> Vec<Value> {
        decoded.symbols.iter()
            .map(|(name, interned)| if *interned { self.named_symbol(name) } else { self.uninterned_symbol(name) })
            .collect()
    }

    /// DECODED's conses and objects as this VM's values, VALUE resolving
    /// each edge. Hash tables are placed empty: their index is built once
    /// their keys can be read.
    fn place(&mut self, decoded: Decoded, value: &dyn Fn(Edge) -> Value) -> Result<Placed> {
        // An Edge is larger than a Value. Collect from slices so the graph
        // does not retain the decoder's buffers for its entire lifetime.
        let pairs = |edges: &[(Edge, Edge)]| edges.iter().map(|&(a, b)| (value(a), value(b))).collect();
        let slots = |edges: &[Edge]| edges.iter().copied().map(value).collect();
        let conses = pairs(&decoded.conses);
        let mut objects = Vec::with_capacity(decoded.objects.len());
        let mut tables = Vec::new();
        for (index, object) in decoded.objects.into_iter().enumerate() {
            objects.push(match object {
                DecodedObject::String { object: false, bytes, .. } => Object::Bytes(bytes),
                DecodedObject::String { multibyte, bytes, runs, .. } => {
                    let mut string = data::LispString::from_bytes(bytes, multibyte);
                    let str_len = string.bytes().len();
                    for (from, to, values) in runs {
                        for (key, edge) in values {
                            let k = self.intern_property_key(&key);
                            string.properties.put_value(str_len, from..to, k, value(edge), false, &mut self.store_pool);
                        }
                    }
                    if string.is_utf8() { Object::String(Box::new(string)) } else { Object::RawString(Box::new(string)) }
                }
                DecodedObject::Vector(items) => Object::Vector(slots(&items)),
                DecodedObject::Record(items) => Object::Record(slots(&items)),
                DecodedObject::Float(f) => Object::Float(f),
                DecodedObject::Bignum(bytes) => Object::Bignum(data::Bignum::from_signed_bytes_le(&bytes)),
                DecodedObject::BoolVector { len, bytes } => {
                    let mut vector = data::BoolVector::new(len, false)?;
                    vector.bytes.copy_from_slice(&bytes);
                    vector.mask_padding();
                    Object::BoolVector(Box::new(vector))
                }
                DecodedObject::HashTable { test, entries } => {
                    tables.push(PendingTable { index, test, entries: pairs(&entries) });
                    Object::HashTable(Box::new(hash::HashTable::new(test, hash::Weakness::None, 0)))
                }
                DecodedObject::CharTable { purpose, default, parent, extras, runs } => {
                    let mut table = char_table::CharTable::new(value(purpose));
                    table.initialize(extras.len(), Value::NIL)?;
                    for (slot, e) in extras.into_iter().enumerate() { table.set_extra(slot, value(e)); }
                    table.set_default(value(default));
                    table.set_parent(value(parent));
                    for (from, to, e) in runs { table.set_range(from, to, value(e))?; }
                    Object::CharTable(Box::new(table))
                }
            });
        }
        Ok(Placed { conses, objects, tables })
    }

    /// The backing of a frozen value that is its region's root, or of a
    /// frozen backing (`romacs--seed-build`), for sending without a second
    /// encoding.
    pub(crate) fn frozen_backing(&self, v: Value) -> Option<Backing> {
        if let Some(Object::Backing(backing)) = self.object_if(v) {
            return Some(backing.clone());
        }
        self.regions.rooted_at(v).map(|r| r.backing.clone())
    }
}
