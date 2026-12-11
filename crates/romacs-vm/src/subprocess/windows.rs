//! What processes, terminals and sockets are on Windows: none yet. The VM
//! starts no child there (`host::command`), so no number is a child of this
//! process, and what asks after one gets what Unix says of a number that is
//! no child's. Nothing makes an endpoint, so what takes one is never called:
//! `read` to `tty_pgrp` are what a backend for pipes and sockets supplies.
use super::endpoint::EndpointRef;
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use crate::host::unavailable;

impl Table {
    /// A session's end: no `call-process` child is waited for.
    #[expect(clippy::unused_self, reason = "the table is what Unix ends the waits of")]
    pub(crate) fn end_waits(&mut self) {}
}

/// Whether PID is no longer this host's child to wait for: none is.
pub(super) fn reaped(_: i32) -> bool {
    true
}

/// Whether child PID has ended, or is no child of this host's: none is.
pub(crate) fn exited(_: i32) -> bool {
    true
}

/// How child PID's state changed: there is none to change.
pub(crate) fn wait_status(_: i32, _: bool) -> Option<i32> {
    None
}

/// Wait for PID to end: refused, as it is no child of this host's.
pub(crate) fn wait_blocking(_: i32) -> io::Result<i32> {
    Err(unavailable("Processes are"))
}

/// SIGNAL to PID: refused, and never read as PID being gone.
pub(crate) fn signal(_: i32, _: i32) -> io::Result<()> {
    Err(unavailable("Signals are"))
}

/// End the child PID a wait gave up: there is none.
pub(crate) fn stop_child(_: i32, _: bool) {}

/// No wait status is given here, so none is read.
pub(crate) fn change(_: i32) -> Change {
    Change::Unknown
}

/// No wait status is given here, so none is read.
pub(crate) fn ending(_: i32) -> Option<(&'static str, i32)> {
    None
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

/// The null device, as an output's end: refused, as no process has one.
pub(crate) fn null_end() -> io::Result<Endpoint> {
    Err(unavailable("Processes are"))
}

/// What an embedder's blocking wait watches processes with: there is nothing
/// to watch, and no value of this.
pub struct ProcessWatch(std::convert::Infallible);

impl ProcessWatch {
    /// # Errors
    /// Always: no process has a source to wait on.
    pub fn start(_: Vec<(WaitSource, i16)>, _: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        Err(unavailable("Waiting for processes is"))
    }
}

/// A wait for at most MILLIS (0: none, a query; -1: no bound), as poll(2)'s
/// on no descriptor: its time alone. FDS is empty, as nothing makes a source
/// yet, and is refused otherwise. So is a wait with no bound, which nothing
/// could end: one a press can end comes here in slices (`Vm::block`).
pub(super) fn poll_sources(fds: &[(WaitSource, i16)], millis: i32) -> io::Result<Vec<i16>> {
    if !fds.is_empty() {
        return Err(unavailable("Waiting for a process is"));
    }
    let millis = u64::try_from(millis).map_err(|_| unavailable("Waiting without an end is"))?;
    if millis != 0 {
        crate::host::blocking("poll", "block", || std::thread::sleep(std::time::Duration::from_millis(millis)));
    }
    Ok(Vec::new())
}

pub(crate) fn read(fd: EndpointRef<'_>, _: &mut [u8]) -> io::Result<usize> {
    fd.none()
}

pub(crate) fn write(fd: EndpointRef<'_>, _: &[u8]) -> io::Result<usize> {
    fd.none()
}

pub(crate) fn end_output(fd: EndpointRef<'_>) {
    fd.none()
}

pub(crate) fn set_nonblocking(fd: EndpointRef<'_>) -> io::Result<()> {
    fd.none()
}

pub(crate) fn dup(fd: &Endpoint) -> io::Result<Endpoint> {
    fd.none()
}

pub(crate) fn socket_address(fd: EndpointRef<'_>, _: bool) -> io::Result<Option<Address>> {
    fd.none()
}

pub(crate) fn accept(listener: EndpointRef<'_>) -> io::Result<(Endpoint, Option<Address>)> {
    listener.none()
}

pub(crate) fn socket_error(fd: EndpointRef<'_>) -> i32 {
    fd.none()
}

pub(crate) fn tty_eof_char(fd: EndpointRef<'_>) -> u8 {
    fd.none()
}

pub(crate) fn tty_pgrp(fd: EndpointRef<'_>) -> Option<i32> {
    fd.none()
}

/// The name of signal SIGNUM: none can be sent, so none has one.
pub(crate) fn signal_name(_: i32) -> Option<String> {
    None
}

/// The largest signal number: there are none.
pub(crate) fn signal_bound() -> i32 {
    -1
}

/// The number of the signal NAME: no name has one.
pub(crate) fn signal_number(_: &str) -> Option<i32> {
    None
}
