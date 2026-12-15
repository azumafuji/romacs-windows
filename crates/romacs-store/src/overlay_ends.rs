//! Masked end-ordered overlay treap: two lazy-tagged treaps (left-biased for
//! non-rear-advancing ends, right-biased for rear-advancing ends) augmented
//! with a 64-bit property-presence monoid (`subtree_prop_mask`) so both
//! unmasked and masked `next_change` / `previous_change` run in expected
//! O(log o) (and O(1) when the root mask excludes the query).

use crate::anchors::{AnchorId, narrow};
use crate::persist::{PMap, PVec};
use crate::tree::slot_priority;

const NIL: u32 = u32::MAX;

/// A pending position transform: `assign` (`NIL` for none), then `add`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Tag {
    assign: u32,
    add: u32,
}

const KEEP: Tag = Tag { assign: NIL, add: 0 };

impl Tag {
    #[inline]
    fn on(self, pos: u32) -> u32 {
        let base = if self.assign == NIL { pos } else { self.assign };
        base.wrapping_add(self.add)
    }

    #[inline]
    fn then(self, later: Self) -> Self {
        if later.assign == NIL {
            Self { assign: self.assign, add: self.add.wrapping_add(later.add) }
        } else {
            later
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    l: u32,
    r: u32,
    p: u32,
    pos: u32,
    tag: Tag,
    prop_mask: u64,
    subtree_prop_mask: u64,
    right: bool,
    id: Option<AnchorId>,
}

/// One owner's overlay ends, indexed by position and property-mask monoid.
#[derive(Clone)]
pub(crate) struct EndTree {
    arena: PVec<Entry>,
    slots: PMap<AnchorId, u32>,
    roots: [u32; 2],
    has_tags: [bool; 2],
    free: u32,
}

impl Default for EndTree {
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

#[inline]
fn visit() {
    #[cfg(test)]
    tests::VISITS.with(|v| v.set(v.get() + 1));
}

impl EndTree {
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

    #[inline]
    fn push_entry(&mut self, t: u32) -> Entry {
        let e = *self.e(t);
        if e.tag != KEEP {
            self.apply(e.l, e.tag);
            self.apply(e.r, e.tag);
            self.e_mut(t).tag = KEEP;
        }
        e
    }

    fn fix(&mut self, t: u32) {
        let Entry { l, r, prop_mask, subtree_prop_mask, .. } = *self.e(t);
        let mut sub = prop_mask;
        if l != NIL {
            sub |= self.e(l).subtree_prop_mask;
        }
        if r != NIL {
            sub |= self.e(r).subtree_prop_mask;
        }
        if sub != subtree_prop_mask {
            self.e_mut(t).subtree_prop_mask = sub;
        }
    }

    #[inline]
    fn set_parent(&mut self, child: u32, parent: u32) {
        if child != NIL && self.e(child).p != parent {
            self.e_mut(child).p = parent;
        }
    }

    fn split(&mut self, t: u32, key: u32, tagged: bool) -> (u32, u32) {
        if t == NIL {
            return (NIL, NIL);
        }
        let Entry { l, r, pos, .. } = if tagged { self.push_entry(t) } else { *self.e(t) };
        let out = if pos < key {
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
        };
        self.fix(t);
        out
    }

    fn split_for_insert(&mut self, t: u32, key: u32, slot_tie: u32, tagged: bool) -> (u32, u32) {
        if t == NIL {
            return (NIL, NIL);
        }
        let Entry { l, r, pos, .. } = if tagged { self.push_entry(t) } else { *self.e(t) };
        let out = if (pos, t) < (key, slot_tie) {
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
        };
        self.fix(t);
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
            let r = if tagged { self.push_entry(a).r } else { self.e(a).r };
            let m = self.merge(r, b, tagged);
            if m != r {
                self.e_mut(a).r = m;
                self.set_parent(m, a);
            }
            a
        } else {
            let l = if tagged { self.push_entry(b).l } else { self.e(b).l };
            let m = self.merge(a, l, tagged);
            if m != l {
                self.e_mut(b).l = m;
                self.set_parent(m, b);
            }
            b
        };
        self.fix(top);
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

    fn place_at(&mut self, slot: u32, pos: u32, tree: usize) {
        let slot_prio = slot_priority(slot);
        let tagged = self.has_tags[tree];
        let mut cur = self.roots[tree];
        let mut parent = NIL;
        let mut go_left = false;
        let mask = self.e(slot).prop_mask;
        while cur != NIL && slot_prio <= slot_priority(cur) {
            let Entry { l, r, pos: cur_pos, subtree_prop_mask, .. } =
                if tagged { self.push_entry(cur) } else { *self.e(cur) };
            if (subtree_prop_mask & mask) != mask {
                self.e_mut(cur).subtree_prop_mask = subtree_prop_mask | mask;
            }
            parent = cur;
            if (pos, slot) < (cur_pos, cur) {
                go_left = true;
                cur = l;
            } else {
                go_left = false;
                cur = r;
            }
        }
        if cur == NIL {
            let e = self.e_mut(slot);
            (e.p, e.subtree_prop_mask) = (parent, mask);
        } else {
            let (sl, sr) = self.split_for_insert(cur, pos, slot, tagged);
            let e = self.e_mut(slot);
            (e.l, e.r, e.p) = (sl, sr, parent);
            self.set_parent(sl, slot);
            self.set_parent(sr, slot);
            self.fix(slot);
        }
        if parent == NIL {
            self.roots[tree] = slot;
        } else if go_left {
            self.e_mut(parent).l = slot;
        } else {
            self.e_mut(parent).r = slot;
        }
    }

    fn push_ancestors(&mut self, i: u32) {
        let p = self.e(i).p;
        if p != NIL {
            self.push_ancestors(p);
            let _ = self.push_entry(p);
        }
    }

    fn detach(&mut self, i: u32) {
        let tree = usize::from(self.e(i).right);
        let tagged = self.has_tags[tree];
        let Entry { l, r, p, .. } = if tagged {
            self.push_ancestors(i);
            self.push_entry(i)
        } else {
            *self.e(i)
        };
        self.set_parent(l, NIL);
        self.set_parent(r, NIL);
        let sub = self.merge(l, r, tagged);
        if p == NIL {
            self.link_root(tree, sub);
        } else {
            let e = self.e_mut(p);
            if e.l == i { e.l = sub; } else { e.r = sub; }
            self.set_parent(sub, p);
            let mut x = p;
            while x != NIL {
                self.fix(x);
                x = self.e(x).p;
            }
        }
        let e = self.e_mut(i);
        (e.l, e.r, e.p, e.tag) = (NIL, NIL, NIL, KEEP);
    }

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

    fn resolve_entry(&self, slot: u32) -> usize {
        let e = self.e(slot);
        let mut pos = e.pos;
        if self.has_tags[usize::from(e.right)] {
            let mut x = e.p;
            while x != NIL {
                let p = self.e(x);
                pos = p.tag.on(pos);
                x = p.p;
            }
        }
        pos as usize
    }

    fn next_after_in(&self, t: u32, above: Tag, key: u32, mask: u64, tagged: bool) -> Option<u32> {
        if t == NIL {
            return None;
        }
        let e = self.e(t);
        if (e.subtree_prop_mask & mask) == 0 {
            return None;
        }
        visit();
        let p = if tagged { above.on(e.pos) } else { e.pos };
        let below = if tagged { e.tag.then(above) } else { KEEP };
        if p <= key {
            return self.next_after_in(e.r, below, key, mask, tagged);
        }
        if let Some(found) = self.next_after_in(e.l, below, key, mask, tagged) {
            return Some(found);
        }
        if (e.prop_mask & mask) != 0 {
            return Some(p);
        }
        self.next_after_in(e.r, below, key, mask, tagged)
    }

    fn prev_before_in(&self, t: u32, above: Tag, key: u32, mask: u64, tagged: bool) -> Option<u32> {
        if t == NIL {
            return None;
        }
        let e = self.e(t);
        if (e.subtree_prop_mask & mask) == 0 {
            return None;
        }
        visit();
        let p = if tagged { above.on(e.pos) } else { e.pos };
        let below = if tagged { e.tag.then(above) } else { KEEP };
        if p >= key {
            return self.prev_before_in(e.l, below, key, mask, tagged);
        }
        if let Some(found) = self.prev_before_in(e.r, below, key, mask, tagged) {
            return Some(found);
        }
        if (e.prop_mask & mask) != 0 {
            return Some(p);
        }
        self.prev_before_in(e.l, below, key, mask, tagged)
    }
}

impl EndTree {
    pub(crate) fn create(&mut self, id: AnchorId, pos: usize, right: bool, prop_mask: u64) {
        let entry = Entry {
            l: NIL,
            r: NIL,
            p: NIL,
            pos: narrow(pos),
            tag: KEEP,
            prop_mask,
            subtree_prop_mask: prop_mask,
            right,
            id: Some(id),
        };
        if let Some(&old) = self.slots.get(&id) {
            self.detach(old);
            *self.e_mut(old) = entry;
            self.place_at(old, entry.pos, usize::from(right));
            return;
        }
        let slot = if self.free == NIL {
            self.arena.push(entry);
            narrow(self.arena.len() - 1)
        } else {
            let slot = self.free;
            self.free = self.e(slot).l;
            *self.e_mut(slot) = entry;
            slot
        };
        self.slots.insert(id, slot);
        self.place_at(slot, entry.pos, usize::from(right));
    }

    pub(crate) fn move_to(&mut self, id: AnchorId, pos: usize, right: bool) {
        let Some(&slot) = self.slots.get(&id) else {
            return;
        };
        if self.resolve_entry(slot) == pos && self.e(slot).right == right {
            return;
        }
        self.detach(slot);
        let e = self.e_mut(slot);
        e.pos = narrow(pos);
        e.right = right;
        e.subtree_prop_mask = e.prop_mask;
        self.place_at(slot, narrow(pos), usize::from(right));
    }

    pub(crate) fn set_prop_mask(&mut self, id: AnchorId, mask: u64) -> bool {
        let Some(&slot) = self.slots.get(&id) else {
            return false;
        };
        if self.e(slot).prop_mask == mask {
            return true;
        }
        self.e_mut(slot).prop_mask = mask;
        let mut x = slot;
        while x != NIL {
            let Entry { l, r, p, prop_mask, subtree_prop_mask, .. } = *self.e(x);
            let mut sub = prop_mask;
            if l != NIL { sub |= self.e(l).subtree_prop_mask; }
            if r != NIL { sub |= self.e(r).subtree_prop_mask; }
            if sub == subtree_prop_mask {
                break;
            }
            self.e_mut(x).subtree_prop_mask = sub;
            x = p;
        }
        true
    }

    pub(crate) fn remove(&mut self, id: AnchorId) {
        let Some(slot) = self.slots.remove(&id) else {
            return;
        };
        self.detach(slot);
        let free = self.free;
        let e = self.e_mut(slot);
        (e.id, e.l) = (None, free);
        self.free = slot;
    }

    pub(crate) fn insert(&mut self, pos: usize, len: usize, before_markers: bool) {
        if self.slots.len() == 0 || len == 0 {
            return;
        }
        let pos = narrow(pos);
        let left = if before_markers { pos } else { pos.saturating_add(1) };
        self.shift_from(0, left, narrow(len));
        self.shift_from(1, pos, narrow(len));
    }

    pub(crate) fn delete(&mut self, a: usize, b: usize) {
        if self.slots.len() == 0 || a >= b {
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
            self.apply(hi, Tag { assign: NIL, add: (b - a).wrapping_neg() });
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
            self.e_mut(t).pos = narrow(f(pos as usize));
            todo.extend([l, r].into_iter().filter(|&c| c != NIL));
        }
        self.has_tags = [false; 2];
    }

    pub(crate) fn next_after_masked(&self, pos: usize, mask: u64) -> Option<usize> {
        let key = narrow(pos);
        let mut best: Option<u32> = None;
        for (tree, &root) in self.roots.iter().enumerate() {
            if root == NIL {
                continue;
            }
            let tagged = self.has_tags[tree];
            let hit = if mask == u64::MAX {
                self.next_after_unmasked(root, key, tagged)
            } else {
                self.next_after_in(root, KEEP, key, mask, tagged)
            };
            if let Some(p) = hit {
                best = Some(best.map_or(p, |b| b.min(p)));
            }
        }
        best.map(|p| p as usize)
    }

    fn next_after_unmasked(&self, mut t: u32, key: u32, tagged: bool) -> Option<u32> {
        let mut above = KEEP;
        let mut best: Option<u32> = None;
        while t != NIL {
            visit();
            let e = self.e(t);
            let p = if tagged { above.on(e.pos) } else { e.pos };
            if tagged {
                above = e.tag.then(above);
            }
            if p > key {
                best = Some(best.map_or(p, |b| b.min(p)));
                t = e.l;
            } else {
                t = e.r;
            }
        }
        best
    }

    pub(crate) fn prev_before_masked(&self, pos: usize, mask: u64) -> Option<usize> {
        if pos == 0 {
            return None;
        }
        let key = narrow(pos);
        let mut best: Option<u32> = None;
        for (tree, &root) in self.roots.iter().enumerate() {
            if root == NIL {
                continue;
            }
            let tagged = self.has_tags[tree];
            let hit = if mask == u64::MAX {
                self.prev_before_unmasked(root, key, tagged)
            } else {
                self.prev_before_in(root, KEEP, key, mask, tagged)
            };
            if let Some(p) = hit {
                best = Some(best.map_or(p, |b| b.max(p)));
            }
        }
        best.map(|p| p as usize)
    }

    fn prev_before_unmasked(&self, mut t: u32, key: u32, tagged: bool) -> Option<u32> {
        let mut above = KEEP;
        let mut best: Option<u32> = None;
        while t != NIL {
            visit();
            let e = self.e(t);
            let p = if tagged { above.on(e.pos) } else { e.pos };
            if tagged {
                above = e.tag.then(above);
            }
            if p < key {
                best = Some(best.map_or(p, |b| b.max(p)));
                t = e.r;
            } else {
                t = e.l;
            }
        }
        best
    }
}

impl<V: crate::props::Value> crate::Buffer<V> {
    /// Make overlay ID over RANGE with an initial 64-bit property mask, logging
    /// the standard `OverlayEdit::Make` op without a second tree pass.
    ///
    /// # Errors
    /// `Error::Range` when RANGE is out of bounds or off character boundaries.
    pub fn make_overlay_masked(
        &mut self,
        id: AnchorId,
        range: std::ops::Range<usize>,
        front_advance: bool,
        rear_advance: bool,
        owner: u32,
        mask: u64,
    ) -> Result<(), crate::Error> {
        self.check_range(&range)?;
        std::sync::Arc::make_mut(&mut self.overlays)
            .make_with_mask(id, range.clone(), front_advance, rear_advance, owner, mask);
        self.log_op(crate::Op::Overlay {
            id,
            edit: crate::OverlayEdit::Make { range, front_advance, rear_advance, owner },
        });
        Ok(())
    }

    /// Update overlay ID's 64-bit property-presence mask directly without op-log retention.
    pub fn set_overlay_prop_mask(&mut self, id: AnchorId, mask: u64) -> bool {
        std::sync::Arc::make_mut(&mut self.overlays).set_prop_mask(id, mask)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::anchors::AnchorId;
    use crate::overlays::Overlays;
    use std::cell::Cell;

    thread_local! {
        pub(crate) static VISITS: Cell<usize> = const { Cell::new(0) };
    }

    fn id(serial: u32) -> AnchorId {
        AnchorId { origin: 0, serial }
    }

    #[test]
    fn masked_queries_skip_irrelevant_overlays_in_o1_and_sparse_in_log_m() {
        const FACE: u64 = 1 << 2;
        const INVIS: u64 = 1 << 35;
        const CAT: u64 = 1 << 3;
        let query = INVIS | CAT;
        let mut o = Overlays::default();
        let n = 50_000_u32;
        for i in 0..n {
            let b = i as usize * 10;
            o.make(id(i), b..b + 8, false, false, 0);
            assert!(o.set_prop_mask(id(i), FACE));
        }
        assert_eq!(o.prop_mask(0), FACE);
        // Zero matching overlays: O(1), zero tree visits.
        crate::itree::tests::VISITS.with(|v| v.set(0));
        VISITS.with(|v| v.set(0));
        assert_eq!(o.next_change_masked(0, 0, 1_000_000, query), 1_000_000);
        assert_eq!(o.previous_change_masked(0, 1_000_000, 0, query), 0);
        let mut seen = 0usize;
        o.visit_in_masked(0, 0, 1_000_000, false, true, query, &mut |_, _, _| seen += 1);
        assert_eq!(seen, 0);
        assert_eq!(crate::itree::tests::VISITS.with(Cell::get), 0);
        assert_eq!(VISITS.with(Cell::get), 0);

        // Add 50 sparse invisible overlays among 50,000 face overlays.
        for k in 0..50_u32 {
            let idx = k * 1000 + 500;
            assert!(o.set_prop_mask(id(idx), FACE | INVIS));
        }
        assert_eq!(o.prop_mask(0), FACE | INVIS);
        crate::itree::tests::VISITS.with(|v| v.set(0));
        VISITS.with(|v| v.set(0));
        assert_eq!(o.next_change_masked(0, 0, 1_000_000, query), 5_000);
        assert_eq!(o.next_change_masked(0, 5_000, 1_000_000, query), 5_008);
        assert_eq!(o.next_change_masked(0, 5_008, 1_000_000, query), 15_000);
        assert_eq!(o.previous_change_masked(0, 1_000_000, 0, query), 495_008);
        assert_eq!(o.previous_change_masked(0, 495_008, 0, query), 495_000);
        assert_eq!(o.previous_change_masked(0, 495_000, 0, query), 485_008);
        let log = n.ilog2() as usize;
        let iv = crate::itree::tests::VISITS.with(Cell::get);
        let ev = VISITS.with(Cell::get);
        assert!(iv <= 24 * log, "sparse itree visits {iv} > {}", 24 * log);
        assert!(ev <= 24 * log, "sparse end visits {ev} > {}", 24 * log);

        // Clearing invisible restores O(1) root mask.
        for k in 0..50_u32 {
            assert!(o.set_prop_mask(id(k * 1000 + 500), FACE));
        }
        assert_eq!(o.prop_mask(0), FACE);
        assert_eq!(o.next_change_masked(0, 0, 1_000_000, query), 1_000_000);
    }

    #[derive(Clone, Copy)]
    struct MaskModel {
        id: u32,
        b: usize,
        e: usize,
        fa: bool,
        ra: bool,
        mask: u64,
    }

    fn model_insert_step(model: &mut [MaskModel], pos: usize, add: usize, bm: bool) {
        for m in model {
            let move_b = if bm {
                m.b >= pos
            } else {
                m.b > pos || (m.b == pos && m.fa && (m.b != m.e || m.ra))
            };
            if m.e > pos || (m.e == pos && (bm || m.ra)) {
                m.e += add;
            }
            if move_b {
                m.b += add;
            }
        }
    }

    fn model_delete_step(model: &mut [MaskModel], a: usize, b: usize) {
        let shift = |p: usize| if p > a { a.max(p - (b - a).min(p)) } else { p };
        for m in model {
            (m.b, m.e) = (shift(m.b), shift(m.e));
        }
    }

    fn apply_mask_step(
        ovs: &mut Overlays,
        model: &mut Vec<MaskModel>,
        len: &mut usize,
        next: &mut u32,
        rng: &mut impl FnMut(usize) -> usize,
    ) {
        let bits = [0u64, 1 << 2, 1 << 3, 1 << 12, 1 << 40, (1 << 2) | (1 << 40)];
        match rng(7) {
            0 | 1 => {
                let (b, fa, ra, mask) = (rng(*len + 1), rng(2) == 0, rng(2) == 0, bits[rng(bits.len())]);
                let e = b + rng(*len + 1 - b).min(10);
                *next += 1;
                ovs.make_with_mask(id(*next), b..e, fa, ra, 0, mask);
                model.push(MaskModel { id: *next, b, e, fa, ra, mask });
            }
            2 if !model.is_empty() => {
                let (i, b) = (rng(model.len()), rng(*len + 1));
                let e = b + rng(*len + 1 - b).min(10);
                assert!(ovs.move_to(id(model[i].id), b..e));
                (model[i].b, model[i].e) = (b, e);
            }
            3 if !model.is_empty() => {
                let (i, mask) = (rng(model.len()), bits[rng(bits.len())]);
                assert!(ovs.set_prop_mask(id(model[i].id), mask));
                model[i].mask = mask;
            }
            4 if !model.is_empty() => {
                let gone = model.remove(rng(model.len())).id;
                assert!(ovs.delete(id(gone)).is_some());
            }
            5 => {
                let (pos, add, bm) = (rng(*len + 1), 1 + rng(4), rng(4) == 0);
                ovs.insert(pos, add, bm);
                model_insert_step(model, pos, add, bm);
                *len += add;
            }
            _ => {
                let a = rng(*len + 1);
                let b = a + rng(*len + 1 - a).min(6);
                let _ = ovs.delete_text(a, b);
                model_delete_step(model, a, b);
                *len -= b - a;
            }
        }
    }

    fn check_masked_model(ovs: &Overlays, model: &[MaskModel], len: usize, pos: usize) {
        let union = model.iter().fold(0u64, |acc, m| acc | m.mask);
        assert_eq!(ovs.prop_mask(0), union);
        for &query in &[1 << 2, 1 << 3, 1 << 40, (1 << 3) | (1 << 40), u64::MAX] {
            let matching = model.iter().filter(|m| query == u64::MAX || (m.mask & query) != 0);
            let want_next = matching.clone().flat_map(|m| [m.b, m.e]).filter(|&p| p > pos).min().unwrap_or(len).min(len);
            let want_prev = matching.clone().flat_map(|m| [m.b, m.e]).filter(|&p| p < pos).max().unwrap_or(0);
            assert_eq!(ovs.next_change_masked(0, pos, len, query), want_next, "pos={pos} query={query:#x}");
            assert_eq!(ovs.previous_change_masked(0, pos, 0, query), want_prev, "pos={pos} query={query:#x}");
            let mut visited = Vec::new();
            ovs.visit_in_masked(0, pos, pos, true, pos == len, query, &mut |ov_id, _, _| visited.push(ov_id.serial));
            visited.sort_unstable();
            let mut want_at: Vec<u32> = matching.filter(|m| m.b <= pos && pos < m.e).map(|m| m.id).collect();
            want_at.sort_unstable();
            assert_eq!(visited, want_at, "visit_in_masked pos={pos} query={query:#x}");
        }
    }

    #[test]
    fn random_masked_queries_and_edits_match_model() {
        let mut state = 0x517c_c1b7_2722_0a95_u64;
        let mut rng = |k: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            usize::try_from(state >> 33).unwrap_or(0) % k.max(1)
        };
        let (mut ovs, mut model, mut len, mut next) = (Overlays::default(), Vec::new(), 60usize, 0u32);
        for _ in 0..400 {
            apply_mask_step(&mut ovs, &mut model, &mut len, &mut next, &mut rng);
            check_masked_model(&ovs, &model, len, rng(len + 1));
        }
    }
}
