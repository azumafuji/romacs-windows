//! One decoded source. Watch its spines and matched strings, never the
//! result list Lisp may sort or splice. Drop it before collecting.
use super::{Kind, Stamp, Watch};
use crate::{Value, Vm};
use romacs_core::fzf::{CANCEL_STRIDE, Search};

pub(crate) struct Source {
    pub(crate) heads: [Value; 2],
    pub(crate) values: Vec<Value>,
    pub(crate) names: Option<Vec<Value>>,
}

impl Source {
    pub(crate) fn strings(&self) -> &[Value] {
        self.names.as_deref().unwrap_or(&self.values)
    }
}

pub(crate) struct Index {
    stamp: Stamp,
    case: Option<(Value, bool, u64)>,
    pub(crate) source: Source,
    pub(crate) search: Search,
}

impl Vm {
    /// The installed watches are independent of the completed index. If a
    /// pass quits midway, the next pass drains just what was set.
    pub(crate) fn watch_fzf(&mut self, values: &[Value]) {
        self.change_watches(Kind::Fzf, values.iter().copied(), Watch::watch);
        self.list_indexes.fzf_watches.extend_from_slice(values);
    }

    pub(crate) fn unwatch_fzf_chunk(&mut self) -> bool {
        self.list_indexes.fzf = None;
        let mut watched = std::mem::take(&mut self.list_indexes.fzf_watches);
        let start = watched.len().saturating_sub(CANCEL_STRIDE);
        self.change_watches(Kind::Fzf, watched.drain(start..), Watch::unwatch);
        if start == 0 { return false; }
        self.list_indexes.fzf_watches = watched;
        true
    }

    /// Drop the corpus at collection without walking its watches. The
    /// next search clears those bits in cancellable chunks before setting
    /// any new ones. Only slot numbers are used, never the objects. Reuse
    /// and compaction already clear the old bits.
    pub(crate) fn forget_fzf(&mut self) {
        self.list_indexes.fzf = None;
    }

    pub(crate) fn take_fzf(&mut self, fold: Option<(Value, bool)>) -> Option<Index> {
        let case = fold.map(|(table, native)| (table, native, self.char_table_writes()));
        let index = self.list_indexes.fzf.as_ref()?;
        if index.case == case && index.stamp == self.list_stamp(Kind::Fzf) {
            self.list_indexes.fzf.take()
        } else {
            None
        }
    }

    pub(crate) fn keep_fzf(&mut self, index: Index) {
        self.list_indexes.fzf = Some(index);
    }

    pub(crate) fn fzf_index(&self, source: Source, fold: Option<(Value, bool)>, search: Search) -> Index {
        let case = fold.map(|(table, native)| (table, native, self.char_table_writes()));
        Index { stamp: self.list_stamp(Kind::Fzf), case, source, search }
    }
}
