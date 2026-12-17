//! Find the rightmost matching start in one left-to-right pass over the text.
//! New starts outrank all existing threads. The first thread reaching a
//! consuming instruction therefore still wins deduplication, just as in
//! forward search. An anchored match at the winning start supplies registers.

use super::{
    Captures, Lists, MATCH_PC, QUIT_POLL_STEPS, RefCell, Scratch, SearchOutcome, Subject, Thread,
    Vm, run,
};

/// The newest candidate wins the match, but it can hide an older one
/// reaching the fail-stack bound. Keep that oldest start across merges.
#[derive(Clone, Copy, Default)]
struct Earliest(usize);

#[derive(Clone, Default)]
struct Stamp {
    generation: u32,
    /// Output slot for a ready thread, earliest start for an epsilon node.
    value: usize,
}

impl Captures for Earliest {
    type Stamp = Stamp;

    fn record(&mut self, _slot: usize, _d: usize) {}

    #[inline]
    fn visit(
        &self,
        stamp: &mut Stamp,
        generation: u32,
        ready: bool,
        list: &mut [Thread<Self>],
    ) -> bool {
        if stamp.generation != generation {
            stamp.generation = generation;
            stamp.value = if ready { list.len() } else { self.0 };
            return true;
        }
        if self.0 == usize::MAX {
            return false;
        }
        if ready {
            let kept = &mut list[stamp.value];
            kept.caps.0 = kept.caps.0.min(self.0);
            return false;
        }
        // Revisit epsilon successors only when their minimum can decrease.
        if self.0 >= stamp.value {
            return false;
        }
        stamp.value = self.0;
        true
    }
}

thread_local! {
    static SCRATCH: RefCell<Scratch<Earliest>> = RefCell::new(Scratch::default());
}

/// Start a new closure before merging older threads in descending start order.
/// A partially consumed literal is at a different offset than a new thread.
fn spawn_and_merge(
    vm: &Vm<'_>,
    scratch: &mut Scratch<Earliest>,
    lists: &mut Lists<Earliest>,
    d: usize,
    track_overflow: bool,
) {
    let len = vm.bytecode.len();
    scratch.next_generation(len);
    lists.next.clear();
    let earliest = Earliest(if track_overflow { d } else { usize::MAX });
    vm.add_thread(scratch, &mut lists.next, 0, d, earliest, d);
    for thread in &lists.current {
        if thread.lit_off != 0
            || scratch.visit(
                thread.pc.min(len),
                None,
                true,
                &thread.caps,
                &mut lists.next,
            )
        {
            lists.next.push(*thread);
        }
    }
    std::mem::swap(&mut lists.current, &mut lists.next);
}

#[derive(Default)]
struct Best {
    matched: Option<usize>,
    horizon: Option<usize>,
    defer: Option<usize>,
}

impl Best {
    fn note(slot: &mut Option<usize>, pos: usize) {
        *slot = Some(slot.map_or(pos, |cur| cur.max(pos)));
    }

    fn finish(self) -> SearchOutcome {
        let candidate = self.matched.max(self.defer);
        if let Some(h) = self.horizon
            && Some(h) >= candidate
        {
            return SearchOutcome::Horizon(h);
        }
        candidate.map_or(SearchOutcome::NotFound, SearchOutcome::Defer)
    }
}

/// Largest eligible start at or before a monotonically increasing bound.
/// Sparse fastmap gaps are traversed at most once per backward pass.
struct EligibleCursor<'a> {
    next: usize,
    hi: usize,
    last: Option<usize>,
    skip: Option<&'a [bool; 256]>,
}

impl EligibleCursor<'_> {
    fn at_most(&mut self, bound: usize, subject: Subject<'_>) -> Result<Option<usize>, ()> {
        let target = bound.min(self.hi);
        let multibyte = subject.pattern.target_multibyte();
        let mut scanned = 0usize;
        while self.next <= target {
            scanned += 1;
            if scanned.is_multiple_of(QUIT_POLL_STEPS) && crate::host::quit_pending() {
                return Err(());
            }
            if subject.text.get(self.next).is_none_or(|&byte| {
                (!multibyte || byte & 0xC0 != 0x80)
                    && self.skip.is_none_or(|map| map[usize::from(byte)])
            }) {
                self.last = Some(self.next);
            }
            self.next += 1;
        }
        Ok(self.last)
    }

    /// Align an overflow bound between two converged starts to a real
    /// candidate. The anchored matcher decides whether it actually overflows.
    fn check_overflow(
        &mut self,
        subject: Subject<'_>,
        threads: &[Thread<Earliest>],
        d: usize,
        span: usize,
        best: &mut Best,
    ) -> Result<(), ()> {
        let Some(bound) = d.checked_sub(span) else {
            return Ok(());
        };
        let cutoff = best.matched.max(best.horizon);
        for thread in threads {
            if Some(thread.start) < cutoff {
                break;
            }
            let earliest = thread.caps.0;
            if earliest <= bound {
                let candidate = if thread.start <= bound {
                    thread.start
                } else {
                    self.at_most(bound, subject)?
                        .map_or(earliest, |p| p.max(earliest))
                };
                Best::note(&mut best.defer, candidate);
                break;
            }
        }
        Ok(())
    }
}

fn step_threads(
    vm: &Vm<'_>,
    scratch: &mut Scratch<Earliest>,
    lists: &mut Lists<Earliest>,
    d: usize,
    horizon: bool,
    best: &mut Best,
) {
    let cutoff = best.matched.max(best.horizon);
    let stop = vm.subject.stop;
    if horizon
        && d >= stop
        && let Some(first) = lists.current.first()
    {
        Best::note(&mut best.horizon, first.start);
    }
    scratch.next_generation(vm.bytecode.len());
    lists.next.clear();
    for thread in &lists.current {
        let start = thread.start;
        if Some(start) < cutoff {
            break;
        }
        if thread.pc == MATCH_PC {
            if d <= stop {
                Best::note(&mut best.matched, start);
            }
            continue;
        }
        let Some((pc, lit_off, next_d)) = vm.step(thread, d) else {
            continue;
        };
        if horizon && next_d >= stop {
            Best::note(&mut best.horizon, start);
        }
        if lit_off != 0 {
            lists.next.push(Thread {
                pc,
                lit_off,
                start,
                caps: thread.caps,
            });
        } else {
            vm.add_thread(scratch, &mut lists.next, pc, start, thread.caps, next_d);
        }
    }
    std::mem::swap(&mut lists.current, &mut lists.next);
}

/// Test candidate starts in `lo..=hi`, allowing a match to extend to `subject.stop`.
pub(in crate::engine) fn run_search_backward(
    subject: Subject<'_>,
    lo: usize,
    hi: usize,
    skip: Option<&[bool; 256]>,
    overflow_span: usize,
    horizon: bool,
) -> SearchOutcome {
    let vm = Vm::new(subject);
    let hi = hi.min(subject.text.len());
    run(&SCRATCH, &vm, |scratch, lists| {
        let mut best = Best::default();
        let mut eligible = EligibleCursor {
            next: lo,
            hi,
            last: None,
            skip,
        };
        let mut d = lo;
        let mut steps = 0usize;
        loop {
            if lists.current.is_empty() {
                d = vm.next_start(d, hi, skip);
                if d > hi {
                    break;
                }
            }
            if d <= hi
                && (d == subject.text.len()
                    || skip.is_none_or(|map| map[usize::from(subject.text[d])]))
            {
                spawn_and_merge(&vm, scratch, lists, d, overflow_span != usize::MAX);
            }
            steps += 1;
            #[cfg(test)]
            super::BACKWARD_STEPS.with(|n| n.set(n.get() + 1));
            if steps.is_multiple_of(QUIT_POLL_STEPS) && crate::host::quit_pending() {
                return SearchOutcome::Quit;
            }
            if eligible
                .check_overflow(subject, &lists.current, d, overflow_span, &mut best)
                .is_err()
            {
                return SearchOutcome::Quit;
            }
            step_threads(&vm, scratch, lists, d, horizon, &mut best);
            let Some(next) = vm.next_position(d) else {
                break;
            };
            d = next;
        }
        best.finish()
    })
}
