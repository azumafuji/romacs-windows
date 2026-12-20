//! One packet per control socket send. A report goes straight to the
//! process table. A frame waits in the inbox for Lisp to take it.
use super::{Result, Value, hello};
use crate::frozen::{Backing, FreezeError, INLINE_LIMIT};
use crate::subprocess::endpoint::{Endpoint, EndpointRef, Held, WRITABLE};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

const HEADER: usize = 10;
/// A packet buffer: the header, an inline frozen encoding, and slack for
/// hello.
pub(super) const PACKET: usize = INLINE_LIMIT + 1024;
pub(super) const FLAG_SEALED: u8 = 1;

/// Frame kinds. `fork` (spawner to zygote: make a child, whose socket
/// rides beside the frame), `forked` (zygote to spawner: its pid and
/// pidfd) and `reaped` (zygote to spawner: a child's wait status) are the
/// zygote protocol (worker-vms design §2.2); `died` is never sent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Kind {
    Hello = 1, Job = 2, Result = 3, Error = 4, Message = 5, Child = 6, Retire = 7, Bye = 8, Died = 9, Interrupt = 10,
    Fork = 11, Forked = 12, Reaped = 13, Memory = 14, Text = 15,
}

impl Kind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Kind::Hello => "hello", Kind::Job => "job", Kind::Result => "result", Kind::Error => "error", Kind::Message => "message",
            Kind::Child => "child", Kind::Retire => "retire", Kind::Bye => "bye", Kind::Died => "died", Kind::Interrupt => "interrupt",
            Kind::Fork => "fork", Kind::Forked => "forked", Kind::Reaped => "reaped", Kind::Memory => "memory", Kind::Text => "text",
        }
    }
    /// The kinds Lisp posts (`romacs--isolate-post`).
    const POSTED: [Kind; 10] = [Kind::Hello, Kind::Job, Kind::Result, Kind::Error, Kind::Message, Kind::Child, Kind::Retire,
                               Kind::Bye, Kind::Interrupt, Kind::Text];

    pub(crate) fn parse(name: &str) -> Option<Self> {
        Self::POSTED.into_iter().find(|k| k.name() == name)
    }

    fn of(byte: u8) -> Option<Self> {
        let native = [Self::Fork, Self::Forked, Self::Reaped, Self::Memory];
        Self::POSTED.into_iter().chain(native).find(|kind| *kind as u8 == byte)
    }
}

pub(super) enum Payload {
    None,
    Frozen(Backing),
    /// A frame whose value cannot be read (a sealed frame that came
    /// without its descriptor): taken as its generation's frame error.
    Unreadable(&'static str),
    Text(String),
    Status(i32),
    /// A `fork` frame's socket, the child's end.
    Socket(Endpoint),
}

pub(super) fn inline_text(bytes: &[u8]) -> Result<&str> {
    if bytes.len() > INLINE_LIMIT {
        return Err(format!("Isolate text frame exceeds the {INLINE_LIMIT}-byte inline limit"));
    }
    std::str::from_utf8(bytes).map_err(|_| "Isolate text frame requires valid UTF-8".into())
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn receive_text(bytes: &[u8], flags: u8, fds: &[Endpoint]) -> io::Result<Payload> {
    if flags != 0 || !fds.is_empty() {
        return Err(invalid("Isolate text frame must be inline"));
    }
    let text = inline_text(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(Payload::Text(text.to_owned()))
}

fn receive_frozen(bytes: &[u8], flags: u8, fds: &mut Vec<Endpoint>) -> Payload {
    if flags & FLAG_SEALED == 0 {
        return Payload::Frozen(Backing::Inline(Arc::new(bytes.to_vec())));
    }
    let Some(fd) = fds.pop() else { return Payload::Unreadable("sealed frame without a descriptor") };
    #[cfg(unix)]
    {
        Payload::Frozen(Backing::Sealed(Arc::new(std::fs::File::from(fd))))
    }
    #[cfg(windows)]
    {
        let _ = fd;
        Payload::Unreadable("sealed frames are not available on Windows")
    }
}

pub(super) fn send_error(error: &io::Error) -> FreezeError {
    match error.kind() {
        io::ErrorKind::WouldBlock => FreezeError::QueueFull,
        _ if matches!(crate::host::c_number(error), Some(libc::EPIPE | libc::ECONNRESET | libc::ENOTCONN)) => FreezeError::PeerGone,
        _ => FreezeError::Failed(format!("isolate send: {error}")),
    }
}

/// What a frame reports, taken as it is read rather than queued for Lisp:
/// a worker's subprocess spawned (`child`) or reaped (`retire`), a
/// zygote's child forked (`forked`, for the spawner's worker ID) or reaped
/// (`reaped`).
pub(super) enum Report {
    Child(i32, Option<Endpoint>),
    Retire(i32),
    Forked { id: u64, pid: i32, pidfd: Option<Endpoint> },
    Reaped { pid: i32, status: i32 },
}

fn packet(kind: Kind, generation: u64, flags: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + body.len());
    bytes.push(kind as u8);
    bytes.extend_from_slice(&generation.to_le_bytes());
    bytes.push(flags);
    bytes.extend_from_slice(body);
    bytes
}

pub(super) struct Frame {
    pub(super) kind: Kind,
    pub(super) generation: u64,
    pub(super) payload: Payload,
}

enum Incoming {
    Frame(Frame),
    Report(Report),
}

fn decode(bytes: &[u8], fds: &mut Vec<Endpoint>) -> io::Result<Incoming> {
    let Some((&[tag, generation @ .., flags], body)) = bytes.split_first_chunk::<HEADER>() else {
        return Err(invalid("short isolate frame"));
    };
    let kind = Kind::of(tag).ok_or_else(|| invalid("unknown isolate frame"))?;
    let generation = u64::from_le_bytes(generation);
    if generation > Value::MAX_FIXNUM as u64 {
        return Err(invalid("isolate frame generation is outside the fixnum range"));
    }
    let mut ints = body.as_chunks::<4>().0.iter().copied().map(i32::from_le_bytes);
    let mut int = || ints.next().ok_or_else(|| invalid("short report frame"));
    let payload = match kind {
        Kind::Child => return Ok(Incoming::Report(Report::Child(int()?, fds.pop()))),
        Kind::Retire => return Ok(Incoming::Report(Report::Retire(int()?))),
        Kind::Forked => return Ok(Incoming::Report(Report::Forked { id: generation, pid: int()?, pidfd: fds.pop() })),
        Kind::Reaped => return Ok(Incoming::Report(Report::Reaped { pid: int()?, status: int()? })),
        Kind::Fork => Payload::Socket(fds.pop().ok_or_else(|| invalid("fork frame without a socket"))?),
        Kind::Hello => Payload::Text(String::from_utf8_lossy(body).into_owned()),
        Kind::Text => receive_text(body, flags, fds)?,
        Kind::Bye | Kind::Interrupt | Kind::Memory => Payload::None,
        Kind::Job | Kind::Result | Kind::Error | Kind::Message => receive_frozen(body, flags, fds),
        Kind::Died => unreachable!("never sent"),
    };
    Ok(Incoming::Frame(Frame { kind, generation, payload }))
}

/// One end of a control socket and the frames read from it.
pub(super) struct Peer {
    pub(super) socket: Arc<Endpoint>,
    pub(super) inbox: VecDeque<Frame>,
    pub(super) closed: bool,
}

impl Peer {
    pub(super) fn new(socket: Endpoint) -> Self {
        Peer { socket: Arc::new(socket), inbox: VecDeque::new(), closed: false }
    }

    /// Off-thread subprocess reports share the socket to this worker's spawner.
    pub(super) fn parent(socket: Endpoint) -> Self {
        let _ = crate::host::set_nonblocking(socket.lend());
        let peer = Self::new(socket);
        *PARENT_SOCKET.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&peer.socket);
        peer
    }

    pub(super) fn send_hello(&self, boot: &str) -> Result<()> {
        self.send(Kind::Hello, 0, &Payload::Text(hello(boot)), Delivery::Reply).map_err(|e| e.to_string())
    }

    pub(super) fn send(&self, kind: Kind, generation: u64, payload: &Payload, delivery: Delivery) -> io::Result<()> {
        let (body, flags, fd): (&[u8], _, Option<EndpointRef<'_>>) = match payload {
            Payload::None => (&[], 0, None),
            Payload::Text(text) => (text.as_bytes(), 0, None),
            Payload::Status(status) => (&status.to_le_bytes(), 0, None),
            Payload::Frozen(Backing::Inline(inline)) => (inline, 0, None),
            #[cfg(unix)]
            Payload::Frozen(Backing::Sealed(file)) => (&[], FLAG_SEALED, Some(std::os::fd::AsFd::as_fd(file.as_ref()))),
            #[cfg(windows)]
            Payload::Frozen(Backing::Sealed(_)) => return Err(invalid("sealed frames are not available on Windows")),
            Payload::Socket(socket) => (&[], 0, Some(socket.lend())),
            Payload::Unreadable(reason) => return Err(invalid(reason)),
        };
        deliver(self.socket.lend(), &packet(kind, generation, flags, body), fd, delivery)
    }

    #[cfg(unix)]
    pub(super) fn report_fork(&self, id: u64, pid: i32, pidfd: Option<EndpointRef<'_>>) -> io::Result<()> {
        let bytes = packet(Kind::Forked, id, 0, &pid.to_le_bytes());
        deliver(self.socket.lend(), &bytes, pidfd, Delivery::Reply)
    }

    #[cfg(windows)]
    #[expect(clippy::unused_self, reason = "matches the Unix report_fork signature")]
    pub(super) fn report_fork(&self, _id: u64, _pid: i32, _pidfd: Option<EndpointRef<'_>>) -> io::Result<()> {
        Err(invalid("fork reports are not available on Windows"))
    }

    #[cfg_attr(windows, expect(dead_code, reason = "Unix isolate child exit reporting"))]
    pub(super) fn report_exit(&self, pid: i32, status: i32) -> io::Result<()> {
        let body = [pid.to_le_bytes(), status.to_le_bytes()];
        let bytes = packet(Kind::Reaped, 0, 0, body.as_flattened());
        deliver(self.socket.lend(), &bytes, None, Delivery::Reply)
    }

    /// Read every packet the socket holds now (`receive` each): how many.
    pub(super) fn drain(&mut self, mut report: impl FnMut(Report)) -> io::Result<usize> {
        let mut read = 0;
        while !self.closed && matches!(self.receive(&mut report)?, Received::Frame) {
            read += 1;
        }
        Ok(read)
    }

    /// Read one packet into the inbox: the frame, or a process report,
    /// which REPORT takes.
    pub(super) fn receive(&mut self, report: &mut impl FnMut(Report)) -> io::Result<Received> {
        let received = match crate::host::recv_packet(self.socket.lend(), PACKET) {
            // A peer that died with frames of ours unread: the error comes
            // once, ahead of its own last frames and then the close.
            Err(e) if crate::host::c_number(&e) == Some(libc::ECONNRESET) => crate::host::recv_packet(self.socket.lend(), PACKET),
            first => first,
        };
        let (bytes, mut fds) = match received {
            Ok(Some(packet)) => packet,
            Ok(None) => {
                self.closed = true;
                return Ok(Received::Closed);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(Received::Nothing),
            Err(e) => return Err(e),
        };
        match decode(&bytes, &mut fds)? {
            Incoming::Report(event) => report(event),
            Incoming::Frame(frame) => self.inbox.push_back(frame),
        }
        Ok(Received::Frame)
    }
}

pub(super) enum Received { Frame, Nothing, Closed }

/// The worker's parent socket, for what runs off the VM: the reports of the
/// commands it starts (`process_jobs.rs`, `subprocess.rs`) and a job's
/// memory exit. Weak, so it ends with the VM's parent peer; a forked child
/// drops the zygote's and adopts its own (`fork_child_reinit`).
static PARENT_SOCKET: Mutex<Weak<Endpoint>> = Mutex::new(Weak::new());

fn parent_socket() -> Option<Arc<Endpoint>> {
    PARENT_SOCKET.lock().unwrap_or_else(PoisonError::into_inner).upgrade()
}

#[derive(Clone, Copy)]
pub(super) enum Delivery {
    Now,
    /// Mandatory worker replies wait until termination or a closed peer.
    Reply,
    /// A command or memory report can be lost when the spawner is busy.
    Until(std::time::Instant),
}

const REPORT_WAIT: Duration = Duration::from_secs(1);

fn deliver(socket: EndpointRef<'_>, bytes: &[u8], fd: Option<EndpointRef<'_>>, delivery: Delivery) -> io::Result<()> {
    loop {
        let blocked = match crate::host::send_packet(socket, bytes, fd) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => error,
            result => return result,
        };
        let timeout = match delivery {
            Delivery::Now => return Err(blocked),
            Delivery::Reply if crate::host::terminate_pending() => return Err(blocked),
            Delivery::Reply => Duration::from_millis(200),
            Delivery::Until(deadline) => deadline.saturating_duration_since(crate::host::monotonic()),
        };
        if timeout.is_zero() { return Err(blocked); }
        let ready = crate::subprocess::poll(&[(socket.source(), WRITABLE)], Some(timeout))?;
        if matches!(delivery, Delivery::Reply) && ready.first().is_some_and(|r| *r & crate::subprocess::endpoint::BROKEN != 0) {
            return Err(blocked);
        }
    }
}

/// The fixed exit status of a job child that grew past its budget: a
/// diagnostic only; the reason travels as a `memory` frame.
const JOB_MEMORY_EXIT: i32 = 87;

/// End this job child at once, its heap grown past its budget: native, no
/// Lisp and no unwinding. One `memory' frame tells its spawner first, which
/// replies for the job with the budget it forked the child under; if that
/// frame finds no room the death reads as an ordinary one. The job's handlers,
/// finalizers, `post-gc-hook' and cleanups never see it; as for any death, its
/// spawner signals the groups of the commands it reported.
pub(crate) fn job_memory_exit() -> ! {
    if let Some(socket) = parent_socket() {
        let bytes = packet(Kind::Memory, 0, 0, &[]);
        let _ = deliver(socket.lend(), &bytes, None, Delivery::Until(crate::host::monotonic() + REPORT_WAIT));
    }
    crate::host::exit_at_once(JOB_MEMORY_EXIT)
}

/// A child PID was spawned by this process: a worker reports it with a
/// pidfd, so its spawner can reach the child's group at the worker's death
/// (`subprocess::spawn`, `process_jobs`). Best effort: a command it could not
/// report outlives it, as after a crash (VM2-ISOLATE-MEMORY).
#[cfg_attr(windows, expect(dead_code, reason = "Unix isolate child spawn reporting"))]
pub(crate) fn child_spawned(pid: i32) {
    if let Some(socket) = parent_socket() {
        let pidfd = crate::host::pidfd_open(pid);
        let bytes = packet(Kind::Child, 0, 0, &pid.to_le_bytes());
        let _ = deliver(socket.lend(), &bytes, pidfd.as_ref().map(Held::lend), Delivery::Until(crate::host::monotonic() + REPORT_WAIT));
    }
}

/// A child PID was reaped: its report is retired.
pub(crate) fn child_reaped(pid: i32) {
    if let Some(socket) = parent_socket() {
        let bytes = packet(Kind::Retire, 0, 0, &pid.to_le_bytes());
        let _ = deliver(socket.lend(), &bytes, None, Delivery::Now);
    }
}
