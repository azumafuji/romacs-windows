//! The wait registry: what Linux gets from the descriptor table and poll(2),
//! for the sources Romacs's processes have on Windows.
//!
//! | Here | Linux |
//! |---|---|
//! | one registry a process, made on first use | the process's descriptor table |
//! | a [`SourceKey`]: slot and generation, never reused | a descriptor (`RawFd`) |
//! | [`poll`]: each key's level now, waiting until one is set or the time is up | `poll_sources` over poll(2) |
//! | [`read`]: bytes, 0 at the end, "would block" only while the pipe is empty | a nonblocking `read(2)` |
//! | [`write`]: bytes taken, 0 while a write is in flight | a nonblocking `write(2)` |
//! | a process source, readable once the child exited | the pidfd |
//! | a null source: always writable, reads its end | `/dev/null` |
//! | a wake source: readable once woken, until read | `ProcessWatch`'s private socket pair |
//! | [`close`]: a write in flight still finishes | `close(2)`, which keeps bytes written |
//! | [`abort`]: whatever is in flight is cancelled | the kill paths |
//!
//! One reactor thread takes completions from a completion port and turns
//! each into its source's level under the lock; [`poll`] waits on those
//! levels, so any thread may wait, as any may call poll(2). The reactor runs
//! no Lisp and decides nothing for Lisp: it is the kernel's counterpart, not
//! a scheduler.
//!
//! Each overlapped operation's `OVERLAPPED` and buffer are the registry's
//! from the call until its completion is dequeued, whatever becomes of its
//! source: a cancelled one, or one [`read`] took early, waits in `draining`;
//! a closed writer's in `lingering`, with its handle. Every completion
//! carries its key, so one whose generation no longer holds its slot is
//! stale and only frees its memory: a reused handle value never misleads it.
//! The pipes are byte mode, so a read finishes with whatever has come and a
//! failed call queues no completion.
use crate::subprocess::endpoint::{BROKEN, INVALID, READABLE, WRITABLE};
use romacs_core::turn::SourceKey;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, CreateIoCompletionPort, GetOverlappedResult, GetQueuedCompletionStatusEx, OVERLAPPED, OVERLAPPED_ENTRY, PostQueuedCompletionStatus};
use windows_sys::Win32::System::Threading::{INFINITE, RegisterWaitForSingleObject, UnregisterWaitEx, WT_EXECUTEONLYONCE};

const CK_IO: usize = 1;
const CK_EXIT: usize = 2;
const CK_STOP: usize = 3;
pub(super) const CK_SOCKET: usize = 4;
/// The bytes read ahead a pipe: one operation, as a pipe buffer holds.
const READ_AHEAD: u32 = 64 * 1024;
/// The bytes one write takes at most.
const WRITE_CHUNK: u32 = 64 * 1024;
/// The Windows errors the registry reads, as `io::Error` numbers them.
const BROKEN_PIPE: i32 = ERROR_BROKEN_PIPE.cast_signed();
const IO_PENDING: i32 = ERROR_IO_PENDING.cast_signed();
const IO_INCOMPLETE: i32 = ERROR_IO_INCOMPLETE.cast_signed();
const TIMED_OUT: i32 = WAIT_TIMEOUT.cast_signed();

/// One overlapped operation: its OVERLAPPED first, so a completion's pointer
/// is the operation's.
#[repr(C)]
struct Op {
    overlapped: OVERLAPPED,
    key: SourceKey,
    buf: Vec<u8>,
}

/// An operation in flight, the registry's; the kernel writes into it until
/// its completion is dequeued.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Pending(*mut Op);
// UNSAFE(a raw pointer is not Send; the kernel writes the operation, so no Rust owner type can hold it meanwhile)
// SAFETY: the pointer is dereferenced only under the registry's lock, or by
// the reactor once the kernel is done with it.
unsafe impl Send for Pending {}

/// What a process source's wait callback is given: where to post, which key.
struct Watch {
    port: usize,
    key: SourceKey,
    /// Set when the callback could not post the exit (out of memory): the
    /// exit is then read from the process handle (`exit_seen`).
    lost: std::sync::atomic::AtomicBool,
}

/// What a read pipe has said: nothing final yet, its end, or a failure.
#[derive(Clone, Copy)]
enum Reading {
    Open,
    Ended,
    Failed(i32),
}

enum Source {
    Reader { handle: OwnedHandle, ahead: Vec<u8>, reading: Reading, pending: Option<Pending> },
    Writer { handle: OwnedHandle, pending: Option<Pending>, broken: Option<i32> },
    Process { process: OwnedHandle, wait: usize, watch: *mut Watch, exited: bool },
    Socket(Arc<super::socket::Entry>),
    Wake { woken: bool },
    Null,
}
// UNSAFE(the Watch pointer is a raw pointer, which is not Send)
// SAFETY: the Watch is the registry's until UnregisterWaitEx returned, and
// only its callback reads it, which posts and touches nothing else.
unsafe impl Send for Source {}

struct Slot {
    generation: u32,
    source: Option<Source>,
}

struct Inner {
    slots: Vec<Slot>,
    free: Vec<u32>,
    /// Operations whose completion only frees them: cancelled, or taken by
    /// `read` before the reactor dequeued them.
    draining: HashSet<usize>,
    /// Writes of closed sources still in flight, with the handle that
    /// closes once each finishes.
    lingering: HashMap<usize, OwnedHandle>,
    /// Set when completions can no longer be taken: the port failed, the
    /// reactor panicked, or a thread panicked under the lock. Every wait then
    /// answers BROKEN at once, as the select's `POLL_FAILED`.
    failed: bool,
    sockets: HashMap<u64, Weak<super::socket::Entry>>,
    next_socket: u64,
}

struct Shared {
    port: usize,
    // CELL(Plain)
    inner: Mutex<Inner>,
    changed: Condvar,
}

struct Registry {
    // CELL(Plain)
    shared: Arc<Shared>,
    /// A test's registry joins its reactor; the process's lives as long as
    /// the process.
    #[cfg(test)]
    reactor: Option<std::thread::JoinHandle<()>>,
}

/// The process's registry, made on first use; its failure to start, kept.
static REGISTRY: OnceLock<Result<Registry, String>> = OnceLock::new();

/// The registry, made now if this is its first use.
fn registry() -> io::Result<&'static Registry> {
    match REGISTRY.get_or_init(|| Registry::new().map_err(|error| error.to_string())) {
        Ok(registry) => Ok(registry),
        Err(text) => Err(io::Error::other(format!("Waiting for processes could not start: {text}"))),
    }
}

/// The lock, never a panic: one a panicking thread left marks the registry
/// failed.
fn lock(shared: &Shared) -> MutexGuard<'_, Inner> {
    shared.inner.lock().unwrap_or_else(|poisoned| {
        let mut inner = poisoned.into_inner();
        inner.failed = true;
        inner
    })
}

fn would_block() -> io::Error {
    crate::host::c_error(libc::EAGAIN)
}

fn gone() -> io::Error {
    crate::host::c_error(libc::EBADF)
}

impl Registry {
    fn new() -> io::Result<Self> {
        // UNSAFE(std and the locked crates share no completion port: polling's is private to it)
        // SAFETY: a new completion port, owned by Shared until the registry drops.
        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        if port.is_null() { return Err(io::Error::last_os_error()); }
        let inner = Inner {
            slots: Vec::new(), free: Vec::new(), draining: HashSet::new(),
            lingering: HashMap::new(), failed: false, sockets: HashMap::new(), next_socket: 1,
        };
        let shared = Arc::new(Shared { port: port as usize, inner: Mutex::new(inner), changed: Condvar::new() });
        let theirs = Arc::clone(&shared);
        let started = std::thread::Builder::new().name("wait-registry".into()).spawn(move || {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reactor(&theirs))).is_err() {
                lock(&theirs).failed = true;
                theirs.changed.notify_all();
            }
        });
        match started {
            Ok(reactor) => {
                #[cfg(not(test))]
                drop(reactor);
                Ok(Self { shared, #[cfg(test)] reactor: Some(reactor) })
            }
            Err(error) => {
                // UNSAFE(std and the locked crates share no completion port: polling's is private to it)
                // SAFETY: the port made above; no thread and no handle uses it.
                unsafe { CloseHandle(port) };
                Err(error)
            }
        }
    }

    /// SOURCE in a free slot, under that slot's generation; an error once
    /// every slot a key can name is taken or retired.
    fn insert(inner: &mut Inner, source: Source) -> io::Result<SourceKey> {
        let slot = if let Some(slot) = inner.free.pop() { slot } else {
            let slot = u32::try_from(inner.slots.len()).ok().filter(|&s| SourceKey::new(s, 1).is_some())
                .ok_or_else(|| io::Error::other("No wait source is left"))?;
            inner.slots.push(Slot { generation: 1, source: None });
            slot
        };
        let entry = &mut inner.slots[slot as usize];
        entry.source = Some(source);
        SourceKey::new(slot, entry.generation).ok_or_else(|| io::Error::other("No wait source is left"))
    }

    /// Associate the overlapped HANDLE with the port: its operations'
    /// completions come there.
    fn associate(&self, handle: &OwnedHandle) -> io::Result<()> {
        // UNSAFE(std and the locked crates share no completion port: polling's is private to it)
        // SAFETY: an open overlapped handle and the registry's port.
        if unsafe { CreateIoCompletionPort(handle.as_raw_handle(), self.shared.port as HANDLE, CK_IO, 0) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn add(&self, source: Source) -> io::Result<SourceKey> {
        let mut inner = lock(&self.shared);
        let key = Self::insert(&mut inner, source)?;
        start_read(&mut inner, key);
        Ok(key)
    }

    /// PROCESS, readable once it exited: a thread-pool wait posts its exit.
    fn add_process(&self, process: OwnedHandle) -> io::Result<SourceKey> {
        let mut inner = lock(&self.shared);
        let key = Self::insert(&mut inner, Source::Null)?;
        let watch = Box::into_raw(Box::new(Watch { port: self.shared.port, key, lost: std::sync::atomic::AtomicBool::new(false) }));
        let mut wait: HANDLE = std::ptr::null_mut();
        // UNSAFE(std has no thread-pool wait on a handle)
        // SAFETY: WATCH lives until UnregisterWaitEx (in `end`) returned; the
        // callback only posts a packet.
        let ok = unsafe { RegisterWaitForSingleObject(&raw mut wait, process.as_raw_handle(), Some(exited), watch.cast(), INFINITE, WT_EXECUTEONLYONCE) };
        if ok == 0 {
            let error = io::Error::last_os_error();
            // UNSAFE(a thread-pool wait's context is shared with its callback until the wait is unregistered, which no owner type expresses)
            // SAFETY: never registered: the box is still ours alone.
            drop(unsafe { Box::from_raw(watch) });
            retire(&mut inner, key);
            return Err(error);
        }
        inner.slots[key.slot() as usize].source = Some(Source::Process { process, wait: wait as usize, watch, exited: false });
        Ok(key)
    }

    /// Each of KEYS's events, as asked, until one has any or MILLIS pass
    /// (-1: no end). Never before the time.
    fn poll(&self, keys: &[(SourceKey, i16)], millis: i32) -> Vec<i16> {
        let deadline = u64::try_from(millis).ok().map(|ms| Instant::now() + Duration::from_millis(ms));
        let mut inner = lock(&self.shared);
        loop {
            let answer: Vec<i16> = keys.iter().map(|&(key, asked)| events(&mut inner, key, asked)).collect();
            if answer.iter().any(|&event| event != 0) { return answer; }
            let changed = &self.shared.changed;
            inner = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline { return answer; }
                    changed.wait_timeout(inner, deadline - now).map_or_else(|poisoned| poisoned.into_inner().0, |woken| woken.0)
                }
                None => changed.wait(inner).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// Bytes for KEY's reader; see [`read`].
    fn read(&self, key: SourceKey, out: &mut [u8]) -> io::Result<usize> {
        let mut inner = lock(&self.shared);
        match source(&mut inner, key) {
            None => return Err(gone()),
            Some(Source::Null) => return Ok(0),
            Some(Source::Socket(entry)) => {
                let entry = Arc::clone(entry);
                drop(inner);
                return entry.recv(out);
            }
            Some(Source::Wake { woken }) => {
                if !*woken { return Err(would_block()); }
                *woken = false;
                return Ok(1);
            }
            Some(Source::Reader { .. }) => {}
            Some(_) => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
        }
        // Take a finished read, start the next, and take it if it finished
        // at once, while each gives no bytes (a writer's empty write is no
        // end): only a read still in flight answers "would block".
        for _ in 0..16 {
            let Some(Source::Reader { ahead, reading, pending, .. }) = source(&mut inner, key) else { return Err(gone()) };
            if !ahead.is_empty() {
                let n = out.len().min(ahead.len());
                out[..n].copy_from_slice(&ahead[..n]);
                ahead.drain(..n);
                start_read(&mut inner, key);
                return Ok(n);
            }
            match *reading {
                Reading::Ended => return Ok(0),
                Reading::Failed(code) => return Err(io::Error::from_raw_os_error(code)),
                Reading::Open => {}
            }
            if pending.is_none() {
                start_read(&mut inner, key);
            } else if !take_finished(&mut inner, key) {
                return Err(would_block());
            }
        }
        Err(would_block())
    }

    /// DATA handed to KEY's writer; see [`write`].
    fn write(&self, key: SourceKey, data: &[u8]) -> io::Result<usize> {
        let mut inner = lock(&self.shared);
        let (handle, pending, broken) = match source(&mut inner, key) {
            None => return Err(gone()),
            Some(Source::Null) => return Ok(data.len()),
            Some(Source::Socket(entry)) => {
                let entry = Arc::clone(entry);
                drop(inner);
                return entry.send(data);
            }
            Some(Source::Wake { woken }) => {
                if !data.is_empty() {
                    *woken = true;
                    drop(inner);
                    self.shared.changed.notify_all();
                }
                return Ok(data.len());
            }
            Some(Source::Writer { handle, pending, broken }) => (handle, pending, broken),
            Some(_) => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
        };
        if let Some(code) = *broken { return Err(io::Error::from_raw_os_error(code)); }
        if pending.is_some() || data.is_empty() { return Ok(0); }
        let len = u32::try_from(data.len()).map_or(WRITE_CHUNK, |len| len.min(WRITE_CHUNK));
        let n = len as usize;
        let op = Box::into_raw(Box::new(Op { overlapped: OVERLAPPED::default(), key, buf: data[..n].to_vec() }));
        // UNSAFE(std and the locked crates give no overlapped I/O on pipes: miow's is unsafe too, polling's port is private)
        // SAFETY: OP and its buffer stay alive, the registry's, until its
        // completion is dequeued.
        let ok = unsafe { WriteFile(handle.as_raw_handle(), (*op).buf.as_ptr(), len, std::ptr::null_mut(), &raw mut (*op).overlapped) };
        let error = io::Error::last_os_error();
        if ok == 0 && error.raw_os_error() != Some(IO_PENDING) {
            // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
            // SAFETY: the call failed with an error status, so no completion
            // will come and OP is still ours alone.
            drop(unsafe { Box::from_raw(op) });
            *broken = error.raw_os_error();
            return Err(error);
        }
        *pending = Some(Pending(op));
        Ok(n)
    }

    /// KEY's source ended; a kill's end (`cancel_writes`) cancels its write
    /// too: see [`close`] and [`abort`].
    fn end(&self, key: SourceKey, cancel_writes: bool) {
        let unregister = {
            let mut inner = lock(&self.shared);
            let Some(slot) = inner.slots.get_mut(key.slot() as usize).filter(|s| s.generation == key.generation()) else { return };
            let taken = slot.source.take();
            retire(&mut inner, key);
            let unregister = match taken {
                Some(Source::Writer { handle, pending: Some(Pending(op)), .. }) if !cancel_writes => {
                    inner.lingering.insert(op as usize, handle);
                    None
                }
                Some(Source::Reader { handle, pending, .. } | Source::Writer { handle, pending, .. }) => {
                    cancel(&mut inner, &handle, pending);
                    None
                }
                Some(Source::Process { process, wait, watch, .. }) => Some((process, wait, watch)),
                Some(Source::Socket(entry)) => {
                    self.shared.changed.notify_all();
                    drop(inner);
                    drop(entry);
                    return;
                }
                _ => None,
            };
            self.shared.changed.notify_all();
            unregister
        };
        if let Some((process, wait, watch)) = unregister {
            // A handle a registered wait still waits on is never closed.
            if !unregister_wait(&self.shared, wait, watch) { std::mem::forget(process); }
        }
    }
}

/// Unregister a process wait, outside the lock: its callback takes none.
/// False when Windows refused, and a callback may still run: then neither
/// its `Watch` nor the process handle it waits on is ever released.
fn unregister_wait(shared: &Shared, wait: usize, watch: *mut Watch) -> bool {
    // UNSAFE(std has no thread-pool wait on a handle)
    // SAFETY: INVALID_HANDLE_VALUE makes UnregisterWaitEx wait for a running
    // callback, which posts and returns.
    if unsafe { UnregisterWaitEx(wait as HANDLE, INVALID_HANDLE_VALUE) } == 0 {
        // A callback may still run: its Watch is never freed. A failure the
        // documentation does not foresee, kept to one small allocation.
        lock(shared).failed = true;
        shared.changed.notify_all();
        false
    } else {
        // UNSAFE(a thread-pool wait's context is shared with its callback until the wait is unregistered, which no owner type expresses)
        // SAFETY: no callback runs any more; the box is ours alone.
        drop(unsafe { Box::from_raw(watch) });
        true
    }
}

/// The source KEY names, if its generation still holds the slot.
fn source(inner: &mut Inner, key: SourceKey) -> Option<&mut Source> {
    inner.slots.get_mut(key.slot() as usize).filter(|s| s.generation == key.generation()).and_then(|s| s.source.as_mut())
}

/// Move KEY's slot to its next generation, free; the last generation's slot
/// is retired, so no old key comes to name another source.
fn retire(inner: &mut Inner, key: SourceKey) {
    let slot = &mut inner.slots[key.slot() as usize];
    slot.source = None;
    if let Some(next) = key.next() {
        slot.generation = next.generation();
        inner.free.push(key.slot());
    }
}

/// Cancel PENDING on HANDLE, keeping its memory until its completion.
fn cancel(inner: &mut Inner, handle: &OwnedHandle, pending: Option<Pending>) {
    if let Some(Pending(op)) = pending {
        // UNSAFE(std and the locked crates give no overlapped I/O on pipes: miow's is unsafe too, polling's port is private)
        // SAFETY: OP is in flight on HANDLE, named by a raw pointer as the
        // kernel may be writing it; a cancel of a finished one does nothing.
        unsafe { CancelIoEx(handle.as_raw_handle(), &raw const (*op).overlapped) };
        inner.draining.insert(op as usize);
    }
}

/// KEY's events now, of those ASKED, with BROKEN always.
fn events(inner: &mut Inner, key: SourceKey, asked: i16) -> i16 {
    if inner.failed { return BROKEN; }
    match source(inner, key) {
        None => INVALID,
        Some(Source::Reader { ahead, reading, .. }) => {
            let readable = if ahead.is_empty() { 0 } else { READABLE };
            let broken = if matches!(reading, Reading::Open) { 0 } else { BROKEN };
            (readable | broken) & (asked | BROKEN)
        }
        Some(Source::Writer { pending, broken, .. }) => {
            if broken.is_some() { BROKEN } else if pending.is_none() { WRITABLE & asked } else { 0 }
        }
        Some(Source::Process { exited, .. }) => if *exited { READABLE & asked } else { 0 },
        Some(Source::Socket(entry)) => entry.poll_events(asked),
        Some(Source::Wake { woken }) => if *woken { READABLE & asked } else { 0 },
        Some(Source::Null) => WRITABLE & asked,
    }
}

/// Start KEY's next read ahead, when its buffer is empty, none is in flight
/// and the data has not ended.
fn start_read(inner: &mut Inner, key: SourceKey) {
    let Some(Source::Reader { handle, ahead, reading, pending }) = source(inner, key) else { return };
    if !ahead.is_empty() || !matches!(reading, Reading::Open) || pending.is_some() { return; }
    let op = Box::into_raw(Box::new(Op { overlapped: OVERLAPPED::default(), key, buf: vec![0; READ_AHEAD as usize] }));
    // UNSAFE(std and the locked crates give no overlapped I/O on pipes: miow's is unsafe too, polling's port is private)
    // SAFETY: OP and its buffer stay alive, the registry's, until the
    // completion is dequeued.
    let ok = unsafe { ReadFile(handle.as_raw_handle(), (*op).buf.as_mut_ptr(), READ_AHEAD, std::ptr::null_mut(), &raw mut (*op).overlapped) };
    let code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    if ok == 0 && code != IO_PENDING {
        // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
        // SAFETY: failed with an error status: no completion will come.
        drop(unsafe { Box::from_raw(op) });
        *reading = if code == BROKEN_PIPE { Reading::Ended } else { Reading::Failed(code) };
        return;
    }
    *pending = Some(Pending(op));
}

/// Take KEY's read in flight if the kernel finished it, before the reactor
/// dequeued its completion: its bytes into the read-ahead, or the end, or
/// the failure. False while it is still in flight. Its completion then only
/// frees it.
fn take_finished(inner: &mut Inner, key: SourceKey) -> bool {
    let Some(Source::Reader { handle, ahead, reading, pending }) = source(inner, key) else { return false };
    let Some(Pending(op)) = *pending else { return false };
    match result(handle, op) {
        Err(IO_INCOMPLETE) => return false,
        Err(BROKEN_PIPE) => *reading = Reading::Ended,
        Err(code) => *reading = Reading::Failed(code),
        // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
        // SAFETY: finished: the kernel no longer writes the buffer, which
        // lives until the completion frees it.
        Ok(bytes) => ahead.extend_from_slice(unsafe { &(&(*op).buf)[..bytes] }),
    }
    *pending = None;
    inner.draining.insert(op as usize);
    true
}

/// OP's outcome on HANDLE, without waiting: its bytes, or the Windows error
/// (`ERROR_IO_INCOMPLETE` while it is in flight).
fn result(handle: &OwnedHandle, op: *mut Op) -> Result<usize, i32> {
    let mut bytes = 0u32;
    // UNSAFE(std and the locked crates give no overlapped I/O on pipes: miow's is unsafe too, polling's port is private)
    // SAFETY: OP was started on HANDLE and is alive; with bWait FALSE the
    // call only reads its status and count.
    let ok = unsafe { GetOverlappedResult(handle.as_raw_handle(), &raw const (*op).overlapped, &raw mut bytes, 0) };
    if ok == 0 { Err(io::Error::last_os_error().raw_os_error().unwrap_or(0)) } else { Ok(bytes as usize) }
}

/// Whether process source KEY has exited, as the reactor saw it: from its
/// exit packet, which the port gives after every completion queued before
/// it, so a child's last output is read ahead by then. None when KEY names no
/// live process source, the registry failed, or the exit could not be
/// posted: then the process handle answers.
pub(super) fn exit_seen(key: SourceKey) -> Option<bool> {
    let Some(Ok(registry)) = REGISTRY.get() else { return None };
    let mut inner = lock(&registry.shared);
    if inner.failed { return None; }
    match source(&mut inner, key) {
        Some(Source::Process { exited: true, .. }) => Some(true),
        Some(Source::Process { watch, .. }) => {
            // UNSAFE(a thread-pool wait's context is shared with its callback until the wait is unregistered, which no owner type expresses)
            // SAFETY: the source holds it, under the lock, and it is freed only
            // after the source is taken out and its wait unregistered.
            let lost = unsafe { &**watch }.lost.load(std::sync::atomic::Ordering::Acquire);
            if lost { None } else { Some(false) }
        }
        _ => None,
    }
}

/// The thread-pool callback of a process source: post its exit to the port.
// UNSAFE(std has no thread-pool wait on a handle)
// SAFETY: the system calls it with the context `add_process` registered.
unsafe extern "system" fn exited(context: *mut core::ffi::c_void, _: bool) {
    // UNSAFE(std has no thread-pool wait on a handle)
    // SAFETY: CONTEXT is the Watch registered with this wait, alive until
    // UnregisterWaitEx returned.
    let watch = unsafe { &*context.cast::<Watch>() };
    // UNSAFE(std and the locked crates share no completion port: polling's is private to it)
    // SAFETY: the registry's port; slot and generation travel in the packet's
    // count and pointer fields, which nothing dereferences.
    let posted = unsafe { PostQueuedCompletionStatus(watch.port as HANDLE, watch.key.slot(), CK_EXIT, watch.key.generation() as usize as *const OVERLAPPED) } != 0;
    if !posted { watch.lost.store(true, std::sync::atomic::Ordering::Release); }
}

/// The reactor's loop: completions into levels, until it is stopped or the
/// port fails.
fn reactor(shared: &Shared) {
    let mut entries = [OVERLAPPED_ENTRY::default(); 64];
    let mut stopping = false;
    loop {
        let mut n = 0u32;
        // After its stop, a test's registry waits at most 5 s for what is in flight.
        let millis = if stopping { 5_000 } else { INFINITE };
        // UNSAFE(std and the locked crates share no completion port: polling's is private to it)
        // SAFETY: the registry's port and a buffer of 64 entries to fill.
        let ok = unsafe { GetQueuedCompletionStatusEx(shared.port as HANDLE, entries.as_mut_ptr(), 64, &raw mut n, millis, 0) };
        let code = if ok == 0 { io::Error::last_os_error().raw_os_error().unwrap_or(0) } else { 0 };
        let mut inner = lock(shared);
        if ok == 0 {
            // Only a stopping registry times out; any other failure ends the
            // service, and every wait answers BROKEN rather than sleep.
            if !(stopping && code == TIMED_OUT) { inner.failed = true; }
            shared.changed.notify_all();
            return;
        }
        for entry in &entries[..n as usize] {
            match entry.lpCompletionKey {
                CK_STOP => stopping = true,
                CK_EXIT => process_exited(&mut inner, entry),
                CK_SOCKET => socket_ready(&mut inner, entry),
                CK_IO => complete(&mut inner, entry.lpOverlapped.cast::<Op>()),
                _ => {}
            }
        }
        shared.changed.notify_all();
        if stopping && inner.draining.is_empty() && inner.lingering.is_empty() { return; }
    }
}

/// A process source's exit packet: its source is readable now, unless the
/// key went meanwhile.
fn process_exited(inner: &mut Inner, entry: &OVERLAPPED_ENTRY) {
    let generation = u32::try_from(entry.lpOverlapped as usize).ok();
    let Some(key) = generation.and_then(|generation| SourceKey::new(entry.dwNumberOfBytesTransferred, generation)) else { return };
    if let Some(Source::Process { exited, .. }) = source(inner, key) { *exited = true; }
}

fn socket_ready(inner: &mut Inner, entry: &OVERLAPPED_ENTRY) {
    let id = u64::from(entry.dwNumberOfBytesTransferred) | ((entry.lpOverlapped as u64) << 32);
    if let Some(socket) = inner.sockets.get(&id).and_then(Weak::upgrade) { socket.drain_events(); } else { inner.sockets.remove(&id); }
}

pub(super) fn next_socket_slot() -> io::Result<(usize, u64)> {
    let registry = registry()?;
    let mut inner = lock(&registry.shared);
    let id = inner.next_socket;
    inner.next_socket += 1;
    Ok((registry.shared.port, id))
}

pub(super) fn insert_socket(id: u64, entry: Arc<super::socket::Entry>) -> io::Result<SourceKey> {
    let mut inner = lock(&registry()?.shared);
    inner.sockets.insert(id, Arc::downgrade(&entry));
    Registry::insert(&mut inner, Source::Socket(entry))
}

pub(super) fn socket_entry(key: SourceKey) -> Option<Arc<super::socket::Entry>> {
    let mut inner = lock(&REGISTRY.get()?.as_ref().ok()?.shared);
    match source(&mut inner, key) { Some(Source::Socket(entry)) => Some(Arc::clone(entry)), _ => None }
}

/// OP's completion: into its source's level while its key holds, else only
/// freed. Status and count come from `GetOverlappedResult` on the live
/// handle, never from the entry's reserved field.
fn complete(inner: &mut Inner, op: *mut Op) {
    if inner.draining.remove(&(op as usize)) {
        // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
        // SAFETY: cancelled or taken: the kernel is done with it now.
        drop(unsafe { Box::from_raw(op) });
        return;
    }
    if let Some(handle) = inner.lingering.remove(&(op as usize)) {
        // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
        // SAFETY: a closed source's write, finished: freed, then its handle closes.
        drop(unsafe { Box::from_raw(op) });
        drop(handle);
        return;
    }
    // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
    // SAFETY: the kernel is done with OP; its key says whose it was.
    let key = unsafe { (*op).key };
    match source(inner, key) {
        Some(Source::Reader { handle, ahead, reading, pending }) if *pending == Some(Pending(op)) => {
            *pending = None;
            let outcome = result(handle, op);
            // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
            // SAFETY: as above.
            let op = unsafe { Box::from_raw(op) };
            match outcome {
                Ok(bytes) => ahead.extend_from_slice(&op.buf[..bytes]),
                Err(BROKEN_PIPE) => *reading = Reading::Ended,
                Err(code) => *reading = Reading::Failed(code),
            }
            // A read of no bytes (a writer's empty write) is no end: read again.
            if outcome == Ok(0) { start_read(inner, key); }
        }
        Some(Source::Writer { handle, pending, broken }) if *pending == Some(Pending(op)) => {
            *pending = None;
            if let Err(code) = result(handle, op) { *broken = Some(code); }
            // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
            // SAFETY: as above.
            drop(unsafe { Box::from_raw(op) });
        }
        // UNSAFE(the kernel writes an overlapped operation until its completion, which no owner type expresses)
        // SAFETY: no source owns it any more and no list holds it: freed.
        _ => drop(unsafe { Box::from_raw(op) }),
    }
}

/// Register the overlapped read end HANDLE of a pipe: its first read ahead
/// starts now. Its key names it until [`close`] or [`abort`].
// HOST(acquisition): makes a wait source of a pipe's end (the registry, on its first use)
pub(crate) fn add_reader(handle: OwnedHandle) -> io::Result<SourceKey> {
    let registry = registry()?;
    registry.associate(&handle)?;
    registry.add(Source::Reader { handle, ahead: Vec::new(), reading: Reading::Open, pending: None })
}

/// Register the overlapped write end HANDLE of a pipe.
// HOST(acquisition): makes a wait source of a pipe's end (the registry, on its first use)
pub(crate) fn add_writer(handle: OwnedHandle) -> io::Result<SourceKey> {
    let registry = registry()?;
    registry.associate(&handle)?;
    registry.add(Source::Writer { handle, pending: None, broken: None })
}

/// Register PROCESS: readable once it exited.
pub(super) fn add_process(process: OwnedHandle) -> io::Result<SourceKey> {
    registry()?.add_process(process)
}

/// A wake source: readable after [`wake`], until read.
// HOST(acquisition): makes a wait source of this process's own
pub(crate) fn add_wake() -> io::Result<SourceKey> {
    registry()?.add(Source::Wake { woken: false })
}

/// The null device's counterpart: always writable, taking every byte; read,
/// its end.
// HOST(acquisition): makes a wait source of this process's own
pub(crate) fn add_null() -> io::Result<SourceKey> {
    registry()?.add(Source::Null)
}

/// Make wake source KEY readable.
// HOST(pure): sets a level of this process's own
pub(crate) fn wake(key: SourceKey) {
    if let Some(Ok(registry)) = REGISTRY.get() {
        if let Some(Source::Wake { woken }) = source(&mut lock(&registry.shared), key) { *woken = true; }
        registry.shared.changed.notify_all();
    }
}

/// Each of KEYS's events of those asked, with BROKEN and INVALID always:
/// now (MILLIS 0), or once one has any, or after MILLIS (-1: no end). A key
/// no registration holds answers INVALID.
// HOST(block): the process wait
pub(crate) fn poll(keys: &[(SourceKey, i16)], millis: i32) -> Vec<i16> {
    let Some(Ok(registry)) = REGISTRY.get() else { return vec![INVALID; keys.len()] };
    if millis == 0 { return registry.poll(keys, 0); }
    crate::host::blocking("poll", "block", || registry.poll(keys, millis))
}

/// Bytes for KEY: from the read-ahead, as many as fit OUT; 0 at the end of
/// the data; "would block" (C's `EAGAIN`) only while a read is in flight,
/// which says the pipe was empty when it began and nothing has come since.
/// A read the kernel finished whose completion the reactor has not dequeued
/// yet is taken here, so no byte the pipe gave waits behind a "would block".
///
/// # Errors
/// "Would block"; the pipe's failure (a Windows error); a key no source
/// holds.
// HOST(take): a process's output, already read ahead
pub(crate) fn read(key: SourceKey, out: &mut [u8]) -> io::Result<usize> {
    REGISTRY.get().and_then(|r| r.as_ref().ok()).ok_or_else(gone)?.read(key, out)
}

/// Hand DATA to KEY's pipe: how much it took (at most 64 KiB), 0 while a
/// write is still in flight.
///
/// # Errors
/// The pipe's failure (a Windows error, `ERROR_NO_DATA` once the child's end
/// is closed); a key no source holds.
// HOST(escape): a write to a child's input
pub(crate) fn write(key: SourceKey, data: &[u8]) -> io::Result<usize> {
    REGISTRY.get().and_then(|r| r.as_ref().ok()).ok_or_else(gone)?.write(key, data)
}

/// Close KEY, as `close(2)` does: its key answers INVALID at once; a read in
/// flight is cancelled; a write in flight finishes, and its handle closes
/// then; a process wait is unregistered.
// HOST(escape): the child sees the end of its input once a write in flight finishes
pub(crate) fn close(key: SourceKey) {
    if let Some(Ok(registry)) = REGISTRY.get() { registry.end(key, false); }
}

/// Close KEY and cancel whatever is in flight, a write too: a kill's.
// HOST(escape): the child sees the end of its input at once
pub(crate) fn abort(key: SourceKey) {
    if let Some(Ok(registry)) = REGISTRY.get() { registry.end(key, true); }
}

#[cfg(test)]
impl Drop for Registry {
    /// A test's registry: abort every source and lingering write, then let
    /// the reactor drain what is in flight before the port closes.
    fn drop(&mut self) {
        let keys: Vec<SourceKey> = lock(&self.shared).slots.iter().enumerate()
            .filter(|(_, slot)| slot.source.is_some())
            .filter_map(|(i, slot)| SourceKey::new(i as u32, slot.generation)).collect();
        for key in keys { self.end(key, true); }
        {
            let inner = lock(&self.shared);
            for (&op, handle) in &inner.lingering {
                // UNSAFE(std and the locked crates give no overlapped I/O on pipes: miow's is unsafe too, polling's port is private)
                // SAFETY: OP is in flight on HANDLE.
                unsafe { CancelIoEx(handle.as_raw_handle(), &raw const (*(op as *mut Op)).overlapped) };
            }
        }
        // UNSAFE(std and the locked crates share no completion port: polling's is private to it)
        // SAFETY: the registry's port; the stop packet carries no OVERLAPPED.
        unsafe { PostQueuedCompletionStatus(self.shared.port as HANDLE, 0, CK_STOP, std::ptr::null()) };
        if let Some(reactor) = self.reactor.take() { let _ = reactor.join(); }
        // UNSAFE(std and the locked crates share no completion port: polling's is private to it)
        // SAFETY: the reactor is gone and no handle is associated any more.
        unsafe { CloseHandle(self.shared.port as HANDLE) };
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
