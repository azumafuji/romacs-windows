//! The entries an index derived from them watches (`list_index`): a store
//! into one counts against each kind of index watching it, so an index is
//! current exactly while its kind's count stands (and no collection ran).

/// The kinds of index that may watch an entry, a bit each.
pub(crate) const KINDS: usize = 16;

#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Watch {
    /// The kinds watching each entry, by index; as long as the last watched.
    marks: Vec<u16>,
    /// The stores into watched entries so far, by kind.
    stores: [u64; KINDS],
}

impl Watch {
    /// A store into entry I: what watches it is told.
    #[inline]
    pub(crate) fn stored(&mut self, i: usize) {
        if let Some(&kinds) = self.marks.get(i)
            && kinds != 0
        {
            self.count(kinds);
        }
    }
    #[cold]
    fn count(&mut self, kinds: u16) {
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
    /// Syntax properties outlive a collection. All other indexes rebuild.
    /// Pack marks in place, before the table prepends the padding slots.
    pub(super) fn compact(&mut self, map: &super::Relocation) {
        let syntax = (1 << (crate::list_index::Kind::Syntax as usize))
            | (1 << (crate::list_index::Kind::SyntaxTable as usize));
        let mut len = 0;
        for old in 0..self.marks.len() {
            let Some(destination) = map.destination(old) else { continue };
            // Removing holes never moves an entry ahead of the read cursor.
            let dense = destination - map.padding;
            let kept = self.marks[old] & syntax;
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
