//! Frozen regions: immutable, closed value graphs a VM can share with
//! another VM (vm-concurrency design, §3.3).
//!
//! A frozen value is a `Value` with the `IMAGE` bit (never a private index)
//! whose payload names a region (12 bits, `REGION_SHIFT`) and an index in it.
//! Region 0 is the attached executable image (`image.rs`); regions 1 and up
//! are the ones this module makes. A region is a decoded, read-only segment
//! of the VM: its conses, objects and resolved symbols, built once when the
//! region's bytes are attached (`attach`), so every accessor that is total
//! over private objects is total over frozen ones through `Vm::object`,
//! `Vm::object_if` and `Vm::cons_pair`; mutation goes through `Vm::object_mut`
//! and `Vm::writable_cons`, which refuse with GNU's read-only error.
//!
//! One encoding (`VM2FRZ01`) serves both directions: `freeze` walks a graph
//! (private or frozen) into bytes and attaches them as a new region; `thaw`
//! walks a graph into the same bytes and decodes them into the private heap.
//! The walk is a memoised copy whose shell is entered before its edges are
//! followed, so cycles, shared substructure and uninterned-symbol identity
//! within one graph are preserved. Symbols are encoded by name (interned) or
//! as one descriptor per source symbol (uninterned) and resolved once at
//! attachment; they never carry the `IMAGE` bit.
//!
//! On Linux a page or more travels in a sealed memfd (`host::sealed_memfd`).
//! Other bytes travel inline. A receiver decodes either the same way, so a program
//! cannot tell which transport a value took. The bytes are kept beside the
//! region for forwarding (`Region::backing`).
//!
//! Liveness is the collector's (`gc.rs`): a region survives a collection iff
//! a traced value names it (a minor judges only the regions attached since
//! the last collection, as it judges only the young entries, so a dropped
//! result's region and memfd go at the next collection of either kind);
//! the region's symbols are roots while it lives;
//! weak-table entries whose frozen endpoint's region died are pruned; dead
//! regions are dropped and their ids reused. Pressure: region bytes count
//! toward the collection trigger (`Vm::heap_objects`), and once half the free
//! ids are taken (`pressure.rs`) the next engine poll collects (a generated
//! primitive that attached a region ends the engine's budget, so the poll is
//! near); with every id live, attachment signals `(error "Too many frozen regions" N)`.
use super::{Closure, Form, Function, GeneratedName, HashMap, HashSet, LazyBody, Name, NameSet, Op, Result, Value, Vm, char_table, data, expand, hash, prim};
use crate::data::Object;
use std::sync::Arc;

mod code;
mod codec;
mod computation;
mod pressure;
mod regions;
mod seed;

pub(crate) use regions::{Backing, Regions};

/// Tag bit distinguishing frozen-region values from private heap indices.
pub(crate) const IMAGE: usize = 1 << 60;

/// Region id bits of a frozen payload: above the 48-bit index, below `IMAGE`.
const REGION_SHIFT: u32 = 48;
const REGION_BITS: u32 = 12;
const INDEX_MASK: usize = (1 << REGION_SHIFT) - 1;
/// Ids `0..MAX_REGIONS`; 0 is the executable image.
const MAX_REGIONS: usize = 1 << REGION_BITS;
/// Linux backs this many encoded bytes or more with a sealed memfd.
pub(crate) const INLINE_LIMIT: usize = 4096;
const MAGIC: &[u8; 8] = b"VM2FRZ01";
const HEADER: usize = 56;
const KIND_STRING: u8 = 1;
const KIND_VECTOR: u8 = 2;
const KIND_RECORD: u8 = 3;
const KIND_FLOAT: u8 = 4;
const KIND_BIGNUM: u8 = 5;
const KIND_BOOL_VECTOR: u8 = 6;
const KIND_HASH_TABLE: u8 = 7;
const KIND_CHAR_TABLE: u8 = 8;
/// A string's flags: multibyte, and a `LispString` (with properties) rather
/// than a bytes object.
const STRING_MULTIBYTE: u8 = 1;
const STRING_OBJECT: u8 = 2;
pub(crate) const READ_ONLY: &str = "Attempt to modify read-only object";

/// The region id of a frozen payload (0 is unused).
#[inline]
pub(crate) fn region_of(payload: usize) -> usize {
    (payload >> REGION_SHIFT) & (MAX_REGIONS - 1)
}

impl Value {
    /// Frozen references name a nonzero region. The executable image uses
    /// region zero, and immediates have no region regardless of their bits.
    pub(crate) fn is_frozen(self) -> bool {
        Vm::image_value(self) && region_of(self.payload()) != 0
    }
}

// The encoding.

use codec::{Reader, Writer};

/// The edges a region's words encode: immediates as their bits, conses and
/// objects region-relative, symbols by descriptor; in a code graph
/// (`code.rs`) also closures, capture cells and subrs by their index, and
/// the unbound marker a forwarded late cell holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge { Immediate(Value), Cons(usize), Object(usize), Symbol(usize), Closure(usize), Cell(usize), Subr(usize), Unbound }

/// How many of each kind of node an encoding holds: the bounds its edges
/// are parsed against. A data graph's code counts are 0.
#[derive(Clone, Copy, Default)]
struct Counts {
    conses: usize,
    objects: usize,
    symbols: usize,
    closures: usize,
    cells: usize,
    subrs: usize,
}

impl Edge {
    fn word(self) -> u64 {
        match self {
            Edge::Immediate(v) => v.0,
            Edge::Cons(i) => ((i as u64) << 3) | 3,
            Edge::Object(i) => (i as u64 + 1) << 3,
            Edge::Symbol(i) => ((i as u64 + 1) << 3) | 7,
            Edge::Closure(i) => ((i as u64 + 1) << 3) | 4,
            Edge::Cell(i) => ((i as u64 + 1) << 3) | 2,
            Edge::Subr(i) => ((i as u64 + 1) << 3) | 6,
            Edge::Unbound => Value::UNBOUND.0,
        }
    }
    /// The edge WORD encodes, within COUNTS. The unbound marker is no edge
    /// here (`parse_content`).
    fn parse(word: u64, counts: &Counts) -> Result<Self> {
        let v = Value(word);
        let index = (word >> 3) as usize;
        let one_based = |n: usize| index >= 1 && index <= n;
        match word & 7 {
            1 | 5 => Ok(Edge::Immediate(v)),
            0 if word == 0 => Ok(Edge::Immediate(Value::NIL)),
            2 if word == 2 => Ok(Edge::Immediate(Value::TRUE)),
            3 if index < counts.conses => Ok(Edge::Cons(index)),
            0 if one_based(counts.objects) => Ok(Edge::Object(index - 1)),
            7 if one_based(counts.symbols) => Ok(Edge::Symbol(index - 1)),
            4 if one_based(counts.closures) => Ok(Edge::Closure(index - 1)),
            2 if one_based(counts.cells) => Ok(Edge::Cell(index - 1)),
            6 if one_based(counts.subrs) => Ok(Edge::Subr(index - 1)),
            _ => Err("frozen region edge is invalid".into()),
        }
    }
    /// A capture cell's content: an edge, or the unbound marker.
    fn parse_content(word: u64, counts: &Counts) -> Result<Self> {
        if word == Value::UNBOUND.0 { Ok(Edge::Unbound) } else { Self::parse(word, counts) }
    }
}

/// Where a graph walk is: the edge from a parent to the value at hand, for
/// the path a refusal names.
#[derive(Clone, Copy)]
enum Label {
    Root, Car, Cdr, Aref(usize), Key(usize), Val(usize), Property(usize), Purpose, Default, Parent, Extra(usize), Range(usize),
    // A code graph's (`code.rs`).
    Capture(usize), Metadata(usize), Document, Interactive, Constant(usize), Cell, Body,
}

struct Node { value: Value, parent: Option<usize>, label: Label }

/// What one step of a walk found (`Walk::step`).
enum Step {
    /// An immediate, or a value already entered.
    Seen,
    /// A cons, object or symbol, now entered.
    New,
    /// The node of a closure, capture cell or subr, for a code walk.
    Code(usize),
}

/// What `freeze` and `thaw` refuse: the object and the path of edges to it.
pub(crate) struct Refusal { object: Value, path: Vec<Label> }

/// The memoised graph walk: every reachable cons and object gets one index
/// in the encoding, in discovery order, before any edge is encoded.
struct Walk<'a> {
    vm: &'a Vm,
    nodes: Vec<Node>,
    /// A source value already carries its tag. Keep just its index in the corresponding table.
    memo: HashMap<u64, usize>,
    cons_nodes: Vec<usize>,
    object_nodes: Vec<usize>,
    symbols: Vec<(String, bool)>,
    symbol_memo: HashMap<u64, usize>,
}

impl<'a> Walk<'a> {
    fn new(vm: &'a Vm) -> Self {
        Walk { vm, nodes: vec![], memo: HashMap::default(), cons_nodes: vec![], object_nodes: vec![], symbols: vec![], symbol_memo: HashMap::default() }
    }

    fn refusal(&self, node: usize) -> Refusal {
        let mut path = vec![];
        let mut at = Some(node);
        while let Some(i) = at {
            path.push(self.nodes[i].label);
            at = self.nodes[i].parent;
        }
        path.reverse();
        Refusal { object: self.nodes[node].value, path }
    }

    /// Refuse VALUE, reached from PARENT by LABEL, without entering it.
    fn refuse(&mut self, value: Value, parent: Option<usize>, label: Label) -> Refusal {
        self.nodes.push(Node { value, parent, label });
        self.refusal(self.nodes.len() - 1)
    }

    /// Whether the object V refers to can be frozen, by kind.
    fn freezable(&self, object: &Object) -> bool {
        match object {
            Object::String(_) | Object::RawString(_) | Object::Bytes(_) | Object::Vector(_) | Object::Record(_)
            | Object::Float(_) | Object::Bignum(_) | Object::BoolVector(_) => true,
            // A syntax table is a char-table whose purpose says so (GNU's
            // own) or the native one; both refuse, as the design states.
            Object::CharTable(t) => t.purpose() != self.vm.syntax_table_symbol(),
            // A table on a test `define-hash-table-test' named stays with
            // its isolate, as the test's definition does.
            Object::HashTable(t) => t.weakness == hash::Weakness::None && !t.local_bindings
                && !matches!(t.test, hash::Test::User(..)),
            Object::SyntaxTable(_) | Object::Window(_) | Object::Frame(_) | Object::Terminal(_) | Object::WindowConfiguration(_)
            | Object::Sqlite(_) | Object::Treesit(_) | Object::Process(_) | Object::Finalizer(_) | Object::SymbolWithPos(..) | Object::Backing(_) | Object::FileChunks(_) | Object::SubCharTable(_)
            | Object::Buffer(_) | Object::Marker(_) | Object::Overlay(_) | Object::ByteBuffer(_) | Object::Obarray(_)
            | Object::Free => false,
        }
    }

    /// Discover every node reachable from ROOT, assigning indices. A
    /// closure, capture cell or subr is refused: they are per VM.
    fn discover(&mut self, root: Value) -> std::result::Result<(), Refusal> {
        let mut pending = vec![(root, None, Label::Root)];
        while let Some((value, parent, label)) = pending.pop() {
            if let Step::Code(node) = self.step(value, parent, label, &mut pending)? {
                return Err(self.refusal(node));
            }
        }
        Ok(())
    }

    /// Enter VALUE, reached from PARENT by LABEL: a new cons or object is
    /// given its index and its edges pushed on PENDING; a closure, capture
    /// cell or subr is given a node alone, for a code walk to enter.
    /// What entering VALUE will ask, known before it is entered: its
    /// payload's 64-byte units, and how many edges it will add beyond a
    /// few, counted no further than past ROOM. Nothing for a value entered
    /// already or with no such cost.
    fn ahead(&self, value: Value, room: usize) -> (usize, usize) {
        if self.memo.contains_key(&value.0) { return (0, 0); }
        match value.tag() {
            0 => self.vm.object_if(value).map_or((0, 0), |object| {
                let edges = match object {
                    Object::Vector(items) | Object::Record(items) => items.len(),
                    Object::HashTable(t) => 2 * t.count(),
                    Object::CharTable(t) => t.extras().len() + char_table_runs(t, room).map_or(0, |runs| runs.len()),
                    Object::String(s) | Object::RawString(s) => property_values(&s.properties, s.bytes().len(), room),
                    _ => 0,
                };
                (crate::data::payload_bytes(object) / 64, edges)
            }),
            4 => value.index_if(4).and_then(|i| self.vm.closures.get(i)).map_or((0, 0), |c| (0, c.captures.len() + c.metadata.len())),
            _ => (0, 0),
        }
    }

    fn step(&mut self, value: Value, parent: Option<usize>, label: Label, pending: &mut Vec<(Value, Option<usize>, Label)>)
        -> std::result::Result<Step, Refusal>
    {
        match value.tag() {
            7 => {
                if value == Value::UNBOUND || self.symbol_memo.contains_key(&value.0) { return Ok(Step::Seen); }
                let slot = value.payload() - 1;
                let interned = self.vm.named_slot(slot);
                let name = self.vm.symbol_names.get(slot).cloned().unwrap_or_default();
                self.symbol_memo.insert(value.0, self.symbols.len());
                self.symbols.push((name, interned));
                Ok(Step::New)
            }
            3 | 4 | 5 | 6 | 0 if value != Value::NIL && value != Value::TRUE && !self.memo.contains_key(&value.0) => {
                let node = self.nodes.len();
                self.nodes.push(Node { value, parent, label });
                match value.tag() {
                    3 => self.enter_cons(value, node, pending),
                    0 => self.enter_object(value, node, pending),
                    _ => Ok(Step::Code(node)),
                }
            }
            _ => Ok(Step::Seen),
        }
    }

    fn enter_cons(&mut self, value: Value, node: usize, pending: &mut Vec<(Value, Option<usize>, Label)>)
        -> std::result::Result<Step, Refusal>
    {
        // A frozen graph is closed, so a cons reached through a frozen
        // value is always readable.
        let Ok((car, cdr)) = self.vm.cons_pair(value) else { return Err(self.refusal(node)) };
        self.memo.insert(value.0, self.cons_nodes.len());
        self.cons_nodes.push(node);
        pending.push((cdr, Some(node), Label::Cdr));
        pending.push((car, Some(node), Label::Car));
        Ok(Step::New)
    }

    fn enter_object(&mut self, value: Value, node: usize, pending: &mut Vec<(Value, Option<usize>, Label)>)
        -> std::result::Result<Step, Refusal>
    {
        let Some(object) = self.vm.object_if(value).filter(|o| self.freezable(o)) else { return Err(self.refusal(node)) };
        self.memo.insert(value.0, self.object_nodes.len());
        self.object_nodes.push(node);
        match object {
            Object::String(s) | Object::RawString(s) => {
                for (i, (_, set)) in s.properties.runs().iter(0..s.bytes().len()).enumerate() {
                    for p in set.props() {
                        let key = crate::store_val::key_from_store(p.key);
                        // Keys are frozen by name, which only an interned symbol's gives back.
                        if self.vm.property_key_name(key).is_none() { return Err(self.refusal(node)); }
                        pending.push((self.vm.store_pool.resolve(&p.value), Some(node), Label::Property(i)));
                    }
                }
            }
            Object::Vector(items) | Object::Record(items) => {
                for (i, &v) in items.iter().enumerate().rev() { pending.push((v, Some(node), Label::Aref(i))); }
            }
            Object::HashTable(t) => {
                for (i, k, v) in t.entries() {
                    pending.push((v, Some(node), Label::Val(i)));
                    pending.push((k, Some(node), Label::Key(i)));
                }
            }
            Object::CharTable(t) => {
                pending.push((t.purpose(), Some(node), Label::Purpose));
                pending.push((t.default(), Some(node), Label::Default));
                pending.push((t.parent(), Some(node), Label::Parent));
                for (i, &v) in t.extras().iter().enumerate() { pending.push((v, Some(node), Label::Extra(i))); }
                for (from, _, v) in char_table_runs(t, usize::MAX).map_err(|_| self.refusal(node))? {
                    pending.push((v, Some(node), Label::Range(from)));
                }
            }
            _ => {}
        }
        Ok(Step::New)
    }

    fn edge(&self, v: Value) -> Edge {
        match v.tag() {
            7 if v != Value::UNBOUND => Edge::Symbol(self.symbol_memo[&v.0]),
            7 => Edge::Unbound,
            0 if v != Value::NIL => Edge::Object(self.memo[&v.0]),
            3 => Edge::Cons(self.memo[&v.0]),
            4 => Edge::Closure(self.memo[&v.0]),
            5 => Edge::Cell(self.memo[&v.0]),
            6 => Edge::Subr(self.memo[&v.0]),
            _ => Edge::Immediate(v),
        }
    }

    /// The bytes of the discovered graph with ROOT.
    fn encode(&self, root: Value) -> std::result::Result<Vec<u8>, Refusal> {
        let mut w = Writer(MAGIC.to_vec());
        w.u64(self.cons_nodes.len() as u64);
        w.u64(self.object_nodes.len() as u64);
        w.u64(self.symbols.len() as u64);
        let blob_at = w.0.len();
        w.u64(0);
        w.u64(self.edge(root).word());
        w.u64(0);
        debug_assert_eq!(w.0.len(), HEADER);
        self.write_graph(w, blob_at, std::iter::empty(), Vec::new()).map_err(|(node, _)| self.refusal(node))
    }

    /// Append the graph to its header. A code graph adds the seed's SPINE
    /// after the conses and its code sections after the symbol names.
    /// On failure a freeze needs the node, a seed the reason.
    fn write_graph(&self, mut w: Writer, blob_at: usize, spine: impl Iterator<Item = (Edge, Edge)>, code: Vec<Vec<u8>>)
        -> std::result::Result<Vec<u8>, (usize, String)>
    {
        for &node in &self.cons_nodes {
            let (car, cdr) = self.vm.cons_pair(self.nodes[node].value).map_err(|why| (node, why))?;
            w.u64(self.edge(car).word());
            w.u64(self.edge(cdr).word());
        }
        for (car, cdr) in spine {
            w.u64(car.word());
            w.u64(cdr.word());
        }
        // Reserve the table and fill each range as its bytes are written.
        let mut at = w.0.len();
        let blob = at + 16 * (self.object_nodes.len() + self.symbols.len() + code.len());
        w.0.resize(blob, 0);
        let mut start = blob;
        let mut finish = |w: &mut Writer, interned: bool| {
            let offset = (start - blob) as u64;
            let len = (w.0.len() - start) as u64 | (u64::from(interned) << 63);
            w.0[at..at + 8].copy_from_slice(&offset.to_le_bytes());
            w.0[at + 8..at + 16].copy_from_slice(&len.to_le_bytes());
            at += 16;
            start = w.0.len();
        };
        for &node in &self.object_nodes {
            let object = self.vm.object_if(self.nodes[node].value).ok_or_else(|| (node, "a discovered object is gone".into()))?;
            self.encode_object(&mut w, object).map_err(|why| (node, why))?;
            finish(&mut w, false);
        }
        for (name, interned) in &self.symbols {
            w.0.extend_from_slice(name.as_bytes());
            finish(&mut w, *interned);
        }
        for bytes in code {
            w.0.extend_from_slice(&bytes);
            finish(&mut w, false);
        }
        let blob_len = (w.0.len() - blob) as u64;
        w.0[blob_at..blob_at + 8].copy_from_slice(&blob_len.to_le_bytes());
        Ok(w.0)
    }

    fn encode_string(&self, w: &mut Writer, s: &data::LispString) -> Result<()> {
        w.u8(KIND_STRING);
        w.u8(u8::from(s.is_multibyte()) | STRING_OBJECT);
        w.bytes(s.bytes());
        let runs: Vec<_> = s.properties.runs().iter(0..s.bytes().len()).collect();
        w.short_count(runs.len())?;
        for (range, set) in runs {
            w.u64(range.start as u64);
            w.u64(range.end as u64);
            w.short_count(set.props().len())?;
            for p in set.props() {
                let name = self.vm.property_key_name(crate::store_val::key_from_store(p.key)).ok_or("invalid frozen property key")?;
                w.bytes(name.as_bytes());
                w.u64(self.edge(self.vm.store_pool.resolve(&p.value)).word());
            }
        }
        Ok(())
    }

    fn encode_object(&self, w: &mut Writer, object: &Object) -> Result<()> {
        match object {
            Object::String(s) | Object::RawString(s) => self.encode_string(w, s)?,
            Object::Bytes(bytes) => {
                w.u8(KIND_STRING);
                w.u8(0);
                w.bytes(bytes);
                w.short_count(0)?;
            }
            Object::Vector(items) | Object::Record(items) => {
                w.u8(if matches!(object, Object::Vector(_)) { KIND_VECTOR } else { KIND_RECORD });
                w.u64(items.len() as u64);
                for &v in items { w.u64(self.edge(v).word()); }
            }
            Object::Float(f) => { w.u8(KIND_FLOAT); w.u64(f.to_bits()); }
            Object::Bignum(n) => { w.u8(KIND_BIGNUM); w.bytes(&n.to_signed_bytes_le()); }
            Object::BoolVector(b) => { w.u8(KIND_BOOL_VECTOR); w.u64(b.len as u64); w.bytes(&b.bytes); }
            Object::HashTable(t) => {
                w.u8(KIND_HASH_TABLE);
                w.u8(match t.test { hash::Test::Eq => 0, hash::Test::Eql => 1, hash::Test::Equal => 2, hash::Test::User(..) => unreachable!("a user-test table is not freezable") });
                w.u64(t.count() as u64);
                for (_, k, v) in t.entries() {
                    w.u64(self.edge(k).word());
                    w.u64(self.edge(v).word());
                }
            }
            Object::CharTable(t) => {
                w.u8(KIND_CHAR_TABLE);
                w.u64(self.edge(t.purpose()).word());
                w.u64(self.edge(t.default()).word());
                w.u64(self.edge(t.parent()).word());
                w.short_count(t.extras().len())?;
                for &v in t.extras() { w.u64(self.edge(v).word()); }
                let runs = char_table_runs(t, usize::MAX)?;
                w.u64(runs.len() as u64);
                for (from, to, v) in runs {
                    w.u64(from as u64);
                    w.u64(to as u64);
                    w.u64(self.edge(v).word());
                }
            }
            _ => unreachable!("only freezable objects are discovered"),
        }
        Ok(())
    }
}

/// How many property values the runs of text END bytes long hold,
/// counted no further than past MAX.
fn property_values(properties: &crate::data::StringProperties, end: usize, max: usize) -> usize {
    let mut values = 0;
    for (_, set) in properties.runs().iter(0..end) {
        values += set.props().len();
        if values > max { break; }
    }
    values
}

/// A char-table's raw entries as maximal runs of its own subdivision:
/// (from, to, value), with nil where it has no value of its own. No more
/// than MAX + 1 are read, so a caller can bound a table before reading
/// it whole.
fn char_table_runs(t: &char_table::CharTable, max: usize) -> Result<Vec<(usize, usize, Value)>> {
    let (mut runs, mut at) = (vec![], 0);
    while at < char_table::CharTable::LEN && runs.len() <= max {
        let (value, from, to) = char_table::CharTableNode::checked_span(t.root(), at)?;
        if from != at { return Err("invalid sub-char-table geometry".into()); }
        if let Some(last) = runs.last_mut().filter(|(_, _, v): &&mut (usize, usize, Value)| *v == value) {
            last.1 = to;
        } else {
            runs.push((from, to, value));
        }
        at = to + 1;
    }
    Ok(runs)
}

// Decoding.

/// The decoded form of an encoding, before its objects are placed.
struct Decoded {
    conses: Vec<(Edge, Edge)>,
    objects: Vec<DecodedObject>,
    symbols: Vec<(String, bool)>,
    root: Edge,
}

type FrozenInterval = (usize, usize, Vec<(String, Edge)>);
enum DecodedObject {
    String { multibyte: bool, object: bool, bytes: Vec<u8>, runs: Vec<FrozenInterval> },
    Vector(Vec<Edge>),
    Record(Vec<Edge>),
    Float(f64),
    Bignum(Vec<u8>),
    BoolVector { len: usize, bytes: Vec<u8> },
    HashTable { test: hash::Test, entries: Vec<(Edge, Edge)> },
    CharTable { purpose: Edge, default: Edge, parent: Edge, extras: Vec<Edge>, runs: Vec<(usize, usize, Edge)> },
}

fn decode(bytes: &[u8]) -> Result<Decoded> {
    if bytes.len() < HEADER || &bytes[..8] != MAGIC { return Err("not a frozen region".into()); }
    let mut r = Reader::new(bytes, 8)?;
    let (conses, objects, symbols, blob_len) = (r.count()?, r.count()?, r.count()?, r.count()?);
    let root_word = r.u64()?;
    let _reserved = r.u64()?;
    let counts = Counts { conses, objects, symbols, ..Counts::default() };
    let (data, _) = decode_data(r, &counts, root_word, 0, blob_len)?;
    Ok(data)
}

/// The remaining table entries as absolute byte ranges and flags.
type Sections = std::vec::IntoIter<(std::ops::Range<usize>, bool)>;

/// Both formats start with the conses, objects and symbols. Check the
/// entire table before reading any blob entry. A code graph continues
/// with EXTRA entries, including ranges held for pending function bodies.
fn decode_data(mut r: Reader, counts: &Counts, root_word: u64, extra: usize, blob_len: usize) -> Result<(Decoded, Sections)> {
    let root = Edge::parse(root_word, counts)?;
    let entries = counts.objects + counts.symbols + extra;
    let bytes = r.encoding;
    let blob_start = r.position().checked_add(counts.conses.checked_mul(16).ok_or("frozen region count out of range")?)
        .and_then(|at| at.checked_add(entries.checked_mul(16)?)).ok_or("frozen region count out of range")?;
    if blob_start.checked_add(blob_len) != Some(bytes.len()) { return Err("invalid frozen region lengths".into()); }
    let mut pairs = Vec::with_capacity(counts.conses);
    for _ in 0..counts.conses { pairs.push((Edge::parse(r.u64()?, counts)?, Edge::parse(r.u64()?, counts)?)); }
    let mut table = Vec::with_capacity(entries);
    for _ in 0..entries {
        let offset = r.count()?;
        let word = r.u64()?;
        let len = (word & !(1 << 63)) as usize;
        let end = offset.checked_add(len).filter(|&end| end <= blob_len).ok_or("frozen region table out of range")?;
        table.push((blob_start + offset..blob_start + end, word >> 63 == 1));
    }
    let mut at = table.into_iter();
    let objects = at.by_ref().take(counts.objects).map(|(range, _)| decode_object(&bytes[range], counts)).collect::<Result<_>>()?;
    let symbols = at.by_ref().take(counts.symbols).map(|(range, flag)| symbol_entry(&bytes[range], flag)).collect::<Result<_>>()?;
    Ok((Decoded { conses: pairs, objects, symbols, root }, at))
}

fn symbol_entry(bytes: &[u8], interned: bool) -> Result<(String, bool)> {
    let name = std::str::from_utf8(bytes).map_err(|_| "frozen symbol name is not UTF-8")?;
    Ok((name.to_owned(), interned))
}

/// The object BYTES encode, its edges within COUNTS.
fn decode_object(bytes: &[u8], counts: &Counts) -> Result<DecodedObject> {
    let mut r = Reader::new(bytes, 0)?;
    let edge = |word: u64| Edge::parse(word, counts);
    let object = match r.u8()? {
        KIND_STRING => decode_string(&mut r, &edge)?,
        kind @ (KIND_VECTOR | KIND_RECORD) => {
            let items = r.edges(counts)?;
            if kind == KIND_RECORD && items.is_empty() { return Err("frozen record is empty".into()); }
            if kind == KIND_VECTOR { DecodedObject::Vector(items) } else { DecodedObject::Record(items) }
        }
        KIND_FLOAT => DecodedObject::Float(f64::from_bits(r.u64()?)),
        KIND_BIGNUM => DecodedObject::Bignum(r.bytes()?.to_vec()),
        KIND_BOOL_VECTOR => {
            let len = usize::try_from(r.u64()?).map_err(|_| "frozen bool-vector length overflow")?;
            let bits = r.bytes()?.to_vec();
            if bits.len() != len.div_ceil(8) { return Err("frozen bool-vector length mismatch".into()); }
            DecodedObject::BoolVector { len, bytes: bits }
        }
        KIND_HASH_TABLE => {
            let test = match r.u8()? { 0 => hash::Test::Eq, 1 => hash::Test::Eql, 2 => hash::Test::Equal, _ => return Err("frozen hash table test is invalid".into()) };
            let n = r.count()?;
            let entries = (0..n).map(|_| Ok((edge(r.u64()?)?, edge(r.u64()?)?))).collect::<Result<Vec<_>>>()?;
            DecodedObject::HashTable { test, entries }
        }
        KIND_CHAR_TABLE => decode_char_table(&mut r, &edge)?,
        _ => return Err("frozen object kind is invalid".into()),
    };
    if !r.done() { return Err("frozen object has trailing bytes".into()); }
    Ok(object)
}

fn decode_string(r: &mut Reader, edge: &impl Fn(u64) -> Result<Edge>) -> Result<DecodedObject> {
    let flags = r.u8()?;
    let (multibyte, object) = (flags & STRING_MULTIBYTE != 0, flags & STRING_OBJECT != 0);
    let text = r.bytes()?.to_vec();
    let mut runs = vec![];
    for _ in 0..r.u32()? {
        let (from, to) = (r.count()?, r.count()?);
        if from > to || to > text.len() { return Err("frozen string property run out of range".into()); }
        let mut values = vec![];
        for _ in 0..r.u32()? {
            let key = std::str::from_utf8(r.bytes()?).map_err(|_| "frozen property name is not UTF-8")?.to_owned();
            values.push((key, edge(r.u64()?)?));
        }
        runs.push((from, to, values));
    }
    if multibyte && !internal_encoding(&text) { return Err("frozen multibyte string is not internal encoding".into()); }
    Ok(DecodedObject::String { multibyte, object, bytes: text, runs })
}

fn decode_char_table(r: &mut Reader, edge: &impl Fn(u64) -> Result<Edge>) -> Result<DecodedObject> {
    let (purpose, default, parent) = (edge(r.u64()?)?, edge(r.u64()?)?, edge(r.u64()?)?);
    let extras = (0..r.u32()?).map(|_| edge(r.u64()?)).collect::<Result<Vec<_>>>()?;
    let n = r.count()?;
    let mut runs = Vec::with_capacity(n);
    let mut next = 0;
    for _ in 0..n {
        let (from, to) = (r.index()?, r.index()?);
        if from != next || to < from || to >= char_table::CharTable::LEN { return Err("frozen char-table runs are not a partition".into()); }
        runs.push((from, to, edge(r.u64()?)?));
        next = to + 1;
    }
    if next != char_table::CharTable::LEN { return Err("frozen char-table runs are not a partition".into()); }
    Ok(DecodedObject::CharTable { purpose, default, parent, extras, runs })
}

/// Whether BYTES are a sequence of characters in GNU's internal encoding.
fn internal_encoding(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        match crate::lstring::decode_char(rest) {
            Some((_, width)) => rest = &rest[width..],
            None => return false,
        }
    }
    true
}

impl Vm {
    /// The path of a refusal as Lisp: `car`, `cdr`, `(aref N)`, `(key N)`,
    /// `(value N)`, `(property N)`, `purpose`, `default`, `parent`,
    /// `(extra N)`, `(range FROM)`; in a code graph `(capture N)`,
    /// `(metadata N)`, `document`, `interactive`, `(constant N)`, `cell` and
    /// `body`.
    fn refusal_path(&mut self, path: &[Label]) -> Value {
        let mut items = vec![];
        for label in path {
            let (name, n) = match *label {
                Label::Root => continue,
                Label::Car => ("car", None),
                Label::Cdr => ("cdr", None),
                Label::Aref(n) => ("aref", Some(n)),
                Label::Key(n) => ("key", Some(n)),
                Label::Val(n) => ("value", Some(n)),
                Label::Property(n) => ("property", Some(n)),
                Label::Purpose => ("purpose", None),
                Label::Default => ("default", None),
                Label::Parent => ("parent", None),
                Label::Extra(n) => ("extra", Some(n)),
                Label::Range(n) => ("range", Some(n)),
                Label::Capture(n) => ("capture", Some(n)),
                Label::Metadata(n) => ("metadata", Some(n)),
                Label::Document => ("document", None),
                Label::Interactive => ("interactive", None),
                Label::Constant(n) => ("constant", Some(n)),
                Label::Cell => ("cell", None),
                Label::Body => ("body", None),
            };
            let symbol = self.intern(name);
            items.push(match n {
                None => symbol,
                Some(n) => { let n = Value::integer(n).expect("index fits"); self.list_value(&[symbol, n]) }
            });
        }
        self.list_value(&items)
    }

    /// ROOT's graph as bytes of the encoding, or the first refusal.
    pub(crate) fn encode_frozen(&self, root: Value) -> std::result::Result<Vec<u8>, Refusal> {
        let mut walk = Walk::new(self);
        walk.discover(root)?;
        walk.encode(root)
    }
}

#[cfg(feature = "test-hooks")]
impl Vm {
    /// Place the code graph BYTES as an isolate's take would: its root, a
    /// private copy.
    ///
    /// # Errors
    ///
    /// When BYTES are no code graph, or name what this VM lacks.
    pub fn place_seed(&mut self, bytes: &[u8]) -> Result<crate::Local<'_>> {
        let root = self.place_code(&Arc::new(bytes.to_vec()))?;
        Ok(crate::Local::new(self, root))
    }

    /// A copy of the bytes of the frozen backing V.
    pub(crate) fn backing_bytes(&self, v: Value) -> Result<Vec<u8>> {
        match self.object_if(v) {
            Some(Object::Backing(backing)) => Ok(backing.bytes().map_err(|e| e.to_string())?.into_owned()),
            _ => Err("not a frozen backing".into()),
        }
    }
    /// How the closure V holds its body: `eager`, `pending` (a
    /// compiled-Lisp body) or `lazy`.
    pub(crate) fn function_body_kind(&self, v: Value) -> Result<&'static str> {
        let closure = v.index_if(4).and_then(|i| self.closures.get(i)).ok_or("not a closure")?;
        let f = self.functions.get(closure.function).ok_or("invalid function")?;
        Ok(if f.lazy.is_some() { "lazy" } else if f.pending.is_some() { "pending" } else { "eager" })
    }
}

/// Why a frame's backing was not taken (`Vm::take_backing`).
pub(crate) enum Taken {
    /// Every region id is live: the frame waits for a later take.
    Full(String),
    /// The bytes are no value graph: the frame is spent.
    Malformed(String),
}

/// Why a freeze, thaw or send did not happen.
pub(crate) enum FreezeError {
    Refused(Refusal),
    Failed(String),
    /// The peer's queue (its socket buffer) is full (`isolate.rs`).
    QueueFull,
    /// The peer is gone (`isolate.rs`).
    PeerGone,
}

impl Vm {
    /// `FREEZE_ERROR` as the signal GNU code sees: `(error "Cannot freeze" OBJ
    /// PATH)` for a refusal, `(error TEXT)` otherwise.
    pub(crate) fn freeze_fault(&mut self, error: FreezeError) -> prim::Fault {
        match error {
            FreezeError::Refused(refusal) => {
                let message = self.allocate_object(Object::String(Box::new(data::LispString::new("Cannot freeze"))));
                let path = self.refusal_path(&refusal.path);
                let condition = self.intern("error");
                let data = self.list_value(&[message, refusal.object, path]);
                prim::Fault::Signal(condition, data)
            }
            FreezeError::Failed(text) => prim::Fault::Error(text),
            FreezeError::QueueFull => { let c = self.intern("isolate-queue-full"); prim::Fault::Signal(c, Value::NIL) }
            FreezeError::PeerGone => { let c = self.intern("isolate-died"); prim::Fault::Signal(c, Value::NIL) }
        }
    }
}

#[cfg(test)]
#[path = "frozen_tests.rs"]
mod frozen_tests;
