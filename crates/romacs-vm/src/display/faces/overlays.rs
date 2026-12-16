//! Overlay faces shared by row conversion and zero-copy layout queries.
use crate::{Value, overlay_order::{self, SortItem}};
use std::ops::Range;

pub(crate) type FaceOverlay = (SortItem, Value);

/// One span in GNU tree order. PENDING is the first unvisited start.
/// ACTIVE holds indices in face precedence order for RUN, independent
/// of the shorter runs of text properties or spelling.
#[derive(Default)]
pub(crate) struct OverlayCursor {
    items: Vec<FaceOverlay>,
    pending: usize,
    active: Vec<usize>,
    run: Range<usize>,
    #[cfg(test)]
    visits: usize,
}

impl OverlayCursor {
    pub(crate) fn new(mut items: Vec<FaceOverlay>) -> Self {
        overlay_order::tree_order(&mut items, |o| o.0);
        Self { items, ..Self::default() }
    }

    pub(crate) fn is_empty(&self) -> bool { self.items.is_empty() }

    /// simple.el's region overlay has priority (nil . 100) and is the
    /// newest insertion, hence first among overlays starting here.
    pub(in crate::display) fn add_region(&mut self, range: Range<usize>, face: Value) {
        let item = SortItem { overlay: Value::NIL, start: range.start, end: range.end,
            priority: 0, secondary: 100, inserted: u64::MAX };
        let index = self.items.partition_point(|(other, _)| other.start < item.start);
        self.items.insert(index, (item, face));
        self.rewind();
    }

    fn rewind(&mut self) {
        self.pending = 0;
        self.active.clear();
        self.run = 0..0;
    }

    /// The faces at AT, highest priority first, and the next boundary
    /// clipped to END. Even a nil face participates in the merge.
    pub(crate) fn layers_at(&mut self, at: usize, end: usize) -> (Vec<Value>, usize) {
        let limit = end.max(at.saturating_add(1));
        if self.is_empty() { return (vec![], limit); }
        if !self.run.contains(&at) { self.advance(at); }
        let layers = self.active.iter().rev().map(|&i| self.items[i].1)
            .filter(|&face| face != Value::NIL).collect();
        (layers, limit.min(self.run.end))
    }

    fn advance(&mut self, at: usize) {
        if at < self.run.start { self.rewind(); }
        let mut edge = usize::MAX;
        self.active.retain(|&i| {
            #[cfg(test)]
            { self.visits += 1; }
            let end = self.items[i].0.end;
            if end <= at { return false; }
            edge = edge.min(end);
            true
        });
        while let Some((item, _)) = self.items.get(self.pending) {
            #[cfg(test)]
            { self.visits += 1; }
            if item.start > at {
                edge = edge.min(item.start);
                break;
            }
            if at < item.end {
                edge = edge.min(item.end);
                self.active.push(self.pending);
            }
            self.pending += 1;
        }
        if self.active.len() > 1 {
            // Restore tree order before every merge: precedence is not transitive.
            self.active.sort_unstable();
            self.active = overlay_order::sort_tree_items(std::mem::take(&mut self.active), |&i| self.items[i].0);
        }
        self.run = at..edge;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay(id: usize, range: Range<usize>, priority: i64, secondary: i64) -> FaceOverlay {
        let item = SortItem {
            overlay: Value::reference(id + 1, 0), start: range.start, end: range.end,
            priority, secondary, inserted: id as u64,
        };
        (item, Value::reference(id + 1, 7))
    }

    /// Original point query, independent of cursor state and visitation order.
    fn scan(items: &[FaceOverlay], at: usize, end: usize) -> (Vec<Value>, usize) {
        let mut next = end.max(at + 1);
        let mut covering = Vec::new();
        for &(item, face) in items {
            if at < item.start {
                next = next.min(item.start);
            } else if at < item.end {
                next = next.min(item.end);
                covering.push((item, face));
            }
        }
        let layers = overlay_order::sort_overlays(covering, |o| o.0).into_iter().rev()
            .map(|(_, face)| face).filter(|&face| face != Value::NIL).collect();
        (layers, next)
    }

    #[test]
    fn a_faceless_overlay_can_change_the_precedence_of_the_others() {
        let a = overlay(0, 0..10, 0, 5);
        let c = overlay(1, 1..10, 0, 0);
        let b = overlay(2, 2..12, 0, 0);
        let mut cursor = OverlayCursor::new(vec![b, a, c]);
        assert_eq!(cursor.layers_at(5, 20), (vec![b.1, c.1, a.1], 10));
        let mut hidden = OverlayCursor::new(vec![b, a, (c.0, Value::NIL)]);
        assert_eq!(hidden.layers_at(5, 20), (vec![b.1, a.1], 10));
        let mut absent = OverlayCursor::new(vec![b, a]);
        assert_eq!(absent.layers_at(5, 20), (vec![a.1, b.1], 10));
    }

    #[test]
    fn layers_and_boundaries_match_a_scan_across_gaps_ties_and_seeks() {
        for seed in 0..12 {
            // Repeat ranges and priorities with distinct identities and shuffled starts.
            let mut items: Vec<_> = (0..60).map(|id| {
                let slot = (id * 17 + seed * 11) % 24;
                let start = (slot % 8) * 2 + (slot / 12) * 50;
                let end = start + (slot * 7 + seed) % 13;
                let mut pair = overlay(id, start..end, [-1, 0, 1][slot % 3], [0, 5][slot % 2]);
                if id.is_multiple_of(5) { pair.1 = Value::NIL; }
                pair
            }).collect();
            let mut cursor = OverlayCursor::new(items.clone());
            // Start inside the span, then insert a region with an equal start.
            assert_eq!(cursor.layers_at(11, 80), scan(&items, 11, 80));
            let face = Value::TRUE;
            cursor.add_region(6..18, face);
            items.push((SortItem { overlay: Value::NIL, start: 6, end: 18, priority: 0,
                secondary: 100, inserted: u64::MAX }, face));
            for at in (0..85).chain([55, 55, 12, 1, 68, 34, 6, 51, 0, 90]) {
                for end in [at + 1, 80] {
                    assert_eq!(cursor.layers_at(at, end), scan(&items, at, end), "seed={seed} at={at} end={end}");
                }
            }
        }
    }

    #[test]
    fn disjoint_ranges_take_linear_work_after_tree_ordering() {
        for n in [1000, 2000, 4000] {
            let items = (0..n).map(|i| overlay(i, 3 * i..3 * i + 2, 0, 0)).collect();
            let mut cursor = OverlayCursor::new(items);
            for at in 0..3 * n {
                let (layers, edge) = cursor.layers_at(at, 3 * n);
                let covered = at % 3 != 2;
                assert_eq!(layers.len(), usize::from(covered));
                assert_eq!(edge, at + if at.is_multiple_of(3) { 2 } else { 1 });
            }
            // One start, one expiry and at most two lookaheads per range.
            assert!((n..=4 * n).contains(&cursor.visits), "{n} ranges, {} visits", cursor.visits);
        }
    }
}
