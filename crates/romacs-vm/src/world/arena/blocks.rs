//! Size classes, page runs and the global allocator's allocation paths.
use super::{
    ADOPTED, ARENA, Arena, BINS, CLASSES, FIRST_ARENA, Heap, IMAGE_ARENA, Layout, Lock, Locked,
    LockedOn, Main, Ordering, PAGE, Published, RELEASE_PAGES, ROUTE, SAVING, SCRUB, SMALL_MAX,
    TRIM_KEEP, TRIM_SLACK, adopted, map, release, save, state,
};
use std::alloc::{GlobalAlloc, System};

/// A restored process's allocator for every block outside the arenas.
const PLATFORM: romacs_allocator::PlatformAllocator = romacs_allocator::PLATFORM_ALLOCATOR;

/// The class of a request of SIZE bytes aligned to ALIGN, or None for a run.
#[inline]
fn class_of(size: usize, align: usize) -> Option<usize> {
    if align > PAGE {
        return None;
    }
    let size = size.max(1).next_multiple_of(align.max(16));
    let mut class = if size <= 1024 {
        size / 16 - 1
    } else if size <= SMALL_MAX {
        let e = (usize::BITS - 1 - (size - 1).leading_zeros()) as usize;
        let step = 1 << (e - 2);
        64 + (e - 10) * 4 + (size - (1 << e)).div_ceil(step) - 1
    } else {
        return None;
    };
    // Every class's size is a multiple of 16, so only a wider alignment
    // searches. Unguarded, x86-64-v2 vectorized this search over the classes
    // on every call: alloc ran about six times the instructions.
    if align > 16 {
        while class < CLASSES && lowest_bit(class_size(class)) < align {
            class += 1;
        }
    }
    (class < CLASSES).then_some(class)
}

pub(super) fn class_size(class: usize) -> usize {
    if class < 64 {
        (class + 1) * 16
    } else {
        let (e, k) = (10 + (class - 64) / 4, (class - 64) % 4);
        (1 << e) + (k + 1) * (1 << (e - 2))
    }
}

fn lowest_bit(n: usize) -> usize {
    1 << n.trailing_zeros()
}

fn pages(size: usize) -> usize {
    size.max(1).div_ceil(PAGE)
}

pub(super) const fn bin(pages: usize) -> usize {
    let b = (usize::BITS - 1 - pages.leading_zeros()) as usize;
    if b < BINS - 1 { b } else { BINS - 1 }
}

#[inline]
pub(super) fn push_run(heap: &mut Heap<'_>, at: usize, pages: usize, released: bool) {
    let next = heap.runs[bin(pages)];
    // UNSAFE(the allocator's own path takes no checked write, measured; see `Heap::link`)
    // SAFETY: AT starts PAGES free pages of the arena past its header, which
    // the caller gives up: a run's tail, a freed run or the gap at the top.
    unsafe {
        heap.set_link(at, pages);
        heap.set_link(at + 8, next);
        heap.set_link(at + 16, usize::from(released));
    }
    heap.runs[bin(pages)] = at;
}

/// PAGES pages aligned to ALIGN (a multiple of the page), from a free run
/// or the top. Null when the range is spent.
fn take_pages(heap: &mut Heap<'_>, pages: usize, align: usize) -> usize {
    if align <= PAGE {
        for b in bin(pages)..BINS {
            // The run before AT in the bin, None while AT is its first.
            let mut before = None;
            let mut at = heap.runs[b];
            let mut walked = 0;
            while at != 0 && walked < 32 {
                // Checked: a fit takes a page run, rare beside the small
                // classes, and paired boots from source showed no cost
                // (10,326 M instructions:u either way, 2026-12-03).
                let run = heap.run(at);
                if run.pages >= pages {
                    match before {
                        None => heap.runs[b] = run.next,
                        Some(before) => heap.set_word(before + 8, run.next),
                    }
                    let rest = run.pages - pages;
                    if rest > 0 {
                        push_run(heap, at + pages * PAGE, rest, run.released);
                    }
                    return at;
                }
                before = Some(at);
                at = run.next;
                walked += 1;
            }
        }
    }
    let at = heap.top.next_multiple_of(align.max(PAGE));
    let end = at + pages * PAGE;
    if end > heap.base + heap.reserve {
        return 0;
    }
    if at > heap.top {
        let top = heap.top;
        push_run(heap, top, (at - top) / PAGE, false);
    }
    heap.top = end;
    at
}

fn give_pages(heap: &mut Heap<'_>, at: usize, pages: usize) {
    if at + pages * PAGE == heap.top {
        heap.top = at;
        trim_top(heap, TRIM_SLACK);
        return;
    }
    let released = pages >= RELEASE_PAGES && release(heap.words(), at + PAGE, (pages - 1) * PAGE) > 0;
    push_run(heap, at, pages, released);
}

/// Record that the top grew: what lies below it is touched.
#[inline]
fn grew(heap: &mut Heap<'_>) {
    heap.zero = heap.zero.max(heap.top);
    heap.dirty = heap.dirty.max(heap.top);
}

/// Give back the pages above the top but for `TRIM_KEEP`, when more than
/// SLACK of them may be resident. The zero mark stays: a released page of
/// a restored image reads its file's bytes again, not zeros.
pub(super) fn trim_top(heap: &mut Heap<'_>, slack: usize) {
    if heap.dirty > heap.top + slack {
        let page = map::os_page();
        let keep = (heap.top + TRIM_KEEP.min(slack)).next_multiple_of(page);
        let end = heap.dirty.next_multiple_of(page).min(heap.base + heap.reserve);
        if end > keep && release(heap.words(), keep, end - keep) == end - keep {
            heap.dirty = keep;
        }
    }
}

#[inline]
fn take_small(heap: &mut Heap<'_>, class: usize) -> usize {
    let first = heap.free[class];
    if first != 0 {
        // UNSAFE(the allocator's own path takes no checked read, measured; see `Heap::link`)
        // SAFETY: HEAD is the first of CLASS's free blocks, whose first word
        // is the next one's address.
        heap.free[class] = unsafe { heap.link(first) };
        return first;
    }
    let size = class_size(class);
    if heap.cursor[class] + size > heap.end[class] {
        let slab = (64 * 1024).max(4 * size);
        let at = take_pages(heap, pages(slab), PAGE);
        if at == 0 {
            return 0;
        }
        heap.cursor[class] = at;
        heap.end[class] = at + pages(slab) * PAGE;
    }
    let at = heap.cursor[class];
    heap.cursor[class] += size;
    at
}

#[inline]
fn give_small(heap: &mut Heap<'_>, at: usize, class: usize) {
    let next = heap.free[class];
    // UNSAFE(the allocator's own path takes no checked write, measured; see `Heap::link`)
    // SAFETY: AT is a block of CLASS in this arena that its caller frees.
    unsafe { heap.set_link(at, next) };
    heap.free[class] = at;
}

/// The arena AT is in, or None for a block outside the arenas.
#[inline]
fn owner(at: *mut u8) -> Option<Published> {
    let at = at as usize;
    if let Some(image) = IMAGE_ARENA.published() && image.holds(at) {
        return Some(image);
    }
    FIRST_ARENA.published().filter(|first| first.holds(at))
}

/// A block for LAYOUT from the first arena, 0 when it is spent, with the
/// zero mark as it was: memory at or above it was never handed out. A
/// thread that waited for the lock while an image was adopted takes the
/// first arena's, never the image's (`adopted_image`): free, where a
/// fallback to the platform's cost 1% of a boot from source.
#[inline(always)]
#[expect(clippy::inline_always, reason = "every allocation runs it: plain #[inline] cost 0.95% more instructions:u on a boot from source, 17.65 G against 17.49 G")]
fn allocate(layout: Layout) -> (usize, usize) {
    let mut locked = Locked::take();
    let Some(arena) = FIRST_ARENA.published() else { return (0, 0) };
    allocate_with(&mut locked, arena, layout)
}

/// A block for LAYOUT from ARENA, as `allocate`, under its lock LOCKED.
#[inline(always)]
#[expect(clippy::inline_always, reason = "every allocation runs it, as `allocate`")]
pub(super) fn allocate_with<L: Lock>(locked: &mut LockedOn<L>, arena: Published, layout: Layout) -> (usize, usize) {
    let mut heap = locked.view(arena);
    let zero = heap.zero;
    let at = match class_of(layout.size(), layout.align()) {
        Some(class) => take_small(&mut heap, class),
        None => take_pages(&mut heap, pages(layout.size()), layout.align().max(PAGE)),
    };
    grew(&mut heap);
    (at, zero)
}

/// Whether ARENA is the image this process adopted. From then on `alloc`
/// serves the platform's allocator, so no block of the image is handed out
/// again: a free that linked one into a free list would write an image page
/// for nothing, a copy of the file's page each owner of it pays.
#[inline]
fn adopted_image(arena: Published) -> bool {
    adopted() && IMAGE_ARENA.published().is_some_and(|image| image.base == arena.base)
}

/// The whole kernel pages within the LEN bytes at AT, of the adopted image
/// ARENA, given back: each reads the file's page again, and costs no
/// private memory. The ends round inward to the kernel's page, which a
/// discard drops whole: on a host whose page holds several of the arena's,
/// rounding to the arena's page would drop a live neighbour's changes. The
/// rest of the block stays as it is: nothing reads it, and no free list
/// holds it.
fn release_within<L: Lock>(arena: Published, at: usize, len: usize) {
    if let Some((start, len)) = map::whole_os_pages(at, len) {
        let mut locked = LockedOn::<L>::take();
        release(locked.view(arena).words(), start, len);
    }
}

/// Give the block at AT, of LAYOUT, back to ARENA, the arena it lies in.
#[inline(always)]
#[expect(clippy::inline_always, reason = "every allocation runs it: plain #[inline] cost 0.95% more instructions:u on a boot from source, 17.65 G against 17.49 G")]
fn free<L: Lock>(arena: Published, at: usize, layout: Layout) {
    let mut locked = LockedOn::<L>::take();
    let mut heap = locked.view(arena);
    match class_of(layout.size(), layout.align()) {
        Some(class) => give_small(&mut heap, at, class),
        None => give_pages(&mut heap, at, pages(layout.size())),
    }
}

/// Resize the page run at AT, of OLD pages, in ARENA to NEW pages where it
/// lies: shrunk in place, or grown at the top. Whether it was.
fn resize_run<L: Lock>(arena: Published, at: usize, old: usize, new: usize) -> bool {
    let mut locked = LockedOn::<L>::take();
    let mut heap = locked.view(arena);
    if new <= old {
        if new < old {
            give_pages(&mut heap, at + new * PAGE, old - new);
        }
        return true;
    }
    if at + old * PAGE == heap.top && heap.top + (new - old) * PAGE <= heap.base + heap.reserve
        && ROUTE.load(Ordering::Relaxed) & ADOPTED == 0
    {
        heap.top += (new - old) * PAGE;
        grew(&mut heap);
        return true;
    }
    false
}

// UNSAFE(GlobalAlloc is an unsafe trait: the allocator promises its blocks are valid and disjoint)
// SAFETY: blocks come from the free-list code (`Heap`), which hands out
// each block once, aligned and sized for its layout, and takes back only
// what a caller frees; blocks outside the arenas go to the allocator that
// made them (`PLATFORM` once an image is adopted, the system's before).
unsafe impl GlobalAlloc for Arena {
    // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
    // SAFETY: the caller's contract is GlobalAlloc::alloc's.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Off a pass, an adopted process's one comparison, as before the
        // save arena; a process without an image's, two.
        let route = ROUTE.load(Ordering::Relaxed);
        if route == ADOPTED {
            // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
            // SAFETY: LAYOUT is the caller's, passed on unchanged.
            return unsafe { PLATFORM.alloc(layout) };
        }
        if route != 0 {
            if save::routed() {
                return save::allocate_saved(layout, false);
            }
            if route & ADOPTED != 0 {
                // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
                // SAFETY: LAYOUT is the caller's, passed on unchanged.
                return unsafe { PLATFORM.alloc(layout) };
            }
        }
        if state() != ARENA {
            // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
            // SAFETY: LAYOUT is the caller's, passed on unchanged.
            return unsafe { System.alloc(layout) };
        }
        allocate(layout).0 as *mut u8
    }

    // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
    // SAFETY: the caller's contract is GlobalAlloc::alloc_zeroed's.
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // Off a pass, an adopted process's one comparison, as before the
        // save arena; a process without an image's, two.
        let route = ROUTE.load(Ordering::Relaxed);
        if route == ADOPTED {
            // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
            // SAFETY: LAYOUT is the caller's, passed on unchanged.
            return unsafe { PLATFORM.alloc_zeroed(layout) };
        }
        if route != 0 {
            if save::routed() {
                return save::allocate_saved(layout, true);
            }
            if route & ADOPTED != 0 {
                // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
                // SAFETY: LAYOUT is the caller's, passed on unchanged.
                return unsafe { PLATFORM.alloc_zeroed(layout) };
            }
        }
        if state() != ARENA {
            // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
            // SAFETY: LAYOUT is the caller's, passed on unchanged.
            return unsafe { System.alloc_zeroed(layout) };
        }
        let (at, zero) = allocate(layout);
        // Memory at or above the old zero mark was never handed out.
        if at != 0 && at < zero {
            // UNSAFE(a new block is raw memory until it is returned; no type owns it)
            // SAFETY: AT is the block just taken for LAYOUT, LAYOUT.size()
            // bytes this call alone holds.
            unsafe { std::ptr::write_bytes(at as *mut u8, 0, layout.size().min(zero - at)) };
        }
        at as *mut u8
    }

    // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
    // SAFETY: the caller's contract is GlobalAlloc::dealloc's.
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        let Some(arena) = owner(at) else {
            // A block outside the arenas is the production allocator's in a
            // process that adopted an image (every earlier block is an
            // arena's), else the save arena's while one is open, else the
            // system's (an arena that never started). Off a pass, an
            // adopted process's one comparison.
            let route = ROUTE.load(Ordering::Acquire);
            if route != ADOPTED {
                if route & SAVING != 0 && let Some(saved) = save::holding(at as usize) {
                    free::<save::Saving>(saved, at as usize, layout);
                    return;
                }
                if route & ADOPTED == 0 {
                    // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
                    // SAFETY: AT and LAYOUT are the caller's, passed to the allocator that made the block.
                    return unsafe { System.dealloc(at, layout) };
                }
            }
            // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
            // SAFETY: AT and LAYOUT are the caller's, passed to the allocator that made the block.
            return unsafe { PLATFORM.dealloc(at, layout) };
        };
        // Before the scrub: an adopted image's block is never handed out
        // again, so a scrub would only write its pages.
        if adopted_image(arena) {
            release_within::<Main>(arena, at as usize, layout.size());
            return;
        }
        if SCRUB.load(Ordering::Relaxed) {
            // UNSAFE(a freed block is the caller's memory until this returns; no type owns it)
            // SAFETY: by dealloc's contract, AT holds LAYOUT.size() bytes the caller gives up.
            unsafe { std::ptr::write_bytes(at, 0, layout.size()) };
        }
        free::<Main>(arena, at as usize, layout);
    }

    // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
    // SAFETY: the caller's contract is GlobalAlloc::realloc's.
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let Some(arena) = owner(at) else {
            // As `dealloc` tells whose a block is.
            let route = ROUTE.load(Ordering::Acquire);
            if route != ADOPTED {
                if route & SAVING != 0 && let Some(saved) = save::holding(at as usize) {
                    // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
                    // SAFETY: the arguments are the caller's, for a block of the save arena.
                    return unsafe { self.realloc_in::<save::Saving>(saved, at, layout, new_size) };
                }
                if route & ADOPTED == 0 {
                    // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
                    // SAFETY: the arguments are the caller's, passed to the allocator that made the block.
                    return unsafe { System.realloc(at, layout, new_size) };
                }
            }
            // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
            // SAFETY: the arguments are the caller's, passed to the allocator that made the block.
            return unsafe { PLATFORM.realloc(at, layout, new_size) };
        };
        // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
        // SAFETY: the arguments are the caller's, for a block of ARENA.
        unsafe { self.realloc_in::<Main>(arena, at, layout, new_size) }
    }
}

impl Arena {
    /// `realloc` of the block AT, of LAYOUT, in ARENA, whose lock is L:
    /// in place where it can be, else moved.
    ///
    /// # Safety
    /// As `GlobalAlloc::realloc`'s, AT a block of ARENA.
    #[inline(always)]
    #[expect(clippy::inline_always, reason = "every reallocation runs it, as `realloc` did its body")]
    // UNSAFE(GlobalAlloc::realloc's body, for either lock: its caller's contract is realloc's)
    // SAFETY: the caller keeps realloc's contract for a block of ARENA.
    unsafe fn realloc_in<L: Lock>(&self, arena: Published, at: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let align = layout.align();
        // An adopted image's block shrinks in place, its tail's whole pages
        // given back unscrubbed: the tail is never handed out again
        // (`adopted_image`).
        if new_size <= layout.size() && adopted_image(arena) {
            release_within::<L>(arena, at as usize + new_size, layout.size() - new_size);
            return at;
        }
        if SCRUB.load(Ordering::Relaxed) && new_size < layout.size() {
            // UNSAFE(a block's tail is the caller's memory; no type owns it)
            // SAFETY: by realloc's contract, AT holds LAYOUT.size() bytes,
            // and the bytes past NEW_SIZE are given up.
            unsafe { std::ptr::write_bytes(at.add(new_size), 0, layout.size() - new_size) };
        }
        match (class_of(layout.size(), align), class_of(new_size, align)) {
            (Some(old), Some(new)) if old == new => return at,
            (None, None) if align <= PAGE && resize_run::<L>(arena, at as usize, pages(layout.size()), pages(new_size)) => return at,
            _ => {}
        }
        let Ok(new_layout) = Layout::from_size_align(new_size, align) else { return std::ptr::null_mut() };
        // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
        // SAFETY: NEW_LAYOUT has a nonzero size, as realloc's contract gives NEW_SIZE.
        let moved = unsafe { self.alloc(new_layout) };
        if !moved.is_null() {
            // UNSAFE(copying between two raw blocks has no safe form)
            // SAFETY: AT holds LAYOUT.size() bytes, MOVED holds NEW_SIZE,
            // and the two are different blocks.
            unsafe { std::ptr::copy_nonoverlapping(at, moved, layout.size().min(new_size)) };
            // UNSAFE(GlobalAlloc's methods are unsafe fns by the trait)
            // SAFETY: AT was allocated with LAYOUT, and is now moved.
            unsafe { self.dealloc(at, layout) };
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_cover_every_small_size_and_alignment() {
        for size in 1..=SMALL_MAX {
            for align in [1, 8, 16, 32, 64, 256, 4096] {
                if let Some(class) = class_of(size, align) {
                    let block = class_size(class);
                    assert!(block >= size && block.is_multiple_of(align), "{size} {align} -> {block}");
                    if class > 0 && align <= 16 {
                        assert!(class_size(class - 1) < size.next_multiple_of(16), "{size}: {block} is not the least");
                    }
                }
            }
        }
        assert_eq!(class_of(SMALL_MAX + 1, 8), None);
        assert_eq!(class_of(64, 8192), None);
        assert_eq!((class_size(63), class_size(64), class_size(CLASSES - 1)), (1024, 1280, SMALL_MAX));
    }

    #[test]
    fn bins_order_runs_by_length() {
        assert_eq!((bin(1), bin(2), bin(3), bin(4), bin(1 << 50)), (0, 1, 1, 2, BINS - 1));
    }
}
