//! The world arena: the global allocator of a binary that boots from world
//! images. Every heap allocation comes from one fixed range of address
//! space, and the allocator's own state lives at the start of that range,
//! so a world image is the range's used prefix written to a file, and
//! restore maps that file back at the same address, copy-on-write
//! (`adopt`). Nothing is decoded and nothing is relocated: every pointer
//! in the image is valid again where it was. From then on the process
//! allocates from the production allocator (`romacs_allocator`), and the
//! image and its first arena only take back the blocks they hold: only a
//! builder captures an image, so nothing needs a restored process's later
//! blocks in the range, and the production allocator returns what a peak
//! freed (`trim`), where size classes would keep it resident for good. A
//! builder's arena is a
//! shared mapping of an unlinked memory file, and its image is copied from
//! that file by the kernel, so capture never reads heap bytes (`write_image`).
//!
//! The range's address is random, chosen by each process that starts a
//! fresh arena, so each world has its own; and the part of the window every
//! range is chosen from is reserved, inaccessible, a TiB at a time, at the
//! process's first allocation, before anything the process maps later could
//! land in it (`reserve_window`). A builder's range and an image's are in
//! BUILD, a process's first arena in FIRST above it, so an image's range
//! overlaps nothing of its restorer's: restore maps it over the
//! reservation, which cannot find the range taken. Both parts lie above
//! where a process with an unlimited stack, whose kernel maps bottom-up
//! from a sixth of the address space, has its libraries and later
//! mappings. A TiB something of the process holds before its first
//! allocation stays unreserved, and under an address-space limit nothing
//! is reserved: a range there is mapped only where nothing is, and a taken
//! range refuses the image (`Restore::Map`), with the step and error that
//! found it so (`map_failure`). Everything else a world process maps stays
//! randomized, the executable too, and an image holds no address of the
//! executable or a library: no code, no static, no read-only data. A VM at
//! rest keeps no lowered code (`world_normalize`) and no host attachment
//! (`world_quiescent`); romacs-snapshot admits no function pointer and no
//! reference to a static in the VM's types; and a capture gives every
//! empty hash table, whose control bytes would be a static of the
//! executable, an allocation of its own (`image::settle`). So a restore
//! maps the image wherever this process's executable lies, and keeps the
//! range the builder's executable lay in inaccessible when nothing of this
//! process is there (`guard_executable`): an address left by mistake then
//! faults instead of reading what lies there. A taken range is left alone.
//!
//! The allocator has size classes up to 32 KiB, carved from page slabs and
//! kept on free lists, and page runs above that, kept in bins by size. One
//! spin lock serializes it. A run freed at the top, or freed long enough
//! anywhere, gives its pages back, and so does every free run after a
//! collection (`trim`). Outside world binaries nothing installs it; when
//! its range cannot be reserved it hands every request to the system
//! allocator.
//!
//! With `ROMACS_HEAP_FILE=1`, the thread that adopts an image, which then
//! runs the VM, takes its later blocks from the production allocator's file
//! heap instead (`romacs_allocator::file_heap`), in address space of its
//! own, outside both arenas; a fork that thread asks to be lazy copies no
//! page-table entry of them (`start_heap_file`).
use crate::subprocess::endpoint::Endpoint;
#[cfg(unix)]
use map::{ALIGN, BUILD, FIRST};
#[cfg(unix)]
pub use loaded::{executable_base, find_library, libraries, Library};
#[cfg(windows)]
pub use system::{executable_base, may_reserve, reserved};
#[cfg(windows)]
pub(crate) use system::release_spare;
#[cfg(windows)]
use system::{kernel_page, release, start};
mod blocks;
#[cfg(unix)]
mod loaded;
mod reclaim;
#[cfg(unix)]
mod restore;
#[cfg(unix)]
mod map;
#[cfg(windows)]
mod map {
    pub(super) fn os_page() -> usize { super::PAGE }
    pub(super) fn whole_os_pages(_at: usize, _len: usize) -> Option<(usize, usize)> { None }
}
mod save;
#[cfg(unix)]
mod sys;
#[cfg(windows)]
#[path = "arena/system_windows.rs"]
mod system;
#[cfg(unix)]
pub use sys::images_possible;
#[cfg(windows)]
#[must_use]
pub fn images_possible() -> bool { false }
mod write;
pub(crate) use save::{Routing, close_save, open_save, write_save};
use blocks::{allocate_with, class_size};
pub use reclaim::{census, image_census, settle, trim};
#[cfg(unix)]
pub use restore::{adopt, executable_guard, heap_file, image_key, map_failure, mapped_image, restore_outcome};
pub use write::write_image;

use std::alloc::Layout;
#[cfg(unix)]
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

/// The most an arena reserves. Pages are committed only as they are
/// touched; under an address-space limit an arena reserves a quarter of it,
/// as a process may hold two (`adopt`).
#[cfg(unix)]
const RESERVE: usize = 1 << 37;

const PAGE: usize = 4096;
const MAGIC: u64 = u64::from_le_bytes(*b"RWARENA5");
/// 16..=1024 by 16, then four steps per doubling to 32 KiB.
const CLASSES: usize = 64 + 20;
const SMALL_MAX: usize = 32768;
const BINS: usize = 40;
/// Freed page runs this long give their pages back.
const RELEASE_PAGES: usize = 64;
/// When the top falls this far below the highest page touched since the
/// last release, the pages above it go back but for `TRIM_KEEP`: a peak's
/// pages do not stay resident, and a block freed and allocated again at
/// the top costs no system call.
const TRIM_SLACK: usize = 16 << 20;
const TRIM_KEEP: usize = 4 << 20;

/// The allocator's state, at the arena's start. An image carries it, and
/// the fields a restore needs. Plain words throughout, with no padding, so
/// an image's header is read from its bytes (`map_image_fd`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Header {
    magic: u64,
    /// Where the arena starts.
    base: usize,
    /// How much address space it holds from there.
    reserve: usize,
    /// The first page never handed out as a run.
    top: usize,
    /// Every address at or above this one is untouched, so zero.
    zero: usize,
    /// Pages above the top and below this address may be resident
    /// (`trim_top`).
    dirty: usize,
    free: [usize; CLASSES],
    cursor: [usize; CLASSES],
    end: [usize; CLASSES],
    runs: [usize; BINS],
    /// Set when an image is written.
    image: ImageFields,
}

/// What an image records beside the allocator's state.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ImageFields {
    /// The image's length: the used prefix of the arena.
    pub len: usize,
    /// The address of the boxed root the image was made for.
    pub root: usize,
    /// Process-global counters the image's contents depend on.
    pub counters: [u64; 4],
    /// Where the executable of the process that made it loaded: a restore
    /// keeps that range inaccessible when it can (`guard_executable`).
    pub executable: usize,
    /// The world's key.
    pub key: [u8; 32],
    /// The type of the carry beside the VM (`image::carry_tag`): a restore
    /// as another type is refused, as one for another key is.
    pub carry: u64,
    /// That type's name, cut to fit (zero padded): the refusal says it, and
    /// a restore requires it as well as the tag.
    pub carry_name: [u8; CARRY_NAME],
}

/// The bytes of a carry's type name an image keeps (`ImageFields`).
pub const CARRY_NAME: usize = 96;

/// The state of the process's arena.
const UNSET: u8 = 0;
const ARENA: u8 = 1;
const SYSTEM: u8 = 2;
static STATE: AtomicU8 = AtomicU8::new(UNSET);
static LOCK: AtomicBool = AtomicBool::new(false);
/// Whether freed blocks are zeroed: in a builder, so that no freed byte
/// reaches an image.
static SCRUB: AtomicBool = AtomicBool::new(false);
/// Where a block comes from and goes back to, which every allocation and
/// free reads once: `ADOPTED` once an image is adopted, when new blocks
/// come from the production allocator (`PLATFORM`) and the arenas only take
/// back their own; `SAVING` while a save arena is open (`save`), whose
/// blocks only then are asked for and taken back. Off a pass, a process
/// that adopted an image tells its route by one comparison, as it did
/// before the save arena.
static ROUTE: AtomicU8 = AtomicU8::new(0);
const ADOPTED: u8 = 1;
const SAVING: u8 = 2;

/// Whether this process adopted an image (`ROUTE`).
#[inline]
fn adopted() -> bool {
    ROUTE.load(Ordering::Acquire) & ADOPTED != 0
}
/// An arena's range, published once: its reserve is stored before its
/// base, so a reader that sees the base (Acquire) sees the reserve.
struct Slot {
    base: AtomicUsize,
    reserve: AtomicUsize,
}

impl Slot {
    const fn new() -> Self {
        Slot { base: AtomicUsize::new(0), reserve: AtomicUsize::new(0) }
    }

    /// (base, reserve), once published.
    #[inline]
    fn get(&self) -> Option<(usize, usize)> {
        let base = self.base.load(Ordering::Acquire);
        (base != 0).then(|| (base, self.reserve.load(Ordering::Relaxed)))
    }

    /// Publish the arena at BASE, RESERVE bytes, which is mapped read-write
    /// and stays mapped for the process's life. Once, under the lock.
    #[cfg_attr(windows, expect(dead_code, reason = "no arena starts on Windows yet"))]
    fn publish(&self, base: usize, reserve: usize) {
        self.reserve.store(reserve, Ordering::Relaxed);
        self.base.store(base, Ordering::Release);
    }

    /// Whether AT lies in this arena.
    #[cfg(unix)]
    #[inline]
    fn holds(&self, at: usize) -> bool {
        self.get().is_some_and(|(base, reserve)| (base..base + reserve).contains(&at))
    }

    /// The published arena, as a `Published` a lock may view.
    #[cfg(unix)]
    #[inline]
    fn published(&self) -> Option<Published> {
        self.get().map(|(base, reserve)| Published { base, reserve })
    }

    /// None: nothing on Windows publishes an arena.
    #[cfg(windows)]
    #[inline]
    #[expect(clippy::unused_self, reason = "the slot is what Unix reads")]
    fn published(&self) -> Option<Published> {
        None
    }
}

/// An arena a slot published: BASE and RESERVE as `Slot::published`
/// read them, so a viewer of it (`Locked::heap`) need not read them again.
#[derive(Clone, Copy)]
struct Published {
    base: usize,
    reserve: usize,
    /// No arena is mapped on Windows yet: nothing there has one of these.
    #[cfg(windows)]
    none: system::Unmapped,
}

impl Published {
    #[inline]
    fn holds(self, at: usize) -> bool {
        (self.base..self.base + self.reserve).contains(&at)
    }
}

/// The process's first arena, once it started.
static FIRST_ARENA: Slot = Slot::new();
/// The image this process adopted, once it did: the arena it allocates
/// from then on, in place of the first.
static IMAGE_ARENA: Slot = Slot::new();

/// A builder's arena is a shared mapping of this unlinked file, and an
/// image is copied from the file (`write_image`); unset elsewhere.
static BACKING: std::sync::OnceLock<Endpoint> = std::sync::OnceLock::new();

/// What became of the image this process adopted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Restore {
    /// None was adopted.
    None = 0,
    /// It is mapped: the arena is the image.
    Mapped,
    /// It could not be opened or read.
    Unreadable,
    /// It is no arena image of this format.
    Format,
    /// Its range could not be mapped.
    Map,
}

pub struct Arena;

/// The lock an arena's state is under: the allocator's (`Main`), or the
/// save arena's own (`save::Saving`). A type, so that taking either is a
/// static's address, as the one lock's was.
trait Lock {
    fn lock() -> &'static AtomicBool;
}

/// The allocator's lock, over every arena but the save arena.
struct Main;

impl Lock for Main {
    #[inline]
    fn lock() -> &'static AtomicBool {
        &LOCK
    }
}

/// An allocator's lock L, held while this lives. One spin lock serializes
/// the allocator's arenas, and the save arena has one of its own (`save`):
/// whoever holds an arena's may view its state (`heap`).
struct LockedOn<L: Lock>(std::marker::PhantomData<L>);

/// The allocator's lock, held while this lives.
type Locked = LockedOn<Main>;

impl<L: Lock> LockedOn<L> {
    #[inline]
    fn take() -> Self {
        let mut spins = 0u32;
        while L::lock().compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            spins += 1;
            if spins < 64 { std::hint::spin_loop() } else { std::thread::yield_now() }
        }
        LockedOn(std::marker::PhantomData)
    }

    /// The arena SLOT holds, once published (`view`).
    #[inline]
    fn heap(&mut self, slot: &Slot) -> Option<Heap<'_>> {
        slot.published().map(|arena| self.view(arena))
    }

    /// ARENA's header and the words of its blocks, for as long as this
    /// borrow of the lock lasts.
    #[inline]
    #[expect(clippy::unused_self, reason = "the borrow of the lock is what bounds the view")]
    fn view(&mut self, arena: Published) -> Heap<'_> {
        // UNSAFE(an arena is memory this module maps at an address it chooses; no type owns it)
        // SAFETY: a slot publishes only an arena mapped read-write for
        // RESERVE bytes from BASE, which stays mapped for the process's life,
        // with its header at BASE, initialized when it started or by the
        // image it maps; `Published` is made only from a slot. The lock,
        // which SELF holds and lends only through this borrow, makes this
        // the header's one reference.
        let header = unsafe { &mut *(arena.base as *mut Header) };
        Heap { header, start: arena.base, span: arena.reserve, #[cfg(windows)] none: arena.none }
    }
}

impl<L: Lock> Drop for LockedOn<L> {
    #[inline]
    fn drop(&mut self) {
        L::lock().store(false, Ordering::Release);
    }
}

/// FORK, a fork(2), with the allocator's lock held, and the lock released
/// after it in each process it returns in: a child has the forking thread
/// alone, so a lock another thread held at the fork would stay held there.
/// FORK allocates nothing.
pub fn across_fork<T>(fork: impl FnOnce() -> T) -> T {
    let locked = (Locked::take(), LockedOn::<save::Saving>::take());
    let forked = fork();
    drop(locked);
    forked
}

/// The bytes of an arena its header's pages take.
const HEADER_BYTES: usize = size_of::<Header>().next_multiple_of(PAGE);

/// One arena's state, under the lock (`Locked::heap`): its header, and the
/// words this module keeps in its free blocks and free runs.
///
/// The words are written only by the free-list code below, which writes a
/// free block's first word and a free run's head and nothing a caller holds:
/// within this module, it keeps that invariant. Every access is checked to
/// lie in the arena past its header, and the process aborts otherwise: a
/// panic would allocate under the lock.
struct Heap<'l> {
    header: &'l mut Header,
    /// Where the arena starts, as its slot published it.
    start: usize,
    /// How many bytes it holds from there.
    span: usize,
    /// No arena is mapped on Windows yet: nothing there has one of these.
    #[cfg(windows)]
    none: system::Unmapped,
}

impl std::ops::Deref for Heap<'_> {
    type Target = Header;
    fn deref(&self) -> &Header {
        self.header
    }
}

impl std::ops::DerefMut for Heap<'_> {
    fn deref_mut(&mut self) -> &mut Header {
        self.header
    }
}

/// An arena's free memory, word by word, every access checked to lie in
/// the arena past its header (the process aborts otherwise: a panic could
/// allocate under the lock). Under the lock through `Heap`; without it
/// only for the free blocks and runs a settle took out of the lists, which
/// nothing else reaches until it puts them back (`settle`).
#[derive(Clone, Copy)]
struct Words {
    /// Where the arena starts.
    start: usize,
    /// How many bytes it holds from there.
    span: usize,
    /// No arena is mapped on Windows yet: nothing there has one of these.
    #[cfg(windows)]
    none: system::Unmapped,
}

impl Words {
    fn of(arena: Published) -> Self {
        Words { start: arena.base, span: arena.reserve, #[cfg(windows)] none: arena.none }
    }

    /// Abort unless LEN bytes from AT lie in the arena past its header. AT
    /// below the header's end wraps to an offset past the room.
    fn check(self, at: usize, len: usize) {
        let room = self.span.saturating_sub(HEADER_BYTES);
        let offset = at.wrapping_sub(self.start + HEADER_BYTES);
        if offset > room || len > room - offset {
            std::process::abort();
        }
    }

    /// The word at AT, which this module stored: what a census, a trim, a
    /// scrub or a settle reads.
    fn word(self, at: usize) -> usize {
        self.check(at, size_of::<usize>());
        // UNSAFE(the arena's free-list words are memory no type owns; see `Heap`)
        // SAFETY: AT's word lies in the arena past its header (`check`),
        // mapped read-write for the process's life, in a free block or run
        // that the lock or a settle's taking it out keeps to this thread.
        // Read unaligned, so no alignment is assumed.
        unsafe { (at as *const usize).read_unaligned() }
    }

    /// Store VALUE at AT, as `word` reads.
    fn set_word(self, at: usize, value: usize) {
        self.check(at, size_of::<usize>());
        // UNSAFE(the arena's free-list words are memory no type owns; see `Heap`)
        // SAFETY: as `word`'s: a word of a free block or run, in the arena
        // past its header, that no caller holds and no other thread reaches.
        unsafe { (at as *mut usize).write_unaligned(value) }
    }

    /// Zero LEN bytes from AT, in a free block or run.
    fn zero(self, at: usize, len: usize) {
        self.check(at, len);
        // UNSAFE(the arena's free blocks are memory no type owns; see `Heap`)
        // SAFETY: the LEN bytes from AT lie in the arena, mapped read-write
        // (`check`), in a free block or run no caller holds and no other
        // thread reaches.
        unsafe { std::ptr::write_bytes(at as *mut u8, 0, len) }
    }

    /// The free run whose head is at AT.
    fn run(self, at: usize) -> Run {
        Run { pages: self.word(at), next: self.word(at + 8), released: self.word(at + 16) != 0 }
    }

    /// Write RUN's head at AT.
    fn set_run(self, at: usize, run: Run) {
        self.set_word(at, run.pages);
        self.set_word(at + 8, run.next);
        self.set_word(at + 16, usize::from(run.released));
    }
}

impl Heap<'_> {
    /// Its free memory's words (`Words`).
    fn words(&self) -> Words {
        Words { start: self.start, span: self.span, #[cfg(windows)] none: self.none }
    }

    /// The word at AT, unchecked: the allocator's own path (`take_small`,
    /// `give_small`, `take_pages`, `push_run`). Checked, it cost 1.6% more
    /// instructions:u on a boot from source (17.12 G against 17.39 G, the
    /// binaries built from one checkout) and 1.2% more on a restored batch
    /// session, measured 2026-11-17.
    ///
    /// # Safety
    /// AT is a word this module keeps in the arena past its header: a free
    /// block's link or a word of a free run's head.
    // UNSAFE(a checked free-list read costs 1.6% instructions:u on a source boot, measured; see above)
    #[inline]
    #[expect(clippy::unused_self, reason = "a heap's borrow is what holds the lock across the read")]
    unsafe fn link(&self, at: usize) -> usize {
        // UNSAFE(the arena's free-list words are memory no type owns; see `Heap`)
        // SAFETY: by the contract, AT's word lies in the arena, mapped
        // read-write, and this module wrote it. Read unaligned, so no
        // alignment is assumed.
        unsafe { (at as *const usize).read_unaligned() }
    }

    /// Store VALUE at AT, unchecked, as `link` reads.
    ///
    /// # Safety
    /// AT is a word of a free block or free run in the arena past its
    /// header, which no caller holds.
    // UNSAFE(a checked free-list write costs as `link`'s read does, measured; see `link`)
    #[inline]
    #[expect(clippy::unused_self, reason = "a heap's borrow is what holds the lock across the write")]
    unsafe fn set_link(&mut self, at: usize, value: usize) {
        // UNSAFE(the arena's free-list words are memory no type owns; see `Heap`)
        // SAFETY: by the contract, AT's word lies in the arena, mapped
        // read-write, in a free block or run no caller holds. Written
        // unaligned, so no alignment is assumed.
        unsafe { (at as *mut usize).write_unaligned(value) }
    }

    /// The word at AT, checked (`Words::word`).
    fn word(&self, at: usize) -> usize {
        self.words().word(at)
    }

    /// Store VALUE at AT, checked (`Words::set_word`).
    fn set_word(&mut self, at: usize, value: usize) {
        self.words().set_word(at, value);
    }

    /// Zero LEN bytes from AT, in a free block or run.
    fn zero(&mut self, at: usize, len: usize) {
        self.words().zero(at, len);
    }

    /// The free run whose head is at AT, checked.
    fn run(&self, at: usize) -> Run {
        self.words().run(at)
    }

    /// Write RUN's head at AT, checked.
    fn set_run(&mut self, at: usize, run: Run) {
        self.words().set_run(at, run);
    }
}

/// A free run's head, three words at its start (`Heap::run`): its length
/// in pages, the next run of its bin, and whether its pages but the
/// head's went back to the system.
#[derive(Clone, Copy)]
struct Run {
    pages: usize,
    next: usize,
    released: bool,
}

/// The bytes a run's head takes.
const RUN_HEAD: usize = 3 * size_of::<usize>();

fn state() -> u8 {
    match STATE.load(Ordering::Acquire) {
        UNSET => {
            let mut locked = Locked::take();
            if STATE.load(Ordering::Relaxed) == UNSET {
                let state = start(&mut locked);
                STATE.store(state, Ordering::Release);
            }
            drop(locked);
            STATE.load(Ordering::Acquire)
        }
        state => state,
    }
}

/// Whether the range at AT, LEN bytes, is within this process's
/// reservation of the window (`map::reserve_window`).
#[cfg(unix)]
#[must_use]
pub fn reserved(at: usize, len: usize) -> bool {
    state();
    map::within_reservation(at, len)
}

/// Reserve a fresh range at a random address in the window: a builder's
/// in BUILD, where images are made, any other process's first arena in
/// FIRST.
#[cfg(unix)]
fn start(locked: &mut Locked) -> u8 {
    if !images_possible() { return SYSTEM; }
    loaded::take_inventory();
    map::reserve_window();
    // HOST(libc::getenv, pure): the world allocator reads whether it runs in a builder at its first
    // allocation, before host.rs can run; it zeroes freed blocks and backs its arena with a file
    // UNSAFE(std's env reads allocate, inside the allocator's first allocation: getenv is a C call)
    // SAFETY: the name is a C string literal; getenv's result is only
    // tested for null, and no thread sets the environment this early.
    let building = !unsafe { libc::getenv(c"ROMACS_WORLD_BUILD".as_ptr()) }.is_null();
    SCRUB.store(building, Ordering::Relaxed);
    let Some(reserve) = reserve() else { return SYSTEM };
    let mut backing = if building { backing_file(reserve) } else { None };
    let (low, high) = if building { BUILD } else { FIRST };
    for _ in 0..8 {
        let mut random = [0u8; size_of::<usize>()];
        // The world allocator picks a random arena address at its first allocation.
        if !sys::random(&mut random) {
            break;
        }
        let random = usize::from_ne_bytes(random);
        let base = map::base_in(low, high, reserve, random);
        let of = match &backing {
            Some(fd) => map::Of::File { fd: fd.as_fd(), shared: true },
            None => map::Of::Memory,
        };
        if let Ok(mapping) = map::map(&map::place(base, reserve), base, reserve, &of) {
            mapping.keep();
            if let Some(backing) = backing.take() {
                // Set once: STATE starts the arena once, under the lock.
                let _ = BACKING.set(backing);
            }
            FIRST_ARENA.publish(base, reserve);
            let Some(mut heap) = locked.heap(&FIRST_ARENA) else { return SYSTEM };
            heap.magic = MAGIC;
            heap.base = base;
            heap.reserve = reserve;
            heap.top = base + HEADER_BYTES;
            heap.zero = heap.top;
            heap.dirty = heap.top;
            return ARENA;
        }
    }
    SYSTEM
}

/// A builder's backing file: unlinked, in memory, RESERVE bytes long and
/// sparse, so only pages the arena touched hold blocks. None when there is
/// none: a builder without one cannot publish (`write_image`). Use a memfd
/// so touching a page cannot exhaust a small /dev/shm mount and raise SIGBUS.
#[cfg(unix)]
fn backing_file(reserve: usize) -> Option<OwnedFd> {
    // Private arena memory before host.rs can run. The static name needs no allocation.
    let fd = sys::memory_file(c"romacs-world").ok()?;
    // HOST(rustix::file, pure): in-process memory: sizing the arena's unlinked memory file, which no
    // other process sees; no Lisp value depends on it
    rustix::fs::ftruncate(&fd, reserve as u64).ok()?;
    Some(fd)
}

/// Give the whole OS pages inside AT..AT+LEN back to the system, returning
/// how many bytes were released. Memory below the zero mark is zeroed when a
/// zeroed block is asked for.
#[cfg(unix)]
fn release(words: Words, at: usize, len: usize) -> usize {
    words.check(at, len);
    let Some((at, len)) = map::whole_os_pages(at, len) else { return 0 };
    let ok = if let Some(backing) = BACKING.get().filter(|_| in_backing(at)) {
        let offset = (at - words.start) as u64;
        sys::punch(backing.as_fd(), offset, len as u64).is_ok()
    } else {
        // UNSAFE(madvise on memory this module maps has no safe wrapper: rustix's is unsafe)
        // SAFETY: the LEN bytes from AT are whole OS pages inside free arena
        // pages (`whole_os_pages`, `check`, and the free-list code's invariant), which nothing reads.
        unsafe { libc::madvise(at as *mut libc::c_void, len, libc::MADV_DONTNEED) == 0 }
    };
    if ok { len } else { 0 }
}

/// Whether AT is in the arena the backing file maps: a builder's only one.
#[cfg(unix)]
fn in_backing(at: usize) -> bool {
    IMAGE_ARENA.get().is_none() && FIRST_ARENA.holds(at)
}

/// How much address space an arena of this process reserves: RESERVE, or
/// a GiB-aligned quarter of the address-space limit, when that is at least
/// a GiB.
#[cfg(unix)]
fn reserve() -> Option<usize> {
    let Ok(Some(limit)) = address_space_limit() else { return Some(RESERVE) };
    let quarter = (usize::try_from(limit).unwrap_or(usize::MAX) / 4).min(RESERVE) / ALIGN * ALIGN;
    (quarter >= ALIGN).then_some(quarter)
}

/// The process's address-space limit (`RLIMIT_AS`), None for none; an
/// error when the query is refused (a syscall filter may refuse it).
#[cfg(unix)]
fn address_space_limit() -> std::io::Result<Option<u64>> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // HOST(pure): the address-space limit: a query
    // UNSAFE(rustix's getrlimit takes the call as infallible, and a refused one would read garbage)
    // SAFETY: getrlimit writes only the local it is given.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, &raw mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((limit.rlim_cur != libc::RLIM_INFINITY).then_some(limit.rlim_cur))
}

#[cfg(unix)]
fn kernel_page() -> usize {
    map::os_page()
}

#[cfg(windows)]
#[must_use]
pub fn adopt(_file: &std::fs::File) -> Restore { Restore::Map }

#[cfg(windows)]
#[must_use]
pub fn executable_guard() -> Guard { Guard::None }

#[cfg(windows)]
#[must_use]
pub fn heap_file() -> Option<Result<romacs_allocator::file_heap::Stats, romacs_allocator::file_heap::Refused>> { None }

#[cfg(windows)]
#[must_use]
pub fn map_failure() -> Option<(&'static str, i32, bool)> { Some(("no arena", 0, false)) }

#[cfg(windows)]
#[must_use]
pub fn mapped_image() -> Option<ImageFields> { None }

#[cfg(windows)]
#[must_use]
pub fn restore_outcome() -> Restore { Restore::None }

/// What a restore made of the range the builder's executable lay in. An
/// image holds no address there (`image::settle`, `Schema::renew`); should
/// one be left, following it faults where the range is reserved, rather
/// than reading what this process has there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Guard {
    /// No image was adopted.
    None = 0,
    /// Reserved, inaccessible.
    Reserved,
    /// Something of this process lies there, its own executable perhaps:
    /// left alone, the image restores.
    Taken,
    /// This process's executable could not be read.
    Unknown,
}

/// Whether the heap is an arena whose used prefix will be an image: a
/// builder's, the only heap `write_image` will write. What goes into it goes
/// into the world, so nothing that depends on the moment belongs there.
pub fn heap_is_image() -> bool {
    BACKING.get().is_some() && !adopted()
}

/// Whether the arena is a shared mapping (a builder's, `backing_file`): a
/// forked child then shares its blocks with the parent instead of copying them.
pub fn heap_is_shared() -> bool {
    BACKING.get().is_some()
}

/// Whether a heap table may take its one large reservation (`table.rs`): not
/// where the heap is an image, nor under an address-space limit, which the
/// reservation would eat into.
#[cfg(unix)]
#[must_use]
pub fn may_reserve() -> bool {
    if heap_is_image() {
        return false;
    }
    matches!(address_space_limit(), Ok(None))
}

/// Give the system the whole pages in this exclusively borrowed spare
/// capacity. The pages come back zeroed, or as the arena file last held them.
#[cfg(unix)]
pub(crate) fn release_spare<T>(spare: &mut [std::mem::MaybeUninit<T>]) {
    let base = spare.as_mut_ptr().cast::<u8>();
    if let Some((start, len)) = map::whole_os_pages(base.addr(), std::mem::size_of_val(spare)) {
        // UNSAFE(madvise on memory has no safe wrapper: rustix's is unsafe)
        // SAFETY: the OS-page-aligned range lies wholly in the exclusive spare slice.
        unsafe { libc::madvise(base.with_addr(start).cast(), len, libc::MADV_DONTNEED) };
    }
}

/// Whether this process's heap is the arena.
#[must_use]
pub fn active() -> bool {
    state() == ARENA
}

/// Whether this process's global allocator is the arena: a new block lies
/// in its range. The arena exists in any process that asks for it, whatever
/// allocator serves the heap, so `active` alone does not tell.
#[must_use]
pub fn serves_heap() -> bool {
    let block = Box::new(0_u8);
    let at = std::ptr::from_ref(&*block) as usize;
    current_range().is_some_and(|(base, len)| (base..base + len).contains(&at))
}

/// Whether the arena already serves this process, without starting one:
/// a process whose global allocator is another never maps it.
fn started() -> bool {
    STATE.load(Ordering::Acquire) == ARENA
}

/// The arena's range, the image's once one is adopted: where it starts and
/// how much address space it holds. None when the heap is the system's.
pub fn current_range() -> Option<(usize, usize)> {
    let arena = IMAGE_ARENA.published().or_else(|| FIRST_ARENA.published());
    if active() { arena.map(|arena| (arena.base, arena.reserve)) } else { None }
}

/// Where the arena's bytes are: the span handed out from its start
/// (`used`), and of that span the free small blocks (`small_free`, by
/// class in `classes`), the uncarved rest of the current slabs
/// (`slab_rest`) and the free runs, whose pages are kept (`runs_kept`) or
/// went back to the system (`runs_released`); and the pages above the top
/// that may still be resident (`above_top`). Both arenas of a process
/// that adopted an image count.
#[derive(Clone, Debug, Default)]
pub struct Census {
    pub used: usize,
    pub small_free: usize,
    pub slab_rest: usize,
    pub runs_kept: usize,
    pub runs_released: usize,
    pub above_top: usize,
    pub classes: Vec<(usize, usize)>,
}
