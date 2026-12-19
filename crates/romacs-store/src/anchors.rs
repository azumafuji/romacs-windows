//! Stable marker IDs, insertion types and GNU marker chain order.
//! The shared position index applies edits to markers and overlay ends.

use crate::positions::{Entry, KEEP, NIL, Payload, Positions, Tag};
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

#[derive(Clone, Copy)]
struct Marker {
    birth: u64,
}

impl Payload for Marker {}

/// The anchors of one text.
#[derive(Clone, Default)]
pub struct Anchors {
    index: Positions<Marker>,
    born: u64,
}

impl Positions<Marker> {
    /// Each anchor of the subtree T, in order, moved by MAP.
    fn remap_spans(&mut self, t: u32, map: &mut SpanMap<'_>) {
        if t == NIL {
            return;
        }
        let Entry { l, r, pos, .. } = self.push_entry(t);
        self.remap_spans(l, map);
        self.entry_mut(t).pos = map.at(pos);
        self.remap_spans(r, map);
    }
}

impl Anchors {
    fn has_in_range(&self, t: u32, above: Tag, (a, b): (u32, u32)) -> bool {
        if t == NIL {
            return false;
        }
        let e = self.index.entry(t);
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
        let e = self.index.entry(t);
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

    /// How many anchors there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where ID is, None for an unknown id.
    #[must_use]
    pub fn resolve(&self, id: AnchorId) -> Option<usize> {
        self.index.resolve_entry(self.index.slot(id)?)
    }

    /// ID's insertion type.
    #[must_use]
    pub fn bias(&self, id: AnchorId) -> Option<Bias> {
        let slot = self.index.slot(id)?;
        Some(bias_of(self.index.entry(slot).right))
    }

    /// When ID was made relative to the others: GNU's marker chain order.
    #[must_use]
    pub fn birth(&self, id: AnchorId) -> Option<u64> {
        let slot = self.index.slot(id)?;
        Some(self.index.entry(slot).data.birth)
    }

    /// Make ID at POS, or move it there when it exists.
    pub fn create(&mut self, id: AnchorId, pos: usize, bias: Bias) {
        let marker = Marker { birth: self.born };
        if self.index.put(id, pos, bias == Bias::Right, marker) {
            self.born += 1;
        }
    }

    /// Drop ID and return its last byte position; None when it is unknown.
    pub fn remove_with_pos(&mut self, id: AnchorId) -> Option<usize> {
        self.index.remove(id)
    }

    /// Drop ID; false when it is unknown.
    pub fn remove(&mut self, id: AnchorId) -> bool {
        self.remove_with_pos(id).is_some()
    }

    /// Move ID to POS with BIAS; false when it is unknown.
    pub fn set(&mut self, id: AnchorId, pos: usize, bias: Bias) -> bool {
        self.index.move_to(id, pos, bias == Bias::Right)
    }

    /// LEN bytes inserted at POS: anchors after it move, and those at it
    /// move when right-biased or `BEFORE_MARKERS` (`insert-before-markers`).
    pub fn insert(&mut self, pos: usize, len: usize, before_markers: bool) {
        self.index.insert(pos, len, before_markers);
    }

    /// A..B deleted: anchors inside go to A, those after it move back.
    pub fn delete(&mut self, a: usize, b: usize) {
        self.index.delete(a, b);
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
        self.index.delete_region(a, b, gone, |index, mid| {
            let mut map = SpanMap { spans, next: 0, gone: 0 };
            index.remap_spans(mid, &mut map);
        });
    }

    /// Whether an anchor with this insertion type lies exactly at POS.
    /// Search only its tree, even if many other anchors coincide at POS.
    #[must_use]
    pub fn has_at(&self, pos: usize, bias: Bias) -> bool {
        let pos = narrow(pos);
        let root = self.index.roots[usize::from(bias == Bias::Right)];
        self.has_in_range(root, KEEP, (pos, pos))
    }

    /// Whether any anchor lies at positions A..=B.
    #[must_use]
    pub fn any_between(&self, a: usize, b: usize) -> bool {
        if self.is_empty() || a > b {
            return false;
        }
        let range = (narrow(a), narrow(b));
        self.index
            .roots
            .iter()
            .any(|&root| self.has_in_range(root, KEEP, range))
    }

    /// The anchors at positions A..=B, ordered by position, left-biased
    /// first at a position, with position and bias.
    #[must_use]
    pub fn between(&self, a: usize, b: usize) -> Vec<(AnchorId, usize, Bias)> {
        let range = (narrow(a), narrow(b));
        let mut sides = [Vec::new(), Vec::new()];
        for (tree, out) in sides.iter_mut().enumerate() {
            self.collect(self.index.roots[tree], KEEP, range, out);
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
            if let Some(id) = self.index.entry(t).id {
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
        for (&root, &tagged) in self.index.roots.iter().zip(&self.index.has_tags) {
            let mut t = root;
            let mut above = KEEP;
            while t != NIL {
                #[cfg(test)]
                tests::visit();
                let e = self.index.entry(t);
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
        for root in self.index.roots {
            self.collect(root, KEEP, (0, u32::MAX), &mut found);
        }
        found.into_iter().map(|(_, pos)| pos as usize).collect()
    }

    /// Moves every anchor to F of its position; F keeps their order, so
    /// the trees keep their shape: O(m).
    pub fn remap(&mut self, f: &impl Fn(usize) -> usize) {
        self.index.remap(f);
    }

    /// Anchors moved by deleting `a..b` for undo: left-biased in `(a + 1)..=b`
    /// and right-biased in `a..b`, as `(id, byte_pos, bias, birth)` in O(log m + k).
    #[must_use]
    pub fn moving_on_delete(&self, a: usize, b: usize) -> Vec<(AnchorId, usize, Bias, u64)> {
        let (a, b) = (narrow(a), narrow(b));
        if self.is_empty() || a >= b { return Vec::new(); }
        let mut sides = [Vec::new(), Vec::new()];
        self.collect(self.index.roots[0], KEEP, (a + 1, b), &mut sides[0]);
        self.collect(self.index.roots[1], KEEP, (a, b - 1), &mut sides[1]);
        let mut out = Vec::with_capacity(sides[0].len() + sides[1].len());
        for (tree, found) in sides.into_iter().enumerate() {
            for (t, pos) in found {
                let entry = self.index.entry(t);
                if let Some(id) = entry.id {
                    out.push((id, pos as usize, bias_of(tree == 1), entry.data.birth));
                }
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
