//! Streaming in-order cursor over anchors in a byte range `a..=b`, holding
//! `O(log m)` stack state with no borrow of [`Anchors`].
use super::{AnchorId, Anchors, Bias, KEEP, NIL, Tag, bias_of, narrow};

#[derive(Clone)]
struct TreeCursor {
    stack: Vec<(u32, Tag)>,
    peeked: Option<(AnchorId, u32)>,
}

impl TreeCursor {
    fn new(anchors: &Anchors, root: u32, range: (u32, u32)) -> Self {
        let mut cursor = Self { stack: Vec::new(), peeked: None };
        cursor.descend(anchors, root, KEEP, range);
        cursor.peeked = cursor.advance(anchors, range);
        cursor
    }

    fn descend(&mut self, anchors: &Anchors, mut t: u32, mut above: Tag, (a, b): (u32, u32)) {
        while t != NIL {
            let e = anchors.index.entry(t);
            let pos = above.on(e.pos);
            let below = e.tag.then(above);
            if pos >= a {
                if pos <= b {
                    self.stack.push((t, above));
                }
                t = e.l;
            } else {
                t = e.r;
            }
            above = below;
        }
    }

    fn advance(&mut self, anchors: &Anchors, range: (u32, u32)) -> Option<(AnchorId, u32)> {
        while let Some((t, above)) = self.stack.pop() {
            let e = anchors.index.entry(t);
            let pos = above.on(e.pos);
            let below = e.tag.then(above);
            if pos <= range.1 {
                self.descend(anchors, e.r, below, range);
            }
            if let Some(id) = e.id {
                return Some((id, pos));
            }
        }
        None
    }

    fn take(&mut self, anchors: &Anchors, range: (u32, u32)) -> Option<(AnchorId, u32)> {
        let out = self.peeked.take()?;
        self.peeked = self.advance(anchors, range);
        Some(out)
    }
}

/// Owned `O(log m)` cursor yielding anchors in `a..=b` in the exact order of
/// [`Anchors::between`], without borrowing [`Anchors`] across steps.
#[derive(Clone)]
pub struct BetweenCursor {
    left: TreeCursor,
    right: TreeCursor,
    range: (u32, u32),
}

impl Anchors {
    /// Start an owned streaming cursor over anchors in `a..=b`.
    #[must_use]
    pub fn cursor_between(&self, a: usize, b: usize) -> BetweenCursor {
        if self.is_empty() || a > b {
            let empty = TreeCursor { stack: Vec::new(), peeked: None };
            return BetweenCursor { left: empty.clone(), right: empty, range: (1, 0) };
        }
        let range = (narrow(a), narrow(b));
        BetweenCursor {
            left: TreeCursor::new(self, self.index.roots[0], range),
            right: TreeCursor::new(self, self.index.roots[1], range),
            range,
        }
    }

    /// Yield the next anchor from CURSOR, or `None` when exhausted.
    pub fn next_between(&self, cursor: &mut BetweenCursor) -> Option<(AnchorId, usize, Bias)> {
        let take_left = match (cursor.left.peeked, cursor.right.peeked) {
            (Some((_, lp)), Some((_, rp))) => lp <= rp,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => return None,
        };
        let (id, pos) = if take_left {
            cursor.left.take(self, cursor.range)?
        } else {
            cursor.right.take(self, cursor.range)?
        };
        Some((id, usize::try_from(pos).unwrap_or(usize::MAX), bias_of(!take_left)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_between_matches_between_with_ties_and_lazy_tags() {
        let mut anchors = Anchors::default();
        for i in 0..40u32 {
            let pos = (i as usize * 7) % 15;
            let bias = if i % 2 == 0 { Bias::Left } else { Bias::Right };
            anchors.create(AnchorId { origin: 0, serial: i + 1 }, pos, bias);
        }
        anchors.insert(5, 10, false);
        anchors.delete(8, 12);
        for (a, b) in [(0, 30), (5, 15), (15, 15), (20, 10), (100, 200)] {
            let expected = anchors.between(a, b);
            let mut cursor = anchors.cursor_between(a, b);
            let mut got = Vec::new();
            while let Some(item) = anchors.next_between(&mut cursor) {
                got.push(item);
            }
            assert_eq!(got, expected, "mismatch on {a}..={b}");
        }
    }
}
