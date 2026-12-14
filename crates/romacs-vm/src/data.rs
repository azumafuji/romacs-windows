//! Strand-owned literal and sequence storage. Tag zero with a nonzero index
//! denotes an object; nil remains zero. Strings use GNU internal encoding,
//! indexed by characters rather than bytes. No global mutator or table.
use super::{Closure, Form, Result, Value, Vm, annotations, bytes, char_table, coordinates, frame, hash, obarray, threaded, window};
pub(crate) use crate::bool_vector::BoolVector;
pub(crate) use crate::numbers::bignum_ops::Bignum;
#[cfg(test)]
#[path = "string_cursor_tests.rs"]
mod string_cursor_tests;
mod arrays;
pub(super) use arrays::ArraySource;
mod lists;
mod strings;
#[path = "str_bytes.rs"]
mod str_bytes;
#[path = "string_cursor.rs"]
mod string_cursor;
pub(crate) use str_bytes::{INLINE_BYTES, StrBytes};

/// The bytes OBJECT holds beyond its own slot, as GNU charges them to the
/// next collection: a string's text, a vector's or record's slots, a bool
/// vector's bits; and a bignum's digits, which live outside the tables.
/// What the memory profiler charges for OBJECT when it is made: the entry
/// and the storage `heap_stats` counts as live (GNU's `malloc_probe` sizes).
pub(super) fn profiled_bytes(object: &Object) -> usize {
    size_of::<Object>()
        + match object {
            Object::String(s) | Object::RawString(s) => s.storage_bytes(false),
            Object::Bytes(bytes) => bytes.len(),
            Object::Vector(slots) | Object::Record(slots) => slots.len() * size_of::<Value>(),
            Object::BoolVector(bits) => bits.bytes.len(),
            Object::HashTable(table) => table.storage_bytes(false),
            _ => 0,
        }
}

/// OBJECT's text when it is a string or a byte string.
#[inline]
fn object_text(object: &Object) -> Option<crate::lstring::StrView<'_>> {
    match object {
        Object::String(s) | Object::RawString(s) => Some(s.view()),
        Object::Bytes(bytes) => Some(crate::lstring::StrView { bytes, chars: bytes.len(), multibyte: false }),
        _ => None,
    }
}

pub(super) fn payload_bytes(object: &Object) -> usize {
    match object {
        Object::String(s) | Object::RawString(s) => s.bytes.len(),
        Object::Bytes(bytes) => bytes.len(),
        Object::BoolVector(bits) => bits.bytes.len(),
        Object::Vector(slots) | Object::Record(slots) => slots.len() * std::mem::size_of::<Value>(),
        Object::Bignum(digits) => usize::try_from(digits.bits().div_ceil(8)).unwrap_or(usize::MAX),
        _ => 0,
    }
}

impl super::gc::Consed {
    /// OBJECT was allocated: a float, a string, or anything else as vector cells.
    pub(super) fn count(&mut self, object: &Object) {
        match object {
            Object::Float(_) => self.floats += 1,
            Object::String(s) | Object::RawString(s) => {
                self.strings += 1;
                self.string_chars += s.bytes.len() as u64;
            }
            Object::Bytes(bytes) => {
                self.strings += 1;
                self.string_chars += bytes.len() as u64;
            }
            other => self.vector_cells += (profiled_bytes(other) / size_of::<Value>()) as u64,
        }
    }
}

#[derive(Clone, romacs_snapshot::Snapshot)]
pub(super) enum Object {
    // GC_CLASS(Free)
    SyntaxTable(std::collections::BTreeMap<u32, romacs_regex::SyntaxClass>),
    // GC_CLASS(Free)
    Float(f64),
    // GC_CLASS(Free)
    Bignum(Bignum),
    // GC_CLASS(Barrier)
    Window(Box<window::Window>),
    // GC_CLASS(Barrier)
    Frame(Box<frame::Frame>),
    // GC_CLASS(Barrier)
    Terminal(Box<frame::Terminal>),
    // GC_CLASS(Barrier)
    WindowConfiguration(Box<crate::window::WindowConfiguration>),
    /// At rest in an image: `foreign_resource` refuses a live connection or
    /// statement, whose handles are `SQLite`'s, in its own heap.
    #[snapshot(at_rest)]
    // GC_CLASS(Free)
    Sqlite(Box<crate::sqlite::Handle>),
    /// At rest in an image: `foreign_resource` refuses every live treesit
    /// object.
    #[snapshot(at_rest)]
    // GC_CLASS(Barrier)
    Treesit(Box<crate::treesit::Object>),
    // GC_CLASS(Barrier)
    Process(Box<crate::subprocess::Process>),
    // GC_CLASS(Barrier)
    Finalizer(Value), // alloc.c's: its function, nil once called (gc.rs dooms it)
    // GC_CLASS(Barrier)
    SymbolWithPos(Value, Value), // lisp.h's Lisp_Symbol_With_Pos: a bare symbol, a fixnum position
    // GC_CLASS(Barrier)
    String(Box<LispString>),
    // GC_CLASS(Barrier)
    RawString(Box<LispString>),
    // GC_CLASS(Barrier)
    Vector(Vec<Value>),
    // GC_CLASS(Free)
    BoolVector(Box<BoolVector>),
    // GC_CLASS(Barrier)
    Record(Vec<Value>),
    // Their nodes are shared and locked, so a node's store hooks no one entry:
    // their contents are written only through char_table.rs's funnel (`wrote`),
    // which every write method passes and the collector's barrier will hook.
    // Past it only the collector's own visits write (PAST_THE_BARRIER).
    // GC_CLASS(Barrier)
    CharTable(Box<char_table::CharTable>),
    // GC_CLASS(Barrier)
    SubCharTable(char_table::CharTableNodeHandle),
    // Text shared by indirect buffers is traced from the base alone.
    // GC_CLASS(Barrier)
    Buffer(Box<annotations::AnnotatedBuffer>),
    // GC_CLASS(Barrier)
    Marker(Box<annotations::Marker>),
    // GC_CLASS(Barrier)
    Overlay(Box<annotations::Overlay>),
    // GC_CLASS(Free)
    Bytes(Vec<u8>),
    // GC_CLASS(Barrier)
    ByteBuffer(Box<bytes::ByteBuffer>),
    // Stores go through its setters (`Table::hash_mut`, hash.rs alone), weak ones' too.
    // GC_CLASS(Barrier)
    HashTable(Box<hash::HashTable>),
    // GC_CLASS(Barrier)
    Obarray(Box<obarray::Obarray>),
    /// An encoded value graph held whole, never placed in this VM: a seed
    /// `romacs--seed-build` made, which a send forwards as it is
    /// (`frozen/seed.rs`). At rest in an image: `foreign_resource` refuses
    /// it, its sealed memfd being this process's.
    #[snapshot(at_rest)]
    // GC_CLASS(Free)
    Backing(crate::frozen::Backing),
    /// Transient chunked piece during `insert-file-contents`, never live at rest.
    #[snapshot(at_rest)]
    // GC_CLASS(Free)
    FileChunks(Box<romacs_store::Piece>),
    /// A free table entry (table.rs `sweep`): no Value names it but a
    /// stale one, which finds no object here. Never in an image, whose
    /// tables are dense (gc.rs `collect_compacting`).
    // GC_CLASS(Free)
    Free,
}
const _: [(); 32] = [(); size_of::<Object>()];
impl Object {
    /// Keep the slot in step with the encoding after a character store.
    #[inline]
    fn reclassify_string(&mut self) {
        let utf8 = match self {
            Self::String(s) if !s.is_utf8() => false,
            Self::RawString(s) if s.is_utf8() => true,
            _ => return,
        };
        let (Self::String(s) | Self::RawString(s)) = std::mem::replace(self, Self::Bytes(Vec::new())) else {
            unreachable!("string slot checked above");
        };
        *self = if utf8 { Self::String(s) } else { Self::RawString(s) };
    }

    /// The resource of this process an object holds, which no other
    /// process could use, named; None for data. Every variant is named
    /// here, so a new one is classified before it compiles.
    pub(super) fn foreign_resource(&self) -> Option<&'static str> {
        match self {
            Object::Sqlite(handle) => handle.is_live().then_some("a live sqlite object"),
            Object::Treesit(t) => t.foreign_resource(),
            // Its pipes, pty and child are the subprocess table's, which a
            // VM at rest holds none of; a live process is one of them.
            Object::Process(process) => process.alive.then_some("a live process"),
            Object::Backing(_) => Some("a frozen backing"),
            // The terminal's device is the terminal host's, which a VM at
            // rest holds none of; the object is its parameters.
            Object::Terminal(_) | Object::SyntaxTable(_) | Object::Float(_) | Object::Bignum(_) | Object::Window(_) | Object::Frame(_)
            | Object::WindowConfiguration(_) | Object::String(_) | Object::RawString(_) | Object::Vector(_)
            | Object::BoolVector(_) | Object::Record(_) | Object::CharTable(_) | Object::SubCharTable(_)
            | Object::Buffer(_) | Object::Marker(_) | Object::Overlay(_) | Object::Bytes(_)
            | Object::FileChunks(_) | Object::ByteBuffer(_) | Object::HashTable(_) | Object::Obarray(_) | Object::Finalizer(_) | Object::SymbolWithPos(..) | Object::Free => None,
        }
    }
}
/// What a copy (`Schema::copy`) makes of an at-rest variant, whose payload
/// is this process's: a sqlite object closed, as its clone is; a
/// tree-sitter query uncompiled, compiled again at its first use; a parser
/// deleted, as `treesit-parser-delete` leaves one, with no runtime parser;
/// any other tree-sitter object, and a frozen backing, a free entry, which
/// Lisp reads only as an invalid object.
impl romacs_snapshot::Disarm for Object {
    fn disarmed(&self, _: &mut romacs_snapshot::Copier) -> Self {
        match self {
            Object::Sqlite(handle) => Object::Sqlite(Box::new((**handle).clone())),
            Object::Treesit(object) => match &**object {
                crate::treesit::Object::Query(query) => Object::Treesit(Box::new(crate::treesit::Object::Query(crate::treesit::Query {
                    language: query.language, source: query.source, compiled: None,
                }))),
                crate::treesit::Object::Parser(parser) => Object::Treesit(Box::new(crate::treesit::Object::Parser(parser.dead()))),
                _ => Object::Free,
            },
            _ => Object::Free,
        }
    }
}

const PROP_HAD_INTERVALS: u8 = 1;
const PROP_UNINTERNED_KEY: u8 = 2;

/// A string's text properties on `romacs_store::Runs<PropSet<StoreVal>>`.
/// Invariant on a finished `LispString`: either `runs.is_empty()` (no heap block)
/// or `runs.len() == bytes.len() && !runs.props_is_empty()`.
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(crate) struct StringProperties {
    runs: romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>,
    flags: u8,
}

/// String slots contain valid UTF-8; `RawString` slots contain all other bytes.
#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: string accessors
pub(super) struct LispString {
    bytes: StrBytes,
    chars: usize,
    flags: u8,
    pub(crate) properties: StringProperties,
    // CELL(Plain)
    cursors: [std::cell::Cell<(usize, usize)>; 2],
    // CELL(Plain)
    #[cfg(test)]
    pub(super) scanned: std::cell::Cell<usize>,
    // CELL(Plain)
    #[cfg(test)]
    pub(super) flag_scanned: std::cell::Cell<usize>,
}
const MULTIBYTE: u8 = 1;
const ASCII: u8 = 2;
const UTF8: u8 = 4;
/// The heap object of STRING: a `String` when it is UTF-8, else a
/// `RawString` (a multibyte string with raw bytes).
/// Unibyte text as an object: ASCII keeps the string slot, which every
/// reader of text takes; only bytes above 127 are a byte string.
pub(crate) fn unibyte_object(bytes: impl Into<StrBytes>) -> Object {
    let bytes = bytes.into();
    if bytes.is_ascii() { string_object(LispString::from_ascii(bytes, false)) } else { Object::Bytes(bytes.into_vec()) }
}

#[inline]
pub(crate) fn string_object(string: LispString) -> Object {
    boxed_string(Box::new(string))
}

#[inline]
fn boxed_string(string: Box<LispString>) -> Object {
    if string.is_utf8() { Object::String(string) } else { Object::RawString(string) }
}

/// The dead strings' boxes a VM keeps for its next strings (`Vm::string_pool`):
/// about the strings one cycle makes at the default `gc-cons-threshold`, up to
/// about 9 MB of boxes until the next sweep. A cap of 1024 served too few of
/// them to pay for itself.
pub(crate) const STRING_POOL: usize = 65536;

/// Dead strings' boxes, kept to be handed back as they are.
pub(crate) type KeptStrings = Vec<Box<LispString>>;

impl Vm {
    /// `string_object` in a box the sweep kept, when the pool has one; an
    /// empty pool costs the caller a test, the allocator's path unchanged.
    #[inline]
    pub(crate) fn string_object(&mut self, string: LispString) -> Object {
        let boxed = match self.string_pool.pop() {
            Some(mut kept) => {
                // A kept string owns no heap block (`LispString::reusable`):
                // nothing to drop.
                std::mem::forget(std::mem::replace(&mut *kept, string));
                kept
            }
            // Written in place: `Box::new` copied STRING once more first.
            None => Box::write(Box::new_uninit(), string),
        };
        boxed_string(boxed)
    }
    /// `unibyte_object` in a box the sweep kept, when the pool has one.
    pub(crate) fn unibyte_object(&mut self, bytes: impl Into<StrBytes>) -> Object {
        let bytes = bytes.into();
        if bytes.is_ascii() { self.string_object(LispString::from_ascii(bytes, false)) } else { Object::Bytes(bytes.into_vec()) }
    }
    /// What the sweep left in the pool may take: STRINGS, up to its cap.
    pub(crate) fn keep_strings(&mut self, strings: KeptStrings) {
        let room = STRING_POOL.saturating_sub(self.string_pool.len());
        self.string_pool.extend(strings.into_iter().take(room));
    }
    /// The room the pool has for a sweep's dead strings.
    pub(crate) fn string_pool_room(&self) -> usize {
        STRING_POOL.saturating_sub(self.string_pool.len())
    }
    pub(crate) fn string_pool_empty(&self) -> bool {
        self.string_pool.is_empty()
    }
}

/// Leaf fault construction never dispatches, so hot handlers can tail-call it.
#[cold]
#[inline(never)]
pub(super) fn type_error(e: &mut threaded::Engine<'_>, predicate: &str, value: Value) -> Value {
    let pred = e.vm.slot(predicate);
    let condition = e.vm.slot("wrong-type-argument");
    let data = e.vm.list_value(&[Value::reference(pred + 1, 7), value]);
    e.escape = Some(threaded::Escape::Signal(
        Value::reference(condition + 1, 7),
        data,
    ));
    Value::UNBOUND
}

impl Vm {
    /// Store NEW in slot K of the vector or record at entry I: every slot
    /// write's one seam. GC's card and `DIRTY` are `Table::update_element`'s.
    #[inline]
    pub(crate) fn update_element(&mut self, i: usize, k: usize, new: Value) -> std::result::Result<(), crate::table::SlotFault> {
        self.objects.update_element(i, k, new)
    }
    /// The slots RANGE of the vector or record at entry I, to rewrite in
    /// place (a reverse, a fill): `update_element`'s seam for many slots.
    pub(crate) fn update_elements(&mut self, i: usize, range: std::ops::Range<usize>) -> std::result::Result<&mut [Value], crate::table::SlotFault> {
        self.objects.elements_mut(i, range)
    }
    pub(super) fn allocate_record(&mut self, values: Vec<Value>) -> Result<Value> {
        if values.len() > 4095 {
            return Err(format!("Attempt to allocate a record of {} slots; max is 4095", values.len()));
        }
        Ok(self.allocate_object(Object::Record(values)))
    }

    /// Parse a signed integer without narrowing through a machine integer.
    /// Small results retain the existing immediate fixnum representation.
    pub(crate) fn integer_from_radix(&mut self, digits: &str, radix: u32) -> Result<Value> {
        if !(2..=36).contains(&radix) {
            return Err("invalid integer radix".into());
        }
        let magnitude = digits.strip_prefix(['+', '-']).unwrap_or(digits);
        if magnitude.is_empty()
            || !magnitude.chars().all(|c| c.is_ascii() && c.is_digit(radix))
        {
            return Err("invalid integer digits".into());
        }
        let integer = num_bigint::BigInt::parse_bytes(digits.as_bytes(), radix)
            .ok_or("invalid integer digits")?;
        if let Ok(n) = i64::try_from(&integer)
            && let Ok(value) = Value::integer(n) {
            return Ok(value);
        }
        Ok(self.allocate_bignum(Bignum::from_bigint(integer)))
    }

    /// Whether string VALUE's flag says its bytes are UTF-8 (no scan);
    /// false when no flag is at hand.
    pub(crate) fn string_flagged_utf8(&self, value: Value) -> bool {
        value.index_if(0).is_some_and(|index| matches!(self.objects.get(index.wrapping_sub(1)),
            Some(Object::String(s) | Object::RawString(s)) if s.is_utf8()))
    }
    #[inline]
    pub(crate) fn str_view(&self, value: Value) -> Option<crate::lstring::StrView<'_>> {
        let index = value.index_if(0)?;
        match self.objects.get(index.wrapping_sub(1)) {
            Some(object) => object_text(object),
            None => self.str_view_past_table(value),
        }
    }
    /// `str_view` of a value past the private table: a frozen string.
    #[cold]
    #[inline(never)]
    fn str_view_past_table(&self, value: Value) -> Option<crate::lstring::StrView<'_>> {
        object_text(self.object_if(value)?)
    }
    /// VALUE's text from character FROM on: a string's through its own
    /// character/byte cursor (`LispString::byte_offset`, GNU's
    /// `string_char_to_byte`), so reads at increasing FROM cost the
    /// characters stepped, not FROM; a unibyte or ASCII text's directly.
    /// Empty past the end; None for no string.
    /// The string VALUE's character CHARACTER begins at byte BYTE: kept for
    /// its next offset lookup (`LispString::note_offset`).
    pub(crate) fn note_string_offset(&self, value: Value, character: usize, byte: usize) {
        if let Some(Object::String(s) | Object::RawString(s)) = self.object_if(value) {
            s.note_offset(coordinates::CharOffset(character), byte);
        }
    }
    pub(crate) fn str_view_from(&self, value: Value, from: usize) -> Option<crate::lstring::StrView<'_>> {
        let view = self.str_view(value)?;
        if from >= view.chars {
            return Some(crate::lstring::StrView { bytes: &[], chars: 0, multibyte: view.multibyte });
        }
        let byte = match self.object_if(value) {
            Some(Object::String(s) | Object::RawString(s)) => s.byte_offset(coordinates::CharOffset(from))?,
            _ if !view.multibyte || view.chars == view.bytes.len() => from,
            _ => view.bytes.iter().enumerate().filter(|&(_, &b)| b & 0xC0 != 0x80).nth(from).map_or(view.bytes.len(), |(at, _)| at),
        };
        Some(crate::lstring::StrView { bytes: &view.bytes[byte..], chars: view.chars - from, multibyte: view.multibyte })
    }
    pub(crate) fn make_lisp_string(&mut self, bytes: impl Into<StrBytes>, multibyte: bool) -> Value {
        let bytes = bytes.into();
        if !multibyte {
            let object = self.unibyte_object(bytes);
            return self.allocate_object(object);
        }
        let object = self.string_object(LispString::from_bytes(bytes, multibyte));
        self.allocate_object(object)
    }
    /// Multibyte string whose byte layout, character count and UTF-8 flag the
    /// caller already established (`LispString::from_multibyte`).
    pub(crate) fn make_multibyte_lisp_string(&mut self, bytes: impl Into<StrBytes>, chars: usize, utf8: bool) -> Value {
        let object = self.string_object(LispString::from_multibyte(bytes, chars, utf8));
        self.allocate_object(object)
    }
    /// Charge BYTES of payload to the next collection (`collection_budget`).
    pub(super) fn charge_payload(&mut self, bytes: usize) {
        self.gc.payload_bytes = self.gc.payload_bytes.saturating_add(bytes);
    }
    /// A new object: the lowest free entry of an open card of the table,
    /// else a new one (`table/open.rs`). Every object enters here.
    pub(super) fn allocate_object(&mut self, object: Object) -> Value {
        if let Object::String(s) | Object::RawString(s) = &object {
            let length = s.bytes.len();
            let profiled = size_of::<Object>() + s.storage_bytes(false);
            self.charge_payload(length);
            self.allocation.allocated += profiled as u64;
            self.allocation.consed.strings += 1;
            self.allocation.consed.string_chars += length as u64;
            return Value::reference(self.objects.alloc_object(object) + 1, 0);
        }
        let (payload, profiled) = (payload_bytes(&object), profiled_bytes(&object));
        self.charge_payload(payload);
        self.allocation.allocated += profiled as u64;
        self.allocation.consed.count(&object);
        let index = self.objects.alloc_object(object);
        if let Some(referrers) = &mut self.referrers { referrers.list(index, &self.objects[index]); }
        Value::reference(index + 1, 0)
    }
    /// A new cons (CAR . CDR), as `allocate_object` makes an object.
    #[inline]
    pub(super) fn alloc_cons(&mut self, car: Value, cdr: Value) -> Value {
        self.allocation.allocated += size_of::<(Value, Value)>() as u64;
        self.allocation.consed.conses += 1;
        Value::reference(self.conses.alloc((car, cdr)), 3)
    }
    /// As `alloc_cons`, out of line, for the `cons` handler: inlined it
    /// would grow the handler eightfold.
    #[inline(never)]
    pub(super) fn alloc_cons_unflagged(&mut self, car: Value, cdr: Value) -> Value {
        self.alloc_cons(car, cdr)
    }
    /// A new cell holding VALUE: its index (a cell Value is tag 5).
    #[inline]
    pub(super) fn alloc_cell(&mut self, value: Value) -> usize {
        self.allocation.allocated += size_of::<Value>() as u64;
        self.cells.alloc(value)
    }
    /// As `alloc_cell`, for the `cell` handler.
    #[inline]
    pub(super) fn alloc_cell_unflagged(&mut self, value: Value) -> usize {
        self.alloc_cell(value)
    }
    /// A new closure.
    #[inline]
    pub(super) fn alloc_closure(&mut self, closure: Closure) -> Value {
        self.allocation.allocated += (size_of::<Closure>() + (closure.captures.len() + closure.metadata.len()) * size_of::<Value>()) as u64;
        self.allocation.consed.vector_cells += (size_of::<Closure>() / size_of::<Value>() + closure.captures.len() + closure.metadata.len()) as u64;
        Value::reference(self.closures.alloc(closure), 4)
    }
    /// The object V names, private or frozen (`frozen.rs`).
    #[inline]
    pub(super) fn object(&self, value: Value) -> Result<&Object> {
        self.object_if(value).ok_or_else(|| Self::object_refusal(value))
    }
    /// Why `object` names no object for VALUE.
    #[cold]
    #[inline(never)]
    fn object_refusal(value: Value) -> String {
        match value.index(0) {
            Err(text) => text,
            Ok(index) if index & crate::frozen::IMAGE != 0 => "invalid frozen object reference".into(),
            Ok(0) => "sequence required".into(),
            Ok(_) => "invalid object reference".into(),
        }
    }
    // Non-diagnostic type discrimination, total over private and frozen
    // objects; executable-image strings are not objects. The private table's
    // bounds check is the only test on the way to a private object: `nil'
    // (index 0) and a frozen or image index (bit 60) both fall past it.
    #[inline]
    pub(super) fn object_if(&self, value: Value) -> Option<&Object> {
        let index = value.index_if(0)?;
        match self.objects.get(index.wrapping_sub(1)) {
            Some(Object::Free) => None,
            Some(object) => Some(object),
            None => self.object_past_table(index),
        }
    }
    /// `object_if` of an index past the private table: a frozen region's
    /// object, else none.
    #[cold]
    #[inline(never)]
    fn object_past_table(&self, index: usize) -> Option<&Object> {
        if index & crate::frozen::IMAGE != 0 { self.frozen_object(index) } else { None }
    }
    /// The private object V names, for writing: a frozen or image value
    /// refuses with GNU's read-only error, left pending (`refuse_read_only`).
    pub(super) fn object_mut(&mut self, value: Value) -> Result<&mut Object> {
        let i = self.writable_object(value)?;
        Ok(self.objects.entry_mut(i))
    }
    /// As `object_mut`, the object's index, for a store that names its slot.
    pub(super) fn writable_object(&mut self, value: Value) -> Result<usize> {
        let index = value.index(0)?;
        if index & crate::frozen::IMAGE != 0 {
            return Err(self.refuse_read_only(value));
        }
        let i = index.checked_sub(1).ok_or("sequence required")?;
        match self.objects.get(i) {
            Some(Object::Free) | None => Err("invalid object reference".into()),
            Some(_) => Ok(i),
        }
    }
    /// The index of the private cons V names, for writing; frozen and image
    /// conses refuse as `object_mut` does.
    pub(super) fn writable_cons(&mut self, value: Value) -> Result<usize> {
        let index = value.index(3)?;
        if index & crate::frozen::IMAGE != 0 {
            return Err(self.refuse_read_only(value));
        }
        if index >= self.conses.len() {
            return Err("invalid cons reference".into());
        }
        Ok(index)
    }
    /// V's car and cdr when it is a cons of this VM's own table, read in
    /// place: the case a list walk meets, kept small enough to inline
    /// into it. None for anything else, which `cons_pair` reads.
    /// An image or frozen index (bit 60) is past the table, as is any stale one.
    #[inline]
    pub(crate) fn private_cons(&self, v: Value) -> Option<(Value, Value)> {
        v.index_if(3).and_then(|index| self.conses.get(index)).copied()
    }
    #[inline]
    pub(crate) fn cons_pair(&self, v: Value) -> Result<(Value, Value)> {
        match self.private_cons(v) {
            Some(pair) => Ok(pair),
            None => self.cons_pair_past_table(v),
        }
    }
    /// `cons_pair`, where anything but a cons is no error: a walk to a
    /// list's end builds no refusal (a `Result`'s error is a String).
    #[inline]
    pub(crate) fn cons_pair_if(&self, v: Value) -> Option<(Value, Value)> {
        if !v.tag_is(3) { return None; }
        self.cons_pair(v).ok()
    }
    /// `cons_pair` of anything but a private cons: a frozen cons,
    /// or the refusal.
    #[cold]
    #[inline(never)]
    fn cons_pair_past_table(&self, v: Value) -> Result<(Value, Value)> {
        let index = v.index(3)?;
        if index & crate::frozen::IMAGE != 0 {
            self.frozen_cons(index)
        } else {
            self.conses
                .get(index)
                .copied()
                .ok_or_else(|| "invalid private cons".into())
        }
    }
    /// V is not a private heap object: a reference into a frozen region
    /// (`frozen.rs`). Such a value is never traced, moved or written.
    #[inline]
    pub(super) fn image_value(v: Value) -> bool {
        matches!(v.tag(), 0 | 3) && v.payload() & crate::frozen::IMAGE != 0
    }
    #[inline]
    pub(super) fn list_limit(&self) -> usize {
        self.conses.len() + self.region_conses()
    }
    pub(super) fn literal(&mut self, f: &Form) -> Result<Value> {
        match f {
            Form::Generated(id) => Ok(self.generated_symbol(*id)),
            // The identical object, as GNU's `quote' returns it.
            Form::Object(object) => object.value(self),
            Form::Int(n) => Value::integer(*n),
            Form::Float(n) => Ok(self.allocate_object(Object::Float(*n))),
            Form::Sym(s) if s == "nil" => Ok(Value::NIL),
            Form::Sym(s) if s == "t" => Ok(Value::TRUE),
            Form::Sym(s) => {
                let slot = self.slot(s);
                Ok(Value::reference(slot + 1, 7))
            }
            // Unibyte text; ASCII keeps its string slot, as the reader's.
            Form::Bytes(bytes) if bytes.is_ascii() => {
                Ok(self.allocate_object(Object::String(Box::new(LispString::from_bytes(bytes.clone(), false)))))
            }
            Form::Bytes(bytes) => Ok(self.byte_string(bytes)),
            Form::String(s) => {
                Ok(self.allocate_object(Object::String(Box::new(LispString::new(s)))))
            }
            Form::Vector(a) => {
                let values = a.iter().map(|f| self.literal(f)).collect::<Result<_>>()?;
                Ok(self.allocate_object(Object::Vector(values)))
            }
            Form::Dotted(a, tail) => {
                let mut tail = self.literal(tail)?;
                for item in a.iter().rev() {
                    let value = self.literal(item)?;
                    tail = self.alloc_cons(value, tail);
                }
                Ok(tail)
            }
            Form::List(a) => {
                let values = a
                    .iter()
                    .map(|f| self.literal(f))
                    .collect::<Result<Vec<_>>>()?;
                Ok(self.list_value(&values))
            }
        }
    }
    #[inline(never)]
    /// `apply`'s spread, written at AT, the caller's end: (FUNCTION, AT,
    /// COUNT), or Err(NEED) when the file needs NEED slots to hold it with
    /// the slack every window keeps.
    pub(super) fn prepare_apply(
        &mut self,
        start: usize,
        argc: usize,
        at: usize,
    ) -> Result<std::result::Result<(Value, usize, usize), usize>> {
        if argc < 1 {
            return Err("wrong primitive arity".into());
        }
        // GNU eval.c Fapply: FUNCTION, ARGS..., then the spread list; with a
        // single argument the list's first element is the function.
        // The spread is apply's own walk: polled in the scope it grants at
        // its first chunk, its escape raised by `t2_prepare_apply`.
        // Written in place, no Vec: the arguments lie below AT, in the
        // caller's frame, so nothing written overlaps them.
        let mut list = self.mutator.stack[start + argc - 1];
        let target = if argc > 1 {
            self.mutator.stack[start]
        } else if list == Value::NIL {
            return Ok(Ok((Value::NIL, at, 0)));
        } else {
            let (car, cdr) = self.cons_pair(list)?;
            list = cdr;
            car
        };
        let fixed = argc.saturating_sub(2);
        let room = self.mutator.stack.len().saturating_sub(at + crate::threaded::WINDOW);
        if fixed <= room {
            self.mutator.stack.copy_within(start + 1..start + 1 + fixed, at);
        }
        // A spread that fails (a quit in its poll, a list ending in a
        // non-list) or does not fit leaves NIL where it wrote: the slots lie
        // above the run's extent, which only a spread that succeeds raises
        // (`stack_used`), and a run may end at any failure.
        let count = match self.spread_list(list, at + fixed, room.saturating_sub(fixed)) {
            Ok(spread) => fixed + spread,
            Err(error) => {
                self.mutator.stack[at..at + fixed.min(room)].fill(Value::NIL);
                return Err(error);
            }
        };
        if count > room {
            // Written again once the file has grown; until then, NIL.
            self.mutator.stack[at..at + room].fill(Value::NIL);
            return Ok(Err(at + count + crate::threaded::WINDOW));
        }
        Ok(Ok((target, at, count)))
    }
    /// LIST's elements written from register AT while ROOM lasts, and
    /// counted past it: their count. Polled as `list_values_polled`. On a
    /// failure, NIL again where it wrote.
    fn spread_list(&mut self, list: Value, at: usize, room: usize) -> Result<usize> {
        let mut count = 0;
        let spread = self.spread_values(list, at, room, &mut count);
        if spread.is_err() {
            self.mutator.stack[at..at + count.min(room)].fill(Value::NIL);
        }
        spread.map(|()| count)
    }
    /// `spread_list`'s walk, COUNT the elements reached.
    fn spread_values(&mut self, mut list: Value, at: usize, room: usize, count: &mut usize) -> Result<()> {
        let limit = self.list_limit();
        let mut check = crate::quit::KERNEL_CHUNK.min(limit + 1);
        while list != Value::NIL {
            let (car, cdr) = self.cons_pair(list)?;
            if *count < room {
                self.mutator.stack[at + *count] = car;
            }
            *count += 1;
            list = cdr;
            if *count >= check {
                if *count > limit { return Err("circular list".into()); }
                self.kernel_poll::<true>()?;
                check = (check + crate::quit::KERNEL_CHUNK).min(limit + 1);
            }
        }
        Ok(())
    }
    /// `copy-sequence` of the list X: a new list, the caller's only once it
    /// returns. Past a chunk, polled per chunk of the walk and of the build
    /// (`Vm::kernel_poll`, SCOPED from its engine target).
    pub(super) fn copy_list<const SCOPED: bool>(&mut self, x: Value) -> Result<Value> {
        let values = self.list_values_polled::<SCOPED>(x)?;
        if values.len() <= crate::quit::KERNEL_CHUNK {
            return Ok(self.list_value(&values));
        }
        let mut copy = Value::NIL;
        for (i, chunk) in values.rchunks(crate::quit::KERNEL_CHUNK).enumerate() {
            if i > 0 { self.kernel_poll::<SCOPED>()?; }
            for &value in chunk.iter().rev() { copy = self.alloc_cons(value, copy); }
        }
        Ok(copy)
    }
}
