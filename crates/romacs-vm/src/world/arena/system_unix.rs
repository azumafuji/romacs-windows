//! What an arena asks of Linux: the reservation it starts in, the file
//! behind a builder's, the pages it gives back, and the image it adopts.
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use super::loaded::executable;
use super::map::{ALIGN, BUILD, FIRST, WINDOW};
use std::alloc::System;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

/// Who serves a process whose arena could not start.
pub(super) const FALLBACK: System = System;

/// The most an arena reserves. Pages are committed only as they are
/// touched; under an address-space limit an arena reserves a quarter of it,
/// as a process may hold two (`adopt`).
pub(super) const RESERVE: usize = 1 << 37;

/// Whether the range at AT, LEN bytes, is within this process's
/// reservation of the window (`map::reserve_window`).
pub fn reserved(at: usize, len: usize) -> bool {
    state();
    map::within_reservation(at, len)
}

/// Reserve a fresh range at a random address in the window: a builder's
/// in BUILD, where images are made, any other process's first arena in
/// FIRST.
pub(super) fn start(locked: &mut Locked) -> u8 {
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
        // HOST(rustix::query, pure): the world allocator picks a random arena address at its first
        // allocation; no Lisp value depends on it
        if rustix::rand::getrandom(&mut random, rustix::rand::GetRandomFlags::empty()) != Ok(random.len()) {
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
/// none: a builder without one cannot publish (`write_image`). The path is
/// a C string, so the open allocates nothing.
fn backing_file(reserve: usize) -> Option<OwnedFd> {
    let flags = rustix::fs::OFlags::TMPFILE | rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CLOEXEC;
    // HOST(rustix::file, pure): in-process memory: a builder backs its arena with an unlinked memory file
    // at its first allocation, before host.rs can run, which no other process sees; no Lisp value depends on it
    let fd = rustix::fs::open(c"/dev/shm", flags, rustix::fs::Mode::from_raw_mode(0o600)).ok()?;
    // HOST(rustix::file, pure): in-process memory: sizing the arena's unlinked memory file, which no
    // other process sees; no Lisp value depends on it
    rustix::fs::ftruncate(&fd, reserve as u64).ok()?;
    Some(fd)
}

/// Give the pages from AT, LEN bytes, back to the system. Their content is
/// the allocator's no longer: memory below the zero mark is zeroed when a
/// zeroed block is asked for.
pub(super) fn release(words: Words, at: usize, len: usize) {
    words.check(at, len);
    if let Some(backing) = BACKING.get().filter(|_| in_backing(at)) {
        let offset = (at - words.start) as u64;
        let punch = rustix::fs::FallocateFlags::PUNCH_HOLE | rustix::fs::FallocateFlags::KEEP_SIZE;
        // HOST(pure): in-process memory: punches holes in the arena's unlinked backing file, which no other process sees
        let _ = rustix::fs::fallocate(backing, punch, offset, len as u64);
    } else {
        // UNSAFE(madvise on memory this module maps has no safe wrapper: rustix's is unsafe)
        // SAFETY: the LEN bytes from AT are free pages of the arena
        // (`check`, and the free-list code's invariant), which nothing reads.
        unsafe { libc::madvise(at as *mut libc::c_void, len, libc::MADV_DONTNEED) };
    }
}

/// Whether AT is in the arena the backing file maps: a builder's only one.
fn in_backing(at: usize) -> bool {
    IMAGE_ARENA.get().is_none() && FIRST_ARENA.holds(at)
}

/// How much address space an arena of this process reserves: RESERVE, or
/// a GiB-aligned quarter of the address-space limit, when that is at least
/// a GiB.
pub(super) fn reserve() -> Option<usize> {
    let Ok(Some(limit)) = address_space_limit() else { return Some(RESERVE) };
    let quarter = (usize::try_from(limit).unwrap_or(usize::MAX) / 4).min(RESERVE) / ALIGN * ALIGN;
    (quarter >= ALIGN).then_some(quarter)
}

/// The process's address-space limit (`RLIMIT_AS`), None for none; an
/// error when the query is refused (a syscall filter may refuse it).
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

/// FILE's image mapped where it was made (`map_image_fd`).
pub(super) fn map_image(file: &std::fs::File) -> Option<Restore> {
    map_image_fd(file.as_fd())
}

/// The key of the image FILE names, read from its header before anything of
/// it is mapped: None when it is no image of this format.
pub fn image_key(file: &std::fs::File) -> Option<[u8; 32]> {
    let mut bytes = [0u8; size_of::<Header>()];
    // HOST(pure): reads an image or arena file, a regular file
    let read = rustix::io::pread(file.as_fd(), &mut bytes, 0).ok()?;
    let image: Header = bytemuck::pod_read_unaligned(bytes.get(..read).filter(|read| read.len() == bytes.len())?);
    (image.magic == MAGIC).then_some(image.image.key)
}

/// FD's image mapped where it was made, as `adopt` says; None when another
/// thread adopted one first, whose outcome stays said.
fn map_image_fd(fd: BorrowedFd<'_>) -> Option<Restore> {
    let mut bytes = [0u8; size_of::<Header>()];
    // HOST(pure): reads an image or arena file, a regular file
    let read = rustix::io::pread(fd, &mut bytes, 0);
    // HOST(rustix::file, pure): the world allocator checks an image is whole before it adopts it; the
    // launcher checked that image
    let stat = rustix::fs::fstat(fd);
    let (Ok(read), Ok(stat)) = (read, stat) else { return Some(Restore::Unreadable) };
    if read != bytes.len() {
        return Some(Restore::Unreadable);
    }
    let image: Header = bytemuck::pod_read_unaligned(&bytes);
    let (base, len) = (image.base, image.image.len);
    // A truncated or extended file is no image: mapped, it would fault.
    if image.magic != MAGIC || len == 0 || len % PAGE != 0 || stat.st_size as usize != len
        || base % ALIGN != 0 || base < WINDOW.0 || base.saturating_add(len) > WINDOW.1 || !(base..=base + len).contains(&image.top)
    {
        return Some(Restore::Format);
    }
    let reserve = match reserve() {
        Some(reserve) if len < reserve && base + reserve <= WINDOW.1 => reserve,
        _ => return Some(refuse(3, 0, false)),
    };
    // From here to publication under the lock: a thread adopting at the
    // same time finds the image published, never a placement that
    // replaces it. Nothing below allocates.
    let mut locked = Locked::take();
    if IMAGE_ARENA.get().is_some() {
        return None;
    }
    // Over the reservation, unless the range reaches this process's first
    // arena (an image made under another address-space limit could): then
    // only where nothing is, which refuses it (`map::place`). What a
    // failure leaves is given up: only what this module mapped, never what
    // refused it, which the launch's source boot may be using.
    let place = map::place(base, reserve);
    let mapped = match map::map(&place, base, len, &map::Of::File { fd, shared: false }) {
        Ok(mapped) => mapped,
        Err(refused) => return Some(refuse(4, refused.errno, refused.over_reservation)),
    };
    match map::map(&place, base + len, reserve - len, &map::Of::Memory) {
        Ok(rest) => rest.keep(),
        Err(refused) => {
            mapped.undo();
            return Some(refuse(5, refused.errno, refused.over_reservation));
        }
    }
    // The kernel reads the file ahead while the process starts.
    mapped.will_need();
    mapped.keep();
    IMAGE_ARENA.publish(base, reserve);
    if let Some(mut heap) = locked.heap(&IMAGE_ARENA) {
        // This process's reservation, not the builder's.
        heap.reserve = reserve;
    }
    ROUTE.fetch_or(ADOPTED, Ordering::Release);
    drop(locked);
    GUARD.store(guard_executable(image.image.executable) as u8, Ordering::Release);
    start_heap_file(reserve);
    Some(Restore::Mapped)
}

/// With `ROMACS_HEAP_FILE=1`, start the file heap, LEN bytes as an arena
/// has, for the calling thread: the one that adopted the image, which runs
/// the VM.
fn start_heap_file(len: usize) {
    // HOST(std::env::var_os, pure): whether the file heap is asked for (ROMACS_HEAP_FILE), read once as
    // the image is adopted; not through host.rs, so that a process that asks for none records no
    // host read; no world holds it, and Lisp sees it only through romacs--arena-census
    if std::env::var_os("ROMACS_HEAP_FILE").is_some_and(|asked| asked == "1") {
        let _ = HEAP_FILE.set(file_heap::start(len));
    }
}

/// Reserve, inaccessible, the range the executable of the process that made
/// the image lay in at OLD (the same binary: the image's key binds it),
/// when nothing of this process lies there.
fn guard_executable(old: usize) -> Guard {
    let Some((_, span)) = executable() else { return Guard::Unknown };
    let (at, len) = (old + span.start, span.end - span.start);
    match map::map(&map::place(at, len), at, len, &map::Of::Nothing) {
        Ok(guard) => {
            guard.keep();
            Guard::Reserved
        }
        Err(_) => Guard::Taken,
    }
}

/// The kernel's page size, where it is larger than the arena's.
pub(super) fn kernel_page() -> usize {
    // HOST(rustix::query, pure): the kernel's page size, the unit a discard drops; read from the
    // auxiliary vector, it allocates nothing, and no Lisp value depends on it
    rustix::param::page_size().max(PAGE)
}

/// Whether a heap table may take its one large reservation (`table.rs`): not
/// where the heap is an image, nor under an address-space limit, which the
/// reservation would eat into.
pub fn may_reserve() -> bool {
    if heap_is_image() {
        return false;
    }
    matches!(address_space_limit(), Ok(None))
}

/// Give the system the whole pages in this exclusively borrowed spare
/// capacity. The pages come back zeroed, or as the arena file last held them.
pub(crate) fn release_spare<T>(spare: &mut [std::mem::MaybeUninit<T>]) {
    let base = spare.as_mut_ptr().cast::<u8>();
    let start = base.addr().next_multiple_of(PAGE);
    let end = (base.addr() + std::mem::size_of_val(spare)) / PAGE * PAGE;
    if end > start {
        // UNSAFE(madvise on memory has no safe wrapper: rustix's is unsafe)
        // SAFETY: the aligned range lies in the exclusive spare slice.
        unsafe { libc::madvise(base.with_addr(start).cast(), end - start, libc::MADV_DONTNEED) };
    }
}
