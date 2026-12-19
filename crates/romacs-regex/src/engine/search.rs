//! The search loop: try each candidate start, or hand the rest of a
//! search to the linear matcher.
//!
//! GNU: `re_search_2` in regex-emacs.c.

#[path = "search_backward.rs"]
mod backward;
mod starts;

use crate::engine::dfa::filter::{self, ColdSearchHeat, DfaLease, DfaMode};
use crate::engine::linear;
use crate::engine::matcher::fail::{
    MATCHER_OVERFLOWED, MatchScratch, clear_matcher_overflow, fail_stack_overflow_free_span_for,
    matcher_interrupt, matcher_overflow_pending,
};
use crate::engine::matcher::route::{force_backtrack, force_linear_search};
use crate::engine::matcher::step::Subject;
use crate::engine::matcher::{MatchScratchLease, match_search_candidate, re_match_candidate_in};
use crate::engine::opcode::{RegexOp, jump_target};
use crate::engine::pattern::{CompiledPattern, MatchRegisters};
use crate::engine::required;
use crate::engine::syntax::SyntaxLookup;

// Test/fuzz-only escape hatch: force `re_search` down the no-fastmap path so
// equivalence checks can prove search optimizations never change match results.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum SearchOptimizationOverride {
    #[default]
    Production,
    Disabled,
}

#[cfg(test)]
thread_local! {
    static SEARCH_OPTIMIZATION_OVERRIDE: std::cell::Cell<SearchOptimizationOverride> =
        const { std::cell::Cell::new(SearchOptimizationOverride::Production) };
}

#[cfg(test)]
pub(crate) fn fastmap_force_disabled() -> bool {
    SEARCH_OPTIMIZATION_OVERRIDE.with(|slot| slot.get() == SearchOptimizationOverride::Disabled)
}

/// Run `f` with the fastmap AND prefilter search-skips disabled, so
/// `re_search` scans every position through the pure backtracker/Pike matcher.
/// This is the ORACLE for the prefilter differential fuzzer: comparing it
/// against the normal (prefilter-enabled) search proves the prefilter never
/// changes match results. The previous policy is restored even if `f` unwinds.
#[cfg(test)]
pub fn with_fastmap_disabled<R>(f: impl FnOnce() -> R) -> R {
    let _guard = crate::tls_scope::TlsScope::new(
        &SEARCH_OPTIMIZATION_OVERRIDE,
        SearchOptimizationOverride::Disabled,
    );
    f()
}

#[cfg(not(test))]
#[inline]
pub(crate) fn fastmap_force_disabled() -> bool {
    false
}

/// Build every scanner a search derives lazily from `pattern`, as the first
/// search long enough to use them would.  The differential checker calls this
/// so a short generated text still exercises the optimized scans.
#[cfg(test)]
pub fn build_search_optimizations(pattern: &CompiledPattern) {
    let _ = pattern.literal_prefilter();
    let _ = pattern.syntax_lead();
    if let Some(table) = pattern.translate.as_ref() {
        let _ = pattern.folded_scan(table, true);
    }
}

// ---------------------------------------------------------------------------
// Search knobs (same-binary A/B)
// ---------------------------------------------------------------------------

/// Whether a regexp knob's value turns it on: `1`, `on`, `true` or `yes`.
/// An opt-out knob is off only when explicitly set to `0`/`off`/`false`/`no`.
pub(crate) fn regex_knob_off(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

#[cfg(test)]
thread_local! {
    static ANCHOR_ALT_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with `ROMACS_REGEX_ANCHOR_ALT` forced to `on` on this thread.  It is
/// read when a pattern compiles, so compile inside `f`.
#[cfg(test)]
pub fn with_anchor_alt<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let _guard = crate::tls_scope::TlsScope::new(&ANCHOR_ALT_OVERRIDE, Some(on));
    f()
}

/// `ROMACS_REGEX_ANCHOR_ALT` (default on; `off` disables): a pattern whose every
/// alternative begins with `^` (or `` \` ``) searches line starts only, as a
/// pattern whose FIRST opcode is `^` already does (P3.3 Stage 0).  Read once
/// per process, when the first pattern compiles.  On by default since the
/// board A/B (org-editing -1.4% instructions, org-editing-heavy -0.45%, the
/// census pattern pat-026 1.81M -> 0.20M instructions per search).
pub fn anchor_alt_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    #[cfg(test)]
    if let Some(on) = ANCHOR_ALT_OVERRIDE.with(std::cell::Cell::get) {
        return on;
    }
    *ON.get_or_init(|| {
        // HOST(std::env::var, pure): romacs-vm depends on this crate, so it cannot call host.rs;
        // process-wide ROMACS_REGEX_ANCHOR_ALT developer knob, read once, that selects a matcher
        // strategy
        let on = !regex_knob_off(std::env::var("ROMACS_REGEX_ANCHOR_ALT").ok().as_deref());
        tracing::debug!(target: "romacs::regex", on, "ROMACS_REGEX_ANCHOR_ALT");
        on
    })
}

/// The zero-width anchor that every match of a pattern begins with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartAnchor {
    /// Some path from the start consumes a character (or succeeds) without
    /// passing `^` or `` \` ``, or the pattern was not analyzed.
    #[default]
    None,
    /// Every path from the start meets `^` or `` \` `` before anything else, and
    /// one meets `^`: a match can start only at a line start.
    Line,
    /// Every path from the start meets `` \` `` first: only position 0.
    Buffer,
}

/// Which anchor every path from the start of `bytecode` meets before any
/// other opcode, following the opcodes that neither consume nor test
/// (`no_op`, group markers, jumps and both edges of every failure-point
/// opcode).  GNU's `re_search_2` looks only at the first opcode
/// (`anchored_start`); a candidate this analysis rules out is one where every
/// path dies at the anchor, having pushed a few failure points and consumed
/// nothing, so skipping it changes no result.
pub fn start_anchor(bytecode: &[u8]) -> StartAnchor {
    let mut visited = vec![false; bytecode.len() + 1];
    let mut stack = vec![0usize];
    let mut line = false;
    let mut buf = false;
    while let Some(pc) = stack.pop() {
        if pc >= bytecode.len() {
            // Fell off the end: an empty match with no anchor.
            return StartAnchor::None;
        }
        if std::mem::replace(&mut visited[pc], true) {
            continue;
        }
        let Some(op) = RegexOp::from_byte(bytecode[pc]) else {
            return StartAnchor::None;
        };
        match op {
            RegexOp::BegLine => line = true,
            RegexOp::BegBuf => buf = true,
            RegexOp::NoOp => stack.push(pc + 1),
            RegexOp::StartMemory | RegexOp::StopMemory => stack.push(pc + 2),
            RegexOp::Jump => {
                let target = jump_target(bytecode, pc);
                stack.push(target);
            }
            RegexOp::OnFailureJump
            | RegexOp::OnFailureKeepStringJump
            | RegexOp::OnFailureJumpLoop
            | RegexOp::OnFailureJumpNastyloop
            | RegexOp::OnFailureJumpSmart => {
                let target = jump_target(bytecode, pc);
                stack.push(pc + 3);
                stack.push(target);
            }
            _ => return StartAnchor::None,
        }
    }
    match (line, buf) {
        (true, _) => StartAnchor::Line,
        (false, true) => StartAnchor::Buffer,
        (false, false) => StartAnchor::None,
    }
}

/// The right edge of the candidate range, before any explicit match bound.
#[inline]
fn forward_end(start: usize, text_len: usize, range: isize) -> usize {
    start
        .saturating_add(range.max(0).cast_unsigned())
        .min(text_len)
}

/// Work per byte of the searched span that a search's candidates
/// may do before the rest of the search moves to the linear matcher.
const SEARCH_WORK_PER_BYTE: u64 = 8;
/// Work any search may do regardless of its span.
const SEARCH_WORK_BASE: u64 = 8192;

/// The candidate work a search over `span` bytes may do before it
/// finishes in the linear matcher.  Each candidate's own cost is linear (a
/// DFA rejection reads at most the rest of the span; the budgeted
/// backtracker pops at most 8,000 failure points before the linear matcher
/// takes the candidate), so what makes a failing scan quadratic is many
/// candidates each reading far ahead -- `a*a*a*b` over a run of `a`s.  An
/// ordinary scan stays far below the budget: most candidates are rejected by
/// the fastmap, the prefilter or the DFA after a few bytes.
#[inline]
fn search_work_budget(span: usize) -> u64 {
    SEARCH_WORK_BASE.saturating_add(SEARCH_WORK_PER_BYTE.saturating_mul(span as u64))
}

/// Result of searching a slice whose right edge may be a tentative horizon.
#[derive(Debug, PartialEq, Eq)]
pub enum HorizonSearch {
    Found(usize, MatchRegisters),
    NotFound,
    /// Earliest (forward) or latest (backward) candidate that touched `stop`.
    HitHorizon(usize),
}

/// Run the remaining candidates in search order. The anchored matcher
/// checks GNU's fail-stack bound and recovers backward captures. At a
/// tentative horizon, let it decide the boundary candidate directly.
#[cold]
#[inline(never)]
fn linear_search_rest(
    scratch: &mut MatchScratch,
    subject: Subject<'_>,
    mut from: usize,
    last: usize,
    forward: bool,
) -> HorizonSearch {
    let pattern = subject.pattern;
    scratch.work_budget = u64::MAX;
    let free_span = fail_stack_overflow_free_span_for(&pattern.buffer);
    let skip = (pattern.can_skip() && pattern.translate.is_none()).then_some(&pattern.fastmap);
    loop {
        let span = if scratch.parity_abandoned {
            usize::MAX
        } else {
            free_span
        };
        let outcome = if forward {
            linear::run_search(subject, from, last, skip, span, scratch.horizon)
        } else if scratch.horizon && from >= subject.stop {
            linear::SearchOutcome::Defer(from)
        } else {
            linear::run_search_backward(subject, last, from, skip, span, scratch.horizon)
        };
        match outcome {
            linear::SearchOutcome::Found(start, regs) => return HorizonSearch::Found(start, regs),
            linear::SearchOutcome::NotFound | linear::SearchOutcome::Quit => break,
            linear::SearchOutcome::Horizon(cand) => return HorizonSearch::HitHorizon(cand),
            linear::SearchOutcome::Defer(candidate) => {
                let mut regs = MatchRegisters::default();
                if re_match_candidate_in(scratch, &subject, candidate, &mut regs).is_some() {
                    return HorizonSearch::Found(candidate, regs);
                }
                if scratch.hit_horizon {
                    return HorizonSearch::HitHorizon(candidate);
                }
                if matcher_overflow_pending() || candidate == last {
                    break;
                }
                if !forward {
                    // A backward pass starts at LAST. Repeating it for each
                    // overflow check rescans the prefix. Resume descending
                    // candidates with the switch budget disabled above.
                    return scan_candidates(subject, scratch, candidate - 1, last, false, first_anchor(pattern));
                }
                from = candidate + 1;
            }
        }
    }
    HorizonSearch::NotFound
}

/// Search for a match of the compiled pattern in text.
///
/// Equivalent to GNU's `re_search_2()` operating on a single
/// contiguous string. GNU also exposes the two-string variant
/// `re_match_2(pattern, string1, size1, string2, size2, ...)` which
/// walks the buffer text across the gap boundary
/// (`BEG..GPT` and `GPT..ZV`) without copying — for a 100MB buffer
/// that saves a 100MB allocation per search. Audit finding #17 in
/// `drafts/regex-search-audit.md` flags this as missing in romacs.
///
/// We currently allocate the full buffer text via
/// `Buffer::buffer_substring_range(Buffer::accessible_emacs_byte_range())` at
/// the call site in `regex/mod.rs::re_search_forward_with_posix` and friends, which is
/// correctness-equivalent to GNU's `re_match_2_internal` running
/// over a single string but is O(buffer-size) per search instead of
/// O(match-length). Porting the gap-aware path is a separate
/// optimization (audit Phase D Task 4.1, ~1 day).
///
/// # Arguments
/// * `pattern` - Compiled pattern
/// * `text` - Input text
/// * `start` - Starting search position
/// * `range` - How far to search (positive = forward, negative = backward)
/// * `syntax` - Syntax table lookup
/// * `point` - Buffer point (for `\=`)
///
/// # Returns
/// * `Some((match_start, registers))` if found
/// * `None` if no match
#[expect(
    clippy::inline_always,
    reason = "a plain #[inline] wrapper stayed out of line in romacs-vm's caller and cost every search 19 instructions (callgrind, 2026-11-21)"
)]
#[inline(always)]
pub fn re_search(
    pattern: &CompiledPattern,
    text: &[u8],
    start: usize,
    range: isize,
    syntax: &dyn SyntaxLookup,
    point: usize,
) -> Option<(usize, MatchRegisters)> {
    match re_search_horizon(pattern, text, start, range, syntax, point, false) {
        HorizonSearch::Found(pos, regs) => Some((pos, regs)),
        HorizonSearch::NotFound | HorizonSearch::HitHorizon(_) => None,
    }
}

/// [`re_search`] with an explicit match bound. The range limits candidate
/// starts. A match may extend past the last start up to `stop`, which must
/// be at least `start`.
#[inline]
pub fn re_search_bounded(
    pattern: &CompiledPattern,
    text: &[u8],
    start: usize,
    range: isize,
    stop: usize,
    syntax: &dyn SyntaxLookup,
    point: usize,
) -> Option<(usize, MatchRegisters)> {
    let stop = stop.min(text.len());
    if start > stop {
        clear_matcher_overflow();
        return None;
    }
    if range == 0 {
        return crate::engine::matcher::re_match(pattern, text, start, stop, syntax, point)
            .map(|(_, regs)| (start, regs));
    }
    let lowest = if range < 0 {
        start.saturating_sub(range.unsigned_abs())
    } else {
        start
    };
    if pattern.required.may_reject()
        && !fastmap_force_disabled()
        && required::rejects_span(pattern, text, lowest, stop)
    {
        clear_matcher_overflow();
        return None;
    }
    match search_unchecked(
        pattern,
        text,
        start,
        range,
        syntax,
        point,
        Bound::Explicit(stop),
    ) {
        HorizonSearch::Found(pos, regs) => Some((pos, regs)),
        HorizonSearch::NotFound | HorizonSearch::HitHorizon(_) => None,
    }
}

#[derive(Clone, Copy)]
enum Bound {
    Range,
    Horizon,
    Explicit(usize),
}

/// [`re_search`] with an optional tentative right horizon.
#[inline]
pub fn re_search_horizon(
    pattern: &CompiledPattern,
    text: &[u8],
    start: usize,
    range: isize,
    syntax: &dyn SyntaxLookup,
    point: usize,
    horizon: bool,
) -> HorizonSearch {
    if !horizon
        && pattern.required.may_reject()
        && !fastmap_force_disabled()
        && required::rejects(pattern, text, start, range)
    {
        clear_matcher_overflow();
        return HorizonSearch::NotFound;
    }
    let bound = if horizon {
        Bound::Horizon
    } else {
        Bound::Range
    };
    search_unchecked(pattern, text, start, range, syntax, point, bound)
}

#[inline(never)]
fn search_unchecked(
    pattern: &CompiledPattern,
    text: &[u8],
    start: usize,
    range: isize,
    syntax: &dyn SyntaxLookup,
    point: usize,
    bound: Bound,
) -> HorizonSearch {
    clear_matcher_overflow();
    crate::host::rearm_quit_poll();
    if start > text.len() {
        return HorizonSearch::NotFound;
    }
    let forward = range >= 0;
    let limit = forward_end(start, text.len(), range);
    let horizon = matches!(bound, Bound::Horizon);
    let stop = match bound {
        Bound::Explicit(stop) => stop,
        Bound::Horizon if !forward => text.len(),
        _ => limit,
    };
    let last = if forward {
        if horizon && start >= stop {
            return HorizonSearch::HitHorizon(start);
        }
        limit.min(stop) - usize::from(horizon)
    } else {
        start.saturating_sub(range.unsigned_abs())
    };
    let mut lease = MatchScratchLease::take();
    let scratch = lease.get();
    scratch.work = 0;
    scratch.parity_abandoned = false;
    scratch.hit_horizon = false;
    scratch.horizon = horizon;
    let subject = Subject {
        pattern,
        text,
        stop,
        syntax,
        point,
    };
    let result = search_range(subject, scratch, start, last, forward);
    scratch.horizon = false;
    result
}

fn search_range(
    subject: Subject<'_>,
    scratch: &mut MatchScratch,
    start: usize,
    last: usize,
    forward: bool,
) -> HorizonSearch {
    let pattern = subject.pattern;
    let anchor = first_anchor(pattern);
    let linear = anchor != StartAnchor::Buffer
        && pattern.linear.eligible()
        && !force_backtrack()
        && !fastmap_force_disabled();
    scratch.work_budget = if linear {
        search_work_budget(subject.stop.saturating_sub(start.min(last)))
    } else {
        u64::MAX
    };
    if linear && force_linear_search() {
        return linear_search_rest(scratch, subject, start, last, forward);
    }
    scan_candidates(subject, scratch, start, last, forward, anchor)
}

fn scan_candidates(
    subject: Subject<'_>,
    scratch: &mut MatchScratch,
    start: usize,
    last: usize,
    forward: bool,
    anchor: StartAnchor,
) -> HorizonSearch {
    let pattern = subject.pattern;
    let mut search = Search {
        subject,
        filter: Filter::new(subject, scratch.horizon),
        scratch,
        last,
        use_fastmap: pattern.can_skip() && !fastmap_force_disabled(),
        regs: MatchRegisters::default(),
    };
    let stop = if forward {
        search.forward(start, anchor)
    } else {
        search.backward(start, anchor)
    };
    let result = search.finish(stop, forward);
    if let Filter::Cold(heat) = search.filter
        && heat.is_isolated()
        && matches!(result, HorizonSearch::NotFound)
        && !crate::host::quit_pending()
    {
        drop(DfaLease::after_cold_failure(pattern, 1));
    }
    result
}

/// GNU recognizes a leading anchor even when the all-path analysis
/// and other candidate-skipping optimizations are disabled.
fn first_anchor(pattern: &CompiledPattern) -> StartAnchor {
    let first = pattern
        .buffer
        .iter()
        .find(|&&byte| byte != RegexOp::NoOp as u8);
    match first.and_then(|&byte| RegexOp::from_byte(byte)) {
        Some(RegexOp::BegBuf) => StartAnchor::Buffer,
        Some(RegexOp::BegLine) => StartAnchor::Line,
        _ if fastmap_force_disabled() => StartAnchor::None,
        _ => pattern.start_anchor,
    }
}

/// A cold search tracks failures locally. Once it earns a lease, select
/// the first-step optimization once for the rest of the search.
enum Filter<'p> {
    Off,
    Cold(ColdSearchHeat),
    Active { lease: DfaLease<'p>, inline: bool },
}

impl<'p> Filter<'p> {
    fn new(subject: Subject<'p>, horizon: bool) -> Self {
        let pattern = subject.pattern;
        if filter::dfa_mode() == DfaMode::Off || fastmap_force_disabled() || pattern.reads_lookup()
        {
            Self::Off
        } else if filter::cold_path_enabled() && !pattern.dfa.initialized() {
            Self::Cold(ColdSearchHeat::default())
        } else if let Some(lease) = DfaLease::acquire(pattern) {
            Self::active(lease, subject.stop, horizon)
        } else {
            Self::Off
        }
    }

    fn active(lease: DfaLease<'p>, stop: usize, horizon: bool) -> Self {
        let lease = if horizon {
            lease.with_horizon(stop)
        } else {
            lease
        };
        Self::Active {
            inline: lease.inline_first_step_enabled(),
            lease,
        }
    }

    #[inline]
    fn failed(&mut self, subject: &Subject<'p>, pos: usize, horizon: bool) {
        if let Self::Cold(heat) = self
            && pos < subject.stop
            && pos < subject.text.len()
        {
            let credit = heat.failure_credit();
            if credit != 0 {
                if let Some(lease) = DfaLease::after_cold_failure(subject.pattern, credit) {
                    *self = Self::active(lease, subject.stop, horizon);
                } else if subject.pattern.dfa.initialized() {
                    *self = Self::Off;
                }
            }
        }
    }
}

struct Search<'p, 's> {
    subject: Subject<'p>,
    scratch: &'s mut MatchScratch,
    filter: Filter<'p>,
    /// Inclusive limit on candidate starts, distinct from the input bound.
    last: usize,
    use_fastmap: bool,
    regs: MatchRegisters,
}

/// Keep registers in the search across failed attempts. Only a winning
/// candidate moves them into the result.
#[derive(Clone, Copy)]
enum Stop {
    Found(usize),
    Interrupted(usize),
}

impl Search<'_, '_> {
    #[inline]
    fn candidate(&mut self, pos: usize) -> Option<Stop> {
        let subject = &self.subject;
        let found = match &mut self.filter {
            Filter::Active { lease, inline } if *inline => {
                if lease.try_inline_first_step_skip(subject.text, pos, subject.stop, subject.point)
                {
                    None
                } else {
                    lease.candidate::<false>(self.scratch, subject, pos, &mut self.regs)
                }
            }
            Filter::Active { lease, .. } => {
                lease.candidate::<true>(self.scratch, subject, pos, &mut self.regs)
            }
            Filter::Cold(_) | Filter::Off => {
                match_search_candidate(self.scratch, subject, pos, &mut self.regs)
            }
        };
        if found.is_some() {
            return Some(Stop::Found(pos));
        }
        if self.scratch.hit_horizon || matcher_interrupt() != 0 {
            return Some(Stop::Interrupted(pos));
        }
        self.filter.failed(subject, pos, self.scratch.horizon);
        None
    }

    fn finish(&mut self, stop: Option<Stop>, forward: bool) -> HorizonSearch {
        match stop {
            Some(Stop::Found(pos)) => HorizonSearch::Found(pos, std::mem::take(&mut self.regs)),
            Some(Stop::Interrupted(pos)) if self.scratch.hit_horizon => {
                HorizonSearch::HitHorizon(pos)
            }
            Some(Stop::Interrupted(pos)) if matcher_interrupt() & MATCHER_OVERFLOWED == 0 => {
                clear_matcher_overflow();
                if pos == self.last || crate::host::quit_pending() {
                    return HorizonSearch::NotFound;
                }
                let next = if forward { pos + 1 } else { pos - 1 };
                linear_search_rest(self.scratch, self.subject, next, self.last, forward)
            }
            None | Some(Stop::Interrupted(_)) => HorizonSearch::NotFound,
        }
    }
}
