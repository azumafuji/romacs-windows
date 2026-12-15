//! The restored image's entries of a table (`super::Table`), kept beside its
//! colours: the image is dense and never moves, so its entries are the indices
//! below `len`, and the remembered ones a bitmap.

use super::{IN_USE, MARK, Table, generations::visit_dirty};

/// The restored image's entries of a table: those below `len`, never freed
/// or moved; of them, the remembered, by bit. Empty in a process that
/// restored none, and in a builder.
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(super) struct ImageSet {
    pub(super) len: usize,
    pub(super) remembered: Vec<u64>,
}

impl ImageSet {
    /// Whether image entry I (below `len`) is remembered.
    #[inline]
    pub(super) fn remembered(&self, i: usize) -> bool {
        self.remembered[i / 64] >> (i % 64) & 1 != 0
    }
    /// Whether entry I is of the image and untouched since the restore.
    #[inline]
    pub(super) fn permanent(&self, i: usize) -> bool {
        i < self.len && !self.remembered(i)
    }
    /// Remember image entry I (below `len`).
    #[inline]
    pub(super) fn remember(&mut self, i: usize) {
        self.remembered[i / 64] |= 1 << (i % 64);
    }
    /// Record every dirty image entry before a sweep clears its colour.
    pub(super) fn remember_dirty(&mut self, colors: &mut [u8]) {
        let len = self.len.min(colors.len());
        visit_dirty(&mut colors[..len], |i, _| self.remember(i));
    }

    /// The permanent ones of the eight entries from BASE (a multiple of 8),
    /// each as its byte's low bit, as a colour word holds `IN_USE`.
    #[inline]
    pub(super) fn permanent_bytes(&self, base: usize) -> u64 {
        if base >= self.len {
            return 0;
        }
        let remembered = self.remembered[base / 64].to_le_bytes()[base % 64 / 8];
        let within = if self.len - base >= 8 { 0xFF } else { (1u8 << (self.len - base)) - 1 };
        spread(!remembered & within)
    }
}

/// By a byte's value, its eight bits, each as the low bit of its own byte.
const SPREAD: [u64; 256] = {
    let mut table = [0u64; 256];
    let mut bits = 0;
    while bits < 256 {
        let mut k = 0;
        while k < 8 {
            if bits >> k & 1 != 0 { table[bits] |= 1 << (8 * k); }
            k += 1;
        }
        bits += 1;
    }
    table
};

/// The eight bits of BITS, each as the low bit of its own byte.
#[inline]
fn spread(bits: u8) -> u64 {
    SPREAD[usize::from(bits)]
}

impl<T> Table<T> {
    /// Every entry becomes of the image: remembered if REMEMBERED asks for
    /// it, else permanent. A restore's, of a settled and dense table (a world
    /// is captured dense): no colour is written.
    pub(crate) fn make_permanent(&mut self, remembered: impl Fn(&T) -> bool) {
        if self.marking {
            self.clear_marks();
        }
        assert_eq!(self.unused(), 0, "an image's table is dense");
        self.image = ImageSet { len: self.entries.len(), remembered: vec![0; self.entries.len().div_ceil(64)] };
        for (i, entry) in self.entries.iter().enumerate() {
            if remembered(entry) { self.image.remember(i); }
        }
    }
    /// A full's roots in the image: every remembered entry, those stored
    /// into since the last collection first remembered.
    pub(crate) fn remembered(&mut self) -> Vec<usize> {
        self.image.remember_dirty(&mut self.colors);
        let mut found = Vec::new();
        for (w, &word) in self.image.remembered.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                found.push(w * 64 + bits.trailing_zeros() as usize);
                bits &= bits - 1;
            }
        }
        found
    }
    /// Entry I, written by the collector past the barrier after its mark:
    /// remembered if it was permanent, and still reached by a full's mark
    /// standing, which counted it reached as permanent and must not sweep it
    /// as an unmarked remembered one. A minor's counts it reached as old: a
    /// mark there would outlive a sweep that passes its clear card.
    pub(crate) fn remember(&mut self, i: usize) {
        if self.image.permanent(i) {
            self.image.remember(i);
            if self.image_reached { self.colors[i] |= MARK; }
        }
    }
    /// Whether entry I is of the image and untouched since the restore.
    pub(crate) fn permanent(&self, i: usize) -> bool {
        self.image.permanent(i) && self.colors[i] & IN_USE != 0
    }
    /// Whether entry I is of the image and read by every full.
    #[cfg(test)]
    pub(crate) fn is_remembered(&self, i: usize) -> bool {
        i < self.image.len && self.image.remembered(i)
    }
}
