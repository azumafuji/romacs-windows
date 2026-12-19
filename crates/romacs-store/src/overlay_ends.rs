//! Each overlay end carries its own property mask and the union of
//! masks below it. A masked query skips entire irrelevant subtrees.

use crate::anchors::{AnchorId, narrow};
use crate::positions::{KEEP, NIL, Payload, Positions, Tag};

#[derive(Clone, Copy)]
pub(super) struct Masks {
    own: u64,
    subtree: u64,
}

/// One owner's overlay ends, ordered by position within each rear bias.
pub(super) type EndTree = Positions<Masks>;

impl Payload for Masks {
    fn including(self, new: Self) -> Option<Self> {
        let subtree = self.subtree | new.own;
        (subtree != self.subtree).then_some(Self { subtree, ..self })
    }

    #[inline]
    fn recompute(index: &EndTree, slot: u32) -> Option<Self> {
        let entry = index.entry(slot);
        let mut subtree = entry.data.own;
        if entry.l != NIL {
            subtree |= index.entry(entry.l).data.subtree;
        }
        if entry.r != NIL {
            subtree |= index.entry(entry.r).data.subtree;
        }
        (subtree != entry.data.subtree).then_some(Self { subtree, ..entry.data })
    }
}

#[inline]
fn visit() {
    #[cfg(test)]
    tests::VISITS.with(|v| v.set(v.get() + 1));
}

impl EndTree {
    pub(super) fn create(&mut self, id: AnchorId, pos: usize, right: bool, mask: u64) {
        let masks = Masks { own: mask, subtree: mask };
        if !self.put(id, pos, right, masks) {
            self.set_prop_mask(id, mask);
        }
    }

    pub(super) fn set_prop_mask(&mut self, id: AnchorId, mask: u64) -> bool {
        let Some(slot) = self.slot(id) else {
            return false;
        };
        if self.entry(slot).data.own != mask {
            self.entry_mut(slot).data.own = mask;
            self.repair_path(slot);
        }
        true
    }

    fn next_after_in(&self, t: u32, above: Tag, key: u32, mask: u64, tagged: bool) -> Option<u32> {
        if t == NIL {
            return None;
        }
        let e = self.entry(t);
        if (e.data.subtree & mask) == 0 {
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
        if (e.data.own & mask) != 0 {
            return Some(p);
        }
        self.next_after_in(e.r, below, key, mask, tagged)
    }

    fn prev_before_in(&self, t: u32, above: Tag, key: u32, mask: u64, tagged: bool) -> Option<u32> {
        if t == NIL {
            return None;
        }
        let e = self.entry(t);
        if (e.data.subtree & mask) == 0 {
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
        if (e.data.own & mask) != 0 {
            return Some(p);
        }
        self.prev_before_in(e.l, below, key, mask, tagged)
    }

    pub(super) fn next_after_masked(&self, pos: usize, mask: u64) -> Option<usize> {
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
            let e = self.entry(t);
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

    pub(super) fn prev_before_masked(&self, pos: usize, mask: u64) -> Option<usize> {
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
            let e = self.entry(t);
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

    #[test]
    fn masked_ends_keep_their_snapshot_through_edits_and_slot_reuse() {
        let mut ends = super::EndTree::default();
        for i in 0..65_536 {
            ends.create(id(i), 4 * i as usize, i % 3 == 0, 1);
        }
        let special = id(32_769);
        let at = 4 * special.serial as usize;
        assert!(ends.set_prop_mask(special, 2));
        ends.insert(0, 2, true);
        let snap = ends.clone();
        ends.move_to(special, at + 2, true);
        assert!(ends.set_prop_mask(special, 2));
        assert_eq!(ends.unshared(&snap), 0);
        ends.delete(at - 10, at + 10);
        assert_eq!(ends.next_after_masked(0, 2), Some(at - 10));
        ends.insert(at - 10, 7, false);
        assert_eq!(ends.prev_before_masked(usize::MAX, 2), Some(at - 3));
        ends.move_to(special, 13, false);
        assert_eq!(ends.next_after_masked(0, 2), Some(13));
        ends.remove(special);
        ends.create(id(65_536), 14, false, 4);
        assert_eq!(ends.next_after_masked(0, 2), None);
        assert_eq!(ends.next_after_masked(0, 4), Some(14));
        assert_eq!(snap.next_after_masked(0, 2), Some(at + 2));
        assert_eq!(snap.prev_before_masked(usize::MAX, 4), None);
        let copied = ends.unshared(&snap);
        assert!(copied < 64, "copied {copied} of 128 chunks");
    }
}
