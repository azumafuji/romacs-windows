//! The linear-time matcher (R92 step 2).
//!
//! A Pike VM over the rewind view: the same bytecode the backtracker runs,
//! stepped one character at a time with every live thread in the order the
//! backtracker would try it, so the first thread to reach `succeed` is the
//! match GNU's backtracker returns -- registers included -- while the work is
//! bounded by `text * pattern`, never exponential. It runs in three modes:
//!
//! * **anchored** ([`run_anchored`]): one candidate start, the budgeted
//!   backtracker's fallback when a candidate turns catastrophic;
//! * **forward** ([`run_search`]): a whole forward search in ONE pass.  A
//!   new thread is started at every candidate position with the lowest
//!   priority, so an earlier start always outranks a later one, and a match
//!   cuts every thread of lower priority -- GNU's "first candidate that
//!   matches wins", without trying the candidates one by one.  This is what
//!   removes the quadratic search loop: `re_search` tries each candidate with
//!   an anchored attempt, which costs up to the rest of the text per
//!   candidate even when every attempt is linear.
//! * **backward** ([`run_search_backward`]): an unanchored pass that gives
//!   new starts the highest priority and recovers captures at the winner.
//!
//! # GNU's empty-loop rule
//!
//! GNU's `on_failure_jump_loop` (regex-emacs.c, `CHECK_INFINITE_LOOP`) leaves
//! a loop whose body matched nothing: when the same loop op already has a
//! failure point at the current position on the stack, it jumps to the exit
//! instead of pushing.  So an empty iteration DOES run once -- its group
//! registers stick, `(string-match "\\(a*\\)*b" "aab")` gives group 1 =
//! (2 2) -- and only the second empty pass is cut.  The failure points at the
//! current position are exactly the choice points the current path took
//! since it last consumed a character, so a thread's closure carries the set
//! of loop ops whose body it entered at this position (`mask`), and a loop op
//! already in the set takes its exit only.  Closure nodes are deduplicated by
//! `(pc, mask)`: two paths at the same pc with the same set have the same
//! future, and the first (higher priority) one is the backtracker's.  After a
//! character is consumed the set is empty again, so consuming threads are
//! deduplicated by pc alone.  Patterns with no loop op on an epsilon cycle
//! need no mask (`Linear::Plain`): every closure is acyclic and the plain
//! per-pc dedup is exact.
//!
//! # What it does not run
//!
//! Backreferences (not a regular language), interval counters, a non-greedy
//! loop over a nullable body (`on_failure_jump_nastyloop`, whose cycle check
//! reads marker frames), `??`, and POSIX-longest patterns: [`Linear`] is
//! `Ineligible` and the backtracker runs them.  Neither does it model GNU's
//! fail-stack limit: an unanchored run that could reach it hands the
//! candidate back ([`SearchOutcome::Defer`]) so the backtracker decides it
//! with GNU's "Stack overflow in regexp matcher".

#[path = "linear_backward.rs"]
mod backward;
#[cfg(test)]
thread_local! {
    pub(super) static BACKWARD_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
pub(super) use backward::run_search_backward;

use crate::engine::matcher::step::{Subject, re_text_char};
use crate::engine::opcode::{RegexOp, jump_target, opcode_len};
use crate::engine::pattern::{CompiledPattern, MatchMode, MatchRegisters, register_position};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::cell::RefCell;
use std::thread::LocalKey;

/// How the linear matcher may run a compiled pattern.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Linear {
    /// The backtracker only (see the module docs).
    #[default]
    Ineligible,
    /// No loop op on an epsilon cycle: per-pc closure dedup is exact.
    Plain,
    /// These `on_failure_jump_loop` pcs lie on epsilon cycles; bit `i` of a
    /// closure's mask is `loops[i]`.
    PathSensitive(Box<[usize]>),
}

impl Linear {
    #[inline]
    pub fn eligible(&self) -> bool {
        !matches!(self, Linear::Ineligible)
    }

    fn loop_bit(&self, pc: usize) -> Option<u64> {
        match self {
            Linear::PathSensitive(loops) => {
                loops.binary_search(&pc).ok().map(|index| 1u64 << index)
            }
            _ => None,
        }
    }
}

/// Most cyclic loop ops a path-sensitive pattern may have (mask bits).
const MAX_CYCLIC_LOOPS: usize = 64;

/// Classify `rewind` (the rewind view of `pattern`'s bytecode).
pub fn classify(pattern: &CompiledPattern, rewind: &[u8]) -> Linear {
    if pattern.mode != MatchMode::First {
        return Linear::Ineligible;
    }
    let mut loops: Vec<usize> = Vec::new();
    let mut pc = 0usize;
    while pc < rewind.len() {
        let Some(op) = RegexOp::from_byte(rewind[pc]) else {
            return Linear::Ineligible;
        };
        match op {
            RegexOp::Duplicate
            | RegexOp::SucceedN
            | RegexOp::JumpN
            | RegexOp::SetNumberAt
            | RegexOp::OnFailureJumpNastyloop => return Linear::Ineligible,
            RegexOp::OnFailureJumpLoop if on_epsilon_cycle(rewind, pc, None) => {
                loops.push(pc);
            }
            _ => {}
        }
        let Some(len) = opcode_len(rewind, pc) else {
            return Linear::Ineligible;
        };
        pc += len;
    }
    if loops.is_empty() {
        // Fail closed if some epsilon cycle exists anyway (GNU emits none
        // without a loop op; a hand-assembled buffer might).
        return if any_epsilon_cycle(rewind, &[]) {
            Linear::Ineligible
        } else {
            Linear::Plain
        };
    }
    // Every epsilon cycle must pass a loop op, whose mask bit then bounds the
    // closure; a cycle through none would never terminate in GNU either.
    if loops.len() > MAX_CYCLIC_LOOPS || any_epsilon_cycle(rewind, &loops) {
        return Linear::Ineligible;
    }
    Linear::PathSensitive(loops.into_boxed_slice())
}

/// The non-consuming successors of the op at `pc` (consuming ops, `succeed`
/// and the end of the program have none).
fn epsilon_successors(bytecode: &[u8], pc: usize) -> SmallVec<[usize; 2]> {
    let mut out = SmallVec::new();
    let Some(op) = RegexOp::from_byte(bytecode[pc]) else {
        return out;
    };
    match op {
        op if op.is_assertion() || op == RegexOp::NoOp => out.push(pc + 1),
        RegexOp::StartMemory | RegexOp::StopMemory => out.push(pc + 2),
        RegexOp::Jump => out.push(jump_target(bytecode, pc)),
        op if op.is_split() => {
            out.push(pc + 3);
            out.push(jump_target(bytecode, pc));
        }
        _ => {}
    }
    out
}

/// Whether `start` reaches itself over epsilon edges, never entering a node
/// in `avoid`.
pub(crate) fn on_epsilon_cycle(bytecode: &[u8], start: usize, avoid: Option<&[usize]>) -> bool {
    let mut stack: Vec<usize> = epsilon_successors(bytecode, start).to_vec();
    let mut visited = vec![false; bytecode.len() + 1];
    while let Some(n) = stack.pop() {
        if n == start {
            return true;
        }
        if n >= bytecode.len() || visited[n] {
            continue;
        }
        if avoid.is_some_and(|avoid| avoid.binary_search(&n).is_ok()) {
            continue;
        }
        visited[n] = true;
        stack.extend(epsilon_successors(bytecode, n));
    }
    false
}

/// Whether any epsilon cycle avoids every op in `avoid` (sorted): one
/// depth-first walk of the epsilon graph without those ops, a cycle being an
/// edge back to an op still open on the walk.  An undecodable op answers
/// true, failing closed.
pub(crate) fn any_epsilon_cycle(bytecode: &[u8], avoid: &[usize]) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    let kept = |pc: usize| pc < bytecode.len() && avoid.binary_search(&pc).is_err();
    let mut marks = vec![Mark::New; bytecode.len()];
    let mut walk: Vec<(usize, SmallVec<[usize; 2]>)> = Vec::new();
    let mut pc = 0usize;
    while pc < bytecode.len() {
        if marks[pc] == Mark::New && kept(pc) {
            marks[pc] = Mark::Open;
            walk.push((pc, epsilon_successors(bytecode, pc)));
            while let Some((node, next)) = walk.last_mut() {
                match next.pop() {
                    None => {
                        marks[*node] = Mark::Done;
                        walk.pop();
                    }
                    Some(n) if !kept(n) => {}
                    Some(n) => match marks[n] {
                        Mark::Open => return true,
                        Mark::New => {
                            marks[n] = Mark::Open;
                            walk.push((n, epsilon_successors(bytecode, n)));
                        }
                        Mark::Done => {}
                    },
                }
            }
        }
        match opcode_len(bytecode, pc) {
            Some(len) => pc += len,
            None => return true,
        }
    }
    false
}

// ---------------------------------------------------------------------------
// The VM
// ---------------------------------------------------------------------------

/// A thread's capture slots: `start(g)` at `2*g`, `end(g)` at `2*g+1`.
/// Group 0 is filled in from the thread's start and the match end.
type Caps = SmallVec<[i64; 8]>;

/// `pc` of a thread that has reached the end of the program.
const MATCH_PC: usize = usize::MAX;

#[derive(Clone, Copy)]
struct Thread<C = Caps> {
    /// The consuming op the thread waits on, or [`MATCH_PC`].
    pc: usize,
    /// Bytes of an `exactn` literal already consumed.
    lit_off: usize,
    /// The candidate position this thread's match would start at.
    start: usize,
    caps: C,
}

/// Forward threads save registers and accept only the first visit. Backward
/// threads carry the oldest start whose fail stack may still overflow.
trait Captures: Clone + Default {
    type Stamp: Clone + Default;

    fn record(&mut self, slot: usize, d: usize);
    fn visit(
        &self,
        stamp: &mut Self::Stamp,
        generation: u32,
        ready: bool,
        list: &mut [Thread<Self>],
    ) -> bool;
}

impl Captures for Caps {
    type Stamp = u32;

    #[inline]
    fn record(&mut self, slot: usize, d: usize) {
        if let Some(value) = self.get_mut(slot) {
            *value = register_position(d);
        }
    }

    #[inline]
    fn visit(
        &self,
        stamp: &mut u32,
        generation: u32,
        _ready: bool,
        _list: &mut [Thread<Self>],
    ) -> bool {
        if *stamp == generation {
            return false;
        }
        *stamp = generation;
        true
    }
}

/// Reused per-thread VM state.  Dedup stamps are generation-numbered, so
/// nothing is cleared between steps or runs.
#[derive(Default)]
struct Scratch<C: Captures = Caps> {
    seen: Vec<C::Stamp>,
    masks: FxHashMap<(usize, u64), C::Stamp>,
    generation: u32,
    lists: Lists<C>,
    stack: Vec<(usize, u64, C)>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

impl<C: Captures> Scratch<C> {
    fn next_generation(&mut self, len: usize) {
        if self.seen.len() < len + 1 {
            self.seen.resize(len + 1, C::Stamp::default());
        }
        if self.generation == u32::MAX {
            self.seen.fill(C::Stamp::default());
            self.masks.clear();
            self.generation = 0;
        }
        self.generation += 1;
    }

    /// Consuming threads forget their loop mask when they step. Only
    /// path-sensitive epsilon nodes need a separate stamp for each mask.
    #[inline]
    fn visit(
        &mut self,
        pc: usize,
        mask: Option<u64>,
        ready: bool,
        caps: &C,
        list: &mut [Thread<C>],
    ) -> bool {
        let stamp = if let Some(mask) = mask {
            self.masks.entry((pc, mask)).or_default()
        } else {
            &mut self.seen[pc]
        };
        caps.visit(stamp, self.generation, ready, list)
    }
}

/// Everything the closure and the step read, fixed for one run.
struct Vm<'a> {
    subject: Subject<'a>,
    bytecode: &'a [u8],
    num_regs: usize,
}

impl<'a> Vm<'a> {
    fn new(subject: Subject<'a>) -> Self {
        debug_assert!(subject.pattern.linear.eligible());
        Self {
            subject,
            bytecode: subject
                .pattern
                .rewind_bytecode()
                .expect("a linear-eligible pattern has a rewind view"),
            num_regs: subject.pattern.re_nsub + 1,
        }
    }

    /// Append the ordered closure of `start_pc` at `d`. A saved thread
    /// either waits to consume one character or has already succeeded.
    fn add_thread<C: Captures>(
        &self,
        scratch: &mut Scratch<C>,
        list: &mut Vec<Thread<C>>,
        start_pc: usize,
        start: usize,
        caps: C,
        d: usize,
    ) {
        let sensitive = matches!(self.subject.pattern.linear, Linear::PathSensitive(_));
        let code = self.bytecode;
        scratch.stack.clear();
        scratch.stack.push((start_pc, 0, caps));
        while let Some((pc, mask, mut caps)) = scratch.stack.pop() {
            let Some(op) = code
                .get(pc)
                .map_or(Some(RegexOp::Succeed), |&b| RegexOp::from_byte(b))
            else {
                continue;
            };
            let matched = matches!(op, RegexOp::Succeed | RegexOp::PosixEnd);
            let ready = op.consumes() || matched;
            let stamp = if matched { code.len() } else { pc };
            let key = (sensitive && !ready).then_some(mask);
            if !scratch.visit(stamp, key, ready, &caps, list) {
                continue;
            }
            if ready {
                list.push(Thread {
                    pc: if matched { MATCH_PC } else { pc },
                    lit_off: 0,
                    start,
                    caps,
                });
                continue;
            }
            let next = match op {
                RegexOp::NoOp => pc + 1,
                RegexOp::StartMemory | RegexOp::StopMemory => {
                    let group = usize::from(code[pc + 1]);
                    let slot = 2 * group + usize::from(op == RegexOp::StopMemory);
                    caps.record(slot, d);
                    pc + 2
                }
                RegexOp::Jump => jump_target(code, pc),
                _ if op.branches() => {
                    self.split(scratch, pc, mask, caps);
                    continue;
                }
                _ if self.subject.assertion(op, d) => pc + 1,
                _ => continue,
            };
            scratch.stack.push((next, mask, caps));
        }
    }

    #[inline]
    fn split<C: Captures>(&self, scratch: &mut Scratch<C>, pc: usize, mask: u64, caps: C) {
        let target = jump_target(self.bytecode, pc);
        match self.subject.pattern.linear.loop_bit(pc) {
            // CHECK_INFINITE_LOOP found this loop's failure point at
            // this position. Leave by the jump target only.
            Some(bit) if mask & bit != 0 => scratch.stack.push((target, mask, caps)),
            bit => {
                // The lower-priority target goes on first, leaving
                // the fall-through on top of the stack.
                scratch.stack.push((target, mask, caps.clone()));
                scratch.stack.push((pc + 3, mask | bit.unwrap_or(0), caps));
            }
        }
    }

    /// Resume instruction, literal offset and position after one character.
    fn step<C>(&self, thread: &Thread<C>, d: usize) -> Option<(usize, usize, usize)> {
        let code = self.bytecode;
        let pc = thread.pc;
        let (next_pc, len) = match RegexOp::from_byte(code[pc])? {
            RegexOp::Exactn => {
                let count = usize::from(code[pc + 1]);
                let lit = &code[pc + 2..pc + 2 + count];
                let (pattern_len, input_len) = self.subject.literal_char(lit, thread.lit_off, d)?;
                let lit_off = thread.lit_off + pattern_len;
                if lit_off < count {
                    return Some((pc, lit_off, d + input_len));
                }
                (pc + 2 + count, input_len)
            }
            RegexOp::AnyChar => (pc + 1, self.subject.any_char(d)?),
            RegexOp::Charset | RegexOp::CharsetNot => (
                pc + 2 + usize::from(code[pc + 1] & 0x7f),
                self.subject.charset(pc, d)?,
            ),
            op => {
                let next = pc + if op == RegexOp::SyntaxSpecSet { 3 } else { 2 };
                (next, self.subject.spec(op, code, pc, d)?)
            }
        };
        Some((next_pc, 0, d + len))
    }
}

/// The registers of a match from `start` to `end` with `caps`.
fn registers(num_regs: usize, start: usize, end: usize, caps: &Caps) -> MatchRegisters {
    let mut regs = MatchRegisters::new(num_regs);
    regs.start[0] = register_position(start);
    regs.end[0] = register_position(end);
    for g in 1..num_regs {
        let slot = |i: usize| caps.get(i).copied().unwrap_or(-1);
        regs.start[g] = slot(2 * g);
        regs.end[g] = slot(2 * g + 1);
    }
    regs
}

/// One anchored candidate: the match and the furthest position any thread
/// reached (no backtracker path from `pos` consumes past it).
pub struct AnchoredOutcome {
    pub found: Option<(usize, MatchRegisters)>,
    pub reach: usize,
}

/// The result of an unanchored search.
pub enum SearchOutcome {
    /// The match GNU's candidate loop returns: its start and registers.
    Found(usize, MatchRegisters),
    /// No candidate in the range matches.
    NotFound,
    /// The anchored matcher must decide this candidate, either to check
    /// GNU's fail-stack bound or to recover a backward match's registers.
    Defer(usize),
    /// A quit is pending: abandon the search as the backtracker does.
    Quit,
    /// Under a tentative right horizon, a candidate's fate depends
    /// on bytes at or past `stop`.
    Horizon(usize),
}

/// Steps between quit polls.
const QUIT_POLL_STEPS: usize = 4096;

/// Keep both ordered thread lists across runs, even on early return
/// for a pending quit, exhausted budget or tentative horizon.
#[derive(Default)]
struct Lists<C = Caps> {
    current: Vec<Thread<C>>,
    next: Vec<Thread<C>>,
}

fn run<C: Captures + 'static, R>(
    cell: &'static LocalKey<RefCell<Scratch<C>>>,
    vm: &Vm<'_>,
    f: impl FnOnce(&mut Scratch<C>, &mut Lists<C>) -> R,
) -> R {
    let execute = |scratch: &mut Scratch<C>| {
        let mut lists = std::mem::take(&mut scratch.lists);
        lists.current.clear();
        scratch.next_generation(vm.bytecode.len());
        let outcome = f(scratch, &mut lists);
        scratch.lists = lists;
        outcome
    };
    cell.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => execute(&mut scratch),
        // A syntax callback re-entering the matcher gets fresh state.
        Err(_) => execute(&mut Scratch::default()),
    })
}

#[derive(Default)]
struct Progress {
    matched: Option<(usize, usize, Caps)>,
    reach: usize,
    horizon_cand: Option<usize>,
}

impl Progress {
    fn touch(&mut self, start: usize) {
        self.horizon_cand = Some(self.horizon_cand.map_or(start, |hc| hc.min(start)));
    }

    fn finish(self, num_regs: usize) -> SearchOutcome {
        if let Some((start, end, caps)) = self.matched
            && self.horizon_cand.is_none_or(|hc| start < hc)
        {
            return SearchOutcome::Found(start, registers(num_regs, start, end, &caps));
        }
        self.horizon_cand
            .map_or(SearchOutcome::NotFound, SearchOutcome::Horizon)
    }
}

impl Vm<'_> {
    /// Consume one character in priority order. A successful thread
    /// removes lower-priority alternatives, never earlier ones.
    fn advance(
        &self,
        scratch: &mut Scratch,
        lists: &mut Lists,
        progress: &mut Progress,
        d: usize,
        horizon: bool,
    ) -> Option<usize> {
        let subject = self.subject;
        if horizon
            && d >= subject.stop
            && let Some(first) = lists.current.first()
        {
            progress.touch(first.start);
        }
        let next = self.next_position(d);
        scratch.next_generation(self.bytecode.len());
        lists.next.clear();
        for thread in &lists.current {
            if thread.pc == MATCH_PC {
                if d <= subject.stop {
                    progress.matched = Some((thread.start, d, thread.caps.clone()));
                    break;
                }
                continue;
            }
            let Some((pc, lit_off, next_d)) = self.step(thread, d) else {
                continue;
            };
            let caps = thread.caps.clone();
            if lit_off != 0 {
                lists.next.push(Thread {
                    pc,
                    lit_off,
                    start: thread.start,
                    caps,
                });
            } else {
                self.add_thread(scratch, &mut lists.next, pc, thread.start, caps, next_d);
            }
            progress.reach = progress.reach.max(next_d);
            if horizon && next_d >= subject.stop {
                progress.touch(thread.start);
            }
        }
        std::mem::swap(&mut lists.current, &mut lists.next);
        next
    }

    fn next_position(&self, d: usize) -> Option<usize> {
        if d >= self.subject.stop {
            return None;
        }
        re_text_char(
            self.subject.text,
            d,
            self.subject.pattern.target_multibyte(),
        )
        .map(|(_, len)| d + len)
    }

    /// No earlier threads are active, so whole non-starters may be skipped.
    fn next_start(&self, mut d: usize, last: usize, skip: Option<&[bool; 256]>) -> usize {
        let text = self.subject.text;
        let multibyte = self.subject.pattern.target_multibyte();
        while d < text.len()
            && d <= last
            && ((multibyte && (text[d] & 0xC0) == 0x80)
                || skip.is_some_and(|map| !map[usize::from(text[d])]))
        {
            d += 1;
        }
        d
    }
}

/// Match `pattern` anchored at `pos`, ending by `stop`.
pub(crate) fn run_anchored(subject: Subject<'_>, pos: usize) -> AnchoredOutcome {
    let vm = Vm::new(subject);
    run(&SCRATCH, &vm, |scratch, lists| {
        let mut progress = Progress {
            reach: pos,
            ..Progress::default()
        };
        let mut d = pos;
        let caps: Caps = smallvec::smallvec![-1; 2 * vm.num_regs];
        vm.add_thread(scratch, &mut lists.current, 0, pos, caps, pos);
        while !lists.current.is_empty() {
            progress.reach = progress.reach.max(d);
            let Some(next) = vm.advance(scratch, lists, &mut progress, d, false) else {
                break;
            };
            d = next;
        }
        AnchoredOutcome {
            found: progress
                .matched
                .map(|(_, end, caps)| (end, registers(vm.num_regs, pos, end, &caps))),
            reach: progress.reach,
        }
    })
}

/// The forward search `re_search` would run over candidates `from..=last`
/// in one pass, with an optional tentative right horizon.
pub(crate) fn run_search(
    subject: Subject<'_>,
    from: usize,
    last: usize,
    skip: Option<&[bool; 256]>,
    overflow_span: usize,
    horizon: bool,
) -> SearchOutcome {
    let vm = Vm::new(subject);
    let last = last.min(subject.text.len());
    run(&SCRATCH, &vm, |scratch, lists| {
        let mut progress = Progress::default();
        let mut d = from;
        let mut steps = 0usize;
        let empty_caps: Caps = smallvec::smallvec![-1; 2 * vm.num_regs];
        loop {
            if progress.matched.is_none() && d <= last {
                if lists.current.is_empty() {
                    d = vm.next_start(d, last, skip);
                    if d > last {
                        break;
                    }
                    scratch.next_generation(vm.bytecode.len());
                }
                vm.add_thread(scratch, &mut lists.current, 0, d, empty_caps.clone(), d);
            }
            if let Some(first) = lists.current.first() {
                if d - first.start >= overflow_span {
                    return SearchOutcome::Defer(first.start);
                }
            } else if progress.matched.is_some() || d >= last.min(subject.stop) {
                break;
            }
            steps += 1;
            if steps.is_multiple_of(QUIT_POLL_STEPS) && crate::host::quit_pending() {
                return SearchOutcome::Quit;
            }
            let Some(next) = vm.advance(scratch, lists, &mut progress, d, horizon) else {
                break;
            };
            d = next;
        }
        progress.finish(vm.num_regs)
    })
}
