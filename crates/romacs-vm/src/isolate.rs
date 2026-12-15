//! Isolates: worker VMs in child processes that exchange frozen values and text
//! (vm-concurrency design §4, §4.6). This is the substrate the Lisp half
//! (lisp/vm/isolate.el) drives: spawning a worker with a control socket,
//! packets in either direction, waiting on the sockets and
//! on the workers' pidfds, signals, and the children a worker reports so the
//! parent can reach their process groups after a kill.
//!
//! A packet is a frame: KIND, GENERATION, then either the frozen encoding
//! inline (below a page) or a sealed memfd passed beside the packet. The
//! same frame carries a job, a result, an error or a message; what the value
//! means is the Lisp half's. A frozen value waits in the peer's inbox as
//! bytes or a descriptor until Lisp takes it, when it is attached as a
//! frozen region (`frozen.rs`). A text frame carries inline UTF-8 and is
//! delivered as an ordinary string.
//!
//! Lifecycle, as the design states it: a worker installs `PR_SET_PDEATHSIG`
//! and checks its parent's pid; SIGTERM ends its loop and drops its VM, whose
//! subprocess table sends SIGHUP to each unreaped child's group; after a
//! SIGKILL the parent signals, through the pidfds the worker reported and had
//! not retired, the original process group of each such child
//! (`PIDFD_SIGNAL_PROCESS_GROUP`, Linux 6.9+); a kernel without the flag
//! signals the leader alone and says so. SIGUSR1 is the interrupt the
//! engine's safepoints turn into `quit` (`threaded/poll.rs`).
use super::{HashMap, Result, Value, Vm};
use crate::frozen::{Backing, FreezeError};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

mod memory;
mod peer;
mod wait;

pub(crate) use peer::{Kind, child_reaped, child_spawned, job_memory_exit};
use peer::{Delivery, Frame, Payload, Peer, inline_text};

/// How long a worker has to end after SIGTERM, past `isolate-kill-timeout`,
/// the spawner's own escalation while it lives.
const TERMINATION_SECONDS: u32 = 2;

/// How a worker ended: its wait status, or unknown (a forked worker,
/// which only its zygote can reap, dead before the zygote's report came).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Exit { Status(i32), Unknown }

/// Older kernels reject `PIDFD_SIGNAL_PROCESS_GROUP`. Only then fall back
/// to the leader, whose pidfd still identifies the original process.
fn hangup_group(pidfd: BorrowedFd<'_>) -> std::io::Result<&'static str> {
    match crate::host::pidfd_send_signal(pidfd, libc::SIGHUP, true) {
        Ok(()) => Ok("ok"),
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok("gone"),
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => {
            crate::host::pidfd_send_signal(pidfd, libc::SIGHUP, false).map(|()| "leader-only")
        }
        Err(error) => Err(error),
    }
}

/// A worker this VM spawned, or had a zygote fork.
struct Worker {
    peer: Peer,
    /// 0 for a forked worker until its zygote's `forked` report.
    pid: i32,
    pidfd: Option<OwnedFd>,
    /// The children it reported and has not retired: pid to pidfd.
    children: HashMap<i32, Option<OwnedFd>>,
    status: Option<Exit>,
    /// The zygote that forks it, which alone can reap it.
    zygote: Option<u64>,
    /// The wait status its zygote reported.
    reported: Option<i32>,
    /// The strongest signal asked of it before its zygote reported it,
    /// sent once the report comes (`Isolates::signal`).
    held: Option<i32>,
}

impl Worker {
    /// Send it SIGNAL, through its pidfd when it has one. Gone already is
    /// no error for a forked worker, which its zygote reaps.
    fn signal(&self, signal: i32) -> std::io::Result<()> {
        let sent = match &self.pidfd {
            Some(pidfd) => crate::host::pidfd_send_signal(pidfd.as_fd(), signal, false),
            None => crate::host::kill(self.pid, signal),
        };
        match sent {
            Err(e) if e.raw_os_error() == Some(libc::ESRCH) && self.zygote.is_some() => Ok(()),
            other => other,
        }
    }

    /// It ended as EXIT: published as one Died frame.
    fn die(&mut self, exit: Exit) {
        self.status = Some(exit);
        let payload = match exit { Exit::Status(status) => Payload::Status(status), Exit::Unknown => Payload::None };
        self.peer.inbox.push_back(Frame { kind: Kind::Died, generation: 0, payload });
    }

    /// Its pidfd has turned readable: its exit, reaping it when it is
    /// this VM's child.
    fn exited(&self) -> Option<Exit> {
        match self.zygote {
            Some(_) => Some(self.reported.map_or(Exit::Unknown, Exit::Status)),
            None => crate::subprocess::wait_status(self.pid, rustix::process::WaitOptions::empty()).map(Exit::Status),
        }
    }
}

#[derive(Default)]
pub(crate) struct Isolates {
    /// The current waiters own this wake (isolate/wait.rs).
    awaiting: crate::owner_turn::Waiters,
    workers: HashMap<u64, Worker>,
    /// In a spawner, from its first use (`Isolates::pool_memory`).
    pool_memory: Option<std::sync::Arc<memory::PoolMemory>>,
    next: u64,
    /// In a worker: the socket to its spawner.
    parent: Option<Peer>,
    /// In a worker: the running job's claim, the index of its marker entry
    /// on the signal-handler stack and its generation
    /// (`Vm::isolate_claim`).
    claim: Option<(usize, u64)>,
    /// In a zygote: the sockets of children asked for, by generation,
    /// from their `fork` frames until forked.
    fork_sockets: HashMap<u64, OwnedFd>,
    /// In a zygote: its children not yet reaped, pid to pidfd.
    forked: HashMap<i32, OwnedFd>,
    /// In a zygote: children forked and not yet reported, by generation:
    /// pid and the gate's write end, which lets the child run.
    unreleased: HashMap<u64, (i32, OwnedFd)>,
}

impl Isolates {
    pub(crate) fn is_empty(&self) -> bool {
        self.workers.is_empty() && self.parent.is_none() && self.pool_memory.is_none() && self.claim.is_none()
    }
}

/// The build this process is, as its embedder named it once at start
/// (`set_build_id`), else this crate's own (`COMPILER_ID`, its sources
/// and features): a worker's binary identity. A fork has its zygote's, being
/// its image.
static BUILD_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Name the build this process is, once, before it spawns or serves a
/// worker: the executable's `ROMACS_BUILD_ID`. A later call is ignored.
pub fn set_build_id(id: &str) {
    let _ = BUILD_ID.set(id.to_owned());
}

/// This process's binary identity (`set_build_id`).
pub(crate) fn build_id() -> &'static str {
    BUILD_ID.get().map_or(crate::COMPILER_ID, String::as_str)
}

/// The hello a worker sends first: binary identity and boot.
pub(crate) fn hello(boot: &str) -> String {
    format!("romacs-isolate\n{}\n{boot}", build_id())
}

/// Why this worker cannot fork now, or None.
pub(crate) fn fork_refusal() -> Option<String> {
    match crate::host::other_threads() {
        Ok(others) if others.is_empty() => None,
        Ok(others) => Some(format!("Threads {others:?} run beside the zygote's evaluator")),
        Err(e) => Some(format!("Cannot list threads: {e}")),
    }
}

impl Isolates {
    /// Spawn a worker: PROGRAM with ARGS, its id. The first frame it sends
    /// is its hello, which `isolate_take` returns for the Lisp half to check.
    pub(crate) fn start(&mut self, program: &std::path::Path, args: &[std::ffi::OsString]) -> Result<u64> {
        let (ours, theirs) = crate::host::socketpair().map_err(|e| e.to_string())?;
        let pid = crate::host::spawn_isolate(program, args, theirs).map_err(|e| format!("Cannot start isolate worker: {e}"))?;
        Ok(self.add_worker(ours, pid, None))
    }

    /// Ask zygote ZYGOTE, a worker that became one, for a child: a socket
    /// pair, the child's end sent in a `fork` frame. The child's id, its
    /// pid and pidfd known once the zygote reports it forked.
    pub(crate) fn fork_request(&mut self, zygote: u64) -> Result<u64> {
        let (ours, theirs) = crate::host::socketpair().map_err(|e| e.to_string())?;
        let peer = &self.workers.get(&zygote).ok_or_else(|| format!("no isolate {zygote}"))?.peer;
        peer.send(Kind::Fork, self.next + 1, &Payload::Socket(theirs), Delivery::Now).map_err(|e| format!("Cannot ask zygote {zygote} to fork: {e}"))?;
        Ok(self.add_worker(ours, 0, Some(zygote)))
    }

    /// The parked waits lack this socket. A zygote supplies the child's
    /// pid and pidfd later, in its fork report.
    fn add_worker(&mut self, socket: OwnedFd, pid: i32, zygote: Option<u64>) -> u64 {
        let pidfd = if pid == 0 { None } else { crate::host::pidfd_open(pid) };
        let worker = Worker { peer: Peer::new(socket), pid, pidfd, children: HashMap::default(), status: None, zygote, reported: None, held: None };
        self.next += 1;
        self.workers.insert(self.next, worker);
        self.wake_waits();
        self.next
    }

    /// In a zygote: report the child forked for GENERATION to the
    /// spawner, with its pidfd, then let it run.
    pub(crate) fn release(&mut self, generation: u64) -> Result<()> {
        let (pid, release) = self.unreleased.remove(&generation).ok_or_else(|| format!("no child forked as {generation}"))?;
        let pidfd = crate::host::pidfd_open(pid);
        let parent = self.parent.as_ref().ok_or("a zygote serves a spawner")?;
        parent.report_fork(generation, pid, pidfd.as_ref().map(AsFd::as_fd))
            .map_err(|e| format!("Cannot report a fork: {e}"))?;
        if let Some(pidfd) = pidfd { self.forked.insert(pid, pidfd); }
        crate::host::open_gate(release).map_err(|e| format!("Cannot release a child: {e}"))
    }

    /// Forget a job whose claim marker is gone, as a world is normalized.
    pub(crate) fn forget_claim(&mut self) {
        self.claim = None;
    }

    /// In a zygote: its children not yet reaped.
    pub(crate) fn forked(&self) -> usize {
        self.forked.len()
    }

    /// In a worker: the spawner's socket has closed, so it is gone.
    pub(crate) fn parent_closed(&self) -> bool {
        self.parent.as_ref().is_some_and(|p| p.closed)
    }

    /// At an engine safepoint after SIGUSR1: whether the spawner's interrupt
    /// names the running job. The spawner sends an `interrupt` frame for a
    /// generation before the signal, so the frame is readable here: those
    /// naming the running generation are taken, and the answer is yes; one
    /// naming a queued job stays for the loop to cancel that job; a late one
    /// (its job done) is dropped. Without a frame the signal is nobody's.
    fn interrupt_targets_running(&mut self, running: Option<u64>) -> bool {
        // No spawner to name a generation: the signal is taken as it is.
        let Some(parent) = self.parent.as_mut() else { return true };
        let Some(running) = running else { return false };
        let _ = parent.drain(|_| {});
        let before = parent.inbox.len();
        parent.inbox.retain(|frame| frame.kind != Kind::Interrupt || frame.generation != running);
        let targeted = parent.inbox.len() != before;
        // One quit per job: a safepoint after the job's body (its cleanup,
        // its handler) must not quit again.
        if targeted { self.forget_claim(); }
        targeted
    }

    fn peer(&self, id: u64) -> Result<&Peer> {
        if id == 0 {
            self.parent.as_ref().ok_or_else(|| "this VM has no parent isolate".into())
        } else {
            self.workers.get(&id).map(|w| &w.peer).ok_or_else(|| format!("no isolate {id}"))
        }
    }

    fn peer_mut(&mut self, id: u64) -> Result<&mut Peer> {
        if id == 0 {
            self.parent.as_mut().ok_or_else(|| "this VM has no parent isolate".into())
        } else {
            self.workers.get_mut(&id).map(|w| &mut w.peer).ok_or_else(|| format!("no isolate {id}"))
        }
    }

    /// Send worker ID SIGNAL. One its zygote has not reported yet holds it
    /// until the report (`apply_fork_reports`), the strongest asked (SIGKILL
    /// over SIGTERM over the rest): its zygote releases it then, so a kill
    /// asked before still lands.
    pub(crate) fn signal(&mut self, id: u64, signal: i32) -> Result<()> {
        let strength = |signal: i32| match signal { libc::SIGKILL => 2, libc::SIGTERM => 1, _ => 0 };
        let worker = self.workers.get_mut(&id).ok_or_else(|| format!("no isolate {id}"))?;
        if worker.status.is_some() { return Ok(()); }
        if worker.pid == 0 {
            worker.held = Some(worker.held.filter(|&held| strength(held) > strength(signal)).unwrap_or(signal));
            return Ok(());
        }
        worker.signal(signal).map_err(|e| e.to_string())
    }

    pub(crate) fn pid(&self, id: u64) -> Option<i32> {
        self.workers.get(&id).map(|w| w.pid).filter(|&pid| pid != 0)
    }

    /// Forget worker ID: its socket closes; its pidfd is dropped.
    pub(crate) fn close(&mut self, id: u64) -> bool {
        // Parked waits may name descriptors we are about to close.
        self.wake_waits();
        self.workers.remove(&id).is_some()
    }

    /// Frames waiting from peer ID.
    pub(crate) fn inbox_len(&self, id: u64) -> usize {
        self.peer(id).map_or(0, |p| p.inbox.len())
    }
}

impl Vm {
    /// In a zygote: fork the child the `fork` frame of GENERATION asked
    /// for. In the zygote, the child's pid; in the child, None, once it is
    /// a worker of the spawner's own (`fork_child_reinit`). The child runs
    /// nothing until `Isolates::release` has reported it to the spawner: a
    /// zygote that dies first ends it unrun, so a job the spawner never
    /// heard was forked never ran. Refused while a thread other than the
    /// caller and the parked main thread runs: a fork keeps only the caller.
    pub(crate) fn isolate_fork(&mut self, generation: u64) -> Result<Option<i32>> {
        let socket = self.isolates.fork_sockets.remove(&generation).ok_or_else(|| format!("no fork asked as {generation}"))?;
        if let Some(refusal) = fork_refusal() { return Err(refusal); }
        let (gate, release) = crate::host::pipe().map_err(|e| format!("fork gate: {e}"))?;
        let zygote = crate::host::pid().cast_signed();
        let pid = crate::host::fork_isolate().map_err(|e| format!("fork: {e}"))?;
        if pid == 0 {
            drop(release);
            self.fork_child_reinit(socket, zygote, gate)?;
            return Ok(None);
        }
        drop((socket, gate));
        self.isolates.unreleased.insert(generation, (pid, release));
        Ok(Some(pid))
    }

    /// The job whose claim stands: its marker entry is still at its index on
    /// the signal-handler stack, above the job's handler. Whatever removes that
    /// entry ends the claim with no code of its own: the handler's normal exit
    /// or landing (truncation to its mark), its engine's end, a caught panic
    /// (`Vm::catching`). O(1).
    pub(crate) fn isolate_claim(&self) -> Option<u64> {
        let (index, generation) = self.isolates.claim?;
        matches!(self.mutator.signal_handlers.get(index), Some(&crate::threaded::SignalHandler::Job(g)) if g == generation)
            .then_some(generation)
    }
    /// `romacs--isolate-claim`: GENERATION's job runs from here, inside the
    /// handler that encloses the call, under a marker entry above it. Jobs
    /// do not nest.
    pub(crate) fn isolate_claim_job(&mut self, generation: u64) -> Result<()> {
        if let Some(running) = self.isolate_claim() {
            return Err(format!("Job {running} already runs here"));
        }
        self.isolates.claim = Some((self.mutator.signal_handlers.len(), generation));
        self.mutator.signal_handlers.push(crate::threaded::SignalHandler::Job(generation));
        Ok(())
    }
    /// In a child just forked from ZYGOTE, over SOCKET to the spawner: what
    /// is per process, reset (as `world_reinit` does for a restored
    /// process), then its hello. The heap, symbols and features are the
    /// zygote's, which is the point; a job brings its directory and
    /// bindings.
    /// It waits at GATE for the zygote's release, and exits unrun if the
    /// zygote ends first.
    fn fork_child_reinit(&mut self, socket: OwnedFd, zygote: i32, gate: OwnedFd) -> Result<()> {
        crate::host::forked_child_reset(zygote).map_err(|e| e.to_string())?;
        // HOST(escape): the worker exits when its gate closes unwritten: its parent sees the status
        if !crate::host::await_gate(gate) { std::process::exit(0); }
        // The zygote's children, requests and socket are not this child's.
        self.isolates.forked.clear();
        self.isolates.unreleased.clear();
        self.isolates.fork_sockets.clear();
        self.isolates.forget_claim();
        self.isolates.parent = None;
        self.isolates.parent = Some(Peer::parent(socket));
        self.random = crate::random::Random::from_entropy();
        self.ui.idle_since = None;
        self.gc.stress.rearm();
        self.reset_collection_counters();
        // A finalizer runs once: in the zygote, not in each child.
        self.aftermath.clear();
        self.isolates.peer(0)?.send_hello("fork")
    }

    /// Reserve room in the heap's tables for NEEDED more entries: a
    /// zygote's children then push into it instead of copying a whole
    /// table to grow it.
    pub(crate) fn isolate_reserve(&mut self, needed: usize) {
        self.conses.reserve(needed);
        self.objects.reserve(needed / 4);
        self.closures.reserve(needed / 16);
        self.cells.reserve(needed / 16);
        self.slots.reserve(needed / 16);
        // The baseline of its children's budgets.
        self.gc.measure_retained_payload(&self.objects);
    }

    pub(crate) fn isolate_has_parent(&self) -> bool {
        self.isolates.parent.is_some()
    }

    /// Whether an isolate's pending interrupt or termination quits here,
    /// taken if so: at an engine safepoint, or at a worker's wait that it
    /// ended (`process_select`), which reaches no safepoint before it waits
    /// again.
    pub(crate) fn isolate_quit_taken(&mut self) -> bool {
        if !self.mutator.process_signals { return false; }
        // A termination quits once, whatever `inhibit-quit' says: the
        // worker's loop then ends (`romacs--isolate-terminated-p'). It
        // supersedes an interrupt still pending and the job's claim, so the
        // cleanup it unwinds through cannot take the older interrupt.
        if crate::host::take_terminate_quit() {
            crate::host::take_interrupt();
            self.isolates.forget_claim();
            return true;
        }
        let slot = self.slot("inhibit-quit");
        if self.variable_value(slot).is_ok_and(|v| v != Value::NIL && v != Value::UNBOUND) {
            return false;
        }
        // Held, not taken, while a run of aftermath masks the job: taken now
        // it would find no job to quit and be lost.
        if self.mutator.aftermath_runs > 0 { return false; }
        let taken = crate::host::take_interrupt();
        taken && self.isolates.interrupt_targets_running(self.isolate_claim())
    }

    /// In a worker, the quit a native wait raises once its poll ended with
    /// nothing ready: a pending interrupt or termination the safepoint would
    /// take (`isolate_quit_taken`), raised here since the wait's loop reaches
    /// no safepoint before it waits again. None to go on waiting.
    pub(crate) fn worker_quit(&mut self) -> Option<crate::prim::Fault> {
        if !self.process_interrupt_pending() || !self.isolate_quit_taken() {
            return None;
        }
        self.mutator.mark_quit();
        Some(crate::prim::Fault::Signal(self.intern("quit"), Value::NIL))
    }

    /// Send VALUE as a frame of KIND with GENERATION to peer ID. Data is
    /// frozen unless KIND is text, which sends only the string's bytes.
    pub(crate) fn isolate_post(&self, id: u64, kind: Kind, generation: u64, value: Value) -> std::result::Result<(), FreezeError> {
        let payload = match kind {
            Kind::Hello => Payload::Text(self.str_view(value).map(|v| String::from_utf8_lossy(v.bytes()).into_owned()).unwrap_or_default()),
            Kind::Text => {
                let view = self.str_view(value).ok_or_else(|| FreezeError::Failed("Isolate text frame requires a string".into()))?;
                let text = inline_text(view.bytes()).map_err(FreezeError::Failed)?;
                Payload::Text(text.to_owned())
            }
            Kind::Bye | Kind::Interrupt => Payload::None,
            _ => Payload::Frozen(if let Some(backing) = self.frozen_backing(value) {
                backing
            } else {
                let bytes = self.encode_frozen(value).map_err(FreezeError::Refused)?;
                Backing::new(bytes).map_err(|e| FreezeError::Failed(e.to_string()))?
            }),
        };
        let peer = self.isolates.peer(id).map_err(FreezeError::Failed)?;
        let delivery = if id == 0 { Delivery::Reply } else { Delivery::Now };
        peer.send(kind, generation, &payload, delivery).map_err(|error| peer::send_error(&error))
    }

    /// In a worker, the wake pipe its spawner's interrupt (SIGUSR1) and
    /// termination (SIGTERM) write (`host::catch_isolate_signals`): the
    /// signal lands on any thread, so every wait the worker makes polls this
    /// beside its own descriptors, and drains it on waking; the flags, not
    /// the bytes, say what happened.
    pub(crate) fn worker_wake_fd(&self) -> Option<RawFd> {
        // The pipe is the process's: only its own mutator drains it.
        if !self.mutator.process_signals { return None; }
        self.isolates.parent.as_ref()?;
        crate::host::isolate_wake_fd()
    }

    /// The worker's wake pipe joins the pool's descriptors only in the
    /// mutator that owns process signals.
    pub(crate) fn isolate_fds(&self) -> Vec<(RawFd, i16)> {
        self.isolates.fds(self.worker_wake_fd())
    }

    /// Wait up to TIMEOUT (None: as long as it takes) for a frame or a
    /// worker's death, reading what is ready: whether anything was. In a
    /// worker, a pending interrupt or termination ends the wait at once.
    /// A worker's socket closing with nothing in it is no news: the worker
    /// is exiting, and exit closes its descriptors before its pidfd turns
    /// readable, so the wait goes on for the death that follows.
    /// EXTRA, polled beside them, ends the wait when one is ready, read by
    /// nothing here: an owner's loop waits on its processes so (`process_wait_fds`).
    pub(crate) fn isolate_wait(&mut self, timeout: Option<std::time::Duration>, extra: &[(RawFd, i16)]) -> Result<bool> {
        // Interrupted or terminating: no wait, but what the sockets hold is
        // still read (the frame naming the interrupt's job is there).
        let interrupted = self.process_interrupt_pending() || (self.mutator.process_signals && crate::host::terminate_pending());
        let timeout = if interrupted { Some(std::time::Duration::ZERO) } else { timeout };
        let deadline = timeout.and_then(|timeout| crate::host::monotonic().checked_add(timeout));
        loop {
            let timeout = deadline.map(|deadline| deadline.saturating_duration_since(crate::host::monotonic()));
            let mut fds = self.isolate_fds();
            fds.extend_from_slice(extra);
            if fds.is_empty() {
                if let Some(timeout) = timeout { std::thread::sleep(timeout.min(std::time::Duration::from_millis(50))); }
                return Ok(interrupted);
            }
            // The main VM's wait ends on a C-g, as a process wait does
            // (`poll_quittable'): `isolate-await' pumps it, half a second at
            // a time. A worker reads its wake pipe and its spawner's socket
            // here itself, and keeps its own poll.
            let ready = if self.isolate_has_parent() { crate::subprocess::poll(&fds, timeout) } else { self.poll_quittable(&fds, timeout) }
                .map_err(|e| e.to_string())?;
            let ready: Vec<RawFd> = fds.iter().zip(ready).filter(|(_, r)| *r != 0).map(|((fd, _), _)| *fd).collect();
            let mut news = false;
            if let Some(wake) = self.worker_wake_fd() && ready.contains(&wake) {
                crate::host::drain_isolate_wake();
                news = true;
            }
            let interrupted = interrupted || self.process_interrupt_pending();
            if ready.is_empty() { return Ok(interrupted); }
            news |= extra.iter().any(|(fd, _)| ready.contains(fd));
            news |= self.isolates.read_ready(&ready)?;
            if news || interrupted { return Ok(true); }
        }
    }

    /// The next frame from peer ID as `(KIND GENERATION VALUE)`, or nil
    /// when none waits. Its value is taken as `take_backing` says: a data
    /// graph attached as a frozen region, a code graph placed as private
    /// copies (or an ordinary string for text and hello). A frame whose
    /// value is malformed is spent, and taken as `(frame-error GENERATION
    /// (KIND REASON))` (O7m §4.2), so its receiver answers its generation
    /// and serves the next frame. A frame that cannot be attached now, every
    /// region id being live, stays queued and the error is signalled.
    pub(crate) fn isolate_take(&mut self, id: u64) -> Result<Value> {
        let Some(frame) = self.isolates.peer_mut(id)?.inbox.pop_front() else { return Ok(Value::NIL) };
        let generation = Value::integer(frame.generation.cast_signed())?;
        let value = match frame.payload {
            Payload::None => Value::NIL,
            Payload::Socket(socket) => {
                self.isolates.fork_sockets.insert(frame.generation, socket);
                Value::NIL
            }
            Payload::Text(text) => self.make_lisp_string(text.into_bytes(), true),
            Payload::Status(status) => Value::integer(status)?,
            Payload::Frozen(backing) => match self.take_backing(&backing) {
                Ok(root) => root,
                Err(crate::frozen::Taken::Full(error)) => {
                    self.isolates.peer_mut(id)?.inbox.push_front(Frame { payload: Payload::Frozen(backing), ..frame });
                    return Err(error);
                }
                Err(crate::frozen::Taken::Malformed(reason)) => return Ok(self.frame_error(frame.kind, generation, reason)),
            },
            Payload::Unreadable(reason) => return Ok(self.frame_error(frame.kind, generation, reason.into())),
        };
        let kind = self.intern(frame.kind.name());
        Ok(self.list_value(&[kind, generation, value]))
    }

    /// A spent frame of KIND at GENERATION whose value could not be read,
    /// as taken: `(frame-error GENERATION (KIND REASON))`.
    fn frame_error(&mut self, kind: Kind, generation: Value, reason: String) -> Value {
        let (spent, kind) = (self.intern("frame-error"), self.intern(kind.name()));
        let reason = self.make_lisp_string(reason.into_bytes(), true);
        let detail = self.list_value(&[kind, reason]);
        self.list_value(&[spent, generation, detail])
    }

    /// SIGHUP to the original process group of every child the worker
    /// reported and did not retire, through its pidfd: what the worker's own
    /// subprocess table would have done had it shut down. The outcomes, one
    /// per child: `(PID . ok)`, `(PID . gone)` (ESRCH: the group is no more),
    /// `(PID . leader-only)` (no `PIDFD_SIGNAL_PROCESS_GROUP` on this kernel:
    /// the leader alone was signalled), `(PID . ERRNO-TEXT)`.
    pub(crate) fn isolate_signal_children(&mut self, id: u64) -> Result<Value> {
        let children = self.isolates.take_children(id)?;
        let mut outcomes = Vec::new();
        for (pid, pidfd) in children {
            let outcome = pidfd.map_or(Ok("unreachable"), |fd| hangup_group(fd.as_fd()));
            let pid = Value::integer(pid)?;
            let outcome = match outcome {
                Ok(name) => self.intern(name),
                Err(error) => self.intern(&error.to_string()),
            };
            outcomes.push(self.keymap_cons(pid, outcome));
        }
        Ok(self.list_value(&outcomes))
    }

    /// The children worker ID reported and has not retired.
    pub(crate) fn isolate_children(&mut self, id: u64) -> Value {
        let Some(worker) = self.isolates.workers.get(&id) else { return Value::NIL };
        let pids: Vec<_> = worker.children.keys().copied().map(Value::expect_fixnum).collect();
        self.list_value(&pids)
    }
}

/// A worker's start: SIGTERM once its spawner's thread is gone, the
/// spawner PARENT checked against the pid this process has now (a parent
/// gone before the prctl leaves another), the isolate signals caught, and
/// descriptor FD taken as the control socket.
///
/// # Errors
///
/// Fails if the parent is gone or signal setup fails.
pub fn worker_socket(fd: i32, parent: Option<i32>) -> std::result::Result<OwnedFd, String> {
    // Before any VM: a zygote must hold no thread, and an isolate inherits
    // whatever asks for them.
    crate::gc_mark::forbid_threads();
    // HOST(thread): the isolate worker's own startup, before its VM serves
    crate::host::set_parent_death_signal(libc::SIGTERM).map_err(|e| e.to_string())?;
    if let Some(parent) = parent && crate::host::parent_pid() != parent {
        return Err(format!("isolate worker: parent {parent} is gone"));
    }
    // HOST(thread): the isolate worker's own startup, before its VM serves
    crate::host::catch_isolate_signals().map_err(|e| e.to_string())?;
    crate::host::limit_termination(TERMINATION_SECONDS);
    // UNSAFE(a descriptor inherited by number has no safe owner: from_raw_fd is unsafe)
    // SAFETY: the launcher put the socket at FD and nothing else owns it, so
    // this one owner closes it once.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A worker that cannot boot as its spawner asked, for REASON: its hello
/// over SOCKET says `unavailable` and why, in place of a boot. The spawner
/// settles the worker's jobs with that (the `world-refused` row in
/// `lisp/vm/isolate-lifecycle.el`) and ends the worker, rather than starting it
/// again. Until then the socket stays open, however long the spawner
/// takes, so a job it writes meanwhile finds a worker, not a closed
/// socket, and is settled by the refusal; and a zygote's unforked children
/// die only after it. What arrives meanwhile is read and dropped, but for
/// the sockets of children a zygote is asked to fork: those stay open with
/// the worker, so a job posted to such a child finds it until the refusal
/// is handled. A spawner gone closes the socket, or its death signal ends
/// the worker.
///
/// # Errors
///
/// When the hello cannot be sent or the socket read.
pub fn refuse(socket: OwnedFd, reason: &str) -> std::result::Result<(), String> {
    // HOST(thread): the isolate worker's own startup, before its VM serves
    let _ = crate::host::set_nonblocking(socket.as_fd());
    let mut peer = Peer::new(socket);
    peer.send_hello(&format!("{REFUSED}\n{}", reason.replace('\n', " ")))?;
    while !peer.closed {
        crate::subprocess::poll(&[(peer.socket.as_raw_fd(), libc::POLLIN)], None).map_err(|e| e.to_string())?;
        peer.receive(&mut |_| {}).map_err(|e| e.to_string())?;
        peer.inbox.retain(|frame| matches!(frame.payload, Payload::Socket(_)));
    }
    Ok(())
}

/// The boot a refusing worker's hello names (`refuse`).
const REFUSED: &str = "unavailable";

/// The reason a worker's hello TEXT gives for refusing to boot as asked
/// (`refuse`), or None for a worker that booted.
pub(crate) fn refusal(text: &str) -> Option<&str> {
    let mut lines = text.splitn(4, '\n').skip(2);
    (lines.next() == Some(REFUSED)).then(|| lines.next().unwrap_or(""))
}

impl Vm {
    /// Serve a spawner over SOCKET as a worker that booted as BOOT says:
    /// the hello, then the Lisp loop until the spawner's bye or a
    /// termination signal.
    /// A child forked from it serves the same loop, from the zygote's
    /// fork onward, and exits here: no main thread is left to return to.
    ///
    /// # Errors
    ///
    /// Fails if the hello cannot be sent or the Lisp loop signals an error.
    pub fn serve_isolate(&mut self, socket: OwnedFd, boot: &str) -> std::result::Result<(), String> {
        self.isolates.parent = Some(Peer::parent(socket));
        self.isolates.peer(0)?.send_hello(boot)?;
        let served = self.eval_source("(romacs--isolate-serve)").map(|_| ());
        if crate::host::forked_child() {
            let shutdown = self.shutdown_background_processes();
            // HOST(escape): stdout and stderr are sends another process reads
            // HOST(thread): the isolate worker's end, after its VM served
            if let Err(error) = served.as_ref().and(shutdown.as_ref()) { eprintln!("isolate worker: {error}"); }
            // HOST(escape): ends the process: its parent sees the status
            // HOST(thread): the isolate worker's end, after its VM served
            std::process::exit(i32::from(served.is_err() || shutdown.is_err()));
        }
        served
    }
}

// Worker VMs need a Unix SOCK_SEQPACKET pair.
#[cfg(all(test, target_os = "linux"))]
mod tests;
