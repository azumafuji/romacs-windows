//! Cycle detection and polling for one `equal` walk. Only the standalone
//! `equal` primitive can quit. A hash lookup or `member` must always finish.
use crate::Value;
use rustc_hash::FxHashSet;

/// Steps of a spine or vector between two asks of a polled walk.
pub(super) const WALK_CHUNK: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Plain,
    Polled,
    IncludingProperties,
}

pub(super) struct Walk {
    pub(super) mode: Mode,
    /// The pairs met past GNU's depth limit, made when first needed.
    seen: Option<FxHashSet<(u64, u64)>>,
    /// Count across all spines and vectors, including many short ones.
    steps: usize,
}

impl Walk {
    pub(super) fn new(mode: Mode) -> Self {
        Self { mode, seen: None, steps: 0 }
    }

    pub(super) fn seen_pair(&mut self, a: Value, b: Value) -> bool {
        !self.seen.get_or_insert_default().insert((a.0, b.0))
    }

    #[inline]
    pub(super) fn poll_due(&mut self, n: usize) -> bool {
        if self.mode != Mode::Polled { return false; }
        self.steps += n;
        if self.steps < WALK_CHUNK { return false; }
        self.steps = 0;
        true
    }
}
