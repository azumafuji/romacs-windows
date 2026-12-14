//! Find the rightmost matching start in one left-to-right pass over the text.
//! New starts outrank all existing threads. The first thread reaching a
//! consuming instruction therefore still wins deduplication, just as in
//! forward search. An anchored match at the winning start supplies registers.

use super::{
    Lists, MATCH_PC, QUIT_POLL_STEPS, RefCell, Scratch, SearchOutcome, Subject, Thread, Vm, run,
};

type NoCaps = [i64; 0];

thread_local! {
    static SCRATCH: RefCell<Scratch<NoCaps>> = RefCell::new(Scratch::default());
}

/// Start a new closure before merging older threads in descending start order.
/// A partially consumed literal is at a different offset than a new thread.
fn spawn_and_merge(
    vm: &Vm<'_>,
    scratch: &mut Scratch<NoCaps>,
    lists: &mut Lists<NoCaps>,
    d: usize,
) {
    let len = vm.bytecode.len();
    scratch.next_generation(len);
    lists.next.clear();
    vm.add_thread(scratch, &mut lists.next, 0, d, [], d);
    for thread in &lists.current {
        if thread.lit_off != 0 || scratch.first_visit(thread.pc.min(len), 0, false) {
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

fn step_threads(
    vm: &Vm<'_>,
    scratch: &mut Scratch<NoCaps>,
    lists: &mut Lists<NoCaps>,
    d: usize,
    overflow_span: usize,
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
        if d - start >= overflow_span {
            Best::note(&mut best.defer, start);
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
                caps: [],
            });
        } else {
            vm.add_thread(scratch, &mut lists.next, pc, start, [], next_d);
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
                spawn_and_merge(&vm, scratch, lists, d);
            }
            steps += 1;
            if steps.is_multiple_of(QUIT_POLL_STEPS) && crate::host::quit_pending() {
                return SearchOutcome::Quit;
            }
            step_threads(&vm, scratch, lists, d, overflow_span, horizon, &mut best);
            let Some(next) = vm.next_position(d) else {
                break;
            };
            d = next;
        }
        best.finish()
    })
}
