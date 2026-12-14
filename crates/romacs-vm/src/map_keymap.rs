//! Resumable keymap/chartab walkers. Native handles retain precisely the active
//! GNU subtable, even if a callback replaces its former parent's slot.
use super::{Arc, HashSet, Value};
use crate::char_table::{
    CharTableNode, CharTableNodeHandle, CharTableSlot, collector_visit_node,
};
use crate::prim::{Fault, Leaf};
#[cfg(test)]
#[path = "map_keymap_gc_tests.rs"]
mod gc_tests;

#[derive(Clone, romacs_snapshot::Snapshot)]
enum Phase {
    Read,
    Child,
    Parent(Value),
    Emitted(Value),
}
#[derive(Clone, romacs_snapshot::Snapshot)]
struct Frame {
    node: CharTableNodeHandle,
    top: Value,
    from: usize,
    to: i64,
    index: usize,
    phase: Phase,
    decoder: bool,
    /// Whether a write replaced the slot this walk came down through: the
    /// walk keeps the node, as GNU's keeps a detached sub-table.
    detached: bool,
}
impl Frame {
    fn new(node: CharTableNodeHandle, top: Value, from: usize, to: i64) -> Self {
        let index = from.saturating_sub(node.min_char()) / CharTableNode::WIDTHS[node.depth()];
        Self {
            node,
            top,
            from,
            to,
            index,
            phase: Phase::Read,
            decoder: false,
            detached: false,
        }
    }

    fn position(&self) -> Option<usize> {
        if self.index >= self.node.slots().len() { return None; }
        let start = self.node.min_char() + self.index * CharTableNode::WIDTHS[self.node.depth()];
        (start <= usize::try_from(self.to).ok()?).then_some(start)
    }
}
#[derive(Clone, romacs_snapshot::Snapshot)]
struct Chartab {
    table: Value,
    frames: Vec<Frame>,
    val: Value,
    from: usize,
    to: i64,
    final_emitted: bool,
    range: Option<Value>,
    final_decoder: bool,
}
impl Chartab {
    fn new(cx: &mut Leaf<'_>, table: Value) -> Result<Self, Fault> {
        cx.map_table_validate(table)?;
        let root = cx.map_table_root(table);
        let to = i64::from(crate::lstring::MAX_CHAR);
        Ok(Self {
            table,
            val: cx.map_table_first(table)?,
            frames: vec![Frame::new(root, table, 0, to)],
            from: 0,
            to,
            final_emitted: false,
            range: None,
            final_decoder: false,
        })
    }
    fn parent(
        &mut self,
        cx: &mut Leaf<'_>,
        top: Value,
        from: usize,
        to: i64,
    ) -> Result<bool, Fault> {
        let parent = cx.map_table_parent(top);
        if parent == Value::NIL {
            return Ok(false);
        }
        cx.map_table_validate(parent)?;
        // GNU samples using the caller-local FROM, but recursion starts at
        // the shared range car, which a nested child may already have advanced.
        self.val = cx.map_table_raw_default(parent, from)?;
        self.frames
            .push(self.frame(cx, cx.map_table_root(parent), parent, self.from, to));
        Ok(true)
    }
    /// GNU's walk holds the sub-tables it is in, which a callback's write
    /// changes in place, so it reads what the callback wrote ahead of it.
    /// A write here makes new nodes and a new root: each frame takes the
    /// node now where it came down, while that is still a node of its
    /// place. One a whole-slot write replaced stays the walk's.
    fn follow_writes(&mut self, cx: &Leaf<'_>) -> Result<(), Fault> {
        for k in 0..self.frames.len() {
            let now = if k == 0 || self.frames[k].top != self.frames[k - 1].top {
                cx.map_table_root(self.frames[k].top)
            } else {
                let parent = &self.frames[k - 1];
                match parent.node.slots().get(parent.index) {
                    Some(CharTableSlot::Node(node)) if !parent.detached => Arc::clone(node),
                    _ => {
                        self.frames[k].detached = true;
                        continue;
                    }
                }
            };
            let frame = &mut self.frames[k];
            if frame.detached || Arc::ptr_eq(&now, &frame.node) { continue; }
            if now.depth() == frame.node.depth() && now.min_char() == frame.node.min_char() {
                frame.node = now;
            } else {
                frame.detached = true;
            }
        }
        // Callbacks may mutate the table between resumptions. A node keeps its
        // geometry for life and was checked when the walk entered it, so only
        // the slot counts the index arithmetic relies on are rechecked.
        for frame in &self.frames {
            let n = &frame.node;
            if n.depth() > 3 || n.slots().len() != CharTableNode::SIZES[n.depth()] {
                return Err(Fault::Error("invalid sub-char-table geometry".into()));
            }
        }
        Ok(())
    }

    /// The end of the preceding inclusive run. A boundary at zero gives
    /// the empty range ending at -1, including during parent walks.
    fn preceding(start: usize) -> Result<i64, Fault> {
        i64::try_from(start).map(|c| c - 1)
            .map_err(|_| Fault::Error("invalid sub-char-table geometry".into()))
    }

    /// Snapshot the next binding before a callback can change its slot.
    /// A child or a parent takes over the walk until its frame is popped.
    fn read(&mut self, cx: &mut Leaf<'_>, n: usize, start: usize) -> Result<Option<Value>, Fault> {
        let frame = &self.frames[n];
        let top = frame.top;
        match cx.map_table_slot(top, &frame.node, frame.index)? {
            CharTableSlot::Node(node) => {
                let depth = frame.node.depth();
                CharTableNode::validate_node(&node, depth + 1, start).map_err(Fault::Error)?;
                let end = start + CharTableNode::WIDTHS[depth];
                if usize::try_from(frame.to).is_ok_and(|to| to >= end) {
                    self.to = Self::preceding(end)?;
                }
                self.frames[n].phase = Phase::Child;
                self.frames.push(self.frame(cx, node, top, self.from, self.to));
            }
            CharTableSlot::Value(slot) => {
                let mut value = slot.get();
                if value == Value::NIL { value = cx.map_table_default(top); }
                if value == self.val {
                    self.advance(cx, n);
                } else {
                    self.frames[n].phase = Phase::Parent(value);
                    if self.val == Value::NIL {
                        self.to = Self::preceding(start)?;
                        if self.parent(cx, top, self.frames[n].from, self.to)? {
                            return Ok(None);
                        }
                    }
                    return Ok(Some(value));
                }
            }
        }
        Ok(None)
    }

    fn next(&mut self, cx: &mut Leaf<'_>) -> Result<Option<(Value, Value)>, Fault> {
        self.follow_writes(cx)?;
        loop {
            let Some(frame) = self.frames.last() else {
                if self.final_emitted { return Ok(None); }
                if self.val == Value::NIL && self.parent(cx, self.table, self.from, self.to)? {
                    self.table = cx.map_table_parent(self.table);
                    continue;
                }
                self.final_emitted = true;
                self.sync_range(cx);
                return (self.val != Value::NIL)
                    .then(|| self.binding(cx, self.table, self.final_decoder)).transpose();
            };
            let Some(start) = frame.position() else {
                self.frames.pop();
                continue;
            };
            let n = self.frames.len() - 1;
            let value = match frame.phase {
                Phase::Child => { self.advance(cx, n); continue; }
                Phase::Emitted(value) => { self.transition(cx, n, start, value); continue; }
                Phase::Parent(value) => value,
                Phase::Read => {
                    let Some(value) = self.read(cx, n, start)? else { continue; };
                    value
                }
            };
            if self.val != Value::NIL && self.val != value {
                self.to = Self::preceding(start)?;
                let frame = &mut self.frames[n];
                frame.phase = Phase::Emitted(value);
                let (top, decoder) = (frame.top, frame.decoder);
                return self.binding(cx, top, decoder).map(Some);
            }
            self.transition(cx, n, start, value);
        }
    }
    fn frame(
        &self,
        cx: &Leaf<'_>,
        node: CharTableNodeHandle,
        top: Value,
        from: usize,
        to: i64,
    ) -> Frame {
        let mut frame = Frame::new(node, top, from, to);
        frame.decoder = self.range.is_some() && cx.map_table_has_decoder(top);
        frame
    }
    fn binding(
        &self,
        cx: &mut Leaf<'_>,
        top: Value,
        decoder: bool,
    ) -> Result<(Value, Value), Fault> {
        let value = if decoder {
            cx.map_table_decode(top, self.val)?
        } else {
            self.val
        };
        Ok((self.key(cx), value))
    }
    fn sync_range(&self, cx: &mut Leaf<'_>) {
        if let Some(range) = self.range {
            cx.setcar(range, Value::expect_fixnum(self.from))
                .unwrap_or_else(|_| unreachable!("live traversal range"));
            cx.setcdr(range, Value::expect_fixnum(self.to))
                .unwrap_or_else(|_| unreachable!("live traversal range"));
        }
    }
    fn key(&self, cx: &mut Leaf<'_>) -> Value {
        self.sync_range(cx);
        if usize::try_from(self.to) == Ok(self.from) {
            Value::expect_fixnum(self.to)
        } else {
            self.range.unwrap_or_else(|| key(cx, self.from, self.to))
        }
    }
    fn advance(&mut self, cx: &mut Leaf<'_>, n: usize) {
        self.to = self.frames[n].to;
        self.frames[n].index += 1;
        self.frames[n].phase = Phase::Read;
        self.sync_range(cx);
    }
    fn transition(&mut self, cx: &mut Leaf<'_>, n: usize, c: usize, this: Value) {
        self.val = this;
        self.from = c;
        self.frames[n].from = c;
        self.advance(cx, n);
    }
    fn visit(&mut self, seen: &mut HashSet<usize>, since: u64, visit: &mut impl FnMut(&mut Value)) {
        visit(&mut self.table);
        visit(&mut self.val);
        if let Some(range) = &mut self.range {
            visit(range);
        }
        for f in &mut self.frames {
            visit(&mut f.top);
            match &mut f.phase {
                Phase::Parent(v) | Phase::Emitted(v) => visit(v),
                Phase::Read | Phase::Child => {}
            }
            collector_visit_node(&f.node, seen, since, visit);
        }
    }
}
fn key(cx: &mut Leaf<'_>, from: usize, to: i64) -> Value {
    let from = Value::expect_fixnum(from);
    let to = Value::expect_fixnum(to);
    if from == to { from } else { cx.cons(from, to) }
}
#[derive(Clone, romacs_snapshot::Snapshot)]
enum MapFrame {
    Resolve {
        object: Value,
        required: bool,
    },
    Outer(Value),
    Embedded(Value),
    Tail(Value),
    Advance(Value),
    Vector {
        tail: Value,
        vector: Value,
        index: usize,
        len: usize,
    },
    Table {
        tail: Value,
        table: Chartab,
    },
}
/// The traversals `map-keymap`, `map-keymap-internal` and `map-char-table`
/// have under way, by index: each is held by the activation its first
/// callback opens (`Vm::hold_cursor`), whose every exit, a throw's too,
/// closes it. Their values are roots (`collector_visit_values`).
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Cursors(Vec<Option<Cursor>>);
impl Cursors {
    /// Open CURSOR at the first free index.
    pub(super) fn open(&mut self, cursor: Cursor) -> usize {
        if let Some(i) = self.0.iter().position(Option::is_none) {
            self.0[i] = Some(cursor);
            i
        } else {
            self.0.push(Some(cursor));
            self.0.len() - 1
        }
    }
    pub(crate) fn close(&mut self, i: usize) {
        if let Some(slot) = self.0.get_mut(i) { *slot = None; }
        while self.0.last().is_some_and(Option::is_none) { self.0.pop(); }
    }
    /// The open cursor INDEX names, out of the table while it steps.
    pub(super) fn take(&mut self, index: Value) -> Option<(usize, Cursor)> {
        let i = index.index_value()?;
        Some((i, self.0.get_mut(i)?.take()?))
    }
    pub(super) fn put(&mut self, i: usize, cursor: Cursor) {
        self.0[i] = Some(cursor);
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Every value the open cursors hold, each native node's once (SEEN).
    pub(crate) fn collector_visit_values(&mut self, seen: &mut HashSet<usize>, since: u64, visit: &mut impl FnMut(&mut Value)) {
        for cursor in self.0.iter_mut().flatten() {
            cursor.collector_visit_values(seen, since, visit);
        }
    }
}
pub(super) enum Advance {
    Binding(Value, Value),
    Load(Value, Value),
    Done(Value),
}
#[derive(romacs_snapshot::Snapshot)]
pub(super) struct Cursor {
    stack: Vec<MapFrame>,
    internal: bool,
    result: Value,
}
impl Cursor {
    pub(super) fn new(map: Value, internal: bool) -> Self {
        Self {
            stack: vec![MapFrame::Resolve {
                object: map,
                required: true,
            }],
            internal,
            result: Value::NIL,
        }
    }
    pub(super) fn char_table(cx: &mut Leaf<'_>, value: Value) -> Result<Self, Fault> {
        let mut table = Chartab::new(cx, value)?;
        table.final_decoder = cx.map_table_has_decoder(value);
        table.frames[0].decoder = table.final_decoder;
        table.range = Some(cx.cons(Value::expect_fixnum(0), Value::expect_fixnum(table.to)));
        Ok(Self {
            stack: vec![MapFrame::Table {
                tail: Value::NIL,
                table,
            }],
            internal: false,
            result: Value::NIL,
        })
    }
    fn resolve(&mut self, cx: &Leaf<'_>, object: Value, required: bool) -> Result<Option<Advance>, Fault> {
        match cx.map_resolve(object, true)? {
            Some((definition, true)) => {
                self.stack.push(MapFrame::Resolve { object, required });
                return Ok(Some(Advance::Load(definition, object)));
            }
            Some((map, false)) if self.internal => {
                let (_, tail) = cx.pair(map).ok_or_else(|| Fault::Wrong("keymapp", object))?;
                self.stack.push(MapFrame::Tail(tail));
            }
            Some((map, false)) => self.stack.push(MapFrame::Outer(map)),
            None if required => return Err(Fault::Wrong("keymapp", object)),
            None => {}
        }
        Ok(None)
    }

    fn outer(&mut self, cx: &Leaf<'_>, map: Value) -> Result<(), Fault> {
        let Some((head, tail)) = cx.pair(map) else { return Ok(()); };
        if cx.map_resolve(head, false)?.is_some() {
            self.stack.push(MapFrame::Embedded(map));
            self.stack.push(MapFrame::Resolve { object: head, required: true });
        } else {
            self.stack.push(MapFrame::Tail(if cx.map_is_head(head) { tail } else { map }));
        }
        Ok(())
    }

    /// A parent can be another list or an indirect keymap.
    fn parent(&mut self, cx: &Leaf<'_>, tail: Value) {
        self.stack.push(if cx.pair(tail).is_some() {
            MapFrame::Outer(tail)
        } else {
            MapFrame::Resolve { object: tail, required: false }
        });
    }

    fn tail(&mut self, cx: &mut Leaf<'_>, tail: Value) -> Result<Option<Advance>, Fault> {
        if let Some((binding, _)) = cx.pair(tail)
            && !cx.map_is_head(binding) && cx.map_resolve(binding, false)?.is_none()
        {
            if let Some((event, value)) = cx.pair(binding) {
                self.stack.push(MapFrame::Advance(tail));
                return Ok(Some(Advance::Binding(event, value)));
            }
            let frame = match cx.kind(binding) {
                crate::prim::Kind::Vector => MapFrame::Vector {
                    tail, vector: binding, index: 0, len: cx.vector_len(binding)?,
                },
                crate::prim::Kind::CharTable => MapFrame::Table {
                    tail, table: Chartab::new(cx, binding)?,
                },
                _ => MapFrame::Advance(tail),
            };
            self.stack.push(frame);
        } else if self.internal {
            self.result = tail;
        } else {
            self.parent(cx, tail);
        }
        Ok(None)
    }

    pub(super) fn next(&mut self, cx: &mut Leaf<'_>) -> Result<Advance, Fault> {
        while let Some(frame) = self.stack.pop() {
            match frame {
                MapFrame::Resolve { object, required } => {
                    if let Some(load) = self.resolve(cx, object, required)? { return Ok(load); }
                }
                MapFrame::Outer(map) => self.outer(cx, map)?,
                MapFrame::Embedded(map) => self.parent(cx, cx.pair(map).map_or(Value::NIL, |p| p.1)),
                MapFrame::Advance(tail) => {
                    self.stack.push(MapFrame::Tail(cx.pair(tail).map_or(Value::NIL, |p| p.1)));
                }
                MapFrame::Tail(tail) => {
                    if let Some(binding) = self.tail(cx, tail)? { return Ok(binding); }
                }
                MapFrame::Vector { tail, vector, index, len } => {
                    if index == len {
                        self.stack.push(MapFrame::Advance(tail));
                        continue;
                    }
                    self.stack.push(MapFrame::Vector { tail, vector, index: index + 1, len });
                    let key = Value::expect_fixnum(index);
                    return Ok(Advance::Binding(key, cx.vector_get(vector, key)?));
                }
                MapFrame::Table { tail, mut table } => {
                    if let Some((key, value)) = table.next(cx)? {
                        self.stack.push(MapFrame::Table { tail, table });
                        return Ok(Advance::Binding(key, value));
                    }
                    self.stack.push(MapFrame::Advance(tail));
                }
            }
        }
        Ok(Advance::Done(self.result))
    }
    /// Leave unwalked the autoloaded keymap `next` just asked to load, as
    /// `map_keymap` without AUTOLOAD does: whether the walk requires it (an
    /// embedded keymap, which `get_keymap` then refuses) or may end there (a
    /// parent).
    pub(super) fn decline_load(&mut self) -> bool {
        matches!(self.stack.pop(), Some(MapFrame::Resolve { required: true, .. }))
    }
    pub(super) fn collector_visit_values(
        &mut self,
        seen: &mut HashSet<usize>,
        since: u64,
        visit: &mut impl FnMut(&mut Value),
    ) {
        visit(&mut self.result);
        for f in &mut self.stack {
            match f {
                MapFrame::Resolve { object: v, .. }
                | MapFrame::Outer(v)
                | MapFrame::Embedded(v)
                | MapFrame::Tail(v)
                | MapFrame::Advance(v) => visit(v),
                MapFrame::Vector { tail, vector, .. } => {
                    visit(tail);
                    visit(vector);
                }
                MapFrame::Table { tail, table } => {
                    visit(tail);
                    table.visit(seen, since, visit);
                }
            }
        }
    }
}
