//! GNU process.c and callproc.c operating-system mechanics: process objects'
//! native state, descriptors, spawning, reaping and polling. Nothing here
//! calls Lisp; the wait loop that runs filters, sentinels and timers is Lisp
//! (lisp/vm/subprocess.el) over the leaf primitives in prims/process.rs.
use crate::Value;
use std::collections::BTreeMap;
use std::io;
use endpoint::{Endpoint, WaitSource};

pub(crate) mod endpoint;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// Lisp-visible slots of GNU's `struct Lisp_Process`, traced by the collector.
#[derive(Clone, Copy)]
pub(crate) enum Slot {
    Name,
    Command,
    Filter,
    Sentinel,
    Log,
    Buffer,
    Childp,
    Plist,
    Type,
    Mark,
    Status,
    Decode,
    Encode,
    /// GNU proc_decode_coding_system: what output is decoded with, set where
    /// setup_process_coding_systems runs and by each read; nil until then.
    Decoder,
    Stderrproc,
    TtyName,
}
pub(crate) const SLOTS: usize = Slot::TtyName as usize + 1;

/// The hidden variable that holds GNU's `Vprocess_alist`: (NAME . PROCESS)
/// for every process `process-list` names.
pub(crate) const PROCESS_ALIST: &str = "#:vm2-process-alist";

/// A process object. Its descriptors live in [`Table`] under `serial`, so a
/// moved or copied object never owns an OS resource.
#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: process accessors
pub(crate) struct Process {
    pub slots: [Value; SLOTS],
    pub serial: u64,
    /// GNU p->pid: 0 for none, -2 for a pty-only process.
    pub pid: i64,
    /// A copy's process has ended (`world::save`): its pipes, pty and
    /// child were never the copy's.
    #[snapshot(fresh)]
    pub alive: bool,
    pub tick: u64,
    pub update_tick: u64,
    /// GNU raw_status and raw_status_new: a wait status not yet converted.
    pub raw_status: Option<i32>,
    pub kill_without_query: bool,
    pub inherit_coding: bool,
    pub pty_in: bool,
    pub pty_out: bool,
    pub nbytes_read: u64,
    pub readmax: usize,
}

impl Process {
    pub(crate) fn new(serial: u64, readmax: usize) -> Self {
        Process {
            slots: [Value::NIL; SLOTS],
            serial,
            pid: 0,
            alive: false,
            tick: 0,
            update_tick: 0,
            raw_status: None,
            kill_without_query: false,
            inherit_coding: false,
            pty_in: false,
            pty_out: false,
            nbytes_read: 0,
            readmax,
        }
    }
    pub(crate) fn get(&self, slot: Slot) -> Value {
        self.slots[slot as usize]
    }
    pub(crate) fn set(&mut self, slot: Slot, value: Value) {
        self.slots[slot as usize] = value;
    }
    pub(crate) fn visit_values(&mut self, f: &mut dyn FnMut(&mut Value)) {
        self.slots.iter_mut().for_each(f);
    }
    pub(crate) fn storage_bytes(&self) -> usize {
        size_of::<Process>()
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct StreamDecodeState { pub utf16_surrogate: u32, pub utf16_bom_checked: bool }

/// GNU's open_fd[] and infd/outfd for one process.
#[cfg_attr(windows, expect(dead_code, reason = "nothing on Windows makes a child yet"))]
#[derive(Default)]
pub(crate) struct Channel {
    pub infd: Option<Endpoint>,
    pub outfd: Option<Endpoint>,
    /// open_fd[SUBPROCESS_STDIN]: a pipe process's unread input end.
    pub child_stdin: Option<Endpoint>,
    /// open_fd[SUBPROCESS_STDOUT]: write end lent to a child as stderr.
    pub child_stdout: Option<Endpoint>,
    /// A Linux pidfd: readable when the child exits (GNU's SIGCHLD wakeup).
    pub pidfd: Option<Endpoint>,
    /// The child's pid, also its process group (POSIX_SPAWN_SETSID).
    pub pid: i32,
    /// GNU decoding_buf: undecoded bytes held over to the next read.
    pub carryover: Vec<u8>,
    /// Per-channel UTF-16 streaming decoder state across reads.
    pub decode: StreamDecodeState,
    /// GNU write_queue: bytes not yet written, taken as the peer reads.
    pub pending: std::collections::VecDeque<u8>,
    /// `set-process-framing': output split into frames before Lisp sees it.
    pub framer: Option<crate::framing::Framer>,
    /// add_process_read_fd: the wait polls `infd'.
    pub reading: bool,
    /// :nowait connection addresses still to try (NON_BLOCKING_CONNECT_FD).
    pub connecting: Option<Vec<std::net::SocketAddr>>,
    /// CODING_MODE_LAST_BLOCK: EOF was seen and the carryover flushed.
    pub last_block: bool,
    /// TLS session `gnutls-boot' started; reads/writes use it when READY.
    pub tls: Option<Box<crate::tls::Session>>,
    /// `gnutls-deinit' stage while no session is attached.
    pub tls_stage: u8,
    pub remote_proc: Option<(String, u64)>,
}

#[derive(Default)]
pub(crate) struct Table {
    channels: BTreeMap<u64, Channel>,
    next: u64,
    /// GNU process_tick.
    pub tick: u64,
    /// GNU update_tick.
    pub update_tick: u64,
    /// GNU deleted_pid_list: killed children not yet reaped, with an unlink path.
    pub deleted: Vec<(i32, Option<std::path::PathBuf>)>,
    /// GNU last_read_channel, as a serial.
    pub last_read: u64,
    /// How many selects found something ready: the command loop's idle
    /// wait asks whether its pass handled anything.
    pub activity: u64,
    /// GNU connect_counter: how many connections servers have accepted,
    /// naming those whose peer has no host.
    pub connect_counter: u64,
    /// What `process_read' reads into, kept from read to read: only its
    /// first is zeroed.  Empty while a read holds it.
    pub read_buffer: Vec<u8>,
    /// `call-process' children waited for across parks, by wait id.
    waits: BTreeMap<u64, ChildWait>,
    next_wait: u64,
}

/// A `call-process' child between its wait's parks: its descriptors and
/// the output read so far (`prim/leaf/call_process_wait.rs`).
pub(crate) struct ChildWait {
    pub pid: i32,
    pub pidfd: Option<Endpoint>,
    pub reader: Option<Endpoint>,
    pub bytes: Vec<u8>,
    pub budget_expired: bool,
}

impl Table {
    /// No channel, no child waited for and no child left to reap.
    pub(crate) fn is_empty(&self) -> bool {
        self.channels.is_empty() && self.waits.is_empty() && self.deleted.is_empty()
    }
    pub(crate) fn insert_wait(&mut self, child: ChildWait) -> u64 {
        self.next_wait += 1;
        self.waits.insert(self.next_wait, child);
        self.next_wait
    }
    /// The child wait ID, which its continuation's saved id names until
    /// `take_wait`.
    pub(crate) fn wait_mut(&mut self, id: u64) -> &mut ChildWait {
        self.waits.get_mut(&id).expect("a call-process wait outlives its continuation")
    }
    pub(crate) fn take_wait(&mut self, id: u64) -> ChildWait {
        self.waits.remove(&id).expect("a call-process wait outlives its continuation")
    }
    pub(crate) fn insert(&mut self, channel: Channel) -> u64 {
        self.next += 1;
        self.channels.insert(self.next, channel);
        self.next
    }
    pub(crate) fn get(&self, serial: u64) -> Option<&Channel> {
        self.channels.get(&serial)
    }
    pub(crate) fn get_mut(&mut self, serial: u64) -> Option<&mut Channel> {
        self.channels.get_mut(&serial)
    }
    /// deactivate_process: close every descriptor.
    pub(crate) fn remove(&mut self, serial: u64) -> Option<Channel> {
        self.channels.remove(&serial)
    }
    /// Whether PID, a child handed to the reaper of deleted children, is still
    /// owned there: false once it is reaped, the positive notice of its death.
    pub(crate) fn owns(&self, pid: i32) -> bool {
        self.deleted.iter().any(|&(owned, _)| owned == pid)
    }
    /// Whether killed children wait to be reaped (`reap_deleted`).
    pub(crate) fn has_deleted(&self) -> bool {
        !self.deleted.is_empty()
    }
    /// Reap killed children recorded by `delete-process' and `call-process'.
    pub(crate) fn reap_deleted(&mut self) {
        self.deleted.retain(|(pid, file)| {
            let done = reaped(*pid);
            if done && let Some(file) = file {
                // HOST(via reap_children): the reap's unlink
                let _ = crate::host::remove_file(file);
            }
            if done { crate::isolate::child_reaped(*pid); }
            !done
        });
    }
}

/// Whether any of FDS has an event now, without waiting: what an
/// embedder's idle work asks between its steps (romacs-vm-gui's live
/// image), as `ProcessWatch` would wake it.
#[must_use]
pub fn ready_now(fds: &[(WaitSource, i16)]) -> bool {
    poll_now(fds).is_ok_and(|events| events.iter().any(|&event| event != 0))
}

/// FDS's events now, without waiting: a query, which any caller may make.
///
/// # Errors
/// The poll's, an interrupted one retried.
pub fn poll_now(fds: &[(WaitSource, i16)]) -> io::Result<Vec<i16>> {
    loop {
        match poll_sources(fds, 0) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            polled => return polled,
        }
    }
}

/// POLLED, with an interrupted poll a wake with no events on its N
/// descriptors.
fn woken(polled: io::Result<Vec<i16>>, n: usize) -> io::Result<Vec<i16>> {
    match polled {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(vec![0; n]),
        polled => polled,
    }
}

/// Retry STEP on EINTR with the remaining time until DEADLINE, unless STOP
/// says the wait owner has a cancellation or debug condition to act on.
fn poll_with(
    count: usize,
    timeout: Option<std::time::Duration>,
    mut stop: impl FnMut() -> bool,
    mut step: impl FnMut(i32) -> io::Result<Vec<i16>>,
) -> io::Result<Vec<i16>> {
    let deadline = timeout.map(|d| crate::host::monotonic() + d);
    loop {
        let millis = match deadline {
            None => -1,
            Some(end) => {
                let left = end.saturating_duration_since(crate::host::monotonic());
                // Round up, so a wait never returns before its deadline.
                i32::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX)
            }
        };
        match step(millis) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                if stop() || deadline.is_some_and(|end| crate::host::monotonic() >= end) {
                    return Ok(vec![0; count]);
                }
            }
            polled => return polled,
        }
    }
}

/// FDS polled for at most TIMEOUT, retrying EINTR with the remaining time
/// until STOP says the wait owner has a cancellation or debug condition.
pub(crate) fn poll_retrying(fds: &[(WaitSource, i16)], timeout: Option<std::time::Duration>, stop: impl FnMut() -> bool) -> io::Result<Vec<i16>> {
    poll_with(fds.len(), timeout, stop, |millis| poll_sources(fds, millis))
}

/// FDS polled for at most TIMEOUT: a wait, which its caller runs in
/// `Vm::wait` (or off the mutator). Returns zeroed events on EINTR so callers
/// without a stop predicate can act on pending signals and debug-on-event
/// immediately; wait owners that want EINTR retries call `poll_retrying`.
pub(crate) fn poll(fds: &[(WaitSource, i16)], timeout: Option<std::time::Duration>) -> io::Result<Vec<i16>> {
    let millis = match timeout {
        None => -1,
        // Round up, so a wait never returns before its deadline.
        Some(d) => i32::try_from(d.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX),
    };
    woken(poll_sources(fds, millis), fds.len())
}

/// A socket address as conv_sockaddr_to_lisp reads it: IPv4 and IPv6 with
/// their port, or a local socket's path (empty for an unnamed socket).
#[cfg_attr(windows, expect(dead_code, reason = "nothing on Windows connects yet"))]
pub(crate) enum Address {
    V4([u8; 4], u16),
    V6([u16; 8], u16),
    Local(Vec<u8>),
}

/// How a child's state changed, as its wait status says (`change`).
#[cfg_attr(windows, expect(dead_code, reason = "nothing on Windows gives a wait status yet"))]
pub(crate) enum Change {
    Stopped(i32),
    Exited(i32),
    Signaled { signal: i32, core: bool },
    /// No status the system gives.
    Unknown,
}

/// GNU's strsignal text for SIGNAL (glibc's English table).
pub(crate) fn signal_description(signal: i32) -> Option<String> {
    crate::host::signal_text(signal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_with_retries_eintr_until_ready_or_stopped() {
        let mut calls = 0;
        let revents = poll_with(1, Some(std::time::Duration::from_millis(200)), || false, |millis| {
            calls += 1;
            assert!(millis > 0, "remaining time must stay positive while retrying");
            if calls < 3 { Err(io::Error::from(io::ErrorKind::Interrupted)) } else { Ok(vec![endpoint::READABLE]) }
        }).unwrap();
        assert_eq!(calls, 3);
        assert_eq!(revents, vec![endpoint::READABLE]);

        let stopped = std::cell::Cell::new(false);
        let mut stop_calls = 0;
        let revents = poll_with(2, Some(std::time::Duration::from_millis(500)), || stopped.get(), |_| {
            stop_calls += 1;
            stopped.set(true);
            Err(io::Error::from(io::ErrorKind::Interrupted))
        }).unwrap();
        assert_eq!(stop_calls, 1, "must return immediately on EINTR when owner stop fires");
        assert_eq!(revents, vec![0, 0]);
    }
}
