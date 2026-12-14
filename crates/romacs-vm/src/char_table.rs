//! Character arrays retaining GNU's 64/16/32/128 subdivision history.
//! Native nodes have stable identities, independent of the moving Lisp heap.
use super::{HashMap, HashSet, Result, Value, Vm, data};
use std::sync::Arc;
mod access;
mod flat;
mod literal;
pub(crate) use access::{append_run, uniprop_block};
pub(crate) use flat::{FlatTables, TableReader};
#[cfg(test)]
mod flat_tests;
#[cfg(test)]
mod literal_tests;
#[cfg(test)]
#[path = "char_table/table_tests.rs"]
mod tests;

/// Table versions share immutable nodes. A write replaces the nodes along
/// its path from the root (`CharTableNode::set_range`), so reads need no lock.
/// A detached handle keeps native storage alive. Its Lisp payloads still need
/// a GC root and forwarding through `collector_visit_node`.
pub(super) type CharTableNodeHandle = Arc<CharTableNode>;

/// A Value in a node or a table's ASCII slot. Fixed when the node is made:
/// only a moving collection rewrites one, in place, to where its object
/// went (`collector_visit_node`).
#[derive(romacs_snapshot::Snapshot)]
pub(super) struct NodeValue(std::sync::atomic::AtomicU64);

impl NodeValue {
    fn new(value: Value) -> Self {
        Self(std::sync::atomic::AtomicU64::new(value.0))
    }
    #[inline]
    pub(super) fn get(&self) -> Value {
        Value(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }
    /// The collector's visit of the Value: VISIT may rewrite it.
    fn visit(&self, visit: &mut impl FnMut(&mut Value)) {
        let mut value = self.get();
        visit(&mut value);
        if value != self.get() {
            self.0.store(value.0, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[derive(romacs_snapshot::Snapshot)]
pub(super) enum CharTableSlot {
    Value(NodeValue),
    Node(CharTableNodeHandle),
}

impl Clone for CharTableSlot {
    fn clone(&self) -> Self {
        match self {
            Self::Value(value) => Self::value(value.get()),
            Self::Node(node) => Self::Node(Arc::clone(node)),
        }
    }
}

impl CharTableSlot {
    pub(super) fn value(value: Value) -> Self {
        Self::Value(NodeValue::new(value))
    }
    /// The Value, when the slot holds no node.
    #[inline]
    pub(super) fn get(&self) -> Option<Value> {
        match self {
            Self::Value(value) => Some(value.get()),
            Self::Node(_) => None,
        }
    }
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Value(a), Self::Value(b)) => a.get() == b.get(),
            (Self::Node(a), Self::Node(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(romacs_snapshot::Snapshot)]
pub(super) struct CharTableNode {
    depth: usize,
    min_char: usize,
    slots: Vec<CharTableSlot>,
    /// The collections' epoch (`crate::epoch`) when it was made: a minor
    /// collection reads the nodes made since the last collection and passes
    /// over the rest, whatever table, sub table or cursor it reached them
    /// through. It has no default, so a node cannot be built without one.
    stamp: u64,
    /// Whether no slot holds a node, whatever its depth says (a literal
    /// may put one anywhere): a minor passes over such a node unread when
    /// it is old. Like the stamp, it has no default.
    leaf: bool,
}

impl CharTableNode {
    pub(super) const WIDTHS: [usize; 4] = [65536, 4096, 128, 1];
    pub(super) const SIZES: [usize; 4] = [64, 16, 32, 128];

    /// A node of SLOTS, made now.
    pub(super) fn made(depth: usize, min_char: usize, slots: Vec<CharTableSlot>) -> CharTableNodeHandle {
        let leaf = slots.iter().all(|slot| matches!(slot, CharTableSlot::Value(_)));
        Arc::new(Self { depth, min_char, slots, stamp: born(), leaf })
    }

    fn filled(depth: usize, min_char: usize, value: Value) -> CharTableNodeHandle {
        Self::made(depth, min_char, vec![CharTableSlot::value(value); Self::SIZES[depth]])
    }

    pub(super) fn depth(&self) -> usize {
        self.depth
    }
    pub(super) fn min_char(&self) -> usize {
        self.min_char
    }
    pub(super) fn slots(&self) -> &[CharTableSlot] {
        &self.slots
    }

    #[cfg(test)]
    pub(super) fn get(handle: &CharTableNodeHandle, index: usize) -> Value {
        Self::checked_span(handle, index).expect("valid native character table").0
    }

    /// INDEX's value under HANDLE and the inclusive range of its slot,
    /// checking each node's geometry as it is read (a literal's may be wrong).
    #[inline]
    pub(super) fn checked_span(handle: &CharTableNodeHandle, index: usize) -> Result<(Value, usize, usize)> {
        const GEOMETRY: &str = "invalid sub-char-table geometry";
        let mut node: &Self = handle;
        let mut expect: Option<(usize, usize)> = None;
        loop {
            if expect.is_some_and(|(depth, min_char)| node.depth != depth || node.min_char != min_char) {
                return Err(GEOMETRY.into());
            }
            let offset = index.checked_sub(node.min_char).ok_or(GEOMETRY)?;
            let width = *Self::WIDTHS.get(node.depth).ok_or(GEOMETRY)?;
            let slot_index = offset / width;
            let from = node.min_char + slot_index * width;
            match node.slots.get(slot_index).ok_or(GEOMETRY)? {
                CharTableSlot::Value(value) => return Ok((value.get(), from, from + width - 1)),
                CharTableSlot::Node(_) if node.depth == 3 => return Err(GEOMETRY.into()),
                CharTableSlot::Node(next) => {
                    expect = Some((node.depth + 1, from));
                    node = next;
                }
            }
        }
    }

    pub(super) fn validate_node(node: &Self, depth: usize, min_char: usize) -> Result<()> {
        if depth > 3 || node.depth != depth || node.min_char != min_char || node.slots.len() != Self::SIZES[depth] {
            return Err("invalid sub-char-table geometry".into());
        }
        Ok(())
    }
    pub(super) fn validate_traversal(node: &Self, depth: usize, min_char: usize) -> Result<()> {
        Self::validate_node(node, depth, min_char)?;
        for (i, slot) in node.slots.iter().enumerate() {
            if let CharTableSlot::Node(child) = slot {
                if depth == 3 { return Err("invalid sub-char-table geometry".into()); }
                Self::validate_traversal(child, depth + 1, min_char + i * Self::WIDTHS[depth])?;
            }
        }
        Ok(())
    }

    /// Whether a write of FROM..=TO finds the geometry it expects in the
    /// nodes it only partly covers, the ones it copies.
    fn validate_geometry(&self, depth: usize, min_char: usize, from: usize, to: usize) -> Result<()> {
        if self.depth != depth || self.min_char != min_char { return Err("invalid sub-char-table geometry".into()); }
        let width = Self::WIDTHS[depth];
        let slot_of = |c: usize| c.checked_sub(min_char).map(|offset| offset / width).filter(|&i| i < self.slots.len());
        let (first, last) = (slot_of(from), slot_of(to));
        for i in [first, if last == first { None } else { last }].into_iter().flatten() {
            let CharTableSlot::Node(child) = &self.slots[i] else { continue };
            let start = min_char + i * width;
            if from <= start && start + width - 1 <= to { continue; }
            if depth == 3 { return Err("invalid sub-char-table geometry".into()); }
            child.validate_geometry(depth + 1, start, from, to)?;
        }
        Ok(())
    }

    /// A copy of this node with FROM..=TO as VALUE: slots the range covers
    /// whole take VALUE, a slot it covers in part a new child, made from the
    /// old one or, for a Value, from a node of it. Nodes it does not reach
    /// are shared. A single character's write makes every level down to
    /// depth three, even when its value is the old one (GNU `char_table_set`).
    fn set_range(&self, from: usize, to: usize, value: &CharTableSlot) -> CharTableNodeHandle {
        let (depth, width) = (self.depth, Self::WIDTHS[self.depth]);
        let mut slots = self.slots.clone();
        let first = (from.max(self.min_char) - self.min_char) / width;
        for (i, slot) in slots.iter_mut().enumerate().skip(first) {
            let start = self.min_char + i * width;
            if start > to { break; }
            *slot = if from <= start && start + width - 1 <= to {
                value.clone()
            } else {
                let child = match &*slot {
                    CharTableSlot::Node(child) => Arc::clone(child),
                    CharTableSlot::Value(old) => Self::filled(depth + 1, start, old.get()),
                };
                CharTableSlot::Node(child.set_range(from, to, value))
            };
        }
        Self::made(depth, self.min_char, slots)
    }

    /// HANDLE with FROM..=TO as VALUE: written in place down the path while
    /// no one else holds its nodes (each restamped, so a minor reads it),
    /// copied from the first node that is shared. Only the table's own
    /// `&mut`, through its entry, reaches here, so the write marks it.
    fn write_range(handle: &mut CharTableNodeHandle, from: usize, to: usize, value: &CharTableSlot) {
        match Arc::get_mut(handle) {
            Some(node) => node.set_range_in_place(from, to, value),
            None => *handle = handle.set_range(from, to, value),
        }
    }
    /// `write_range` of the one character C: the path's geometry checked
    /// node by node as it goes down (GNU `char_table_set`), a shared node's
    /// before it is copied.
    fn write_char(handle: &mut CharTableNodeHandle, depth: usize, min_char: usize, c: usize, value: &CharTableSlot) -> Result<()> {
        let Some(node) = Arc::get_mut(handle) else {
            handle.validate_geometry(depth, min_char, c, c)?;
            *handle = handle.set_range(c, c, value);
            return Ok(());
        };
        let width = Self::WIDTHS[depth];
        let i = (c - min_char) / width;
        if node.depth != depth || node.min_char != min_char || i >= node.slots.len() {
            return Err("invalid sub-char-table geometry".into());
        }
        node.stamp = born();
        let slot = &mut node.slots[i];
        if depth == 3 {
            node.leaf &= matches!(value, CharTableSlot::Value(_));
            *slot = value.clone();
        } else if let CharTableSlot::Node(child) = slot {
            return Self::write_char(child, depth + 1, min_char + i * width, c, value);
        } else {
            let old = slot.get().expect("a value slot");
            let mut child = Self::filled(depth + 1, min_char + i * width, old);
            Self::write_char(&mut child, depth + 1, min_char + i * width, c, value)?;
            *slot = CharTableSlot::Node(child);
            node.leaf = false;
        }
        Ok(())
    }
    /// `write_char` of the ASCII character C, when the path down slot 0 is
    /// the table's alone and whole and ASCII, the table's ASCII slot, is
    /// its leaf: written in the leaf. Whether it was; when not, nothing is
    /// written.
    fn write_ascii(handle: &mut CharTableNodeHandle, ascii: &mut CharTableSlot, c: usize, value: &CharTableSlot) -> bool {
        let mut handle = handle;
        for depth in 0..3 {
            let Some(node) = Arc::get_mut(handle) else { return false };
            if node.depth != depth || node.min_char != 0 { return false; }
            let CharTableSlot::Node(child) = &mut node.slots[0] else { return false };
            handle = child;
        }
        if !matches!(ascii, CharTableSlot::Node(node) if Arc::ptr_eq(node, handle)) { return false; }
        *ascii = CharTableSlot::value(Value::NIL);
        let written = match Arc::get_mut(handle) {
            Some(leaf) if leaf.depth == 3 && leaf.min_char == 0 && c < leaf.slots.len() => {
                leaf.stamp = born();
                leaf.leaf &= matches!(value, CharTableSlot::Value(_));
                leaf.slots[c] = value.clone();
                true
            }
            _ => false,
        };
        *ascii = CharTableSlot::Node(Arc::clone(handle));
        written
    }
    fn set_range_in_place(&mut self, from: usize, to: usize, value: &CharTableSlot) {
        let (depth, width, min_char) = (self.depth, Self::WIDTHS[self.depth], self.min_char);
        self.stamp = born();
        let first = (from.max(min_char) - min_char) / width;
        for (i, slot) in self.slots.iter_mut().enumerate().skip(first) {
            let start = min_char + i * width;
            if start > to { break; }
            if from <= start && start + width - 1 <= to {
                *slot = value.clone();
            } else if let CharTableSlot::Node(child) = slot {
                Self::write_range(child, from, to, value);
            } else {
                let old = slot.get().expect("a value slot");
                let mut child = Self::filled(depth + 1, start, old);
                Self::write_range(&mut child, from, to, value);
                *slot = CharTableSlot::Node(child);
            }
            self.leaf &= matches!(slot, CharTableSlot::Value(_));
        }
    }

    pub(super) fn storage_bytes(handle: &CharTableNodeHandle, capacity: bool, seen: &mut HashSet<usize>) -> usize {
        if !seen.insert(char_table_node_id(handle)) { return 0; }
        2 * size_of::<usize>() + size_of::<Self>()
            + if capacity { handle.slots.capacity() } else { handle.slots.len() } * size_of::<CharTableSlot>()
            + handle.slots.iter().map(|slot| match slot {
                CharTableSlot::Value(_) => 0,
                CharTableSlot::Node(child) => Self::storage_bytes(child, capacity, seen),
            }).sum::<usize>()
    }
}

/// Identity stays valid while a handle is retained, including across Lisp GC.
pub(super) fn char_table_node_id(node: &CharTableNodeHandle) -> usize {
    Arc::as_ptr(node) as usize
}

/// chartab.c `Foptimize_char_table` of ROOT: a new root, every sub-table whose
/// slots are all values SAME as the first collapsed to that value, children
/// first.
pub(super) fn optimize<E>(root: &CharTableNode, same: &mut impl FnMut(Value, Value) -> std::result::Result<bool, E>) -> std::result::Result<CharTableNodeHandle, E> {
    let mut slots = root.slots.clone();
    for slot in &mut slots {
        if let CharTableSlot::Node(child) = slot {
            *slot = optimize_node(&Arc::clone(child), same)?;
        }
    }
    Ok(CharTableNode::made(root.depth, root.min_char, slots))
}

fn optimize_node<E>(node: &CharTableNode, same: &mut impl FnMut(Value, Value) -> std::result::Result<bool, E>) -> std::result::Result<CharTableSlot, E> {
    let optimized = optimize(node, same)?;
    let Some(first) = optimized.slots[0].get() else { return Ok(CharTableSlot::Node(optimized)) };
    for slot in &optimized.slots[1..] {
        match slot.get() {
            Some(this) if same(this, first)? => {}
            _ => return Ok(CharTableSlot::Node(optimized)),
        }
    }
    Ok(CharTableSlot::value(first))
}

/// A table's write, for the tests to count.
#[inline]
fn wrote() {
    #[cfg(test)]
    tests::WROTE.with(|n| n.set(n.get() + 1));
}

/// A read of one character that descended a table's nodes.
#[inline]
fn read() {
    #[cfg(test)]
    tests::READS.with(|n| n.set(n.get() + 1));
}
/// A read of a row of characters (`flat`).
#[inline]
fn row_read() {
    #[cfg(test)]
    tests::ROW_READS.with(|n| n.set(n.get() + 1));
}
#[cfg(test)]
pub(crate) fn reads() -> [usize; 2] {
    [&tests::READS, &tests::ROW_READS].map(|count| count.with(std::cell::Cell::get))
}

use crate::epoch::born;

/// The next table serial: one per table made, copied or read, never handed
/// out twice in a process or across the world image it restores.
static SERIALS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
fn fresh_serial() -> u64 {
    SERIALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
/// The next table serial, as a world image records it.
pub(crate) fn image_serials() -> u64 {
    SERIALS.load(std::sync::atomic::Ordering::Relaxed)
}
/// Continue a restored world's SERIALS: a table in it keeps its serial.
pub(crate) fn restore_serials(serials: u64) {
    SERIALS.fetch_max(serials, std::sync::atomic::Ordering::Relaxed);
}

/// The collector's own visit of HANDLE's Values, which forwarding rewrites in
/// place (`tests/no_remote_references.rs` keeps it there). `map_entries` and
/// `entry_values` walk in its order. Callers may share SEEN across table and
/// cursor roots during a collection, so a node is visited once.
/// With SINCE not 0, a minor collection's visit: the Values of the nodes
/// made at or after it. A node older than that holds none younger, nor do
/// its children, which are older still; an old node that is not a leaf is
/// still descended, as a literal's sub-tables may be younger than nothing
/// the stamps can show.
pub(super) fn collector_visit_node(
    handle: &CharTableNodeHandle,
    seen: &mut HashSet<usize>,
    since: u64,
    visit: &mut impl FnMut(&mut Value),
) {
    if !seen.insert(char_table_node_id(handle)) { return; }
    let written = handle.stamp >= since;
    if !written && handle.leaf { return; }
    for slot in &handle.slots {
        match slot {
            CharTableSlot::Value(value) => if written { value.visit(visit) },
            CharTableSlot::Node(child) => collector_visit_node(child, seen, since, visit),
        }
    }
}

/// HANDLE with every Value through MAP, once a node: a node met again,
/// shared within the table, is its first copy again (MADE).
fn map_node(handle: &CharTableNodeHandle, made: &mut HashMap<usize, CharTableNodeHandle>, map: &mut impl FnMut(&mut Value)) -> CharTableNodeHandle {
    if let Some(copy) = made.get(&char_table_node_id(handle)) { return Arc::clone(copy); }
    let slots = handle.slots.iter().map(|slot| match slot {
        CharTableSlot::Value(value) => {
            let mut new = value.get();
            map(&mut new);
            CharTableSlot::value(new)
        }
        CharTableSlot::Node(child) => CharTableSlot::Node(map_node(child, made, map)),
    }).collect();
    let copy = CharTableNode::made(handle.depth, handle.min_char, slots);
    made.insert(char_table_node_id(handle), Arc::clone(&copy));
    copy
}

/// INDEX's value in the table of ROOT, ASCII and DEFAULT (the default for
/// nil) and the inclusive character range of its slot.
#[inline]
fn span(root: &CharTableNodeHandle, ascii: &CharTableSlot, default: Value, index: usize) -> Result<(Value, usize, usize)> {
    read();
    if index >= CharTable::LEN { return Err("index out of range".into()); }
    let (value, from, to) = match ascii {
        _ if index >= 128 => {
            let (value, from, to) = CharTableNode::checked_span(root, index)?;
            (value, from.max(128), to)
        }
        CharTableSlot::Value(value) => (value.get(), 0, 127),
        CharTableSlot::Node(node) => {
            if node.depth != 3 || node.min_char != 0 { return Err("invalid ASCII sub-char-table".into()); }
            match node.slots.get(index) {
                Some(CharTableSlot::Value(value)) => (value.get(), index, index),
                _ => return Err("invalid ASCII sub-char-table".into()),
            }
        }
    };
    Ok((if value == Value::NIL { default } else { value }, from, to))
}

/// A char-table's own values, read without the VM, for the length of one
/// scan: its nodes are shared, not copied.  `WidthRule` reads
/// `char-width-table` through these, its parents' after it.
#[derive(Clone)]
pub(crate) struct CharTableView {
    root: CharTableNodeHandle,
    ascii: CharTableSlot,
    default: Value,
}

impl CharTableView {
    /// INDEX's value, the default for nil (nil out of range).
    pub(crate) fn get(&self, index: usize) -> Value {
        span(&self.root, &self.ascii, self.default, index).map_or(Value::NIL, |(value, ..)| value)
    }
}

/// A table's count of its writes, shared with its views (`flat`), which
/// read it to know the version they hold is still the table's.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(super) struct Version(Arc<std::sync::atomic::AtomicU64>);

impl Version {
    #[inline]
    pub(super) fn get(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Only the table writes it, on its VM's thread: no read-modify-write.
    fn bump(&self) {
        self.0.store(self.get() + 1, std::sync::atomic::Ordering::Relaxed);
    }
    pub(super) fn share(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

#[derive(romacs_snapshot::Snapshot)]
pub(super) struct CharTable {
    purpose: Value,
    /// What the table holds, a version of it: a write makes a new root.
    root: CharTableNodeHandle,
    ascii: CharTableSlot,
    default: Value,
    parent: Value,
    extras: Vec<Value>,
    /// Counts the writes to its characters, default, parent and extra slots:
    /// the table's version, for what is derived from it. Its views hold it
    /// too (`flat`), to see a write with one load and no lookup of the
    /// table; only the table writes it.
    edits: Version,
    /// This table among all others, made, copied or read (`fresh_serial`):
    /// what derived data keys on, since an address may be reused or moved.
    serial: u64,
}

impl CharTable {
    /// Whether no character has a value, as a new table's: read without
    /// walking any subdivision, which a table with values has.
    pub(crate) fn is_empty(&self) -> bool {
        let nil = |slot: &CharTableSlot| slot.get() == Some(Value::NIL);
        self.default == Value::NIL && self.parent == Value::NIL && self.root.slots.iter().all(nil)
    }
}

/// A copy shares the nodes: a write to either makes its own path. Its
/// ASCII slot is read from the root, as `copy_char_table`'s.
impl Clone for CharTable {
    fn clone(&self) -> Self {
        Self {
            purpose: self.purpose,
            root: Arc::clone(&self.root),
            ascii: Self::ascii_from_root(&self.root),
            default: self.default,
            parent: self.parent,
            extras: self.extras.clone(),
            edits: Version::default(),
            serial: fresh_serial(),
        }
    }
}

impl CharTable {
    pub const LEN: usize = 0x40_00_00;
    pub(crate) const CATEGORY: &str = "category-table";
    pub(crate) const CATEGORY_SLOTS: usize = 2;
    pub(super) fn ascii_from_root(root: &CharTableNodeHandle) -> CharTableSlot {
        Self::root_ascii(root).clone()
    }
    fn root_ascii(root: &CharTableNodeHandle) -> &CharTableSlot {
        let mut slot = &root.slots[0];
        for _ in 0..2 {
            match slot {
                CharTableSlot::Value(_) => break,
                CharTableSlot::Node(node) => slot = &node.slots[0],
            }
        }
        slot
    }
    pub(super) fn print_slots(&self) -> Vec<CharTableSlot> {
        let mut slots = vec![CharTableSlot::value(self.default), CharTableSlot::value(self.parent),
            CharTableSlot::value(self.purpose), self.ascii.clone()];
        slots.extend(self.root.slots.iter().cloned());
        slots.extend(self.extras.iter().copied().map(CharTableSlot::value));
        slots
    }
    /// A new table sharing OTHER's nodes, as `copy-sequence` makes one.
    #[cfg(test)]
    pub(super) fn sharing_nodes_of(other: &Self) -> Self {
        Self { root: Arc::clone(&other.root), ascii: other.ascii.clone(), ..Self::new(Value::NIL) }
    }
    pub(super) fn root(&self) -> &CharTableNodeHandle {
        &self.root
    }
    pub(super) fn default(&self) -> Value {
        self.default
    }
    pub(super) fn parent(&self) -> Value {
        self.parent
    }
    /// This table among all others, and how often it was written.
    pub(super) fn edits(&self) -> (u64, u64) {
        (self.serial, self.edits.get())
    }
    /// The table's identity: never another table's, its copies' included.
    pub(super) fn serial(&self) -> u64 {
        self.serial
    }
    pub(super) fn purpose(&self) -> Value {
        self.purpose
    }
    pub(super) fn extras(&self) -> &[Value] {
        &self.extras
    }
    /// Every write passes here: a new version.
    fn touched(&mut self) {
        wrote();
        self.edits.bump();
    }
    /// ROOT as the table's contents, and its ASCII slot read from it.
    fn replace_root(&mut self, root: CharTableNodeHandle) {
        self.root = root;
        self.reset_ascii();
    }
    /// Extra slot I, which must exist, as VALUE.
    pub(super) fn set_extra(&mut self, i: usize, value: Value) {
        self.touched();
        self.extras[i] = value;
    }
    /// Every extra slot, as VALUES, one each.
    pub(super) fn set_extras(&mut self, values: &[Value]) {
        self.touched();
        self.extras.copy_from_slice(values);
    }
    pub fn new(purpose: Value) -> Self {
        Self { purpose, root: CharTableNode::filled(0, 0, Value::NIL), ascii: CharTableSlot::value(Value::NIL), default: Value::NIL, parent: Value::NIL, extras: vec![], edits: Version::default(), serial: fresh_serial() }
    }
    pub fn initialize(&mut self, count: usize, init: Value) -> Result<()> {
        self.extras.try_reserve_exact(count).map_err(|_| "Memory exhausted".to_owned())?;
        self.extras.resize(count, init);
        self.set_default(init);
        self.fill(&CharTableSlot::value(init));
        Ok(())
    }
    /// Raw fields for the uniform-table printer. A retained child is not uniform
    /// structurally, even if all of its leaves contain the same value.
    #[cfg(test)]
    pub fn uniform_print_fields(&self) -> Option<Vec<Value>> {
        let content = self.root.slots[0].get()?;
        if !self.root.slots.iter().all(|slot| slot.get() == Some(content)) { return None; }
        let mut fields = Vec::with_capacity(68 + self.extras.len());
        fields.extend([self.default, self.parent, self.purpose, self.ascii.get()?]);
        fields.extend(std::iter::repeat_n(content, 64));
        fields.extend(self.extras.iter().copied());
        Some(fields)
    }
    pub(super) fn validate_mapping(&self) -> Result<()> {
        CharTableNode::validate_traversal(&self.root, 0, 0)?;
        if !self.ascii.same(&Self::ascii_from_root(&self.root)) {
            return Err("mapping independent ASCII slot is not supported".into());
        }
        Ok(())
    }
    pub fn get(&self, index: usize) -> Result<Value> {
        self.span(index).map(|(value, ..)| value)
    }
    /// No character has a value of its own, nor a default.
    pub(crate) fn all_nil(&self) -> bool {
        fn nil(slot: &CharTableSlot) -> bool {
            match slot {
                CharTableSlot::Value(value) => value.get() == Value::NIL,
                CharTableSlot::Node(node) => node.slots.iter().all(nil),
            }
        }
        self.default == Value::NIL && nil(&self.ascii) && self.root.slots.iter().all(nil)
    }
    /// `char_table_ref_and_range` at slot granularity: INDEX's value (the
    /// default for nil) and the inclusive character range of its slot. ASCII
    /// reads the table's own ASCII slot, which a literal may detach from the
    /// root; the root's range for a higher character starts above it.
    #[inline]
    pub(crate) fn span(&self, index: usize) -> Result<(Value, usize, usize)> {
        span(&self.root, &self.ascii, self.default, index)
    }
    /// A read view of this table's own values that shares its nodes.
    pub(crate) fn view(&self) -> CharTableView {
        CharTableView { root: self.root.clone(), ascii: self.ascii.clone(), default: self.default }
    }
    pub fn set(&mut self, index: usize, value: Value) -> Result<()> {
        self.set_range(index, index, value)
    }
    pub fn set_range(&mut self, from: usize, to: usize, value: Value) -> Result<()> {
        self.set_range_slot(from, to, CharTableSlot::value(value))
    }
    /// FROM..=TO as VALUE, in a new root. An ASCII character's write to a
    /// detached ASCII slot (a literal's) goes to that slot alone, as GNU's.
    pub(super) fn set_range_slot(&mut self, from: usize, to: usize, value: CharTableSlot) -> Result<()> {
        if from >= Self::LEN || to >= Self::LEN { return Err("index out of range".into()); }
        if from > to {
            self.touched();
            return Ok(());
        }
        if from == to && from < 128 {
            if CharTableNode::write_ascii(&mut self.root, &mut self.ascii, from, &value) {
                self.touched();
                return Ok(());
            }
            if let CharTableSlot::Node(node) = &self.ascii
                && !self.ascii.same(Self::root_ascii(&self.root)) {
                if node.depth != 3 || node.min_char != 0 || from >= node.slots.len() {
                    return Err("invalid ASCII sub-char-table".into());
                }
                let mut slots = node.slots.clone();
                slots[from] = value;
                self.touched();
                self.ascii = CharTableSlot::Node(CharTableNode::made(3, 0, slots));
                return Ok(());
            }
        }
        // A refused single write finds the bad node before it writes a slot.
        if from != to { self.root.validate_geometry(0, 0, from, to)?; }
        // The ASCII slot shares the root's first leaf: let go of it, so the
        // write may find the path its own, and read it again after.
        if from < 128 { self.ascii = CharTableSlot::value(Value::NIL); }
        let wrote = if from == to {
            CharTableNode::write_char(&mut self.root, 0, 0, from, &value)
        } else {
            CharTableNode::write_range(&mut self.root, from, to, &value);
            Ok(())
        };
        if from < 128 { self.ascii = Self::ascii_from_root(&self.root); }
        wrote?;
        self.touched();
        Ok(())
    }
    /// Every root slot SLOT, as a new table's are.
    pub(super) fn fill(&mut self, slot: &CharTableSlot) {
        self.touched();
        self.replace_root(CharTableNode::made(0, 0, vec![slot.clone(); CharTableNode::SIZES[0]]));
    }
    pub(super) fn set_default(&mut self, value: Value) {
        self.touched();
        self.default = value;
    }
    pub(super) fn set_purpose(&mut self, value: Value) {
        self.touched();
        self.purpose = value;
    }
    pub(super) fn set_parent(&mut self, value: Value) {
        self.touched();
        self.parent = value;
    }
    /// The ASCII slot read again from the root, after a write below it
    /// (`set_char_table_ascii`).
    pub(super) fn reset_ascii(&mut self) {
        let ascii = Self::ascii_from_root(&self.root);
        if !ascii.same(&self.ascii) {
            self.touched();
            self.ascii = ascii;
        }
    }
    /// The 128-character block at FROM as the depth-three node of VALUES
    /// that a compressed block decodes to (`uniprop_table_uncompress`). The
    /// new slot.
    pub(super) fn expand(&mut self, from: usize, values: Vec<Value>) -> Result<CharTableSlot> {
        let expanded = CharTableSlot::Node(CharTableNode::made(3, from, values.into_iter().map(CharTableSlot::value).collect()));
        self.set_range_slot(from, from + 127, expanded.clone())?;
        Ok(expanded)
    }
    /// ROOT, made from this table's (`optimize`), as its contents.
    pub(super) fn set_root(&mut self, root: CharTableNodeHandle) {
        self.touched();
        self.replace_root(root);
    }
    /// Every character entry's Value, by `map_entries`' own walk: a read.
    pub(crate) fn entry_values(&self) -> Vec<Value> {
        let mut out = Vec::new();
        collector_visit_node(&self.root, &mut HashSet::default(), 0, &mut |value| out.push(*value));
        out
    }
    /// Rewrite every character entry (not purpose, default, parent or
    /// extras), as `map_char_table` + set-char-table-range would.
    pub(crate) fn map_entries(&mut self, map: &mut impl FnMut(&mut Value)) {
        let root = map_node(&self.root, &mut HashMap::default(), map);
        self.touched();
        self.replace_root(root);
    }
    /// The collector's own visit of every Value, as `collector_visit_node`'s:
    /// with SINCE not 0, of the table's own few Values and of its nodes made
    /// since.
    pub(super) fn collector_visit_values(&mut self, seen: &mut HashSet<usize>, since: u64, visit: &mut impl FnMut(&mut Value)) {
        visit(&mut self.purpose);
        visit(&mut self.default);
        visit(&mut self.parent);
        for value in &mut self.extras { visit(value); }
        match &self.ascii {
            CharTableSlot::Value(value) => value.visit(visit),
            CharTableSlot::Node(node) => collector_visit_node(node, seen, since, visit),
        }
        collector_visit_node(&self.root, seen, since, visit);
    }
    pub fn storage_bytes(&self, capacity: bool) -> usize {
        self.storage_bytes_seen(capacity, &mut HashSet::default())
    }
    pub(super) fn storage_bytes_seen(&self, capacity: bool, seen: &mut HashSet<usize>) -> usize {
        size_of::<Self>()
            + CharTableNode::storage_bytes(&self.root, capacity, seen)
            + match &self.ascii { CharTableSlot::Value(_) => 0, CharTableSlot::Node(node) => CharTableNode::storage_bytes(node, capacity, seen) }
            + if capacity { self.extras.capacity() } else { self.extras.len() } * size_of::<Value>()
    }
}

#[cfg(test)]
#[test]
fn node_visits_deduplicate_shared_identity_per_walk() {
    let mut table = CharTable::new(Value::NIL);
    let shared = CharTableNode::filled(1, 0, Value::TRUE);
    let mut slots = table.root.slots.clone();
    slots[0] = CharTableSlot::Node(Arc::clone(&shared));
    slots[1] = CharTableSlot::Node(Arc::clone(&shared));
    table.root = CharTableNode::made(0, 0, slots);
    let mut count = 0;
    table.collector_visit_values(&mut HashSet::default(), 0, &mut |value| {
        if *value == Value::TRUE { count += 1; }
    });
    assert_eq!(count, 16, "each physical slot is visited once, not each incoming edge");
    let mut seen = HashSet::default();
    collector_visit_node(&table.root, &mut seen, 0, &mut |_| {});
    let mut revisits = 0;
    collector_visit_node(&shared, &mut seen, 0, &mut |_| { revisits += 1; });
    assert_eq!(revisits, 0, "shared collector state also covers a retained handle");
}
