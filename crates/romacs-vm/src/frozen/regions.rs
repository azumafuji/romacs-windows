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
    pub(crate) fn bytes(&self) -> std::io::Result<std::borrow::Cow<'_, [u8]>> {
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
    /// BYTES as a backing: a sealed memfd from a page up, else inline.
    pub(crate) fn new(bytes: Vec<u8>) -> std::io::Result<Self> {
        if bytes.len() >= INLINE_LIMIT {
            Ok(Backing::Sealed(Arc::new(crate::host::sealed_memfd(&bytes)?)))
        } else {
            Ok(Backing::Inline(Arc::new(bytes)))
        }
    }
}

/// The VM's frozen regions by id. Id 0 is the VM's own heap and never a
/// region, so a VM starts with that slot alone, and holds that at rest:
/// what a restored VM remakes (`romacs_snapshot::Schema::renew`).
///
/// The table grows to the most regions ever live at once and is never
/// truncated, so a sum over its slots costs every slot ever used. What
/// the attached regions add up to is kept as regions are placed and
/// removed instead: `Vm::list_limit` reads their conses on every list walk,
/// and the collector's pacing their weight at every poll.
/// Reads go through `Deref`; the table changes only here.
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
pub(crate) struct Totals {
    pub(crate) regions: usize,
    pub(crate) conses: usize,
    /// The pressure they put on the collector, in objects (`Region::weight`).
    pub(crate) weight: usize,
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
        self.collect_at = pressure::collect_at(self.totals.regions);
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

    /// The symbols a live region keeps alive are roots for the collector.
    pub(crate) fn symbols(&self, id: usize) -> &[Value] {
        self.slots.get(id).and_then(|r| r.as_deref()).map_or(&[], |r| &r.symbols)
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

    /// What the attached regions add up to, kept as regions come and go.
    pub(crate) fn totals(&self) -> Totals {
        self.totals
    }

    /// The same, summed over every slot: what `totals` keeps.
    pub(crate) fn summed(&self) -> Totals {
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
    pub(crate) symbols: Vec<Value>,
    pub(crate) root: Value,
    /// Encoded length: the pressure the region puts on the collector.
    pub(crate) bytes: usize,
    pub(crate) backing: Backing,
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

/// A decoded graph's conses and objects as values (`Vm::place`).
type Placed = (Vec<(Value, Value)>, Vec<Object>);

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
    /// V's region, if it is in one this module made.
    pub(crate) fn region(&self, v: Value) -> Option<&Region> {
        if !Self::image_value(v) { return None; }
        self.regions.get(region_of(v.payload()))?.as_deref()
    }

    pub(crate) fn frozen_object(&self, payload: usize) -> Option<&Object> {
        let id = region_of(payload);
        if id == 0 { return None; }
        self.regions.get(id)?.as_ref()?.objects.get((payload & INDEX_MASK).checked_sub(1)?)
    }

    pub(crate) fn frozen_cons(&self, payload: usize) -> Result<(Value, Value)> {
        let id = region_of(payload);
        self.regions.get(id).and_then(|r| r.as_ref()).ok_or("frozen region is not attached")?
            .conses.get(payload & INDEX_MASK).copied().ok_or_else(|| "frozen cons index out of range".into())
    }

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

    pub(crate) fn regions_empty(&self) -> bool {
        self.regions.totals().regions == 0
    }

    /// Live region ids, excluding the executable image.
    pub(crate) fn region_count(&self) -> usize {
        self.regions.totals().regions
    }

    /// The pressure every region puts on the collector (`Region::weight`).
    pub(crate) fn region_weight(&self) -> usize {
        self.regions.totals().weight
    }

    pub(crate) fn region_conses(&self) -> usize {
        self.regions.totals().conses
    }

    /// Freeze ROOT: the same value when it is a region's root already, else
    /// an immutable copy in a new region.
    pub(crate) fn freeze(&mut self, root: Value) -> std::result::Result<Value, FreezeError> {
        if root.is_frozen() && self.region(root).is_some_and(|r| r.root == root) { return Ok(root); }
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
        self.place_private(&decoded, &value).map_err(FreezeError::Failed)?;
        Ok(value(decoded.root))
    }

    /// Place DECODED's conses and objects in the private heap, appended to
    /// its arenas, VALUE resolving each edge (its conses and objects at the
    /// arenas' lengths now): a private copy, charged as one allocation.
    pub(super) fn place_private(&mut self, decoded: &Decoded, value: &dyn Fn(Edge) -> Value) -> Result<()> {
        let base = self.objects.len();
        let (conses, objects) = self.place(decoded, value)?;
        let mut tables = Vec::new();
        let mut profiled = conses.len() * size_of::<(Value, Value)>();
        let mut payload = 0;
        for (i, object) in objects.iter().enumerate() {
            if matches!(object, Object::HashTable(_)) { tables.push(i); }
            profiled += data::profiled_bytes(object);
            payload += data::payload_bytes(object);
            self.allocation.consed.count(object);
        }
        self.allocation.allocated += profiled as u64;
        self.allocation.consed.conses += conses.len() as u64;
        self.conses.extend(conses);
        self.charge_payload(payload);
        self.objects.extend(objects);
        for i in tables {
            let DecodedObject::HashTable { test, entries } = &decoded.objects[i] else { unreachable!() };
            let entries: Vec<(Value, Value)> = entries.iter().map(|&(k, v)| (value(k), value(v))).collect();
            let table = self.table_from_entries(*test, &entries);
            // Its placeholder was charged empty (above).
            let empty = match &self.objects[base + i] { Object::HashTable(t) => t.storage_bytes(false), _ => 0 };
            let filled = table.storage_bytes(false).saturating_sub(empty);
            self.allocation.allocated += filled as u64;
            self.allocation.consed.vector_cells += (filled / size_of::<Value>()) as u64;
            *self.objects.entry_mut(base + i) = Object::HashTable(Box::new(table));
        }
        Ok(())
    }

    /// Attach BACKING as a new region: its root value. Signals when every
    /// id is live. The region raises the collector's count through
    /// `region_weight`, not `Allocation::allocated`, so it asks the engine
    /// for no poll: the budget's poll bounds what it makes due.
    pub(crate) fn attach(&mut self, backing: Backing) -> Result<Value> {
        let bytes = backing.bytes().map_err(|e| e.to_string())?;
        let decoded = decode(&bytes)?;
        let length = bytes.len();
        drop(bytes);
        self.attach_decoded(&decoded, length, backing).map_err(|(Taken::Full(e) | Taken::Malformed(e))| e)
    }

    /// What a frame's BACKING is taken as (O7m §4.2): a data graph
    /// attached as a region, a code graph placed as private copies
    /// (`code.rs`); a full region table, which a later take may find room
    /// in; or malformed bytes, which no take ever reads.
    pub(crate) fn take_backing(&mut self, backing: &Backing) -> std::result::Result<Value, Taken> {
        let bytes = backing.bytes().map_err(|e| Taken::Malformed(e.to_string()))?;
        if code::is_code(&bytes) {
            return self.place_code(&Arc::new(bytes.into_owned())).map_err(Taken::Malformed);
        }
        let decoded = decode(&bytes).map_err(Taken::Malformed)?;
        let length = bytes.len();
        drop(bytes);
        self.attach_decoded(&decoded, length, backing.clone())
    }

    fn attach_decoded(&mut self, decoded: &Decoded, length: usize, backing: Backing) -> std::result::Result<Value, Taken> {
        let Some(id) = self.regions.take_id() else {
            return Err(Taken::Full(format!("Too many frozen regions {}", MAX_REGIONS - 1)));
        };
        let place = Place::Region(id);
        let symbols = self.resolve_symbols(decoded);
        let (conses, objects) = match self.place(decoded, &|edge| place.value(edge, &symbols)) {
            Ok(placed) => placed,
            Err(e) => { self.regions.give_back(id); return Err(Taken::Malformed(e)); }
        };
        let root = place.value(decoded.root, &symbols);
        self.regions.place(id, Box::new(Region { conses, objects, symbols, root, bytes: length, backing }));
        // Hash tables hash their keys with this VM's function once their keys
        // are readable, which needs the region in place.
        let tables: Vec<usize> = decoded.objects.iter().enumerate().filter(|(_, o)| matches!(o, DecodedObject::HashTable { .. })).map(|(i, _)| i).collect();
        for i in tables {
            let DecodedObject::HashTable { test, entries } = &decoded.objects[i] else { unreachable!() };
            let symbols = &self.regions[id].as_ref().expect("placed region").symbols;
            let entries: Vec<(Value, Value)> = entries.iter().map(|&(k, v)| (place.value(k, symbols), place.value(v, symbols))).collect();
            let table = self.table_from_entries(*test, &entries);
            self.regions.set_object(id, i, Object::HashTable(Box::new(table)));
        }
        if self.region_count() >= self.regions.collect_at { self.request_full_collection(); }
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
    fn place(&mut self, decoded: &Decoded, value: &dyn Fn(Edge) -> Value) -> Result<Placed> {
        let conses = decoded.conses.iter().map(|&(a, b)| (value(a), value(b))).collect();
        let mut objects = Vec::with_capacity(decoded.objects.len());
        for object in &decoded.objects {
            objects.push(match object {
                DecodedObject::String { multibyte, object, bytes, runs } => {
                    if *object {
                        let mut string = data::LispString::from_bytes(bytes.clone(), *multibyte);
                        let str_len = string.bytes().len();
                        for (from, to, values) in runs {
                            for (key, edge) in values {
                                let k = self.intern_property_key(key);
                                string.properties.put_value(str_len, *from..*to, k, value(*edge), false, &mut self.store_pool);
                            }
                        }
                        if string.is_utf8() { Object::String(Box::new(string)) } else { Object::RawString(Box::new(string)) }
                    } else {
                        Object::Bytes(bytes.clone())
                    }
                }
                DecodedObject::Vector(items) => Object::Vector(items.iter().map(|&e| value(e)).collect()),
                DecodedObject::Record(items) => Object::Record(items.iter().map(|&e| value(e)).collect()),
                DecodedObject::Float(f) => Object::Float(*f),
                DecodedObject::Bignum(bytes) => Object::Bignum(data::Bignum::from_signed_bytes_le(bytes)),
                DecodedObject::BoolVector { len, bytes } => {
                    let mut vector = data::BoolVector::new(*len, false)?;
                    vector.bytes.copy_from_slice(bytes);
                    vector.mask_padding();
                    Object::BoolVector(Box::new(vector))
                }
                DecodedObject::HashTable { test, .. } => Object::HashTable(Box::new(hash::HashTable::new(*test, hash::Weakness::None, 0))),
                DecodedObject::CharTable { purpose, default, parent, extras, runs } => {
                    let mut table = char_table::CharTable::new(value(*purpose));
                    table.initialize(extras.len(), Value::NIL)?;
                    for (slot, &e) in extras.iter().enumerate() { table.set_extra(slot, value(e)); }
                    table.set_default(value(*default));
                    table.set_parent(value(*parent));
                    for &(from, to, e) in runs { table.set_range(from, to, value(e))?; }
                    Object::CharTable(Box::new(table))
                }
            });
        }
        Ok((conses, objects))
    }

    /// The backing of a frozen value that is its region's root, or of a
    /// frozen backing (`romacs--seed-build`), for sending without a second
    /// encoding.
    pub(crate) fn frozen_backing(&self, v: Value) -> Option<Backing> {
        if let Some(Object::Backing(backing)) = self.object_if(v) {
            return Some(backing.clone());
        }
        self.region(v).filter(|r| r.root == v).map(|r| r.backing.clone())
    }
}
