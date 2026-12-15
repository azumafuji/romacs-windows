//! Markers and overlay ends move with byte edits using GNU's insertion types.
//!
//! Two treaps, one per bias, each ordered by position, whose subtrees carry
//! pending tags (`Tag`, applied to descendants, not the node), so an edit
//! costs O(log m) whatever the number of anchors: an insertion shifts a
//! subtree, and a deletion assigns its start to the subtree inside it.
//! Nodes live in a chunked arena and IDs in a hash trie (`persist`). A
//! snapshot shares both. Its first edit copies the O(log m) chunks on
//! the affected paths. New markers keep their IDs through commit.
//! Positions are below 4 GiB.

use crate::persist::{PMap, PVec};
use crate::tree::slot_priority;
mod cursor;
pub use cursor::BetweenCursor;

/// Whether text inserted at an anchor goes before it (`Right`, GNU's
/// insertion type t) or after it (`Left`, nil).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bias {
    Left,
    Right,
}

/// An anchor's origin and serial. The core uses origin zero. Transactions
/// count up from one, leaving the top four origins to rows and parked places.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnchorId {
    pub origin: u32,
    pub serial: u32,
}

pub(crate) const ROW_ORIGIN: u32 = u32::MAX - 1;
const PARKED_ORIGINS: [u32; 3] = [u32::MAX, ROW_ORIGIN - 1, ROW_ORIGIN - 2];
pub(crate) const LAST_TXN_ORIGIN: u32 = PARKED_ORIGINS[2] - 1;

/// Keep the full key in each serial. Point, BEGV and ZV have distinct origins.
pub(crate) fn parked_ids(key: u32) -> [AnchorId; 3] {
    PARKED_ORIGINS.map(|origin| AnchorId { origin, serial: key })
}

const NIL: u32 = u32::MAX;

/// A pending change of position: `assign` (NIL for none), then `add`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Tag {
    assign: u32,
    add: u32,
}

const KEEP: Tag = Tag {
    assign: NIL,
    add: 0,
};

impl Tag {
    fn on(self, pos: u32) -> u32 {
        let base = if self.assign == NIL { pos } else { self.assign };
        base.wrapping_add(self.add)
    }

    /// This tag, then LATER.
    fn then(self, later: Tag) -> Tag {
        if later.assign == NIL {
            Tag {
                assign: self.assign,
                add: self.add.wrapping_add(later.add),
            }
        } else {
            later
        }
    }
}

/// A node, or a free slot (`id` None, `l` the next free one).
#[derive(Clone, Copy)]
struct Entry {
    l: u32,
    r: u32,
    p: u32,
    pos: u32,
    tag: Tag,
    right: bool,
    id: Option<AnchorId>,
    birth: u64,
}

pub(crate) fn narrow(pos: usize) -> u32 {
    u32::try_from(pos).unwrap_or(u32::MAX - 1)
}

fn bias_of(right: bool) -> Bias {
    if right { Bias::Right } else { Bias::Left }
}

/// Where positions go when spans are deleted, read in ascending order.
struct SpanMap<'a> {
    spans: &'a [std::ops::Range<usize>],
    /// The first span not wholly before the last position read.
    next: usize,
    /// The bytes of the spans before it.
    gone: u32,
}

impl SpanMap<'_> {
    /// Where POS goes, POS not below the last position read.
    fn at(&mut self, pos: u32) -> u32 {
        while let Some(span) = self.spans.get(self.next).filter(|span| narrow(span.end) < pos) {
            self.gone += narrow(span.len());
            self.next += 1;
        }
        match self.spans.get(self.next) {
            Some(span) if narrow(span.start) <= pos => narrow(span.start) - self.gone,
            _ => pos - self.gone,
        }
    }
}

/// The anchors of one text.
#[derive(Clone)]
pub struct Anchors {
    arena: PVec<Entry>,
    slots: PMap<AnchorId, u32>,
    /// The left-biased tree's root, then the right-biased one's.
    roots: [u32; 2],
    /// Whether any node in each tree may carry a pending `Tag != KEEP`.
    has_tags: [bool; 2],
    free: u32,
    born: u64,
}

impl Default for Anchors {
    fn default() -> Self {
        Self {
            arena: PVec::default(),
            slots: PMap::default(),
            roots: [NIL; 2],
            has_tags: [false; 2],
            free: NIL,
            born: 0,
        }
    }
}

impl Anchors {
    #[inline]
    fn e(&self, t: u32) -> &Entry {
        self.arena.get(t as usize)
    }

    #[inline]
    fn e_mut(&mut self, t: u32) -> &mut Entry {
        self.arena.get_mut(t as usize)
    }

    fn apply(&mut self, t: u32, tag: Tag) {
        if t != NIL {
            let e = self.e_mut(t);
            e.pos = tag.on(e.pos);
            e.tag = e.tag.then(tag);
        }
    }

    #[cold]
    fn push_slow(&mut self, t: u32, l: u32, r: u32, tag: Tag) {
        self.apply(l, tag);
        self.apply(r, tag);
        self.e_mut(t).tag = KEEP;
    }

    #[expect(clippy::inline_always, reason = "Avoid an out-of-line Entry copy on every tagged treap step")]
    #[inline(always)]
    fn push_entry(&mut self, t: u32) -> Entry {
        let e = *self.e(t);
        if e.tag != KEEP {
            self.push_slow(t, e.l, e.r, e.tag);
        }
        e
    }

    #[inline]
    fn set_parent(&mut self, child: u32, parent: u32) {
        if child != NIL && self.e(child).p != parent {
            self.e_mut(child).p = parent;
        }
    }

    /// T split into the anchors before KEY and those at or after it.
    fn split(&mut self, t: u32, key: u32, tagged: bool) -> (u32, u32) {
        if t == NIL {
            return (NIL, NIL);
        }
        let Entry { l, r, pos, .. } = if tagged {
            self.push_entry(t)
        } else {
            *self.e(t)
        };
        if pos < key {
            let (a, b) = self.split(r, key, tagged);
            if a != r {
                self.e_mut(t).r = a;
                self.set_parent(a, t);
            }
            (t, b)
        } else {
            let (a, b) = self.split(l, key, tagged);
            if b != l {
                self.e_mut(t).l = b;
                self.set_parent(b, t);
            }
            (a, t)
        }
    }

    fn merge(&mut self, a: u32, b: u32, tagged: bool) -> u32 {
        if a == NIL {
            return b;
        }
        if b == NIL {
            return a;
        }
        if slot_priority(a) > slot_priority(b) {
            let r = if tagged {
                self.push_entry(a).r
            } else {
                self.e(a).r
            };
            let m = self.merge(r, b, tagged);
            if m != r {
                self.e_mut(a).r = m;
                self.set_parent(m, a);
            }
            a
        } else {
            let l = if tagged {
                self.push_entry(b).l
            } else {
                self.e(b).l
            };
            let m = self.merge(a, l, tagged);
            if m != l {
                self.e_mut(b).l = m;
                self.set_parent(m, b);
            }
            b
        }
    }

    fn link_root(&mut self, tree: usize, t: u32) {
        self.roots[tree] = t;
        if t == NIL {
            self.has_tags[tree] = false;
        } else {
            self.set_parent(t, NIL);
        }
    }

    /// T split into nodes with `(pos, slot) < (key, slot_tie)` and the rest.
    /// Used by `place_at` so equal-position anchors stay treap-balanced by slot.
    fn split_for_insert(&mut self, t: u32, key: u32, slot_tie: u32, tagged: bool) -> (u32, u32) {
        if t == NIL {
            return (NIL, NIL);
        }
        let Entry { l, r, pos, .. } = if tagged {
            self.push_entry(t)
        } else {
            *self.e(t)
        };
        if (pos, t) < (key, slot_tie) {
            let (a, b) = self.split_for_insert(r, key, slot_tie, tagged);
            if a != r {
                self.e_mut(t).r = a;
                self.set_parent(a, t);
            }
            (t, b)
        } else {
            let (a, b) = self.split_for_insert(l, key, slot_tie, tagged);
            if b != l {
                self.e_mut(t).l = b;
                self.set_parent(b, t);
            }
            (a, t)
        }
    }

    /// Iterative top-down treap insert of isolated SLOT (at POS in TREE):
    /// 1 pass, zero recursion, O(1) expected mutations. Ties at equal POS
    /// break by SLOT so many anchors at one position stay O(log n) deep.
    fn place_at(&mut self, slot: u32, pos: u32, tree: usize) {
        let slot_prio = slot_priority(slot);
        let tagged = self.has_tags[tree];
        let mut cur = self.roots[tree];
        let mut parent = NIL;
        let mut go_left = false;
        while cur != NIL && slot_prio <= slot_priority(cur) {
            let Entry { l, r, pos: cur_pos, .. } = if tagged {
                self.push_entry(cur)
            } else {
                *self.e(cur)
            };
            parent = cur;
            if (pos, slot) < (cur_pos, cur) {
                go_left = true;
                cur = l;
            } else {
                go_left = false;
                cur = r;
            }
        }
        if cur != NIL {
            let (sl, sr) = self.split_for_insert(cur, pos, slot, tagged);
            let e = self.e_mut(slot);
            (e.l, e.r, e.p) = (sl, sr, parent);
            self.set_parent(sl, slot);
            self.set_parent(sr, slot);
        } else if parent != NIL {
            self.e_mut(slot).p = parent;
        }
        if parent == NIL {
            self.roots[tree] = slot;
        } else if go_left {
            self.e_mut(parent).l = slot;
        } else {
            self.e_mut(parent).r = slot;
        }
    }

    fn place(&mut self, slot: u32) {
        let Entry { pos, right, .. } = *self.e(slot);
        self.place_at(slot, pos, usize::from(right));
    }

    #[cold]
    fn push_ancestors_deep(&mut self, i: u32) {
        let p = self.e(i).p;
        if p != NIL {
            self.push_ancestors_deep(p);
            let _ = self.push_entry(p);
        }
    }

    fn push_ancestors(&mut self, i: u32) {
        let mut path = [0_u32; 64];
        let mut n = 0_usize;
        let mut last_dirty = 0_usize;
        let mut p = self.e(i).p;
        while p != NIL {
            let e = self.e(p);
            if n < path.len() {
                path[n] = p;
                n += 1;
                if e.tag != KEEP {
                    last_dirty = n;
                }
            } else {
                self.push_ancestors_deep(p);
                let _ = self.push_entry(p);
                last_dirty = n;
                break;
            }
            p = e.p;
        }
        for &node in path[..last_dirty].iter().rev() {
            let _ = self.push_entry(node);
        }
    }

    fn detach(&mut self, i: u32) -> u32 {
        let tree = usize::from(self.e(i).right);
        let tagged = self.has_tags[tree];
        let Entry { l, r, p, pos, .. } = if tagged {
            self.push_ancestors(i);
            self.push_entry(i)
        } else {
            *self.e(i)
        };
        let sub = self.merge(l, r, tagged);
        if p == NIL {
            self.link_root(tree, sub);
        } else {
            let e = self.e_mut(p);
            if e.l == i {
                e.l = sub;
            } else {
                e.r = sub;
            }
            self.set_parent(sub, p);
        }
        let e = self.e_mut(i);
        (e.l, e.r, e.p, e.tag) = (NIL, NIL, NIL, KEEP);
        pos
    }

    /// Moves the anchors of TREE at or after KEY by ADD: a walk down one
    /// path, tagging each right subtree it leaves (no split, no merge).
    fn shift_from(&mut self, tree: usize, key: u32, add: u32) {
        let mut t = self.roots[tree];
        while t != NIL {
            let Entry { l, r, pos, .. } = self.push_entry(t);
            if pos >= key {
                self.e_mut(t).pos = pos.wrapping_add(add);
                if r != NIL {
                    self.has_tags[tree] = true;
                    self.apply(r, Tag { assign: NIL, add });
                }
                t = l;
            } else {
                t = r;
            }
        }
    }

    #[inline]
    fn slot(&self, id: AnchorId) -> Option<u32> {
        self.slots.get(&id).copied()
    }

    fn has_in_range(&self, t: u32, above: Tag, (a, b): (u32, u32)) -> bool {
        if t == NIL {
            return false;
        }
        let e = self.e(t);
        let pos = above.on(e.pos);
        if (a..=b).contains(&pos) {
            return true;
        }
        let below = e.tag.then(above);
        (pos >= a && self.has_in_range(e.l, below, (a, b)))
            || (pos <= b && self.has_in_range(e.r, below, (a, b)))
    }

    fn collect(&self, t: u32, above: Tag, (a, b): (u32, u32), out: &mut Vec<(u32, u32)>) {
        if t == NIL {
            return;
        }
        let e = self.e(t);
        let pos = above.on(e.pos);
        let below = e.tag.then(above);
        if pos >= a {
            self.collect(e.l, below, (a, b), out);
        }
        if (a..=b).contains(&pos) {
            out.push((t, pos));
        }
        if pos <= b {
            self.collect(e.r, below, (a, b), out);
        }
    }
}

impl Anchors {
    /// How many anchors there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.len() == 0
    }

    #[inline]
    fn resolve_entry(&self, slot: u32) -> Option<usize> {
        let e = self.e(slot);
        let mut pos = e.pos;
        if self.has_tags[usize::from(e.right)] {
            let mut x = e.p;
            while x != NIL {
                let e = self.e(x);
                pos = e.tag.on(pos);
                x = e.p;
            }
        }
        usize::try_from(pos).ok()
    }

    /// Where ID is, None for an unknown id.
    #[must_use]
    pub fn resolve(&self, id: AnchorId) -> Option<usize> {
        self.resolve_entry(self.slot(id)?)
    }

    /// ID's insertion type.
    #[must_use]
    pub fn bias(&self, id: AnchorId) -> Option<Bias> {
        Some(bias_of(self.e(self.slot(id)?).right))
    }

    /// When ID was made relative to the others: GNU's marker chain order.
    #[must_use]
    pub fn birth(&self, id: AnchorId) -> Option<u64> {
        Some(self.e(self.slot(id)?).birth)
    }

    fn move_slot(&mut self, slot: u32, pos: usize, bias: Bias) {
        let right = bias == Bias::Right;
        if self.resolve_entry(slot) == Some(pos) && self.e(slot).right == right {
            return;
        }
        self.detach(slot);
        let e = self.e_mut(slot);
        e.pos = narrow(pos);
        e.right = right;
        self.place(slot);
    }

    fn fresh_entry(id: AnchorId, pos: usize, bias: Bias, birth: u64) -> Entry {
        Entry {
            l: NIL,
            r: NIL,
            p: NIL,
            pos: narrow(pos),
            tag: KEEP,
            right: bias == Bias::Right,
            id: Some(id),
            birth,
        }
    }

    /// Make ID at POS, or move it there when it exists.
    pub fn create(&mut self, id: AnchorId, pos: usize, bias: Bias) {
        let mut created = NIL;
        let entry = Self::fresh_entry(id, pos, bias, self.born);
        let existing = self.slots.insert_or_get(id, || {
            let slot = if self.free == NIL {
                self.arena.push(entry);
                narrow(self.arena.len() - 1)
            } else {
                let slot = self.free;
                self.free = self.arena.get(slot as usize).l;
                *self.arena.get_mut(slot as usize) = entry;
                slot
            };
            created = slot;
            slot
        });
        if let Some(old) = existing {
            self.move_slot(old, pos, bias);
            return;
        }
        self.born += 1;
        self.place_at(created, narrow(pos), usize::from(bias == Bias::Right));
    }

    /// Drop ID and return its last byte position; None when it is unknown.
    pub fn remove_with_pos(&mut self, id: AnchorId) -> Option<usize> {
        let slot = self.slots.remove(&id)?;
        let pos = self.detach(slot);
        let free = self.free;
        let e = self.e_mut(slot);
        (e.id, e.l) = (None, free);
        self.free = slot;
        usize::try_from(pos).ok()
    }

    /// Drop ID; false when it is unknown.
    pub fn remove(&mut self, id: AnchorId) -> bool {
        self.remove_with_pos(id).is_some()
    }

    /// Move ID to POS with BIAS; false when it is unknown.
    pub fn set(&mut self, id: AnchorId, pos: usize, bias: Bias) -> bool {
        let Some(slot) = self.slot(id) else {
            return false;
        };
        self.move_slot(slot, pos, bias);
        true
    }

    /// LEN bytes inserted at POS: anchors after it move, and those at it
    /// move when right-biased or `BEFORE_MARKERS` (`insert-before-markers`).
    pub fn insert(&mut self, pos: usize, len: usize, before_markers: bool) {
        if self.is_empty() || len == 0 {
            return;
        }
        let pos = narrow(pos);
        let left = if before_markers {
            pos
        } else {
            pos.saturating_add(1)
        };
        self.shift_from(0, left, narrow(len));
        self.shift_from(1, pos, narrow(len));
    }

    /// A..B deleted: anchors inside go to A, those after it move back.
    pub fn delete(&mut self, a: usize, b: usize) {
        if self.is_empty() || a >= b {
            return;
        }
        let (a, b) = (narrow(a), narrow(b));
        for tree in 0..2 {
            let tagged = self.has_tags[tree];
            let (lo, rest) = self.split(self.roots[tree], a + 1, tagged);
            let (mid, hi) = self.split(rest, b.saturating_add(1), tagged);
            if mid != NIL || hi != NIL {
                self.has_tags[tree] = true;
            }
            self.apply(mid, Tag { assign: a, add: 0 });
            self.apply(
                hi,
                Tag {
                    assign: NIL,
                    add: (b - a).wrapping_neg(),
                },
            );
            let tagged = self.has_tags[tree];
            let t = self.merge(lo, mid, tagged);
            let root = self.merge(t, hi, tagged);
            self.link_root(tree, root);
        }
    }

    /// SPANS deleted: ascending, disjoint and non-empty ranges of the
    /// positions as they are. Each anchor goes where deleting the spans one
    /// by one leaves it: inside or at the end of one, to its start. One
    /// walk over the anchors between the first span's start and the last
    /// one's end, and a shift of those after them.
    pub fn delete_spans(&mut self, spans: &[std::ops::Range<usize>]) {
        let (Some(first), Some(last)) = (spans.first(), spans.last()) else { return };
        if self.is_empty() {
            return;
        }
        let (a, b) = (narrow(first.start), narrow(last.end));
        let gone = narrow(spans.iter().map(std::ops::Range::len).sum());
        for tree in 0..2 {
            let tagged = self.has_tags[tree];
            let (lo, rest) = self.split(self.roots[tree], a + 1, tagged);
            let (mid, hi) = self.split(rest, b.saturating_add(1), tagged);
            if mid != NIL || hi != NIL {
                self.has_tags[tree] = true;
            }
            self.remap_spans(mid, &mut SpanMap { spans, next: 0, gone: 0 });
            self.apply(hi, Tag { assign: NIL, add: gone.wrapping_neg() });
            let tagged = self.has_tags[tree];
            let t = self.merge(lo, mid, tagged);
            let root = self.merge(t, hi, tagged);
            self.link_root(tree, root);
        }
    }

    /// Each anchor of the subtree T, in order, moved by MAP.
    fn remap_spans(&mut self, t: u32, map: &mut SpanMap<'_>) {
        if t == NIL {
            return;
        }
        let Entry { l, r, pos, .. } = self.push_entry(t);
        self.remap_spans(l, map);
        self.e_mut(t).pos = map.at(pos);
        self.remap_spans(r, map);
    }

    /// Whether any anchor lies at positions A..=B.
    #[must_use]
    pub fn any_between(&self, a: usize, b: usize) -> bool {
        if self.is_empty() || a > b {
            return false;
        }
        let range = (narrow(a), narrow(b));
        self.roots.iter().any(|&root| self.has_in_range(root, KEEP, range))
    }

    /// The anchors at positions A..=B, ordered by position, left-biased
    /// first at a position, with position and bias.
    #[must_use]
    pub fn between(&self, a: usize, b: usize) -> Vec<(AnchorId, usize, Bias)> {
        let range = (narrow(a), narrow(b));
        let mut sides = [Vec::new(), Vec::new()];
        for (tree, out) in sides.iter_mut().enumerate() {
            self.collect(self.roots[tree], KEEP, range, out);
        }
        let [left, right] = sides;
        let mut left = left.into_iter().peekable();
        let mut right = right.into_iter().peekable();
        let mut out = Vec::with_capacity(left.len() + right.len());
        loop {
            let take_left = match (left.peek(), right.peek()) {
                (Some(x), Some(y)) => x.1 <= y.1,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let next = if take_left { left.next() } else { right.next() };
            let Some((t, pos)) = next else { break };
            if let Some(id) = self.e(t).id {
                let pos = usize::try_from(pos).unwrap_or(usize::MAX);
                out.push((id, pos, bias_of(!take_left)));
            }
        }
        out
    }

    /// The smallest anchor position strictly after POS, in O(log m).
    #[must_use]
    pub fn next_after(&self, pos: usize) -> Option<usize> {
        self.nearest(narrow(pos), crate::Dir::Forward)
    }

    /// The largest anchor position strictly before POS, in O(log m).
    #[must_use]
    pub fn prev_before(&self, pos: usize) -> Option<usize> {
        if pos == 0 { return None; }
        self.nearest(narrow(pos), crate::Dir::Backward)
    }

    #[inline]
    fn nearest(&self, key: u32, dir: crate::Dir) -> Option<usize> {
        use crate::Dir::{Backward, Forward};
        let mut best: Option<u32> = None;
        for (&root, &tagged) in self.roots.iter().zip(&self.has_tags) {
            let mut t = root;
            let mut above = KEEP;
            while t != NIL {
                #[cfg(test)]
                tests::visit();
                let e = self.e(t);
                let p = if tagged { above.on(e.pos) } else { e.pos };
                if tagged { above = e.tag.then(above); }
                t = match dir {
                    Forward if p > key => {
                        best = Some(best.map_or(p, |b| b.min(p)));
                        e.l
                    }
                    Backward if p < key => {
                        best = Some(best.map_or(p, |b| b.max(p)));
                        e.r
                    }
                    Forward => e.r,
                    Backward => e.l,
                };
            }
        }
        best.map(|p| p as usize)
    }

    /// Every anchor's position, in no order.
    #[must_use]
    pub fn positions(&self) -> Vec<usize> {
        let mut found = Vec::with_capacity(self.len());
        for root in self.roots {
            self.collect(root, KEEP, (0, u32::MAX), &mut found);
        }
        found.into_iter().map(|(_, pos)| pos as usize).collect()
    }

    /// Moves every anchor to F of its position; F keeps their order, so
    /// the trees keep their shape: O(m).
    pub fn remap(&mut self, f: &impl Fn(usize) -> usize) {
        let mut todo: Vec<u32> = self.roots.into_iter().filter(|&t| t != NIL).collect();
        while let Some(t) = todo.pop() {
            let Entry { l, r, pos, .. } = self.push_entry(t);
            self.e_mut(t).pos = narrow(f(pos as usize));
            todo.extend([l, r].into_iter().filter(|&c| c != NIL));
        }
        self.has_tags = [false; 2];
    }

    /// Anchors moved by deleting `a..b` for undo: left-biased in `(a + 1)..=b`
    /// and right-biased in `a..b`, as `(id, byte_pos, bias, birth)` in O(log m + k).
    #[must_use]
    pub fn moving_on_delete(&self, a: usize, b: usize) -> Vec<(AnchorId, usize, Bias, u64)> {
        let (a, b) = (narrow(a), narrow(b));
        if self.is_empty() || a >= b { return Vec::new(); }
        let mut sides = [Vec::new(), Vec::new()];
        self.collect(self.roots[0], KEEP, (a + 1, b), &mut sides[0]);
        self.collect(self.roots[1], KEEP, (a, b - 1), &mut sides[1]);
        let mut out = Vec::with_capacity(sides[0].len() + sides[1].len());
        for (tree, found) in sides.into_iter().enumerate() {
            for (t, pos) in found {
                if let Some(id) = self.e(t).id { out.push((id, pos as usize, bias_of(tree == 1), self.e(t).birth)); }
            }
        }
        out
    }

    /// The anchors at positions A..=B in the order they were made: GNU's
    /// marker chain and overlay order.
    #[must_use]
    pub fn in_range(&self, a: usize, b: usize) -> Vec<AnchorId> {
        let mut found: Vec<_> = self
            .between(a, b)
            .into_iter()
            .filter_map(|(id, ..)| Some((self.birth(id)?, id)))
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, id)| id).collect()
    }
}

#[cfg(test)]
pub(crate) mod tests;
