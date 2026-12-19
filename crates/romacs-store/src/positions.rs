//! Byte positions for markers and overlay ends. Each insertion bias has
//! its own treap. A pending tag applies to descendants, so an insertion
//! can shift a subtree and a deletion clamp one in O(log n) per edit.
//! Snapshots share the ID trie and arena chunks off the edited paths.

use crate::anchors::{AnchorId, narrow};
use crate::persist::{PMap, PVec};
use crate::tree::slot_priority;

pub(crate) const NIL: u32 = u32::MAX;

/// A pending change of position: `assign` (NIL for none), then `add`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tag {
    assign: u32,
    add: u32,
}

pub(crate) const KEEP: Tag = Tag {
    assign: NIL,
    add: 0,
};

impl Tag {
    pub(crate) fn on(self, pos: u32) -> u32 {
        let base = if self.assign == NIL { pos } else { self.assign };
        base.wrapping_add(self.add)
    }

    /// This tag, then LATER.
    pub(crate) fn then(self, later: Tag) -> Tag {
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

/// Only overlay ends cache a subtree summary. Return a replacement
/// only when it changed, so readers keep sharing untouched chunks.
pub(crate) trait Payload: Copy {
    /// Add one new descendant on the insertion path.
    fn including(self, _new: Self) -> Option<Self> {
        None
    }

    /// Recompute after replacing children or changing a node's own data.
    fn recompute(_index: &Positions<Self>, _slot: u32) -> Option<Self> {
        None
    }
}

/// A node, or a free slot (`id` None, `l` the next free one).
#[derive(Clone, Copy)]
pub(crate) struct Entry<T> {
    pub(crate) l: u32,
    pub(crate) r: u32,
    p: u32,
    pub(crate) pos: u32,
    pub(crate) tag: Tag,
    pub(crate) right: bool,
    pub(crate) id: Option<AnchorId>,
    pub(crate) data: T,
}

#[derive(Clone)]
pub(crate) struct Positions<T> {
    arena: PVec<Entry<T>>,
    slots: PMap<AnchorId, u32>,
    /// Left-biased root, then right-biased root.
    pub(crate) roots: [u32; 2],
    /// Whether a node in each tree may carry a pending tag.
    pub(crate) has_tags: [bool; 2],
    free: u32,
}

impl<T> Default for Positions<T> {
    fn default() -> Self {
        Self {
            arena: PVec::default(),
            slots: PMap::default(),
            roots: [NIL; 2],
            has_tags: [false; 2],
            free: NIL,
        }
    }
}

impl<T: Payload> Positions<T> {
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    #[cfg(test)]
    pub(crate) fn unshared(&self, other: &Self) -> usize {
        self.arena.unshared(&other.arena)
    }

    #[inline]
    pub(crate) fn entry(&self, t: u32) -> &Entry<T> {
        self.arena.get(t as usize)
    }

    #[inline]
    pub(crate) fn entry_mut(&mut self, t: u32) -> &mut Entry<T> {
        self.arena.get_mut(t as usize)
    }

    fn apply(&mut self, t: u32, tag: Tag) {
        if t != NIL {
            let e = self.entry_mut(t);
            e.pos = tag.on(e.pos);
            e.tag = e.tag.then(tag);
        }
    }

    #[cold]
    fn push_slow(&mut self, t: u32, l: u32, r: u32, tag: Tag) {
        self.apply(l, tag);
        self.apply(r, tag);
        self.entry_mut(t).tag = KEEP;
    }

    #[inline]
    pub(crate) fn push_entry(&mut self, t: u32) -> Entry<T> {
        let e = *self.entry(t);
        if e.tag != KEEP {
            self.push_slow(t, e.l, e.r, e.tag);
        }
        e
    }

    /// Untagged trees need no propagation checks on the descent.
    #[inline]
    fn descend(&mut self, slot: u32, tagged: bool) -> Entry<T> {
        if tagged {
            self.push_entry(slot)
        } else {
            *self.entry(slot)
        }
    }

    #[inline]
    fn set_parent(&mut self, child: u32, parent: u32) {
        if child != NIL && self.entry(child).p != parent {
            self.entry_mut(child).p = parent;
        }
    }

    /// Return the parent only if its summary can have changed.
    fn repair(&mut self, slot: u32) -> u32 {
        let Some(data) = T::recompute(self, slot) else {
            return NIL;
        };
        let entry = self.entry_mut(slot);
        entry.data = data;
        entry.p
    }

    pub(crate) fn repair_path(&mut self, mut slot: u32) {
        while slot != NIL {
            slot = self.repair(slot);
        }
    }

    /// Split before KEY. Insertions break position ties by arena slot.
    /// A cut before an entire position uses slot zero.
    fn split(&mut self, t: u32, key: (u32, u32), tagged: bool) -> (u32, u32) {
        if t == NIL {
            return (NIL, NIL);
        }
        let Entry { l, r, pos, .. } = self.descend(t, tagged);
        let out = if (pos, t) < key {
            let (a, b) = self.split(r, key, tagged);
            if a != r {
                self.entry_mut(t).r = a;
                self.set_parent(a, t);
            }
            (t, b)
        } else {
            let (a, b) = self.split(l, key, tagged);
            if b != l {
                self.entry_mut(t).l = b;
                self.set_parent(b, t);
            }
            (a, t)
        };
        self.repair(t);
        out
    }

    fn merge(&mut self, a: u32, b: u32, tagged: bool) -> u32 {
        if a == NIL {
            return b;
        }
        if b == NIL {
            return a;
        }
        let top = if slot_priority(a) > slot_priority(b) {
            let r = self.descend(a, tagged).r;
            let m = self.merge(r, b, tagged);
            if m != r {
                self.entry_mut(a).r = m;
                self.set_parent(m, a);
            }
            a
        } else {
            let l = self.descend(b, tagged).l;
            let m = self.merge(a, l, tagged);
            if m != l {
                self.entry_mut(b).l = m;
                self.set_parent(m, b);
            }
            b
        };
        self.repair(top);
        top
    }

    fn link_root(&mut self, tree: usize, t: u32) {
        self.roots[tree] = t;
        if t == NIL {
            self.has_tags[tree] = false;
        } else {
            self.set_parent(t, NIL);
        }
    }

    /// Descend once to the first node with lower priority, then split
    /// that subtree around the new slot. Equal positions tie by slot.
    fn place_at(&mut self, slot: u32, pos: u32, tree: usize, data: T) {
        let slot_prio = slot_priority(slot);
        let tagged = self.has_tags[tree];
        let mut cur = self.roots[tree];
        let mut parent = NIL;
        let mut go_left = false;
        while cur != NIL && slot_prio <= slot_priority(cur) {
            let entry = self.descend(cur, tagged);
            if let Some(updated) = entry.data.including(data) {
                self.entry_mut(cur).data = updated;
            }
            parent = cur;
            go_left = (pos, slot) < (entry.pos, cur);
            cur = if go_left { entry.l } else { entry.r };
        }
        if cur != NIL {
            let (sl, sr) = self.split(cur, (pos, slot), tagged);
            let e = self.entry_mut(slot);
            (e.l, e.r, e.p) = (sl, sr, parent);
            self.set_parent(sl, slot);
            self.set_parent(sr, slot);
        } else if parent != NIL {
            self.entry_mut(slot).p = parent;
        }
        self.repair(slot);
        if parent == NIL {
            self.roots[tree] = slot;
        } else if go_left {
            self.entry_mut(parent).l = slot;
        } else {
            self.entry_mut(parent).r = slot;
        }
    }

    #[cold]
    fn push_ancestors_deep(&mut self, i: u32) {
        let p = self.entry(i).p;
        if p != NIL {
            self.push_ancestors_deep(p);
            let _ = self.push_entry(p);
        }
    }

    fn push_ancestors(&mut self, i: u32) {
        let mut path = [0_u32; 64];
        let mut n = 0_usize;
        let mut last_dirty = 0_usize;
        let mut p = self.entry(i).p;
        while p != NIL {
            let e = self.entry(p);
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

    fn detach(&mut self, i: u32) -> &mut Entry<T> {
        let tree = usize::from(self.entry(i).right);
        let tagged = self.has_tags[tree];
        let Entry { l, r, p, .. } = if tagged {
            self.push_ancestors(i);
            self.push_entry(i)
        } else {
            *self.entry(i)
        };
        let sub = self.merge(l, r, tagged);
        if p == NIL {
            self.link_root(tree, sub);
        } else {
            let e = self.entry_mut(p);
            if e.l == i {
                e.l = sub;
            } else {
                e.r = sub;
            }
            self.set_parent(sub, p);
            self.repair_path(p);
        }
        let e = self.entry_mut(i);
        (e.l, e.r, e.p, e.tag) = (NIL, NIL, NIL, KEEP);
        e
    }

    /// Moves the anchors of TREE at or after KEY by ADD: a walk down one
    /// path, tagging each right subtree it leaves (no split, no merge).
    fn shift_from(&mut self, tree: usize, key: u32, add: u32) {
        let mut t = self.roots[tree];
        while t != NIL {
            let Entry { l, r, pos, .. } = self.push_entry(t);
            if pos >= key {
                self.entry_mut(t).pos = pos.wrapping_add(add);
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
    pub(crate) fn slot(&self, id: AnchorId) -> Option<u32> {
        self.slots.get(&id).copied()
    }

    #[inline]
    pub(crate) fn resolve_entry(&self, slot: u32) -> Option<usize> {
        let e = self.entry(slot);
        let mut pos = e.pos;
        if self.has_tags[usize::from(e.right)] {
            let mut x = e.p;
            while x != NIL {
                let e = self.entry(x);
                pos = e.tag.on(pos);
                x = e.p;
            }
        }
        usize::try_from(pos).ok()
    }

    fn move_slot(&mut self, slot: u32, pos: usize, right: bool) {
        if self.resolve_entry(slot) == Some(pos) && self.entry(slot).right == right {
            return;
        }
        let pos = narrow(pos);
        let entry = self.detach(slot);
        entry.pos = pos;
        entry.right = right;
        let data = entry.data;
        self.place_at(slot, pos, usize::from(right), data);
    }

    pub(crate) fn move_to(&mut self, id: AnchorId, pos: usize, right: bool) -> bool {
        let Some(slot) = self.slot(id) else {
            return false;
        };
        self.move_slot(slot, pos, right);
        true
    }

    /// Attach a fresh ID with DATA, or move an existing one keeping its
    /// original data. Return whether this was a new ID.
    pub(crate) fn put(&mut self, id: AnchorId, pos: usize, right: bool, data: T) -> bool {
        let slot = if self.free == NIL {
            narrow(self.arena.len())
        } else {
            self.free
        };
        if let Some(old) = self.slots.insert_or_get(id, || slot) {
            self.move_slot(old, pos, right);
            return false;
        }
        let pos = narrow(pos);
        let entry = Entry {
            l: NIL,
            r: NIL,
            p: NIL,
            pos,
            tag: KEEP,
            right,
            id: Some(id),
            data,
        };
        if self.free == NIL {
            self.arena.push(entry);
        } else {
            self.free = self.entry(slot).l;
            *self.entry_mut(slot) = entry;
        }
        self.place_at(slot, pos, usize::from(right), data);
        true
    }

    pub(crate) fn remove(&mut self, id: AnchorId) -> Option<usize> {
        let slot = self.slots.remove(&id)?;
        let free = self.free;
        let e = self.detach(slot);
        let pos = e.pos;
        (e.id, e.l) = (None, free);
        self.free = slot;
        usize::try_from(pos).ok()
    }

    pub(crate) fn insert(&mut self, pos: usize, len: usize, before_markers: bool) {
        if self.len() == 0 || len == 0 {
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

    pub(crate) fn delete(&mut self, a: usize, b: usize) {
        if self.len() == 0 || a >= b {
            return;
        }
        let (a, b) = (narrow(a), narrow(b));
        self.delete_region(a, b, b - a, |index, mid| {
            index.apply(mid, Tag { assign: a, add: 0 });
        });
    }

    /// Update the positions in (A, B] and shift the suffix back by GONE.
    /// Multiple disjoint deletions remap the middle in a single walk.
    pub(crate) fn delete_region(
        &mut self,
        a: u32,
        b: u32,
        gone: u32,
        update: impl Fn(&mut Self, u32),
    ) {
        for tree in 0..2 {
            let tagged = self.has_tags[tree];
            let (lo, rest) = self.split(self.roots[tree], (a + 1, 0), tagged);
            let (mid, hi) = self.split(rest, (b.saturating_add(1), 0), tagged);
            if mid != NIL || hi != NIL {
                self.has_tags[tree] = true;
            }
            update(self, mid);
            self.apply(
                hi,
                Tag {
                    assign: NIL,
                    add: gone.wrapping_neg(),
                },
            );
            let tagged = self.has_tags[tree];
            let t = self.merge(lo, mid, tagged);
            let root = self.merge(t, hi, tagged);
            self.link_root(tree, root);
        }
    }

    pub(crate) fn remap(&mut self, f: &impl Fn(usize) -> usize) {
        let mut todo: Vec<u32> = self.roots.into_iter().filter(|&t| t != NIL).collect();
        while let Some(t) = todo.pop() {
            let Entry { l, r, pos, .. } = self.push_entry(t);
            self.entry_mut(t).pos = narrow(f(pos as usize));
            todo.extend([l, r].into_iter().filter(|&c| c != NIL));
        }
        self.has_tags = [false; 2];
    }
}
