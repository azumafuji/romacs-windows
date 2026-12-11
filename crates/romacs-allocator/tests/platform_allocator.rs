//! The production allocator through its interface, on every system: the one
//! Rust allocates from is jemalloc, its blocks keep their promises, and its
//! statistics and purge say and do what `world::arena` relies on. The counts
//! are the process's, so one test runs the scenarios in order.
use romacs_allocator::{PLATFORM_ALLOCATOR, PlatformAllocator, file_heap, release_free, stats};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::mpsc;

#[global_allocator]
static ALLOCATOR: PlatformAllocator = PLATFORM_ALLOCATOR;

const MB: usize = 1 << 20;

#[test]
fn the_platform_allocator_is_jemalloc_and_keeps_its_contract() {
    blocks_are_jemallocs_own();
    blocks_are_aligned_zeroed_and_kept_by_realloc();
    reused_blocks_are_zeroed_again();
    an_impossible_size_is_refused();
    other_threads_free_what_one_allocated();
    statistics_follow_the_heap_and_a_purge_gives_it_back();
}

/// A block of the production allocator, freed with its layout. Its first
/// `written` bytes are initialized; what follows them may not be.
struct Block {
    at: *mut u8,
    layout: Layout,
    written: usize,
}

impl Block {
    fn new(size: usize, align: usize, zeroed: bool) -> Self {
        let layout = Layout::from_size_align(size, align).unwrap();
        // SAFETY: every size the tests ask for is above zero.
        let at = unsafe { if zeroed { ALLOCATOR.alloc_zeroed(layout) } else { ALLOCATOR.alloc(layout) } };
        assert!(!at.is_null(), "{layout:?}");
        let block = Self { at, layout, written: if zeroed { size } else { 0 } };
        block.assert_aligned();
        block
    }

    fn assert_aligned(&self) {
        assert!((self.at as usize).is_multiple_of(self.layout.align()), "{:?} at {:?}", self.layout, self.at);
    }

    fn fill(&mut self, byte: u8) {
        // SAFETY: the block holds `size` bytes, and this value alone owns
        // them. Writing through the pointer asks nothing of what they held.
        unsafe { self.at.write_bytes(byte, self.layout.size()) };
        self.written = self.layout.size();
    }

    /// The initialized bytes.
    fn bytes(&self) -> &[u8] {
        // SAFETY: the first `written` bytes are the block's and initialized,
        // by `alloc_zeroed`, by `fill`, or by either and then kept by `realloc`.
        unsafe { std::slice::from_raw_parts(self.at, self.written) }
    }

    fn resize(&mut self, size: usize) {
        let layout = Layout::from_size_align(size, self.layout.align()).unwrap();
        // SAFETY: the block came from this allocator with this layout, and
        // `size` is above zero and, as `layout` shows, not too large.
        let at = unsafe { ALLOCATOR.realloc(self.at, self.layout, size) };
        // Refused, the old block is still this value's, to free as it was.
        assert!(!at.is_null(), "{:?} to {size}", self.layout);
        (self.at, self.layout, self.written) = (at, layout, self.written.min(size));
        self.assert_aligned();
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: allocated by this allocator, with this layout, once.
        unsafe { ALLOCATOR.dealloc(self.at, self.layout) }
    }
}

/// Whether one of jemalloc's arenas owns the block at AT.
fn jemalloc_owns(at: *const u8) -> bool {
    let (mut arena, mut len, mut key) = (0u32, size_of::<u32>(), at);
    // SAFETY: "arenas.lookup" reads a pointer and writes an `unsigned`; all
    // are live locals given with their sizes. It looks the address up and
    // never follows it.
    let refused = unsafe {
        tikv_jemalloc_sys::mallctl(c"arenas.lookup".as_ptr(), (&raw mut arena).cast(), &mut len, (&raw mut key).cast(), size_of::<*const u8>())
    };
    refused == 0
}

fn blocks_are_jemallocs_own() {
    assert!(jemalloc_owns(Block::new(100, 8, false).at), "the allocator's own block");
    assert!(jemalloc_owns(vec![1u8; 300_000].as_ptr()), "a Vec's, through the global allocator");
    let layout = Layout::new::<[u64; 16]>();
    // SAFETY: the layout is not empty, and the block is freed below by the
    // allocator that gave it.
    let foreign = unsafe { System.alloc(layout) };
    assert!(!foreign.is_null(), "{layout:?}");
    let owned = jemalloc_owns(foreign);
    // SAFETY: as above.
    unsafe { System.dealloc(foreign, layout) };
    assert!(!owned, "the system's block, as a control");
}

fn blocks_are_aligned_zeroed_and_kept_by_realloc() {
    for size in [1, 15, 16, 17, 100, 1024, 4096, 14336, 65536, 5 * MB] {
        for align in (0..=16).map(|shift| 1 << shift) {
            assert!(Block::new(size, align, true).bytes().iter().all(|&byte| byte == 0), "{size} at {align}");
            let mut block = Block::new(size, align, false);
            block.fill(0xA5);
            block.resize(size * 3 + 5);
            assert_eq!(block.bytes().len(), size, "only what was written may be read");
            assert!(block.bytes().iter().all(|&byte| byte == 0xA5), "{size} at {align}, grown");
            block.resize(size.div_ceil(2));
            assert_eq!(block.bytes().len(), size.div_ceil(2));
            assert!(block.bytes().iter().all(|&byte| byte == 0xA5), "{size} at {align}, shrunk");
        }
    }
}

fn reused_blocks_are_zeroed_again() {
    for _ in 0..200 {
        let mut block = Block::new(256 << 10, 16, true);
        assert!(block.bytes().iter().all(|&byte| byte == 0));
        block.fill(0xFF);
    }
}

fn an_impossible_size_is_refused() {
    let layout = Layout::from_size_align(isize::MAX as usize - 4096, 4096).unwrap();
    // SAFETY: the layout is not empty. Hidden from the optimizer, which may
    // otherwise drop the call and take its success for granted.
    let at = std::hint::black_box(unsafe { ALLOCATOR.alloc(std::hint::black_box(layout)) });
    assert!(at.is_null(), "more memory than there are addresses");
}

fn other_threads_free_what_one_allocated() {
    let (sender, blocks) = mpsc::channel::<Vec<u64>>();
    std::thread::scope(|scope| {
        for thread in 0..8u64 {
            let sender = sender.clone();
            scope.spawn(move || (0..4000u64).for_each(|i| sender.send(vec![thread << 32 | i; (i % 600) as usize + 1]).unwrap()));
        }
        drop(sender);
        let freed = blocks.iter().inspect(|block| assert!(block.iter().all(|&word| word == block[0]))).count();
        assert_eq!(freed, 8 * 4000);
    });
}

fn statistics_follow_the_heap_and_a_purge_gives_it_back() {
    const HELD: usize = 64 * MB;
    let (before, _) = stats().expect("jemalloc keeps statistics");
    let blocks: Vec<Vec<u8>> = (0..64).map(|_| vec![1; MB]).collect();
    let (allocated, resident) = stats().unwrap();
    assert!((allocated - before).abs_diff(HELD) < 8 * MB, "{before} then {allocated}");
    assert!(resident >= allocated, "{resident} resident of {allocated}");
    drop(blocks);
    let (allocated, _) = stats().unwrap();
    assert!(allocated < before + 4 * MB, "{before} then {allocated}, freed");
    release_free();
    let (_, purged) = stats().unwrap();
    assert!(purged + HELD / 2 < resident, "{resident} resident, then {purged}");
}

/// Off, the file heap changes nothing: refused on Windows, never asked for elsewhere.
#[test]
fn a_file_heap_that_is_off_says_so() {
    #[cfg(windows)]
    {
        assert_eq!(file_heap::start(0), Err(file_heap::Refused::Range));
        assert_eq!(file_heap::start(4097), Err(file_heap::Refused::Range));
        for _ in 0..2 {
            assert!(matches!(file_heap::start(16 << 30), Err(file_heap::Refused::System("fork", _))));
        }
    }
    assert!(!file_heap::active() && !file_heap::owns(vec![0u8; 64].as_ptr() as usize));
    assert_eq!((file_heap::fold(), file_heap::stats()), (None, file_heap::Stats::default()));
}
