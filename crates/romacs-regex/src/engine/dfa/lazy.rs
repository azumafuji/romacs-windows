//! The lazy DFA: states are an NFA kernel plus facts about the previous
//! character, and transitions are cached per (state, class) as they are
//! first taken, within a memory cap.
//!
//! GNU has no counterpart.

use crate::engine::dfa::class::{CharClasses, Facts, UNKNOWN_CLASS};
use crate::engine::dfa::filter::first_step_enabled;
use crate::engine::dfa::nfa::{Assertions, ClosureScratch, KernelItem, Nfa, Place, kernel_item};
use crate::engine::pattern::CompiledPattern;
use rustc_hash::FxHashMap;

/// The DFA's verdict on one candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exists {
    /// No match starts at the candidate: every path died having consumed at
    /// most `consumed` bytes (the backtracker's fail stack is bounded by it).
    No { consumed: usize },
    /// Some match starts at the candidate.
    Yes,
    /// Not decided (quit pending, or a state cap was hit): run the matcher.
    Unknown,
}

/// Transition-table entries below the stride are sentinels; real entries are
/// row offsets, `(state index + 1) * stride`.
pub(crate) const UNKNOWN: u32 = 0;
const DEAD: u32 = 1;
pub(crate) const MATCH: u32 = 2;
const MIN_STRIDE_SHIFT: u32 = 3;

/// A state's answer at the end of the text, kept in `accepts_at_end`.
const END_UNKNOWN: u8 = 0;
const END_NO: u8 = 1;
const END_YES: u8 = 2;

/// The cache is cleared at the next candidate once it holds this many bytes.
pub(crate) const MEMORY_CAP: usize = 64 * 1024;
/// Within one candidate the cache may grow to this before the candidate is
/// left undecided.
const MEMORY_HARD_CAP: usize = 4 * MEMORY_CAP;
/// A quit is polled every this many bytes stepped.
const QUIT_POLL_BYTES: usize = 64 * 1024;
/// Bound the duplicated work for a cached prefix that eventually succeeds.
const CACHED_PREFIX_BYTES: usize = 8;

/// A DFA state: the NFA kernel (where threads resume, before the closure)
/// and the facts about the character before the position.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StateKey {
    kernel: Box<[KernelItem]>,
    prev: Facts,
}

/// Counters of one DFA (the tests' and verify mode's [`DfaStats`](crate::engine::dfa::filter::DfaStats)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DfaCounters {
    pub yes: u64,
    pub no: u64,
    pub unknown: u64,
    pub states: u64,
    pub clears: u64,
    pub bytes: u64,
    /// Candidates left to the matcher because the DFA would have read at
    /// or past a tentative right horizon.
    pub horizon_unknown: u64,
}

/// How far a search lets the DFA read, fixed for the search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchBounds {
    /// The first input position the DFA may not read (`usize::MAX`: none).
    /// A candidate the DFA cannot decide below it is left to the matcher.
    pub read_limit: usize,
    /// True when `stop` is a tentative right horizon (bytes exist past `stop`).
    pub horizon: bool,
}

impl SearchBounds {
    const NONE: Self = Self {
        read_limit: usize::MAX,
        horizon: false,
    };
}

/// Why a DFA gave up on its pattern for good.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DfaGaveUp {
    TooManyClasses,
    /// The cache kept overflowing (4 clears in one search).
    StateExplosion,
}

/// The anchored existence DFA of one pattern (see the module docs).
pub struct ExistenceDfa {
    nfa: Nfa,
    pub classes: CharClasses,
    /// Facts a state keeps about the previous character: the class facts
    /// plus [`Facts::EDGE`] when some assertion tests the text start.
    prev_mask: Facts,
    pub(crate) stride_shift: u32,
    pub(crate) trans: Vec<u32>,
    states: Vec<StateKey>,
    /// Per state, whether it accepts at the end of the text: [`END_UNKNOWN`]
    /// until first asked.  At the text's end every assertion the closure
    /// tests reads only the state's previous-character facts (no next
    /// character exists), so the answer is the state's own.
    accepts_at_end: Vec<u8>,
    state_ids: FxHashMap<StateKey, u32>,
    /// Start state index + 1 per previous-character facts (0: not built).
    pub(crate) start: [u32; 32],
    scratch: ClosureScratch,
    positions: Vec<u16>,
    kernel: Vec<KernelItem>,
    pub(crate) memory: usize,
    clears_this_search: u32,
    pub search: SearchBounds,
    /// Whether the pattern tests point (`\=`).
    has_at_dot: bool,
    pub counters: DfaCounters,
    pub(crate) gave_up: Option<DfaGaveUp>,
}

/// Current position in a candidate and the transition row reached there.
struct Cursor {
    start: usize,
    d: usize,
    row: u32,
    /// Point, if an uncached `\=` test remains ahead.
    special: usize,
}

impl Cursor {
    fn consumed(&self) -> usize {
        self.d - self.start
    }
}

impl ExistenceDfa {
    pub fn new(nfa: Nfa) -> Self {
        let mask = nfa.fact_mask();
        let reads_edge = nfa
            .assertions
            .intersects(Assertions::BEG_LINE | Assertions::BEG_BUF);
        let prev_mask = if reads_edge { mask | Facts::EDGE } else { mask };
        let mut dfa = Self {
            classes: CharClasses::new(mask),
            nfa,
            prev_mask,
            stride_shift: MIN_STRIDE_SHIFT,
            trans: Vec::new(),
            states: Vec::new(),
            accepts_at_end: Vec::new(),
            state_ids: FxHashMap::default(),
            start: [0; 32],
            scratch: ClosureScratch::default(),
            positions: Vec::new(),
            kernel: Vec::new(),
            memory: 0,
            clears_this_search: 0,
            search: SearchBounds::NONE,
            has_at_dot: false,
            counters: DfaCounters::default(),
            gave_up: None,
        };
        dfa.has_at_dot = dfa.nfa.assertions.contains(Assertions::AT_DOT);
        dfa.trans.resize(dfa.stride(), UNKNOWN);
        dfa
    }

    pub fn nfa(&self) -> &Nfa {
        &self.nfa
    }

    #[cfg(test)]
    pub fn classes_mut(&mut self) -> &mut CharClasses {
        &mut self.classes
    }

    /// Why this DFA stopped deciding for good, if it did.
    pub fn gave_up(&self) -> Option<DfaGaveUp> {
        self.gave_up
    }

    /// Start a search: per-search limits reset.
    pub fn begin_search(&mut self) {
        self.clears_this_search = 0;
        self.search = SearchBounds::NONE;
    }

    /// Cap reads before an artificial right horizon `stop` so no DFA transition
    /// inspects or closes across `stop`.
    pub fn set_horizon(&mut self, stop: usize) {
        self.search.horizon = true;
        self.search.read_limit = self.search.read_limit.min(stop.saturating_sub(1));
    }

    #[inline]
    fn stride(&self) -> usize {
        1 << self.stride_shift
    }

    #[inline]
    fn row_of(&self, index: u32) -> u32 {
        (index + 1) << self.stride_shift
    }

    #[inline]
    fn index_of(&self, row: u32) -> u32 {
        (row >> self.stride_shift) - 1
    }

    /// Drop every state and transition, keeping the NFA and the classes.
    pub(crate) fn clear_states(&mut self) {
        self.states.clear();
        self.accepts_at_end.clear();
        self.state_ids.clear();
        self.trans.clear();
        self.trans.resize(self.stride(), UNKNOWN);
        self.start = [0; 32];
        self.memory = 0;
        self.counters.clears += 1;
        self.clears_this_search += 1;
        if self.clears_this_search >= 4 {
            self.gave_up = Some(DfaGaveUp::StateExplosion);
        }
    }

    /// Widen the rows when the classes outgrow them (all transitions are
    /// dropped: they are relearned lazily).
    fn fit_classes(&mut self) {
        let classes = self.classes.class_count();
        if classes <= self.stride() {
            return;
        }
        while (1usize << self.stride_shift) < classes {
            self.stride_shift += 1;
        }
        self.trans.clear();
        self.trans
            .resize((self.states.len() + 1) << self.stride_shift, UNKNOWN);
        self.memory = self.trans.len() * 4
            + self
                .states
                .iter()
                .map(|state| state.kernel.len() * 4 + 48)
                .sum::<usize>();
    }

    /// The row of the state `(kernel, prev)`, added if new.
    fn intern_state(&mut self, kernel: &[KernelItem], prev: Facts) -> u32 {
        let key = StateKey {
            kernel: kernel.into(),
            prev,
        };
        if let Some(&index) = self.state_ids.get(&key) {
            return self.row_of(index);
        }
        let index = u32::try_from(self.states.len())
            .expect("the hard memory cap permits fewer than 2^32 DFA rows");
        self.memory += key.kernel.len() * 4 + 48 + self.stride() * 4;
        self.states.push(key.clone());
        self.accepts_at_end.push(END_UNKNOWN);
        self.state_ids.insert(key, index);
        self.trans.resize(self.trans.len() + self.stride(), UNKNOWN);
        self.counters.states += 1;
        self.row_of(index)
    }

    fn start_row(&mut self, prev: Facts) -> u32 {
        let slot = prev.bits() as usize;
        match self.start[slot] {
            0 => {
                let row = self.intern_state(&[kernel_item(0, 0)], prev);
                self.start[slot] = self.index_of(row) + 1;
                row
            }
            index => self.row_of(index - 1),
        }
    }

    /// Compute the transition out of the state at `row` on the character of
    /// class `class` at `at.d`: the closure at `at`, then every consuming
    /// position whose predicate accepts the class.  Cached unless `cache` is
    /// false.
    fn transition(&mut self, row: u32, class: u8, at: &Place<'_>, cache: bool) -> u32 {
        let index = self.index_of(row) as usize;
        let kernel = std::mem::take(&mut self.kernel);
        let mut positions = std::mem::take(&mut self.positions);
        positions.clear();
        let accept = {
            let state = &self.states[index];
            self.nfa
                .closure(&state.kernel, at, &mut self.scratch, &mut positions)
        };
        let result = if accept {
            self.kernel = kernel;
            MATCH
        } else {
            let mut next = kernel;
            next.clear();
            let key = self.classes.key(class);
            for &position in &positions {
                let position = self.nfa.positions[position as usize];
                if key.accepts(position.predicate) {
                    next.push(position.next);
                }
            }
            next.sort_unstable();
            next.dedup();
            let result = if next.is_empty() {
                DEAD
            } else {
                let facts = self.classes.facts(class);
                let facts = Facts(facts.bits() & self.prev_mask.bits());
                self.intern_state(&next, facts)
            };
            self.kernel = next;
            result
        };
        self.positions = positions;
        if cache {
            self.trans[row as usize + class as usize] = result;
        }
        result
    }

    /// The closure of the state at `row` at `at`, and the consuming step on
    /// the character there, never cached: a special position (point for a
    /// `\=` pattern).  Returns the next row, `MATCH` or `DEAD`.
    fn special_transition(&mut self, row: u32, class: u8, at: &Place<'_>) -> u32 {
        self.transition(row, class, at, false)
    }

    /// Whether the state at `row`, at `at` (the match stop), accepts.  At
    /// the text's end the answer is kept with the state, unless point can
    /// make it differ between searches.
    fn accepts_at(&mut self, row: u32, at: &Place<'_>) -> bool {
        let index = self.index_of(row) as usize;
        let keep = at.d == at.text.len() && !self.has_at_dot;
        if keep {
            match self.accepts_at_end[index] {
                END_NO => return false,
                END_YES => return true,
                _ => {}
            }
        }
        let mut positions = std::mem::take(&mut self.positions);
        positions.clear();
        let accept = self.nfa.closure(
            &self.states[index].kernel,
            at,
            &mut self.scratch,
            &mut positions,
        );
        self.positions = positions;
        if keep {
            self.accepts_at_end[index] = if accept { END_YES } else { END_NO };
        }
        accept
    }

    /// Can a match of `pattern` start at `p` and end by `stop`?  The same
    /// question the backtracker answers at the candidate, without registers.
    /// Inlined into the out-of-line [`DfaLease::candidate`](crate::engine::dfa::filter::DfaLease::candidate): a rejection the
    /// cached loop settles costs one call from `re_search`.
    #[inline]
    pub fn anchored_exists(
        &mut self,
        pattern: &CompiledPattern,
        text: &[u8],
        p: usize,
        stop: usize,
        point: usize,
    ) -> Exists {
        self.anchored_exists_inner::<true>(pattern, text, p, stop, point)
    }

    /// The candidate path after a caller's inline probe omits that probe
    /// here (`FIRST_STEP == false`); direct and verify calls retain it.
    #[inline]
    pub(crate) fn anchored_exists_inner<const FIRST_STEP: bool>(
        &mut self,
        pattern: &CompiledPattern,
        text: &[u8],
        p: usize,
        stop: usize,
        point: usize,
    ) -> Exists {
        if self.gave_up.is_some() {
            return Exists::Unknown;
        }
        if self.memory > MEMORY_CAP {
            self.clear_states();
            if self.gave_up.is_some() {
                return Exists::Unknown;
            }
        }
        let cached = if FIRST_STEP && first_step_enabled() {
            self.cached_prefix_rejection(text, p, stop, point, usize::MAX)
        } else {
            None
        };
        let verdict = if let Some(consumed) = cached {
            self.counters.bytes += consumed as u64;
            Exists::No { consumed }
        } else {
            self.run(pattern, text, p, stop, point)
        };
        match verdict {
            Exists::Yes => self.counters.yes += 1,
            Exists::No { .. } => self.counters.no += 1,
            Exists::Unknown => self.counters.unknown += 1,
        }
        verdict
    }

    /// A bounded cached rejection, without classifying or interning.
    /// Called only after the give-up and memory-cap guards. Returns
    /// the same consumed span as `run`, strictly below `overflow_free_span`.
    ///
    /// Threading: this cache and its compiled pattern are mutator-owned, not
    /// shared concurrently. `DfaLease::acquire` synchronizes character maps
    /// with the search context before calling this helper. A context change
    /// clears those maps; the context-independent transitions remain valid.
    #[inline]
    pub fn cached_prefix_rejection(
        &self,
        text: &[u8],
        p: usize,
        stop: usize,
        point: usize,
        overflow_free_span: usize,
    ) -> Option<usize> {
        // Establish memory safety first. The remaining guards apply only
        // once an existing DEAD entry could actually reject this candidate.
        if p >= text.len() {
            return None;
        }
        let class = self.classes.byte_class[text[p] as usize];
        if class == UNKNOWN_CLASS {
            return None;
        }
        let start = self.start[self.prev_facts(text, p).bits() as usize];
        if start == 0 {
            return None;
        }
        let mut row = start << self.stride_shift;
        // Every consumed byte must be before the stop, the read limit and
        // point's special closure.  Eight probes cover short literal failures without making a true
        // candidate walk an unbounded prefix twice.
        let mut limit = stop
            .min(text.len())
            .min(self.search.read_limit)
            .min(p.saturating_add(CACHED_PREFIX_BYTES))
            .min(p.saturating_add(overflow_free_span));
        if self.has_at_dot && point >= p {
            limit = limit.min(point);
        }
        let stride = 1u32 << self.stride_shift;
        let mut d = p;
        while d < limit {
            let class = if d == p {
                class
            } else {
                self.classes.byte_class[text[d] as usize]
            };
            if class == UNKNOWN_CLASS {
                return None;
            }
            let next = self.cached(row, class);
            if next == DEAD {
                return Some(d - p);
            }
            if next < stride {
                return None;
            }
            row = next;
            d += 1;
        }
        None
    }

    /// The one-step subset is kept explicit in the cache guard tests.
    #[cfg(test)]
    pub fn cached_first_step_dead(&self, text: &[u8], p: usize, stop: usize, point: usize) -> bool {
        self.cached_prefix_rejection(text, p, stop, point, 1) == Some(0)
    }

    /// The facts a start state at candidate `p` keeps about the character
    /// before it: the text's edge, or whether it is a newline (a newline is
    /// one byte in either representation).
    #[inline]
    fn prev_facts(&self, text: &[u8], p: usize) -> Facts {
        let facts = if p == 0 {
            Facts::EDGE
        } else if text[p - 1] == b'\n' {
            Facts::NEWLINE
        } else {
            Facts::empty()
        };
        Facts(facts.bits() & self.prev_mask.bits())
    }

    /// One transition in a live row for a known byte class.
    #[inline]
    fn cached(&self, row: u32, class: u8) -> u32 {
        let at = row as usize + usize::from(class);
        debug_assert!(at < self.trans.len());
        // UNSAFE(dispatch): this lookup runs for every cached byte.
        // SAFETY: every live row has a complete stride in trans and every
        // known byte class is smaller than the stride. fit_classes runs
        // after interning a class, before resuming the cached loop.
        unsafe { *self.trans.get_unchecked(at) }
    }

    /// Take cached single-byte transitions up to a limit. Leave the
    /// cursor on the first byte requiring a decision or a new transition.
    #[inline]
    fn cached_chunk(&self, window: &[u8], cursor: &mut Cursor) -> u32 {
        let stride = 1u32 << self.stride_shift;
        while cursor.d < window.len() {
            let class = self.classes.byte_class[usize::from(window[cursor.d])];
            if class == UNKNOWN_CLASS {
                break;
            }
            let next = self.cached(cursor.row, class);
            if next < stride {
                return next;
            }
            cursor.row = next;
            cursor.d += 1;
        }
        UNKNOWN
    }

    /// Most candidates end at a cached dead transition. New classes,
    /// point, end tests and quit polls resume out of line.
    #[inline]
    fn run(
        &mut self,
        pattern: &CompiledPattern,
        text: &[u8],
        p: usize,
        stop: usize,
        point: usize,
    ) -> Exists {
        let stop = stop.min(text.len());
        if p > stop {
            return Exists::No { consumed: 0 };
        }
        let read_limit = self.search.read_limit;
        if p >= read_limit {
            self.counters.horizon_unknown += 1;
            return Exists::Unknown;
        }
        let mut cursor = Cursor {
            start: p,
            d: p,
            row: self.start_row(self.prev_facts(text, p)),
            special: if self.has_at_dot && point >= p {
                point
            } else {
                usize::MAX
            },
        };
        let chunk = stop
            .min(cursor.special)
            .min(read_limit)
            .min(p.saturating_add(QUIT_POLL_BYTES));
        let next = self.cached_chunk(&text[..chunk], &mut cursor);
        if matches!(next, DEAD | MATCH) {
            return self.terminal(next, cursor.consumed());
        }
        self.resume(pattern, text, cursor, stop, point)
    }

    #[inline]
    fn terminal(&mut self, next: u32, consumed: usize) -> Exists {
        self.counters.bytes += consumed as u64;
        if next == MATCH {
            Exists::Yes
        } else {
            Exists::No { consumed }
        }
    }

    #[inline(never)]
    fn resume(
        &mut self,
        pattern: &CompiledPattern,
        text: &[u8],
        mut cursor: Cursor,
        stop: usize,
        point: usize,
    ) -> Exists {
        let mut polled = cursor.consumed();
        loop {
            let limit = stop.min(cursor.special).min(self.search.read_limit);
            let start = cursor.d;
            let chunk = limit.min(start.saturating_add(QUIT_POLL_BYTES));
            self.cached_chunk(&text[..chunk], &mut cursor);
            polled += cursor.d - start;
            if polled >= QUIT_POLL_BYTES {
                polled = 0;
                if crate::host::quit_pending() {
                    return Exists::Unknown;
                }
            }
            if cursor.d >= self.search.read_limit {
                self.counters.bytes += cursor.consumed() as u64;
                self.counters.horizon_unknown += 1;
                return Exists::Unknown;
            }
            let place = Place {
                text,
                d: cursor.d,
                point,
            };
            if cursor.d >= stop {
                let next = if self.accepts_at(cursor.row, &place) {
                    MATCH
                } else {
                    DEAD
                };
                return self.terminal(next, cursor.consumed());
            }
            if cursor.d == chunk && cursor.d < limit {
                continue;
            }
            if let Some(verdict) = self.step(pattern, &mut cursor, &place, stop) {
                return verdict;
            }
            if self.memory > MEMORY_HARD_CAP {
                return Exists::Unknown;
            }
        }
    }

    /// Resolve a byte the cached loop could not take. Adding a character
    /// class may change the row stride, so retain the state index across it.
    fn step(
        &mut self,
        pattern: &CompiledPattern,
        cursor: &mut Cursor,
        place: &Place<'_>,
        stop: usize,
    ) -> Option<Exists> {
        let index = self.index_of(cursor.row);
        let Ok((class, len)) = self
            .classes
            .class_at(&self.nfa, pattern, place.text, cursor.d)
        else {
            self.gave_up = Some(DfaGaveUp::TooManyClasses);
            return Some(Exists::Unknown);
        };
        if self.search.horizon && cursor.d + len >= stop {
            self.counters.horizon_unknown += 1;
            return Some(Exists::Unknown);
        }
        self.fit_classes();
        let row = self.row_of(index);
        let next = if cursor.d == cursor.special {
            cursor.special = usize::MAX;
            self.special_transition(row, class, place)
        } else {
            match self.trans[row as usize + usize::from(class)] {
                UNKNOWN => self.transition(row, class, place, true),
                cached => cached,
            }
        };
        if matches!(next, MATCH | DEAD) {
            return Some(self.terminal(next, cursor.consumed()));
        }
        cursor.d += len;
        if cursor.d > stop {
            return Some(self.terminal(DEAD, cursor.consumed()));
        }
        cursor.row = next;
        None
    }
}
