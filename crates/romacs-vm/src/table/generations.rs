//! A minor rechecks only the cards touched since the last collection.
//! Promote survivors and clear the record of writes at the end.
use super::{Barrier, CARD, DIRTY, FREE, IN_USE, LOW_BITS, MARK, OLD, QUARANTINED, STORED,
            Table, unreached, word_of};

/// Skip eight clean entries at a time. Both minor roots and the restored
/// image need the dirty entries still in use, including a partial last word.
pub(super) fn visit_dirty(colors: &mut [u8], mut visit: impl FnMut(usize, &mut u8)) {
    for (w, word) in colors.chunks_mut(8).enumerate() {
        if word_of(word) & (LOW_BITS * u64::from(DIRTY)) == 0 { continue; }
        for (k, color) in word.iter_mut().enumerate() {
            if *color & (IN_USE | DIRTY) == IN_USE | DIRTY { visit(w * 8 + k, color); }
        }
    }
}

/// RUNS, the entries of the set cards so far, with those of the cards SET
/// says are set, word W's eight, each card ended at the table's LEN.
fn add_cards(runs: &mut Vec<std::ops::Range<usize>>, w: usize, mut set: u64, len: usize) {
    while set != 0 {
        let k = set.trailing_zeros() as usize / 8;
        set &= !(0xFF << (k * 8));
        let card = w * 8 + k;
        let range = card * CARD..((card + 1) * CARD).min(len);
        if range.is_empty() { return; }
        match runs.last_mut() {
            Some(run) if run.end == range.start => run.end = range.end,
            _ => runs.push(range),
        }
    }
}

impl<T> Table<T> {
    /// A minor's start. To its mark every old entry counts as reached
    /// (`raw`), but those it must read again, here the ones stored into
    /// since the last collection. Each of those is
    /// made young for this collection and returned, for the mark to claim
    /// and read as it does the young; being roots, all survive, and the
    /// sweep leaves them old again. No other colour is written. A minor that
    /// ends any other way promotes everything (`Vm::promote_all`), which
    /// ages them again. Only the cards of RUNS (`touched`) stored into are
    /// looked at (`STORED`), and in them a word of eight colours with none
    /// dirty is passed at one test.
    pub(crate) fn read_again(&mut self, runs: &[std::ops::Range<usize>]) -> Vec<usize> {
        let mut again = Vec::new();
        let (cards, image) = (&self.cards, &mut self.image);
        for run in runs {
            for card in run.start / CARD..run.end.div_ceil(CARD) {
                if cards[card] & STORED == 0 { continue; }
                let start = card * CARD;
                let end = (start + CARD).min(run.end);
                visit_dirty(&mut self.colors[start..end], |offset, color| {
                    if *color & OLD == 0 { return; }
                    let i = start + offset;
                    if i < image.len { image.remember(i); }
                    *color &= !OLD;
                    again.push(i);
                });
            }
        }
        again
    }
    /// The entries of the set cards, in runs of whole cards (the last cut
    /// at the table's end): all of the table a minor reads again or sweeps,
    /// found once, a word of eight cards at a time: a table's are mostly
    /// clear.
    pub(crate) fn touched(&self) -> Vec<std::ops::Range<usize>> {
        let len = self.entries.len();
        let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
        let (words, rest) = self.cards.as_slice().as_chunks::<8>();
        for (w, word) in words.iter().enumerate() {
            let set = u64::from_le_bytes(*word);
            if set != 0 { add_cards(&mut runs, w, set, len); }
        }
        add_cards(&mut runs, words.len(), word_of(rest), len);
        runs
    }
    /// The whole table as one run: what a full sweeps.
    pub(crate) fn whole(&self) -> Vec<std::ops::Range<usize>> {
        std::iter::once(0..self.entries.len()).collect()
    }
    /// Under verify, at a minor's start: every entry in use outside a set
    /// card is exactly old and clean, which is what lets a minor pass the
    /// card unread. A store or an allocation that set no card fails here.
    /// A mark a key press ended leaves its marks, for the next mark to
    /// clear (`raw`).
    pub(crate) fn check_cards(&self, table: &str) {
        let checked = if self.marking { OLD | DIRTY } else { OLD | DIRTY | MARK };
        for (i, &color) in self.colors[..self.entries.len()].iter().enumerate() {
            if self.cards[i / CARD] == 0 && color & IN_USE != 0 {
                assert!(color & checked == OLD, "{table} entry {i} is young or dirty (colour {color:#x}) outside a set card");
            }
        }
    }
    /// The entries in use that the mark standing did not reach and WANTED
    /// accepts: the dead, before their sweep.
    pub(crate) fn unreached(&self, wanted: impl Fn(&T) -> bool) -> impl Iterator<Item = usize> {
        self.colors.iter().zip(&self.entries).enumerate()
            .filter(move |&(i, (&color, entry))| unreached(color, self.sticky) && !self.reached_as_image(i) && wanted(entry))
            .map(|(i, _)| i)
    }
    /// Every entry in use becomes old, as a sweep would leave it, and the log
    /// is empty: what a world image holds, whose every entry is old to the
    /// process that restores it.
    pub(crate) fn settle_old(&mut self) {
        // What a stopped collection left first: its marks, and free entries
        // its sweep never counted.
        if self.marking {
            self.clear_marks();
        }
        self.image.remember_dirty(&mut self.colors);
        for color in &mut self.colors {
            // Written only where it changes: an image entry's colour page
            // stays the image's.
            if *color & IN_USE != 0 && *color != OLD | IN_USE { *color = OLD | IN_USE; }
        }
        self.cards.fill(0);
        (self.sticky, self.image_reached) = (0, false);
        self.barrier = Barrier::default();
    }
    /// Whether every entry in use is exactly old, of the image or not, and
    /// the log is empty: what a completed collection leaves, and what an
    /// image may hold.
    pub(crate) fn settled(&self) -> bool {
        self.logged().is_empty() && !self.log_lost() && self.colors.iter().all(|&color| matches!(color, FREE | QUARANTINED) || color == (OLD | IN_USE))
    }
    /// Whether the mark standing claimed entry I itself: not counted as
    /// reached for its age or permanence.
    #[cfg(test)]
    pub(crate) fn claimed(&self, i: usize) -> bool {
        self.colors[i] & (IN_USE | MARK) == IN_USE | MARK
    }
    /// The old entries stored into since the last collection.
    #[cfg(test)]
    pub(crate) fn dirty_old(&self) -> impl Iterator<Item = usize> + '_ {
        self.colors.iter().enumerate().filter(|&(_, &color)| color & (OLD | DIRTY) == (OLD | DIRTY)).map(|(i, _)| i)
    }
    /// Entry I as if nothing were stored into it since the last collection:
    /// what a store into storage the entry does not colour leaves, for a test.
    #[cfg(test)]
    pub(crate) fn forget_store(&mut self, i: usize) {
        self.colors[i] &= !DIRTY;
    }
    /// Whether entry I survived a collection.
    pub(crate) fn old(&self, i: usize) -> bool {
        self.colors[i] & OLD != 0
    }
    /// Whether entry I was stored into since the last collection.
    pub(crate) fn stored_into(&self, i: usize) -> bool {
        self.colors[i] & DIRTY != 0
    }
    /// Whether each entry is young and unmarked: what a minor's sweep frees.
    pub(crate) fn young_unmarked(&self) -> impl Iterator<Item = bool> + '_ {
        self.colors.iter().map(|&color| color & (IN_USE | OLD | MARK) == IN_USE)
    }
    /// Whether each entry holds an object: in use, whatever else its colour says.
    #[cfg_attr(windows, expect(dead_code, reason = "used by Unix mark twin"))]
    pub(crate) fn held(&self) -> Vec<bool> {
        self.colors.iter().map(|&color| color & IN_USE != 0).collect()
    }
    /// The colours as they are, for the serial re-mark to compare.
    pub(crate) fn colors(&self) -> Vec<u8> {
        self.colors.to_vec()
    }
    /// Whether a mark in progress reached each entry.
    pub(crate) fn marks(&self) -> impl Iterator<Item = bool> + '_ {
        (0..self.colors.len()).map(|i| self.marked(i))
    }
}
