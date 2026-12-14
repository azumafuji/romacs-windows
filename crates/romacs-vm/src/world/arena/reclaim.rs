//! Count and return free memory after collections and VM teardown.
use super::blocks::{bin, push_run, trim_top};
use super::{
    BINS, CLASSES, Census, FIRST_ARENA, Heap, IMAGE_ARENA, Locked, Ordering, PAGE, RELEASE_PAGES,
    Restore, Run, SCRUB, Slot, Words, adopted, class_size, map, release, restore_outcome, started,
};

/// The arena's census (`Census`), or None when the heap is the system's.
/// It walks every free list under the allocator's lock.
#[must_use]
pub fn census() -> Option<Census> {
    census_of(&[&IMAGE_ARENA, &FIRST_ARENA])
}

/// The census of the image this process mapped alone, as it was published
/// and as it is now: without the arena the process started with.
#[must_use]
pub fn image_census() -> Option<Census> {
    if restore_outcome() != Restore::Mapped {
        return None;
    }
    census_of(&[&IMAGE_ARENA])
}

/// The census of the arenas ARENAS hold.
fn census_of(arenas: &[&Slot]) -> Option<Census> {
    if !started() {
        return None;
    }
    let mut c = Census { classes: vec![(0, 0); CLASSES], ..Census::default() };
    for arena in arenas.iter().filter_map(|slot| slot.published()) {
        count(&Locked::take().view(arena), &mut c);
    }
    for (class, row) in c.classes.iter_mut().enumerate() {
        row.0 = class_size(class);
    }
    c.small_free = c.classes.iter().map(|&(_, free)| free).sum();
    c.classes.retain(|&(_, free)| free > 0);
    Some(c)
}

/// Add HEAP's free lists to C.
fn count(heap: &Heap<'_>, c: &mut Census) {
    c.used += heap.top - heap.base;
    c.above_top += heap.dirty.saturating_sub(heap.top);
    for class in 0..CLASSES {
        let mut at = heap.free[class];
        while at != 0 {
            c.classes[class].1 += class_size(class);
            at = heap.word(at);
        }
        c.slab_rest += heap.end[class] - heap.cursor[class];
    }
    for b in 0..BINS {
        let mut at = heap.runs[b];
        while at != 0 {
            let run = heap.run(at);
            if run.released {
                let rel = map::whole_os_pages(at + PAGE, (run.pages - 1) * PAGE).map_or(0, |(_, l)| l);
                c.runs_released += rel;
                c.runs_kept += run.pages * PAGE - rel;
            } else {
                c.runs_kept += run.pages * PAGE;
            }
            at = run.next;
        }
    }
}

/// Give free memory back to the system after a collection: the production
/// allocator's free pages (`romacs_allocator::release_free`), and the arenas' pages above
/// their tops and in their free runs but for each run's head. A run
/// remembers its release, so a later trim skips it.
pub fn trim() {
    if !started() {
        return;
    }
    if adopted() {
        romacs_allocator::release_free();
    }
    let mut locked = Locked::take();
    for arena in [&IMAGE_ARENA, &FIRST_ARENA] {
        let Some(mut heap) = locked.heap(arena) else { continue };
        trim_top(&mut heap, 0);
        for b in 0..BINS {
            let mut at = heap.runs[b];
            while at != 0 {
                let run = heap.run(at);
                if !run.released && run.pages > 1 && release(heap.words(), at + PAGE, (run.pages - 1) * PAGE) > 0 {
                    heap.set_run(at, Run { released: true, ..run });
                }
                at = run.next;
            }
        }
    }
    drop(locked);
}

/// Give back what the process's first arena holds free, after a VM drops
/// (`gc_mark::ArenaSettle`): the whole pages its free small blocks span,
/// the uncarved rest of its slabs, and its free runs shorter than
/// `RELEASE_PAGES`, each joined with its neighbours of those, and every page
/// but a run's head. A run is joined only here: neither it nor its
/// neighbours carry a mark of their state, so the free path cannot tell,
/// and here the runs are sorted by address instead.
///
/// The lock is held only to take the free lists out and to put back what
/// is left: the sorting, joining and giving back run beside allocation,
/// which meanwhile takes fresh memory. An adopted image's arena is left
/// alone (it hands nothing out again, and a rewritten head would copy its
/// page), and so is a builder's, whose image is written from it.
pub fn settle() {
    if !started() || SCRUB.load(Ordering::Relaxed) {
        return;
    }
    let Some(arena) = FIRST_ARENA.published() else { return };
    let words = Words::of(arena);
    let Detached { lists, rests, bins } = detach(&mut Locked::take().view(arena));
    let mut runs = 0;
    for mut at in bins {
        while at != 0 {
            let next = words.run(at).next;
            words.set_word(at + 8, runs);
            runs = at;
            at = next;
        }
    }
    for (at, pages) in rests.into_iter().filter(|&(at, _)| at != 0) {
        words.set_run(at, Run { pages, next: runs, released: false });
        runs = at;
    }
    let mut ends = [(0usize, 0usize); CLASSES];
    for (class, list) in lists.into_iter().enumerate() {
        ends[class] = free_pages_of_class(words, list, class_size(class), &mut runs);
    }
    let Joined { bins, highest } = join_runs(words, runs);
    let mut locked = Locked::take();
    let mut heap = locked.view(arena);
    for (class, (head, last)) in ends.into_iter().enumerate() {
        if head != 0 {
            words.set_word(last, heap.free[class]);
            heap.free[class] = head;
        }
    }
    for (b, (head, last)) in bins.into_iter().enumerate() {
        if head != 0 {
            words.set_word(last + 8, heap.runs[b]);
            heap.runs[b] = head;
        }
    }
    // The highest run may reach the top, which may have moved meanwhile.
    if highest != 0 {
        let run = words.run(highest);
        if highest + run.pages * PAGE == heap.top {
            heap.top = highest;
            trim_top(&mut heap, 0);
        } else {
            push_run(&mut heap, highest, run.pages, run.released);
        }
    }
}

struct Detached {
    lists: [usize; CLASSES],
    rests: [(usize, usize); CLASSES],
    bins: [usize; bin(RELEASE_PAGES)],
}

fn detach(heap: &mut Heap<'_>) -> Detached {
    // Under the lock, each list's head and each slab's rest, and nothing
    // walked: the lists are this thread's until they are put back.
    let mut lists = [0usize; CLASSES];
    let mut rests = [(0usize, 0usize); CLASSES];
    // The runs that kept their pages: a longer one gave them back as it
    // was freed, and stays for allocation, which would otherwise take the
    // top meanwhile.
    let mut bins = [0usize; bin(RELEASE_PAGES)];
    for class in 0..CLASSES {
        lists[class] = std::mem::take(&mut heap.free[class]);
        // The slab's rest past its next block's page.
        let rest = heap.cursor[class].next_multiple_of(PAGE);
        if heap.cursor[class] != 0 && rest < heap.end[class] {
            rests[class] = (rest, (heap.end[class] - rest) / PAGE);
            heap.end[class] = rest;
        }
    }
    for (b, list) in bins.iter_mut().enumerate() {
        *list = std::mem::take(&mut heap.runs[b]);
    }
    Detached { lists, rests, bins }
}

/// Take the whole pages that the free blocks of SIZE on LIST span out of
/// it, as free runs onto RUNS: sorted by address, each stretch of
/// neighbouring blocks gives up the pages its blocks cover from edge to
/// edge. The blocks kept, in address order: the first and the last.
fn free_pages_of_class(words: Words, blocks: usize, size: usize, runs: &mut usize) -> (usize, usize) {
    let mut at = sorted(words, blocks, 0);
    let (mut head, mut last) = (0, 0);
    while at != 0 {
        // The stretch from AT of N blocks, each the next one's neighbour.
        let mut n = 1;
        let mut next = words.word(at);
        while next == at + n * size {
            n += 1;
            next = words.word(next);
        }
        let (start, end) = block_pages(at, n * size, size);
        for block in (0..n).map(|i| at + i * size).filter(|&block| block < start || block >= end) {
            if last == 0 { head = block } else { words.set_word(last, block) }
            last = block;
        }
        if end > start {
            words.set_run(start, Run { pages: (end - start) / PAGE, next: *runs, released: false });
            *runs = start;
        }
        at = next;
    }
    if last != 0 {
        words.set_word(last, 0);
    }
    (head, last)
}

/// The whole pages within the LEN bytes of blocks of SIZE from AT whose
/// edges are blocks' edges: START..END, empty when there are none.
fn block_pages(at: usize, len: usize, size: usize) -> (usize, usize) {
    let end_of = |offset: usize| at + offset.div_ceil(size) * size;
    let mut start = at.next_multiple_of(PAGE);
    while start < at + len && !(start - at).is_multiple_of(size) {
        start = end_of(start - at).next_multiple_of(PAGE);
    }
    let mut end = (at + len) / PAGE * PAGE;
    while end > start && !(end - at).is_multiple_of(size) {
        end = (at + (end - at) / size * size) / PAGE * PAGE;
    }
    (start, end.max(start))
}

/// The joined runs, by bin: each bin's chain, its first run and its last,
/// and apart from them the highest run, which may reach the top.
struct Joined {
    bins: [(usize, usize); BINS],
    highest: usize,
}

/// The free runs on the list RUNS, sorted by address, each joined with the
/// runs next to it, and every page of each but its head given back.
fn join_runs(words: Words, runs: usize) -> Joined {
    let mut joined = Joined { bins: [(0, 0); BINS], highest: 0 };
    let mut at = sorted(words, runs, 8);
    while at != 0 {
        let first = words.run(at);
        let (mut pages, mut next) = (first.pages, first.next);
        // The pages still resident past the joined run's head, as one span
        // while they are contiguous: what a run gave back already stays so.
        let sub_page_fringes = map::os_page() > PAGE;
        let mut resident = Resident::default();
        resident.add(words, at + PAGE, if first.released && !sub_page_fringes { 0 } else { first.pages - 1 });
        while next != 0 && at + pages * PAGE == next {
            let neighbour = words.run(next);
            resident.add(words, next, if neighbour.released && !sub_page_fringes { 1 } else { neighbour.pages });
            pages += neighbour.pages;
            next = neighbour.next;
        }
        resident.release(words);
        let released = !resident.failed && pages > 1 && map::whole_os_pages(at + PAGE, (pages - 1) * PAGE).is_some();
        words.set_run(at, Run { pages, next: 0, released });
        if next == 0 {
            joined.highest = at;
        } else {
            let (head, last) = &mut joined.bins[bin(pages)];
            if *last == 0 { *head = at } else { words.set_word(*last + 8, at) }
            *last = at;
        }
        at = next;
    }
    joined
}

/// Pages to give back, gathered in address order into one span while
/// they are contiguous.
#[derive(Default)]
struct Resident {
    at: usize,
    len: usize,
    failed: bool,
}

impl Resident {
    /// Add the PAGES pages from AT, giving back the span before when it
    /// does not reach AT.
    fn add(&mut self, words: Words, at: usize, pages: usize) {
        if pages == 0 {
            return;
        }
        if self.at + self.len != at {
            self.release(words);
            self.at = at;
        }
        self.len += pages * PAGE;
    }
    /// Give back the span gathered, recording if any releasable span failed.
    fn release(&mut self, words: Words) {
        if self.len > 0 && map::whole_os_pages(self.at, self.len).is_some() && release(words, self.at, self.len) == 0 {
            self.failed = true;
        }
        self.len = 0;
    }
}

/// The list from AT whose links are the words NEXT bytes into each entry,
/// sorted by address: a merge sort that keeps the sorted lists of 2^i
/// entries in a fixed table, so it allocates nothing.
fn sorted(words: Words, mut at: usize, next: usize) -> usize {
    let mut lists = [0usize; usize::BITS as usize];
    while at != 0 {
        let rest = words.word(at + next);
        words.set_word(at + next, 0);
        let mut carry = at;
        let mut i = 0;
        while lists[i] != 0 {
            carry = merged(words, std::mem::take(&mut lists[i]), carry, next);
            i += 1;
        }
        lists[i] = carry;
        at = rest;
    }
    lists.into_iter().fold(0, |all, list| merged(words, list, all, next))
}

/// The sorted lists A and B, linked at NEXT, merged by address.
fn merged(words: Words, mut a: usize, mut b: usize, next: usize) -> usize {
    let (mut head, mut last) = (0, 0);
    while a != 0 && b != 0 {
        let first = if a < b { &mut a } else { &mut b };
        let taken = *first;
        *first = words.word(taken + next);
        if last == 0 { head = taken } else { words.set_word(last + next, taken) }
        last = taken;
    }
    let rest = if a != 0 { a } else { b };
    if last == 0 {
        return rest;
    }
    words.set_word(last + next, rest);
    head
}
