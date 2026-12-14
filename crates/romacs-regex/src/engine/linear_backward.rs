//! Linear-time backward search over the Pike VM (`engine/linear.rs`).
//!
//! Finds the rightmost candidate start `s` in `lo..=hi` that matches ending by
//! `stop`, in a single left-to-right pass over `lo..=stop`.  Maintaining live
//! threads in descending `start` order ensures that when two threads converge
//! on the same consuming op at position `d`, the larger `start` dominates and
//! wins deduplication.  The caller then runs one anchored match at the winning
//! start to populate exact GNU registers.

use crate::engine::linear::{self, Linear, MATCH_PC, QUIT_POLL_STEPS, Vm, is_consuming};
use crate::engine::matcher::step::{SyntaxAssertion, evaluate_syntax_assertion, re_text_char};
use crate::engine::opcode::{RegexOp, extract_number};
use crate::engine::pattern::CompiledPattern;
use crate::engine::syntax::SyntaxLookup;
use rustc_hash::FxHashMap;

/// Outcome of a single linear backward pass over `lo..=hi`.
pub(crate) enum BackwardOutcome {
    /// Rightmost candidate start in `lo..=hi` that can match ending by `stop`.
    Found(usize),
    /// No candidate in `lo..=hi` matches.
    NotFound,
    /// Rightmost candidate that reached GNU's fail-stack bound and outranks
    /// every match and horizon hit; the backtracker must decide it.
    Defer(usize),
    /// A quit is pending.
    Quit,
    /// Under a tentative right horizon, this rightmost candidate depends on
    /// bytes at or past `stop`.
    Horizon(usize),
}

#[derive(Clone, Copy)]
struct BwdThread {
    pc: usize,
    lit_off: usize,
    start: usize,
    /// Smallest candidate start among all converged threads represented here,
    /// so fail-stack overflow deferral is never masked by a larger start.
    min_start: usize,
}

#[derive(Default)]
struct BwdScratch {
    seen: Vec<u32>,
    slot: Vec<u32>,
    seen_min: Vec<usize>,
    masks: FxHashMap<(u32, u64), (u32, usize)>,
    generation: u32,
    clist: Vec<BwdThread>,
    nlist: Vec<BwdThread>,
    stack: Vec<(usize, u64)>,
}

thread_local! {
    static BWD_SCRATCH: std::cell::RefCell<BwdScratch> = std::cell::RefCell::new(BwdScratch::default());
}

impl BwdScratch {
    fn next_generation(&mut self, len: usize) -> u32 {
        if self.seen.len() < len + 1 {
            self.seen.resize(len + 1, 0);
            self.slot.resize(len + 1, 0);
            self.seen_min.resize(len + 1, usize::MAX);
        }
        if self.generation == u32::MAX {
            self.seen.fill(0);
            self.masks.clear();
            self.generation = 0;
        }
        self.generation += 1;
        self.generation
    }
}

fn with_bwd_scratch<R>(f: impl FnOnce(&mut BwdScratch) -> R) -> R {
    BWD_SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => f(&mut scratch),
        Err(_) => f(&mut BwdScratch::default()),
    })
}

fn eval_zero_width(vm: &Vm<'_>, op: RegexOp, d: usize) -> bool {
    match op {
        RegexOp::BegLine => d == 0 || vm.text[d - 1] == b'\n',
        RegexOp::EndLine => d >= vm.text.len() || vm.text[d] == b'\n',
        RegexOp::BegBuf => d == 0,
        RegexOp::EndBuf => d == vm.text.len(),
        RegexOp::AtDot => d == vm.point,
        _ => evaluate_syntax_assertion(
            SyntaxAssertion::from_regex_op(op),
            vm.text,
            d,
            vm.stop,
            vm.pattern.target_multibyte,
            vm.syntax,
        ),
    }
}

fn push_match(scratch: &mut BwdScratch, list: &mut Vec<BwdThread>, match_slot: usize, start: usize) {
    let generation = scratch.generation;
    if scratch.seen[match_slot] != generation {
        scratch.seen[match_slot] = generation;
        list.push(BwdThread { pc: MATCH_PC, lit_off: 0, start, min_start: start });
    }
}

fn add_thread_bwd(
    vm: &Vm<'_>,
    scratch: &mut BwdScratch,
    list: &mut Vec<BwdThread>,
    start_pc: usize,
    (start, min_start): (usize, usize),
    d: usize,
    track_overflow: bool,
) {
    let generation = scratch.generation;
    let path_sensitive = matches!(vm.linear, Linear::PathSensitive(_));
    let bytecode = vm.bytecode;
    let match_slot = bytecode.len();
    scratch.stack.clear();
    scratch.stack.push((start_pc, 0));
    while let Some((pc, mask)) = scratch.stack.pop() {
        if pc >= match_slot {
            push_match(scratch, list, match_slot, start);
            continue;
        }
        if is_consuming(bytecode[pc]) {
            if scratch.seen[pc] == generation {
                if track_overflow {
                    let kept = &mut list[scratch.slot[pc] as usize];
                    kept.min_start = kept.min_start.min(min_start);
                }
                continue;
            }
            scratch.seen[pc] = generation;
            #[expect(clippy::cast_possible_truncation, reason = "thread list length is bounded by bytecode length")]
            { scratch.slot[pc] = list.len() as u32; }
        } else if !path_sensitive {
            if scratch.seen[pc] == generation {
                if !track_overflow || min_start >= scratch.seen_min[pc] { continue; }
                scratch.seen_min[pc] = min_start;
            } else {
                scratch.seen[pc] = generation;
                scratch.seen_min[pc] = min_start;
            }
        } else {
            #[expect(clippy::cast_possible_truncation, reason = "regex bytecode length fits in u32")]
            let entry = scratch.masks.entry((pc as u32, mask)).or_insert((0, usize::MAX));
            if entry.0 == generation {
                if !track_overflow || min_start >= entry.1 { continue; }
                entry.1 = min_start;
            } else {
                *entry = (generation, min_start);
            }
        }
        let Some(op) = RegexOp::from_byte(bytecode[pc]) else { continue };
        dispatch_bwd_op(vm, scratch, list, (pc, mask), (op, start, min_start, d));
    }
}

fn push_failure_branch(vm: &Vm<'_>, scratch: &mut BwdScratch, pc: usize, mask: u64) {
    let target = (pc + 3).wrapping_add_signed(isize::from(extract_number(vm.bytecode, pc + 1)));
    match vm.linear.loop_bit(pc) {
        Some(bit) if mask & bit != 0 => scratch.stack.push((target, mask)),
        bit => {
            scratch.stack.push((target, mask));
            scratch.stack.push((pc + 3, mask | bit.unwrap_or(0)));
        }
    }
}

fn dispatch_bwd_op(
    vm: &Vm<'_>,
    scratch: &mut BwdScratch,
    list: &mut Vec<BwdThread>,
    (pc, mask): (usize, u64),
    (op, start, min_start, d): (RegexOp, usize, usize, usize),
) {
    let bytecode = vm.bytecode;
    match op {
        RegexOp::NoOp => scratch.stack.push((pc + 1, mask)),
        RegexOp::Succeed | RegexOp::PosixEnd => push_match(scratch, list, bytecode.len(), start),
        RegexOp::StartMemory | RegexOp::StopMemory => scratch.stack.push((pc + 2, mask)),
        RegexOp::BegLine | RegexOp::EndLine | RegexOp::BegBuf | RegexOp::EndBuf | RegexOp::AtDot
        | RegexOp::WordBound | RegexOp::NotWordBound | RegexOp::WordBeg | RegexOp::WordEnd
        | RegexOp::SymBeg | RegexOp::SymEnd => {
            if eval_zero_width(vm, op, d) { scratch.stack.push((pc + 1, mask)); }
        }
        RegexOp::Jump => {
            let target = (pc + 3).wrapping_add_signed(isize::from(extract_number(bytecode, pc + 1)));
            scratch.stack.push((target, mask));
        }
        RegexOp::OnFailureJump | RegexOp::OnFailureKeepStringJump
        | RegexOp::OnFailureJumpLoop | RegexOp::OnFailureJumpSmart => {
            push_failure_branch(vm, scratch, pc, mask);
        }
        RegexOp::Exactn | RegexOp::AnyChar | RegexOp::Charset | RegexOp::CharsetNot
        | RegexOp::SyntaxSpec | RegexOp::NotSyntaxSpec | RegexOp::SyntaxSpecSet
        | RegexOp::CategorySpec | RegexOp::NotCategorySpec => {
            list.push(BwdThread { pc, lit_off: 0, start, min_start });
        }
        RegexOp::Duplicate | RegexOp::SucceedN | RegexOp::JumpN
        | RegexOp::SetNumberAt | RegexOp::OnFailureJumpNastyloop => {
            debug_assert!(false, "linear backward VM reached an ineligible op {op:?}");
        }
    }
}

/// Spawn candidate `d` ahead of existing `clist` threads (all with `start < d`),
/// preserving descending `start` order and deduplicating consuming ops by the
/// largest `start` while retaining the smallest `min_start` for overflow parity.
fn spawn_and_merge(
    vm: &Vm<'_>,
    scratch: &mut BwdScratch,
    clist: &mut Vec<BwdThread>,
    merged: &mut Vec<BwdThread>,
    d: usize,
    track_overflow: bool,
) {
    let match_slot = vm.bytecode.len();
    let generation = scratch.next_generation(match_slot);
    merged.clear();
    add_thread_bwd(vm, scratch, merged, 0, (d, d), d, track_overflow);
    let mut has_match = scratch.seen[match_slot] == generation;
    for &t in clist.iter() {
        if t.pc == MATCH_PC {
            if !has_match {
                has_match = true;
                merged.push(t);
            }
        } else if t.lit_off == 0 {
            if scratch.seen[t.pc] != generation {
                scratch.seen[t.pc] = generation;
                #[expect(clippy::cast_possible_truncation, reason = "thread list length is bounded by bytecode length")]
                { scratch.slot[t.pc] = merged.len() as u32; }
                merged.push(t);
            } else if track_overflow {
                let kept = &mut merged[scratch.slot[t.pc] as usize];
                kept.min_start = kept.min_start.min(t.min_start);
            }
        } else {
            merged.push(t);
        }
    }
    std::mem::swap(clist, merged);
}

#[derive(Default)]
struct BwdBest {
    matched: Option<usize>,
    horizon: Option<usize>,
    defer: Option<usize>,
}

impl BwdBest {
    fn note(slot: &mut Option<usize>, pos: usize) {
        *slot = Some(slot.map_or(pos, |cur| cur.max(pos)));
    }

    fn cutoff(&self) -> Option<usize> {
        self.matched.max(self.horizon)
    }

    fn finish(self) -> BackwardOutcome {
        if let Some(h) = self.horizon
            && self.matched.is_none_or(|m| h >= m)
            && self.defer.is_none_or(|def| h >= def)
        {
            return BackwardOutcome::Horizon(h);
        }
        if let Some(def) = self.defer && self.matched.is_none_or(|m| def >= m) {
            return BackwardOutcome::Defer(def);
        }
        self.matched.map_or(BackwardOutcome::NotFound, BackwardOutcome::Found)
    }
}

/// Monotone cursor tracking the largest eligible candidate start `<= bound`,
/// avoiding repeated backward gap scans across sparse fastmap regions.
struct EligibleCursor {
    next: usize,
    hi: usize,
    last: Option<usize>,
}

impl EligibleCursor {
    fn new(lo: usize, hi: usize) -> Self {
        Self { next: lo, hi, last: None }
    }

    fn at_most(
        &mut self,
        bound: usize,
        text: &[u8],
        multibyte: bool,
        skip: Option<&[bool; 256]>,
    ) -> Result<Option<usize>, ()> {
        let target = bound.min(self.hi);
        let mut scanned = 0usize;
        while self.next <= target {
            scanned += 1;
            if scanned.is_multiple_of(QUIT_POLL_STEPS) && crate::host::quit_pending() {
                return Err(());
            }
            let p = self.next;
            if p >= text.len()
                || ((!multibyte || (text[p] & 0xC0) != 0x80)
                    && skip.is_none_or(|map| map[text[p] as usize]))
            {
                self.last = Some(p);
            }
            self.next += 1;
        }
        Ok(self.last)
    }
}

fn step_threads(
    vm: &Vm<'_>,
    scratch: &mut BwdScratch,
    clist: &[BwdThread],
    nlist: &mut Vec<BwdThread>,
    d: usize,
    (overflow_span, horizon, skip): (usize, bool, Option<&[bool; 256]>),
    (elig, best): (&mut EligibleCursor, &mut BwdBest),
) -> Result<(), ()> {
    let cutoff = best.cutoff();
    let track_overflow = overflow_span != usize::MAX;
    if track_overflow {
        for &t in clist {
            if cutoff.is_some_and(|c| t.start < c) { break; }
            if d.saturating_sub(t.min_start) >= overflow_span {
                let cand = if d.saturating_sub(t.start) >= overflow_span {
                    t.start
                } else {
                    elig.at_most(d - overflow_span, vm.text, vm.pattern.target_multibyte, skip)?
                        .map_or(t.min_start, |p| p.max(t.min_start))
                };
                BwdBest::note(&mut best.defer, cand);
                break;
            }
        }
    }
    if horizon && d >= vm.stop && let Some(first) = clist.first() {
        BwdBest::note(&mut best.horizon, first.start);
    }
    scratch.next_generation(vm.bytecode.len());
    nlist.clear();
    for &thread in clist {
        if cutoff.is_some_and(|c| thread.start < c) { break; }
        if thread.pc == MATCH_PC {
            if d <= vm.stop { BwdBest::note(&mut best.matched, thread.start); }
            continue;
        }
        if let Some((next_pc, lit_off, next_d)) = vm.step(thread.pc, thread.lit_off, d) {
            if horizon && next_d >= vm.stop { BwdBest::note(&mut best.horizon, thread.start); }
            if lit_off != 0 {
                nlist.push(BwdThread { pc: next_pc, lit_off, start: thread.start, min_start: thread.min_start });
            } else {
                add_thread_bwd(vm, scratch, nlist, next_pc, (thread.start, thread.min_start), next_d, track_overflow);
            }
        }
    }
    Ok(())
}

/// Find the rightmost candidate start in `lo..=hi` that matches `pattern`
/// ending by `stop`, in one linear pass over `lo..=stop`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_search_backward(
    pattern: &CompiledPattern,
    text: &[u8],
    lo: usize,
    hi: usize,
    stop: usize,
    syntax: &dyn SyntaxLookup,
    point: usize,
    skip: Option<&[bool; 256]>,
    overflow_span: usize,
    horizon: bool,
) -> BackwardOutcome {
    debug_assert!(pattern.linear.eligible());
    let text_len = text.len();
    let hi = hi.min(text_len);
    if lo > hi { return BackwardOutcome::NotFound; }
    let vm = linear::vm(pattern, text, stop, syntax, point);
    let multibyte = pattern.target_multibyte;
    with_bwd_scratch(|scratch| {
        let mut clist = std::mem::take(&mut scratch.clist);
        let mut nlist = std::mem::take(&mut scratch.nlist);
        clist.clear();
        let mut best = BwdBest::default();
        let mut elig = EligibleCursor::new(lo, hi);
        let mut d = lo;
        while multibyte && d < text_len && d <= hi && (text[d] & 0xC0) == 0x80 { d += 1; }
        let mut steps = 0usize;
        let outcome = loop {
            if d <= hi {
                if clist.is_empty() {
                    while d < text_len && d <= hi
                        && ((multibyte && (text[d] & 0xC0) == 0x80)
                            || skip.is_some_and(|map| !map[text[d] as usize]))
                    {
                        d += 1;
                    }
                    if d > hi { break best.finish(); }
                }
                if d >= text_len || skip.is_none_or(|map| map[text[d] as usize]) {
                    spawn_and_merge(&vm, scratch, &mut clist, &mut nlist, d, overflow_span != usize::MAX);
                }
            } else if clist.is_empty() {
                break best.finish();
            }
            steps += 1;
            if steps.is_multiple_of(QUIT_POLL_STEPS) && crate::host::quit_pending() { break BackwardOutcome::Quit; }
            let cur_len = (d < stop.min(text_len))
                .then(|| re_text_char(text, d, multibyte).map(|(_, l)| l))
                .flatten();
            if step_threads(&vm, scratch, &clist, &mut nlist, d, (overflow_span, horizon, skip), (&mut elig, &mut best)).is_err() {
                break BackwardOutcome::Quit;
            }
            std::mem::swap(&mut clist, &mut nlist);
            match cur_len {
                Some(len) => d += len,
                None => break best.finish(),
            }
        };
        scratch.clist = clist;
        scratch.nlist = nlist;
        outcome
    })
}
