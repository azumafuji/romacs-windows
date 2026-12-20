//! What processes are on Windows: children Romacs starts with
//! `CreateProcessW`, read, written and waited on through the host's wait
//! registry, and signalled through their jobs (`host::proc_windows`).
//! Terminals and sockets are none yet: what takes one refuses.
//!
//! A child's wait status here is its exit code (`children::ended`): its
//! own, or one that records the signal Romacs ended it for. Four signals
//! have a Windows counterpart: INT (Ctrl-Break to its group), and HUP, KILL
//! and TERM (its job ended); no other is sent.
use super::endpoint::{EndpointRef, Registration};
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use crate::host::proc_windows;
use crate::host::unavailable;

const HUP: i32 = 1;
const INT: i32 = 2;
const KILL: i32 = 9;
const TERM: i32 = 15;
/// The signals Windows has a counterpart of, by number and name.
const SIGNALS: [(i32, &str); 4] = [(HUP, "HUP"), (INT, "INT"), (KILL, "KILL"), (TERM, "TERM")];
/// What a process the console's Ctrl-C or Ctrl-Break ended exits with: read
/// as SIGINT's end, as GNU reads it.
const CONTROL_C_EXIT: u32 = 0xC000_013A;

impl Drop for Table {
    /// `shut_down_emacs`'s `kill_buffer_processes` at the VM's end: each live
    /// child's job ends what it holds, as Unix hangs up a live child's
    /// group, a `call-process` child's too (`end_waits`), and the deleted
    /// children's handles close.
    fn drop(&mut self) {
        self.end_waits();
        for channel in self.channels.values() {
            if channel.pidfd.is_some() && let Ok(pid) = u32::try_from(channel.pid) {
                proc_windows::forget(pid);
            }
        }
        for (pid, _) in std::mem::take(&mut self.deleted) {
            if let Ok(pid) = u32::try_from(pid) { proc_windows::forget(pid); }
        }
    }
}

impl Table {
    /// The `call-process` children parked turns wait for, ended at the
    /// session's or the VM's end with their jobs, as Unix hangs up their
    /// groups (SIGHUP), and let go.
    pub(crate) fn end_waits(&mut self) {
        for child in std::mem::take(&mut self.waits).into_values() {
            if let Ok(pid) = u32::try_from(child.pid) {
                let _ = proc_windows::terminate(pid, HUP);
                proc_windows::forget(pid);
            }
        }
    }
}

/// Whether PID is no longer Romacs's child to wait for: its exit taken now,
/// or none of Romacs's.
pub(super) fn reaped(pid: i32) -> bool {
    let Ok(pid) = u32::try_from(pid) else { return true };
    if !proc_windows::exited_now(pid) { return false; }
    proc_windows::ended(pid);
    true
}

/// Whether child PID has ended, its exit left for the wait that takes it:
/// true too once it is no child of Romacs's.
pub(crate) fn exited(pid: i32) -> bool {
    u32::try_from(pid).map_or(true, proc_windows::exited_now)
}

/// `child_status_changed`: PID's exit code once it exited, taken; None while
/// it runs. Windows gives no stop and no continuation.
pub(crate) fn wait_status(pid: i32, _: bool) -> Option<i32> {
    let code = proc_windows::ended(u32::try_from(pid).ok()?)?;
    Some(code.cast_signed())
}

/// Wait for child PID to end, in place, and take its exit code: what
/// `call-process` asks once its wait saw the end.
///
/// # Errors
/// PID is no child of Romacs's: ECHILD, as `waitpid` says.
pub(crate) fn wait_blocking(pid: i32) -> io::Result<i32> {
    let code = u32::try_from(pid).ok().and_then(proc_windows::wait).ok_or_else(|| crate::host::c_error(libc::ECHILD))?;
    Ok(code.cast_signed())
}

/// SIGNAL to child PID (or its group, PID negated, which is the same here):
/// 0 probes liveness via `host::process_state`; INT sends Ctrl-Break to a
/// managed child's group; HUP, KILL and TERM terminate a managed child's job
/// or fall back to `TerminateProcess` for an external PID.
pub(crate) fn signal(pid: i32, signal: i32) -> io::Result<()> {
    let pid = pid.unsigned_abs();
    match signal {
        0 => {
            if pid == 0 {
                return Err(crate::host::c_error(libc::ESRCH));
            }
            match crate::host::process_state(i64::from(pid)) {
                crate::host::Liveness::Alive | crate::host::Liveness::Denied => Ok(()),
                _ => Err(crate::host::c_error(libc::ESRCH)),
            }
        }
        INT => proc_windows::interrupt(pid),
        HUP | KILL | TERM => proc_windows::terminate(pid, signal),
        _ => Err(io::Error::new(io::ErrorKind::Unsupported, format!("Signal {signal} is not available on Windows"))),
    }
}

/// SIGINT, or with HARD SIGKILL, to child PID.
pub(crate) fn stop_child(pid: i32, hard: bool) {
    let _ = signal(pid, if hard { KILL } else { INT });
}

/// What wait status W, an exit code, says: a signal when Romacs ended the
/// child for one, or the console's Ctrl-C or Ctrl-Break ended it; else the
/// child's own exit, its whole code.
pub(crate) fn change(w: i32) -> Change {
    let code = w.cast_unsigned();
    let signal = (code & 0xff).cast_signed();
    if code & !0xff == proc_windows::TERMINATED && SIGNALS.iter().any(|&(n, _)| n == signal) {
        Change::Signaled { signal, core: false }
    } else if code == CONTROL_C_EXIT {
        Change::Signaled { signal: INT, core: false }
    } else {
        Change::Exited(w)
    }
}

/// How wait status W says a process ended: by which signal, or with which
/// exit code.
#[expect(clippy::unnecessary_wraps, reason = "Unix's shape")]
pub(crate) fn ending(w: i32) -> Option<(&'static str, i32)> {
    Some(match change(w) {
        Change::Signaled { signal, .. } => ("signal", signal),
        _ => ("exit", w),
    })
}

/// Whether DIR can be a process's directory: one whose entries this user may
/// list, which is more than entering it needs. Nothing asks Windows for the
/// right to enter alone yet.
pub(crate) fn accessible_directory(dir: &[u8]) -> io::Result<()> {
    let path = crate::host::file_path(dir.to_vec())?;
    crate::host::read_dir(path).map(drop).map_err(|error| {
        // Its own words, without its number: that is Windows's, and Lisp
        // reads a number as C's.
        let text = error.to_string();
        io::Error::new(error.kind(), text.rsplit_once(" (os error ").map_or(text.as_str(), |(words, _)| words))
    })
}

/// The null device, as an output's end: a source that takes every byte.
pub(crate) fn null_end() -> io::Result<Endpoint> {
    proc_windows::add_null().map(|key| Endpoint::Source(Registration(key)))
}

/// A thread waiting, for a host's blocking wait, until one of a set of
/// process sources (`Vm::process_wait_fds`) is ready, which it reports once
/// through READY; dropping it ends the wait. Its own wake source stops it.
pub struct ProcessWatch {
    wake: WaitSource,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ProcessWatch {
    /// # Errors
    /// The registry's, or the thread's start.
    pub fn start(mut fds: Vec<(WaitSource, i16)>, ready: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        let wake = proc_windows::add_wake()?;
        fds.push((wake, endpoint::READABLE));
        // HOST(pure): starts a thread of this process, no outside resource (rule 5)
        let started = std::thread::Builder::new().name("process-watch".into()).spawn(move || loop {
            let events = proc_windows::poll(&fds, -1);
            let (watched, stopped) = events.split_at(events.len() - 1);
            if stopped[0] != 0 { return; }
            if watched.iter().any(|&event| event != 0) {
                ready();
                return;
            }
        });
        match started {
            Ok(thread) => Ok(Self { wake, thread: Some(thread) }),
            Err(error) => {
                proc_windows::close(wake);
                Err(error)
            }
        }
    }
}

impl Drop for ProcessWatch {
    fn drop(&mut self) {
        proc_windows::wake(self.wake);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
        proc_windows::close(self.wake);
    }
}

/// A wait for at most MILLIS (0: none, a query; -1: no bound) on FDS, the
/// registry's sources. With none, as poll(2)'s on no descriptor: its time
/// alone, and a wait with no bound is refused, as nothing could end it: one
/// a press can end comes here in slices (`Vm::block`).
pub(super) fn poll_sources(fds: &[(WaitSource, i16)], millis: i32) -> io::Result<Vec<i16>> {
    if !fds.is_empty() { return Ok(proc_windows::poll(fds, millis)); }
    let millis = u64::try_from(millis).map_err(|_| unavailable("Waiting without an end is"))?;
    if millis != 0 {
        crate::host::blocking("poll", "block", || std::thread::sleep(std::time::Duration::from_millis(millis)));
    }
    Ok(Vec::new())
}

/// The error of a plain handle asked what only a source does.
fn no_source() -> io::Error {
    crate::host::c_error(libc::EBADF)
}

/// `emacs_read`: bytes, Ok(0) at the end, "would block" while none came.
pub(crate) fn read(fd: EndpointRef<'_>, buf: &mut [u8]) -> io::Result<usize> {
    match fd {
        Endpoint::Source(source) => proc_windows::read(source.0, buf),
        Endpoint::Handle(_) => Err(no_source()),
    }
}

/// One nonblocking write: bytes taken, 0 while one is in flight.
pub(crate) fn write(fd: EndpointRef<'_>, buf: &[u8]) -> io::Result<usize> {
    match fd {
        Endpoint::Source(source) => proc_windows::write(source.0, buf),
        Endpoint::Handle(_) => Err(no_source()),
    }
}

/// A socket's end of output (`SD_SEND`); a pipe's end is its closing
/// (`process_send_eof` drops it).
pub(crate) fn end_output(fd: EndpointRef<'_>) {
    if let Endpoint::Source(source) = fd {
        proc_windows::shutdown_write(source.0);
    }
}

/// Sources never block, and a plain handle is never read here.
#[expect(clippy::unnecessary_wraps, reason = "Unix's shape")]
pub(crate) fn set_nonblocking(_: EndpointRef<'_>) -> io::Result<()> {
    Ok(())
}

/// A plain handle's duplicate, not inheritable: a pipe process's end lent to
/// a child. A socket source shares its entry across two registry slots.
pub(crate) fn dup(fd: &Endpoint) -> io::Result<Endpoint> {
    match fd {
        // HOST(acquisition): duplicates a pipe's end a child is lent
        Endpoint::Handle(handle) => handle.try_clone().map(Endpoint::Handle),
        Endpoint::Source(source) => proc_windows::dup_socket(source.0).map(|key| Endpoint::Source(Registration(key))),
    }
}

pub(crate) fn socket_address(fd: EndpointRef<'_>, local: bool) -> io::Result<Option<Address>> {
    match fd {
        Endpoint::Source(source) => proc_windows::socket_address(source.0, local),
        Endpoint::Handle(_) => Err(no_source()),
    }
}

pub(crate) fn accept(fd: EndpointRef<'_>) -> io::Result<(Endpoint, Option<Address>)> {
    crate::host::accept(fd)
}

/// `SO_ERROR` or pending connect error for socket FD.
pub(crate) fn socket_error(fd: EndpointRef<'_>) -> i32 {
    match fd {
        Endpoint::Source(source) => proc_windows::socket_error(source.0),
        Endpoint::Handle(_) => libc::EBADF,
    }
}

/// No terminal is made, so a process's end of input is never a character.
pub(crate) fn tty_eof_char(_: EndpointRef<'_>) -> u8 {
    4
}

/// No terminal is made, so none has a foreground group.
pub(crate) fn tty_pgrp(_: EndpointRef<'_>) -> Option<i32> {
    None
}

/// The name of signal SIGNUM, for those Windows has a counterpart of.
pub(crate) fn signal_name(signum: i32) -> Option<String> {
    SIGNALS.iter().find(|&&(n, _)| n == signum).map(|&(_, name)| name.to_owned())
}

/// The largest signal number with a name.
pub(crate) fn signal_bound() -> i32 {
    TERM
}

/// The number of signal NAME (`SIG` optional, any case), for those Windows
/// has a counterpart of.
pub(crate) fn signal_number(name: &str) -> Option<i32> {
    let name = name.strip_prefix("SIG").or_else(|| name.strip_prefix("sig")).unwrap_or(name).to_ascii_uppercase();
    SIGNALS.iter().find(|&&(_, n)| n == name).map(|&(number, _)| number)
}
