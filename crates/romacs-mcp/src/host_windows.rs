//! The supervisor's transport on Windows: `--socket` uses native `AF_UNIX`
//! stream sockets (`romacs_mcp::local_socket`) and `--stdio` serves the one
//! editor that started the host over stdin and stdout. What the server and the
//! host say, journal and replay are `host.rs`'s, unchanged; this file carries
//! the bytes, in place of `host_unix.rs`'s socket.
//!
//! - On `--socket`, a write blocks at most `ATTACHED_WRITE`, then the server
//!   is let go and attaches again (identical to `host_unix.rs`).
//! - On `--stdio`, the editor cannot attach again, so a write queues and one
//!   thread writes the queue to stdout outside the host's lock.
//! - The harness's output waits (`throttle`) while more than `QUEUED` bytes
//!   wait on `--stdio`, outside the lock too. Once the harness has ended
//!   (`harness_ended`), its last output is read at once.
//! - At the end the `--stdio` queue drains `ATTACHED_WRITE` at most, and a
//!   `--socket` endpoint file is removed (`close_endpoint`).
//! - On `--stdio`, stdout carries the protocol alone: diagnostics go to stderr.
//! - Standard handles are kept from the harness (`keep_editor_pipes`).
use romacs_mcp::local_socket::{Listener as LocalListener, Stream as LocalStream};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// The most bytes queued for the editor before the harness's output waits.
const QUEUED: usize = 4 << 20;

/// The largest chunk a small write is joined to: `writeln!` writes a line
/// in pieces.
const CHUNK: usize = 1 << 16;

/// What waits to be written to stdout.
#[derive(Default)]
struct Queue {
    chunks: VecDeque<Vec<u8>>,
    /// The bytes in CHUNKS.
    bytes: usize,
    /// The bytes of the chunk being written: still the editor's to read.
    flight: usize,
    /// One chunk is being written.
    writing: bool,
    /// stdout is gone, or the editor was let go: nothing more is written.
    closed: bool,
    /// The harness has ended: its output no longer waits.
    ended: bool,
}

#[derive(Default)]
pub(crate) struct Outgoing {
    queue: Mutex<Queue>,
    changed: Condvar,
}

/// The process's own stdout, written by one thread.
static OUTGOING: OnceLock<Arc<Outgoing>> = OnceLock::new();

impl Outgoing {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, queue: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        self.changed.wait(queue).unwrap_or_else(PoisonError::into_inner)
    }

    /// Write the queue to SINK (stdout), in order, until it fails or the
    /// editor is let go.
    fn write_out(&self, mut sink: impl Write) {
        let mut queue = self.lock();
        loop {
            while queue.chunks.is_empty() && !queue.closed { queue = self.wait(queue); }
            let Some(chunk) = queue.chunks.pop_front() else { return };
            queue.bytes -= chunk.len();
            queue.flight = chunk.len();
            queue.writing = true;
            drop(queue);
            let written = sink.write_all(&chunk).and_then(|()| sink.flush());
            queue = self.lock();
            queue.writing = false;
            queue.flight = 0;
            if written.is_err() { close(&mut queue); }
            self.changed.notify_all();
        }
    }

    /// Wait while more than `QUEUED` bytes wait, unless the editor was let
    /// go or the harness has ended.
    fn throttle(&self) {
        let mut queue = self.lock();
        while queue.bytes + queue.flight > QUEUED && !queue.closed && !queue.ended { queue = self.wait(queue); }
    }

    fn end_harness(&self) {
        self.lock().ended = true;
        self.changed.notify_all();
    }

    /// Wait, WITHIN at most, until the queue is written out or the editor
    /// let go.
    fn drain(&self, within: Duration) {
        let end = Instant::now() + within;
        let mut queue = self.lock();
        while (!queue.chunks.is_empty() || queue.writing) && !queue.closed {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() { return; }
            queue = self.changed.wait_timeout(queue, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

fn close(queue: &mut Queue) {
    queue.closed = true;
    queue.chunks.clear();
    queue.bytes = 0;
}

/// The editor's attachment: either a `--stdio` queue or a `--socket` `AF_UNIX`
/// stream. A clone is the same attachment.
#[derive(Clone)]
pub(crate) enum Stream {
    Stdio(Arc<Outgoing>),
    Socket(LocalStream),
}

impl Stream {
    pub(crate) fn set_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Stdio(_) => Ok(()),
            Self::Socket(stream) => stream.set_write_timeout(dur),
        }
    }

    #[expect(clippy::unnecessary_wraps, reason = "matches UnixStream::try_clone signature")]
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(self.clone())
    }

    pub(crate) fn shutdown(&self, how: std::net::Shutdown) -> io::Result<()> {
        match self {
            Self::Stdio(outgoing) => {
                close(&mut outgoing.lock());
                outgoing.changed.notify_all();
                Ok(())
            }
            Self::Socket(stream) => stream.shutdown(how),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Stdio(outgoing) => {
                let mut queue = outgoing.lock();
                if queue.closed { return Err(io::ErrorKind::BrokenPipe.into()); }
                match queue.chunks.back_mut() {
                    Some(last) if last.len() + buf.len() <= CHUNK => last.extend_from_slice(buf),
                    _ => queue.chunks.push_back(buf.to_vec()),
                }
                queue.bytes += buf.len();
                outgoing.changed.notify_all();
                Ok(buf.len())
            }
            Self::Socket(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stdio(_) => Ok(()),
            Self::Socket(stream) => stream.flush(),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Stdio(_) => io::stdin().lock().read(buf),
            Self::Socket(stream) => stream.read(buf),
        }
    }
}

type SocketIncoming<'a> = std::iter::Map<romacs_mcp::local_socket::Incoming<'a>, fn(io::Result<LocalStream>) -> io::Result<Stream>>;

/// Incoming attachment iterator over either `--stdio` (once) or `--socket`.
pub(crate) enum Incoming<'a> {
    Stdio(std::option::IntoIter<io::Result<Stream>>),
    Socket(SocketIncoming<'a>),
}

impl Iterator for Incoming<'_> {
    type Item = io::Result<Stream>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Stdio(iter) => iter.next(),
            Self::Socket(iter) => iter.next(),
        }
    }
}

/// Either the single attachment stdio gives or a listening `AF_UNIX` socket.
pub(crate) enum Listener {
    Stdio(Mutex<Option<Arc<Outgoing>>>),
    Socket(LocalListener),
}

impl Listener {
    pub(crate) fn incoming(&self) -> Incoming<'_> {
        match self {
            Self::Stdio(once) => {
                let item = once.lock().unwrap_or_else(PoisonError::into_inner).take().map(|o| Ok(Stream::Stdio(o)));
                Incoming::Stdio(item.into_iter())
            }
            Self::Socket(listener) => {
                Incoming::Socket(listener.incoming().map(|res| res.map(Stream::Socket)))
            }
        }
    }
}

/// Bind an `AF_UNIX` listener at SOCKET, replacing only a stale socket, or
/// start the `--stdio` writer when SOCKET is None.
pub(crate) fn listen(socket: Option<&Path>) -> Result<Listener, String> {
    if let Some(socket) = socket {
        // Never use Path::exists(): it returns false on Windows AF_UNIX reparse points.
        if std::fs::symlink_metadata(socket).is_ok() {
            if LocalStream::connect(socket).is_ok() {
                return Err(format!("{} is live", socket.display()));
            }
            std::fs::remove_file(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
        }
        if let Some(parent) = socket.parent() {
            create_private(parent)?;
        }
        return LocalListener::bind(socket)
            .map(Listener::Socket)
            .map_err(|e| format!("{}: {e}", socket.display()));
    }
    let outgoing = Arc::new(Outgoing::default());
    if OUTGOING.set(outgoing.clone()).is_err() { return Err("stdio is attached once".into()); }
    let writing = outgoing.clone();
    std::thread::Builder::new().name("stdout".into()).spawn(move || writing.write_out(io::stdout().lock())).map_err(|e| e.to_string())?;
    Ok(Listener::Stdio(Mutex::new(Some(outgoing))))
}

/// Make DIR when it is missing. No access is set: the editor makes a
/// session's directory private (`set-file-modes`) before it starts the host,
/// and one made here has its parent's.
pub(crate) fn create_private(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The harness's exit code, which Windows always gives.
pub(crate) fn exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

/// Wait while more than `QUEUED` bytes wait for the editor, unless it was let
/// go or the harness has ended. Called outside the host's lock.
pub(crate) fn throttle() {
    if let Some(outgoing) = OUTGOING.get() { outgoing.throttle(); }
}

/// The harness has ended: its last output is read without waiting.
pub(crate) fn harness_ended() {
    if let Some(outgoing) = OUTGOING.get() { outgoing.end_harness(); }
}

/// Remove the socket file if any, and drain queued stdio output up to `ATTACHED_WRITE`.
pub(crate) fn close_endpoint(socket: Option<&Path>) {
    if let Some(socket) = socket { let _ = std::fs::remove_file(socket); }
    if let Some(outgoing) = OUTGOING.get() { outgoing.drain(super::ATTACHED_WRITE); }
}

/// Keep the editor's pipes, this host's standard handles, from every process
/// it starts. They came to it inheritable, and std starts a child with every
/// inheritable handle (`bInheritHandles`, no list): the harness, and whatever
/// it leaves running, would hold them, and the editor would see no end of a
/// host that has ended. The harness's own pipes and file std makes
/// inheritable for it alone. Run before any thread or child; a handle whose
/// flag cannot be cleared refuses the start.
pub(crate) fn keep_editor_pipes() -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    let handles = [("stdin", io::stdin().as_raw_handle()), ("stdout", io::stdout().as_raw_handle()),
                   ("stderr", io::stderr().as_raw_handle())];
    for (name, handle) in handles {
        // No such handle was given: none to keep.
        if handle.is_null() || handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE { continue; }
        match inherit_flag(handle, true) {
            Ok(false) => {}
            Ok(true) => return Err(format!("{name}: its handle stays inheritable")),
            Err(error) => return Err(format!("{name}: {error}")),
        }
    }
    Ok(())
}

/// Whether HANDLE is inherited by the processes this one starts, its flag
/// cleared first when CLEAR. Neither call closes, duplicates or owns HANDLE.
/// An error is Windows's own (`GetLastError`). Private: only this module's
/// own standard handles are given to it.
#[expect(unsafe_code, reason = "no crate in Cargo.lock reads or clears a handle's inherit flag")]
fn inherit_flag(handle: std::os::windows::io::RawHandle, clear: bool) -> io::Result<bool> {
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT, SetHandleInformation};
    // SAFETY: changes only the flags of HANDLE, taken by value; one not open fails (ERROR_INVALID_HANDLE).
    // UNSAFE(std and windows-sys give no safe call that clears the inherit flag)
    if clear && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut flags = 0;
    // SAFETY: writes one u32 to FLAGS, a live local; a HANDLE not open fails.
    // UNSAFE(std and windows-sys give no safe call that reads the inherit flag)
    if unsafe { GetHandleInformation(handle, &raw mut flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & HANDLE_FLAG_INHERIT != 0)
}

#[cfg(test)]
#[path = "host_windows_tests.rs"]
mod tests;
