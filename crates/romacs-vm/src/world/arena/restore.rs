//! Validate and map the image a process adopts.
use super::loaded::executable;
use super::map::{self, ALIGN, WINDOW};
use super::{
    ADOPTED, ARENA, AsFd, BorrowedFd, Guard, Header, IMAGE_ARENA, ImageFields, Locked, MAGIC, ROUTE,
    Restore, reserve, state,
};
use romacs_allocator::file_heap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

/// How the image this process asked for fared (`Restore`).
static RESTORE: AtomicU8 = AtomicU8::new(Restore::None as u8);
/// What became of the builder's executable range in the adopting process
/// (`Guard`).
static GUARD: AtomicU8 = AtomicU8::new(Guard::None as u8);
/// What refused the image's range (`Restore::Map`): the step (an index in
/// STEPS) and the error; and whether the range was within the reservation.
static MAP_STEP: AtomicU8 = AtomicU8::new(0);
static MAP_ERRNO: AtomicI32 = AtomicI32::new(0);
static MAP_RESERVED: AtomicBool = AtomicBool::new(false);
const STEPS: [&str; 6] = ["", "no arena", "adopted already", "address-space limit", "image", "rest of the range"];

/// Whether the file heap this process asked for started (`start_heap_file`); unset when it asked for none.
static HEAP_FILE: std::sync::OnceLock<Result<(), file_heap::Refused>> = std::sync::OnceLock::new();

/// Allocate from the image in FILE from now on: map it where it was made,
/// over this process's reservation of the window, or where nothing is when
/// the window is not reserved (`place`), when it is a whole image of this
/// format. Once per process; the first arena keeps the blocks allocated
/// before. Refused, `map_failure` says at which step and why.
pub fn adopt(file: &std::fs::File) -> Restore {
    if state() != ARENA {
        return refuse(1, 0, false);
    }
    // The first image stays this process's: what became of it stays said.
    if IMAGE_ARENA.get().is_some() {
        return refuse(2, 0, false);
    }
    let Some(outcome) = map_image_fd(file.as_fd()) else { return refuse(2, 0, false) };
    // A failure is said only while no image is adopted: one adopted at the
    // same time by another thread keeps what became of it. Under the lock
    // its publication took, so the two cannot interleave.
    let locked = Locked::take();
    if outcome == Restore::Mapped || IMAGE_ARENA.get().is_none() {
        RESTORE.store(outcome as u8, Ordering::Release);
    }
    drop(locked);
    outcome
}

/// The image's range is refused at STEP (an index in STEPS) with ERRNO;
/// RESERVED says whether the range was within the reservation.
fn refuse(step: u8, errno: i32, reserved: bool) -> Restore {
    MAP_ERRNO.store(errno, Ordering::Relaxed);
    MAP_RESERVED.store(reserved, Ordering::Relaxed);
    MAP_STEP.store(step, Ordering::Release);
    Restore::Map
}

/// What refused the image's range, once `adopt` has (`Restore::Map`): the
/// step, the error number of the moment, 0 for none, and whether the range
/// was within this process's reservation of the window.
pub fn map_failure() -> Option<(&'static str, i32, bool)> {
    let step = MAP_STEP.load(Ordering::Acquire);
    (step != 0).then(|| (STEPS[step as usize], MAP_ERRNO.load(Ordering::Relaxed), MAP_RESERVED.load(Ordering::Relaxed)))
}

/// The key of the image FILE names, read from its header before anything of
/// it is mapped: None when it is no image of this format.
#[must_use]
pub fn image_key(file: &std::fs::File) -> Option<[u8; 32]> {
    let image = read_header(file.as_fd())?;
    (image.magic == MAGIC).then_some(image.image.key)
}

fn read_header(fd: BorrowedFd<'_>) -> Option<Header> {
    let mut bytes = [0u8; size_of::<Header>()];
    // HOST(pure): reads an image or arena file, a regular file
    let read = rustix::io::pread(fd, &mut bytes, 0).ok()?;
    (read == bytes.len()).then(|| bytemuck::pod_read_unaligned(&bytes))
}

/// A truncated or extended file is no image. Mapping it could fault.
fn fits(image: &Header, size: i64) -> bool {
    let (base, len) = (image.base, image.image.len);
    image.magic == MAGIC && len != 0 && len.is_multiple_of(map::os_page())
        && usize::try_from(size) == Ok(len) && base.is_multiple_of(ALIGN)
        && base >= WINDOW.0 && base.saturating_add(len) <= WINDOW.1
        && (base..=base + len).contains(&image.top)
}

/// FD's image mapped where it was made, as `adopt` says; None when another
/// thread adopted one first, whose outcome stays said.
fn map_image_fd(fd: BorrowedFd<'_>) -> Option<Restore> {
    let image = read_header(fd);
    // HOST(rustix::file, pure): the allocator checks the image is whole before it adopts it
    let stat = rustix::fs::fstat(fd);
    let (Some(image), Ok(stat)) = (image, stat) else { return Some(Restore::Unreadable) };
    if !fits(&image, stat.st_size) {
        return Some(Restore::Format);
    }
    let (base, len) = (image.base, image.image.len);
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

/// The file heap's counts, when this process asked for one
/// (`ROMACS_HEAP_FILE`) as it adopted its image; or why it was refused.
#[must_use]
pub fn heap_file() -> Option<Result<file_heap::Stats, file_heap::Refused>> {
    HEAP_FILE.get().map(|started| started.map(|()| file_heap::stats()))
}

/// What became of the builder's executable range (`Guard`).
pub fn executable_guard() -> Guard {
    match GUARD.load(Ordering::Acquire) {
        1 => Guard::Reserved,
        2 => Guard::Taken,
        3 => Guard::Unknown,
        _ => Guard::None,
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

/// How the image this process adopted fared.
pub fn restore_outcome() -> Restore {
    match RESTORE.load(Ordering::Acquire) {
        1 => Restore::Mapped,
        2 => Restore::Unreadable,
        3 => Restore::Format,
        4 => Restore::Map,
        _ => Restore::None,
    }
}

/// The fields of the image this process mapped.
#[must_use]
pub fn mapped_image() -> Option<ImageFields> {
    if restore_outcome() != Restore::Mapped {
        return None;
    }
    Locked::take().heap(&IMAGE_ARENA).map(|heap| heap.image)
}

#[test]
fn an_image_must_fill_its_file_and_fit_its_address_window() {
    use bytemuck::Zeroable;
    let mut header = Header::zeroed();
    header.magic = MAGIC;
    header.base = WINDOW.0;
    header.image.len = map::os_page();
    header.top = header.base + header.image.len;
    let size = i64::try_from(header.image.len).unwrap();
    assert!(fits(&header, size));
    for wrong in [-1, 0, size - 1, size + 1, i64::MAX] {
        assert!(!fits(&header, wrong));
    }
    header.top += 1;
    assert!(!fits(&header, size));
    header.base = usize::MAX - ALIGN + 1;
    header.top = header.base;
    assert!(!fits(&header, size));
}
