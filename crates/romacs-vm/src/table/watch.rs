//! The entries an index derived from them watches (`list_index`): a store
//! into one counts against each kind of index watching it, so an index is
//! current exactly while its kind's count stands (and no collection ran).

use crate::list_index::Kind;

/// The kinds of index that may watch an entry, a bit each.
pub(crate) const KINDS: usize = 16;

#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Watch {
    /// The kinds watching each entry, by index; as long as the last watched.
    marks: Vec<u16>,
    /// Compaction discards timer pass marks. In-place collections keep
    /// the marks of every timer rooted by a running pass.
    pub(crate) compactions: u64,
    /// The stores into watched entries so far, by kind.
    stores: [u64; KINDS],
    /// For each timer queue, the last written slot and the store count
    /// before the uninterrupted run of writes to that slot.
    timer_writes: [(usize, u64); 2],
}

impl Watch {
    /// A store into entry I: what watches it is told.
    #[inline]
    pub(crate) fn stored(&mut self, i: usize) {
        if let Some(&kinds) = self.marks.get(i)
            && kinds != 0
        {
            // Visits rearm a shared value when they next read it. A detached
            // name or number can only invalidate their index once.
            self.marks[i] &= !(1 << (crate::list_index::Kind::Visit as usize));
            self.count(kinds, i);
        }
    }
    #[cold]
    fn count(&mut self, kinds: u16, i: usize) {
        for (write, kind) in self.timer_writes.iter_mut().zip([Kind::TimerPass, Kind::IdleTimerPass]) {
            if kinds & (1 << kind as usize) != 0 && write.0 != i {
                *write = (i, self.stores[kind as usize]);
            }
        }
        for (kind, stores) in self.stores.iter_mut().enumerate() {
            if kinds & (1 << kind) != 0 {
                *stores += 1;
            }
        }
    }
    /// Entry I is watched by KIND's indexes.
    pub(crate) fn watch(&mut self, i: usize, kind: usize) {
        if self.marks.len() <= i {
            self.marks.resize(i + 1, 0);
        }
        self.marks[i] |= 1 << kind;
    }
    /// Entry I is no longer watched by KIND's indexes.
    pub(crate) fn unwatch(&mut self, i: usize, kind: usize) {
        if let Some(kinds) = self.marks.get_mut(i) {
            *kinds &= !(1 << kind);
        }
    }
    /// Clear all watch marks for entry I (called on slot reuse).
    #[inline]
    pub(crate) fn clear(&mut self, i: usize) {
        if let Some(kinds) = self.marks.get_mut(i) {
            *kinds = 0;
        }
    }
    /// Truncate watch marks when trailing free slots are cut from the table.
    #[inline]
    pub(crate) fn truncate(&mut self, len: usize) {
        self.marks.truncate(len);
    }
    /// The stores into entries KIND watches so far.
    pub(crate) fn stores(&self, kind: usize) -> u64 {
        self.stores[kind]
    }
    pub(crate) fn timer_write(&self, idle: bool) -> (usize, u64) {
        self.timer_writes[usize::from(idle)]
    }
    /// Syntax properties and file visits outlive a collection. All other indexes rebuild.
    /// Pack marks in place, before the table prepends the padding slots.
    pub(super) fn compact(&mut self, map: &super::Relocation) {
        self.compactions += 1;
        let persistent = (1 << (crate::list_index::Kind::Visit as usize))
            | (1 << (crate::list_index::Kind::Syntax as usize))
            | (1 << (crate::list_index::Kind::SyntaxTable as usize));
        let mut len = 0;
        for old in 0..self.marks.len() {
            let Some(destination) = map.destination(old) else { continue };
            // Removing holes never moves an entry ahead of the read cursor.
            let dense = destination - map.padding;
            let kept = self.marks[old] & persistent;
            self.marks[dense] = kept;
            if kept != 0 { len = dense + 1; }
        }
        self.marks.truncate(len);
    }
    /// Shift watch marks up by N slots when entries are prepended.
    pub(crate) fn prepend(&mut self, n: usize) {
        if n > 0 && !self.marks.is_empty() {
            self.marks.splice(0..0, std::iter::repeat_n(0, n));
        }
    }
}
