//! A compacting table keeps live entries in order. The same destinations
//! forward Lisp values and the indexes held by native code.
use super::{Barrier, CARD, FREE, IN_USE, OLD, Table};

pub(crate) struct Relocation {
    pub(super) indices: Vec<usize>,
    pub(crate) padding: usize,
}

impl Relocation {
    pub(crate) fn destination(&self, old: usize) -> Option<usize> {
        let index = self.indices[old];
        (index != usize::MAX).then_some(index)
    }
}

impl<T> Table<T> {
    /// Where a compaction after the mark standing puts each entry, and how
    /// many of PADS fillers go in front: the live ones in order, each down
    /// past the dead; `usize::MAX` for the dead. The image's entries, dense
    /// and never freed, have no dead below them and stay where they are; no
    /// filler goes in front of them, which would move them, and with nothing
    /// live, none either.
    pub(crate) fn compaction_map(&self, pads: usize) -> Relocation {
        let padding = if self.image.len == 0 { pads } else { 0 };
        let mut next = padding;
        let indices = (0..self.entries.len()).map(|i| {
            if !self.marked(i) { return usize::MAX; }
            let destination = next;
            next += 1;
            destination
        }).collect();
        Relocation { indices, padding: if next == padding { 0 } else { padding } }
    }
    /// Compaction, the entries MAP (`compaction_map`) keeps, in order, each
    /// through KEEP but a permanent one, which names only image entries, none
    /// of which moved. The table is left dense.
    pub(crate) fn collector_compact(&mut self, map: &Relocation, mut keep: impl FnMut(&mut T)) {
        self.high = self.high.max(self.entries.len());
        assert_eq!(map.indices.len(), self.entries.len(), "a compaction map for every entry");
        let (entries, image) = (&mut self.entries, &self.image);
        let mut i = 0;
        entries.retain_mut(|entry| {
            let live = map.destination(i).is_some();
            if live && !image.permanent(i) {
                keep(entry);
            }
            i += 1;
            live
        });
        self.watch.compact_keep(&map.indices, 1 << (crate::list_index::Kind::Syntax as usize));
        self.dense();
    }
    /// N fillers in front of every entry, which move up past them.
    pub(crate) fn collector_prepend(&mut self, n: usize, filler: impl FnMut() -> T) {
        if n == 0 {
            return;
        }
        // Cards and colours for them first, whatever FILLER does (`store_at`).
        self.cards.resize((self.entries.len() + n).div_ceil(CARD), 0);
        self.colors.resize(self.entries.len() + n, FREE);
        self.entries.splice(0..0, std::iter::repeat_with(filler).take(n));
        self.watch.prepend(n);
        self.dense();
    }
    /// Every entry in use, and old: what a compaction leaves are survivors.
    fn dense(&mut self) {
        // Never shorter than the entries on the way (`store_parts`), the
        // cards before the colours.
        self.cards.resize(self.entries.len().div_ceil(CARD), 0);
        self.colors.resize(self.entries.len(), OLD | IN_USE);
        // The image's colours are written only where a mark is to clear:
        // its pages stay the image's.
        let image = self.image.len.min(self.colors.len());
        for color in &mut self.colors[..image] {
            if *color != OLD | IN_USE { *color = OLD | IN_USE; }
        }
        self.colors[image..].fill(OLD | IN_USE);
        (self.cursor, self.free, self.quarantined, self.marking, self.sticky, self.image_reached) = (self.entries.len(), 0, 0, false, 0, false);
        self.open.clear();
        self.cards.fill(0);
        self.generation += 1;
        self.barrier = Barrier::default();
    }
}
