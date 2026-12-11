//! What processes, terminals and sockets are on Unix: children spawned,
//! signalled and reaped, descriptors read, written and polled.
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use rustix::termios::Termios;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};

impl Drop for Table {
    /// shut_down_emacs's kill_buffer_processes (Qnil): SIGHUP to the group of
    /// each child not yet reaped (unreaped, so its pid is not reused). The
    /// host outlives the VM, so these and the deleted children then pass to
    /// the host's reaper where GNU leaves them to init.
    fn drop(&mut self) {
        let waited = self.hang_up_waits();
        let deleted = std::mem::take(&mut self.deleted).into_iter().map(|(pid, file)| {
            // HOST(thread): the VM's end: its table drops with it, and no turn follows
            Orphan { pid, pidfd: crate::host::pidfd_open(pid), file }
        });
        let live = self.channels.values_mut().filter(|c| c.pidfd.is_some() && c.pid > 0).map(|c| {
            // HOST(thread): the VM's end: its table drops with it, and no turn follows
            let _ = crate::host::kill(-c.pid, libc::SIGHUP);
            Orphan { pid: c.pid, pidfd: c.pidfd.take(), file: None }
        });
        let orphans: Vec<Orphan> = deleted.chain(live).chain(waited).collect();
        REAPER.adopt(orphans, spawn_reaper);
    }
}

impl Table {
    /// SIGHUP to the group of each `call-process` child a parked turn waits
    /// for, as shut_down_emacs's kill_buffer_processes: the session ends
    /// with them (`Vm::end_session`), or the VM does.
    fn hang_up_waits(&mut self) -> Vec<Orphan> {
        std::mem::take(&mut self.waits).into_values().map(|c| {
            // HOST(thread): the session's or the VM's end: no turn resumes after it
            let _ = crate::host::kill(-c.pid, libc::SIGHUP);
            Orphan { pid: c.pid, pidfd: c.pidfd, file: None }
        }).collect()
    }
    /// `hang_up_waits` at the session's end, the children to the reaper.
    pub(crate) fn end_waits(&mut self) {
        let orphans = self.hang_up_waits();
        if !orphans.is_empty() { REAPER.adopt(orphans, spawn_reaper); }
    }
}

/// A child no VM owns any more: its pid, a pidfd readable once it exits, and
/// a file to unlink once it is reaped.
pub(super) struct Orphan {
    pid: i32,
    pidfd: Option<OwnedFd>,
    file: Option<std::path::PathBuf>,
}

/// The host's one reaper thread, shared by every VM. An orphan's pid stays
/// registered here, its only owner, until it is waited for exactly once:
/// unreaped, the pid cannot be reused, and no second waiter exists to reap a
/// reused one.
#[derive(Default)]
pub(super) struct Reaper {
    // CELL(Plain)
    state: std::sync::Mutex<Reaping>,
}

#[derive(Default)]
struct Reaping {
    orphans: Vec<Orphan>,
    /// The running thread's eventfd, None until a start succeeds.
    wake: Option<std::fs::File>,
}

static REAPER: Reaper = Reaper { state: std::sync::Mutex::new(Reaping { orphans: Vec::new(), wake: None }) };

/// Starts the reaper's thread: production's [`spawn_reaper`], or a test's.
type Start = fn(Box<dyn FnOnce() + Send>) -> io::Result<()>;

pub(super) fn spawn_reaper(run: Box<dyn FnOnce() + Send>) -> io::Result<()> {
    // HOST(pure): starts a thread of this process, no outside resource (rule 5)
    std::thread::Builder::new().name("romacs-reaper".into()).stack_size(64 * 1024).spawn(run).map(drop)
}

impl Reaper {
    fn lock(&self) -> std::sync::MutexGuard<'_, Reaping> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Register ORPHANS and wake the thread, or start it. A start that fails
    /// keeps every orphan registered; the next handoff, a VM's drop or a
    /// process creation, tries again.
    fn adopt(&'static self, orphans: Vec<Orphan>, start: Start) {
        let mut state = self.lock();
        let fresh = !orphans.is_empty();
        for orphan in orphans {
            match state.orphans.iter_mut().find(|o| o.pid == orphan.pid) {
                Some(known) => known.file = known.file.take().or(orphan.file),
                None => state.orphans.push(orphan),
            }
        }
        if let Some(wake) = &state.wake {
            if !fresh {
                return;
            }
            let _ = std::io::Write::write(&mut &*wake, &1u64.to_ne_bytes());
        } else if !state.orphans.is_empty() {
            state.wake = self.start(start).ok();
        }
    }

    fn start(&'static self, start: Start) -> io::Result<std::fs::File> {
        // HOST(via process_spawn): the reaper starts with a spawn
        let wake = std::fs::File::from(crate::host::eventfd()?);
        // HOST(pure): in-process: a duplicate in this process's own descriptor table
        let read_end = wake.try_clone()?;
        start(Box::new(move || self.run(read_end)))?;
        Ok(wake)
    }

    /// Poll the orphans' pidfds and WAKE, then reap whichever ended. Only
    /// this thread removes orphans, so the polled descriptors stay open. An
    /// orphan without a pidfd is checked every 100ms.
    fn run(&self, wake: std::fs::File) {
        loop {
            let (fds, timeout) = {
                let state = self.lock();
                let fds: Vec<_> = std::iter::once(wake.as_raw_fd()).chain(state.orphans.iter().filter_map(|o| o.pidfd.as_ref().map(|fd| fd.as_raw_fd()))).map(|fd| (fd, libc::POLLIN)).collect();
                (fds, state.orphans.iter().any(|o| o.pidfd.is_none()).then(|| std::time::Duration::from_millis(100)))
            };
            let _ = poll(&fds, timeout);
            let _ = std::io::Read::read(&mut &wake, &mut [0; 8]);
            self.lock().orphans.retain(|o| !reap(o));
        }
    }
}

/// Wait for ORPHAN without blocking, then unlink its file: true once it is
/// no longer this host's child to wait for.
fn reap(orphan: &Orphan) -> bool {
    if !reaped(orphan.pid) {
        return false;
    }
    if let Some(file) = &orphan.file {
        // HOST(thread): the host's reaper thread, which holds no Vm
        let _ = crate::host::remove_file(file);
    }
    true
}

/// Wait for PID without blocking: true once it is no longer this host's
/// child to wait for (reaped now, or not a child).
pub(super) fn reaped(pid: i32) -> bool {
    let Some(pid) = child(pid) else { return true };
    loop {
        // HOST(take): reaps a finished child without blocking: its exit is consumed
        match rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG) {
            Err(rustix::io::Errno::INTR) => {}
            Ok(None) => return false,
            Ok(Some(_)) | Err(_) => return true,
        }
    }
}

/// The child PID names: None for 0 or a negative number, which waitpid
/// would read as a process group.
fn child(pid: i32) -> Option<rustix::process::Pid> {
    if pid > 0 { rustix::process::Pid::from_raw(pid) } else { None }
}

pub(crate) fn last_error() -> io::Error {
    io::Error::last_os_error()
}

pub(crate) fn set_nonblocking(fd: BorrowedFd<'_>) -> io::Result<()> {
    let flags = rustix::fs::fcntl_getfl(fd)?;
    // HOST(pure): in-process: this session's own end of a pipe, pty or socket it made
    Ok(rustix::fs::fcntl_setfl(fd, flags | rustix::fs::OFlags::NONBLOCK)?)
}

pub(crate) fn dup(fd: &OwnedFd) -> io::Result<OwnedFd> {
    // HOST(pure): in-process: a duplicate in this process's own descriptor table
    fd.try_clone()
}

/// The terminal modes of the pty on FD, or None if it is not one.
pub(crate) fn terminal_modes(fd: BorrowedFd<'_>) -> Option<Termios> {
    // HOST(pure): a terminal's modes: a query
    rustix::termios::tcgetattr(fd).ok()
}

/// sysdep.c child_setup_tty: the terminal modes a pty child starts with.
pub(crate) fn child_setup_tty(fd: BorrowedFd<'_>) {
    use rustix::termios::{ControlModes, InputModes, LocalModes, OptionalActions, OutputModes, SpecialCodeIndex};
    let Some(mut s) = terminal_modes(fd) else { return };
    s.output_modes |= OutputModes::OPOST;
    s.output_modes &= !OutputModes::ONLCR;
    s.output_modes &= !(OutputModes::NLDLY | OutputModes::CRDLY | OutputModes::TABDLY | OutputModes::BSDLY
        | OutputModes::VTDLY | OutputModes::FFDLY);
    s.local_modes &= !LocalModes::ECHO;
    s.local_modes |= LocalModes::ISIG;
    s.input_modes &= !(InputModes::IUCLC | InputModes::ISTRIP);
    s.output_modes &= !(OutputModes::OLCUC | OutputModes::TAB3);
    s.control_modes = (s.control_modes & !ControlModes::CSIZE) | ControlModes::CS8;
    s.special_codes[SpecialCodeIndex::VERASE] = 0xff;
    s.special_codes[SpecialCodeIndex::VKILL] = 0xff;
    // GNU keeps ICANON on and sets VEOF to C-d (sysdep.c:588-606).
    s.local_modes |= LocalModes::ICANON;
    s.special_codes[SpecialCodeIndex::VEOF] = 4;
    s.special_codes[SpecialCodeIndex::VEOL] = 0xff;
    // HOST(pure): in-process: the modes of a pty this session made, before any child has it
    let _ = rustix::termios::tcsetattr(fd, OptionalActions::Now, &s);
}

/// The pty's end-of-file character (process_send_eof sends it).
pub(crate) fn tty_eof_char(fd: BorrowedFd<'_>) -> u8 {
    terminal_modes(fd).map_or(4, |s| s.special_codes[rustix::termios::SpecialCodeIndex::VEOF])
}

/// A close-on-exec duplicate of FD numbered 3 or above, so placing a child's
/// standard descriptors cannot close it first.
fn duplicate_above_stdio(fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    // HOST(pure): in-process: a duplicate in this process's own descriptor table
    Ok(rustix::io::fcntl_dupfd_cloexec(fd, 3)?)
}

/// What a spawned child gets: GNU emacs_spawn's arguments.
pub(crate) struct Spawn<'a> {
    pub argv: &'a [Vec<u8>],
    pub env: &'a [Vec<u8>],
    pub dir: &'a [u8],
    pub stdin: BorrowedFd<'a>,
    pub stdout: BorrowedFd<'a>,
    pub stderr: BorrowedFd<'a>,
    /// pty_in: make STDIN the controlling terminal.
    pub controlling_tty: bool,
}

/// emacs_spawn: POSIX_SPAWN_SETSID, default SIGINT/SIGQUIT/SIGPROF, an
/// empty signal mask, the given descriptors and environment.
pub(crate) fn spawn(spec: &Spawn<'_>) -> io::Result<i32> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt;
    // A process creation retries a reaper that failed to start.
    REAPER.adopt(Vec::new(), spawn_reaper);
    // A program named by a path and no controlling terminal: posix_spawn,
    // which a fork's page-table copy would make cost what the heap weighs.
    if !spec.controlling_tty && spec.argv.first().is_some_and(|p| p.contains(&b'/')) {
        let fds = [duplicate_above_stdio(spec.stdin)?, duplicate_above_stdio(spec.stdout)?, duplicate_above_stdio(spec.stderr)?];
        let env: Vec<Vec<u8>> = spec.env.iter().filter(|e| e.contains(&b'=')).cloned().collect();
        // HOST(via process_spawn): spawned by the primitive (prim/leaf/process.rs)
        let pid = crate::host::spawn_child(spec.argv, &env, spec.dir, fds.each_ref().map(|fd| fd.as_raw_fd()))?;
        crate::isolate::child_spawned(pid);
        return Ok(pid);
    }
    let os = |b: &[u8]| std::ffi::OsStr::from_bytes(b).to_os_string();
    // HOST(via process_spawn): spawned by the primitive (prim/leaf/process.rs)
    let mut command = crate::host::command(os(&spec.argv[0]))?;
    command.args(spec.argv[1..].iter().map(|a| os(a)));
    command.env_clear();
    for entry in spec.env {
        if let Some(eq) = entry.iter().position(|&b| b == b'=') {
            command.env(os(&entry[..eq]), os(&entry[eq + 1..]));
        }
    }
    command.current_dir(os(spec.dir));
    let stdio = |fd: BorrowedFd<'_>| duplicate_above_stdio(fd).map(std::process::Stdio::from);
    command.stdin(stdio(spec.stdin)?).stdout(stdio(spec.stdout)?).stderr(stdio(spec.stderr)?);
    let tty = spec.controlling_tty;
    // UNSAFE(std runs code between fork and exec only through the unsafe pre_exec)
    // SAFETY: the hook runs in the forked child before exec, and calls only
    // async-signal-safe functions (setsid, ioctl, signal), allocating nothing.
    unsafe {
        command.pre_exec(move || {
            // HOST(escape): in the forked child before exec: a session of its own
            // HOST(via process_spawn): spawned by the primitive (prim/leaf/process.rs)
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if tty {
                // HOST(escape): the forked child's controlling terminal, before exec; the spawn is the acquisition
                // HOST(via process_spawn): spawned by the primitive (prim/leaf/process.rs)
                libc::ioctl(0, libc::TIOCSCTTY, 0);
            }
            for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGPROF] {
                // HOST(escape): in the forked child before exec: the default dispositions it starts with
                // HOST(via process_spawn): spawned by the primitive (prim/leaf/process.rs)
                libc::signal(signal, libc::SIG_DFL);
            }
            Ok(())
        });
    }
    // HOST(acquisition): starts the child; host::command is its world-build guard
    // HOST(via process_spawn): spawned by the primitive (prim/leaf/process.rs)
    let child = command.spawn()?;
    // The Child handle is dropped without waiting: the table reaps the pid.
    let pid = child.id() as i32;
    crate::isolate::child_spawned(pid);
    Ok(pid)
}

/// file_accessible_directory_p: DIR is a directory that can be searched.
pub(crate) fn accessible_directory(dir: &[u8]) -> io::Result<()> {
    let path = std::ffi::CString::new(dir).map_err(|_| io::Error::from_raw_os_error(libc::ENOENT))?;
    use std::os::unix::ffi::OsStrExt;
    if !crate::host::metadata(std::ffi::OsStr::from_bytes(dir))?.file_type().is_dir() {
        return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
    }
    crate::host::access(&path, libc::X_OK, crate::host::Ids::Real)
}

/// child_status_changed: a nonblocking waitpid, or None if unchanged. With
/// STOPS, a stop and a continuation are changes too.
pub(crate) fn wait_status(pid: i32, stops: bool) -> Option<i32> {
    let options = if stops { rustix::process::WaitOptions::UNTRACED | rustix::process::WaitOptions::CONTINUED } else { rustix::process::WaitOptions::empty() };
    let child = child(pid)?;
    loop {
        // HOST(take): reaps a finished child without blocking: its exit is consumed
        match rustix::process::waitpid(Some(child), rustix::process::WaitOptions::NOHANG | options) {
            Ok(Some((_, status))) => {
                if status.exited() || status.signaled() { crate::isolate::child_reaped(pid); }
                return Some(status.as_raw());
            }
            Err(rustix::io::Errno::INTR) => {}
            Ok(None) | Err(_) => return None,
        }
    }
}

/// Whether child PID has ended, left unreaped for the wait that takes its
/// status (waitid's WNOWAIT): true too once it is no child of this host's.
/// A waiter without a pidfd asks it between ticks.
pub(crate) fn exited(pid: i32) -> bool {
    let Some(child) = child(pid) else { return true };
    let options = rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOHANG | rustix::process::WaitIdOptions::NOWAIT;
    loop {
        // HOST(pure): NOHANG and NOWAIT: looks at the child's state, reaps nothing
        match rustix::process::waitid(rustix::process::WaitId::Pid(child), options) {
            Err(rustix::io::Errno::INTR) => {}
            Ok(found) => return found.is_some(),
            Err(_) => return true,
        }
    }
}

/// wait_for_termination: block until PID ends; its wait status.
pub(crate) fn wait_blocking(pid: i32) -> io::Result<i32> {
    let child = child(pid).ok_or(rustix::io::Errno::CHILD)?;
    loop {
        // HOST(block): waits for the child to end (`call-process`)
        match crate::host::blocking("waitpid", "block", || rustix::process::waitpid(Some(child), rustix::process::WaitOptions::empty())) {
            Ok(Some((_, status))) => {
                crate::isolate::child_reaped(pid);
                return Ok(status.as_raw());
            }
            Err(rustix::io::Errno::INTR) => {}
            Ok(None) => return Err(rustix::io::Errno::CHILD.into()),
            Err(error) => return Err(error.into()),
        }
    }
}

/// Whether child PID has exited, without reaping it: its number stays pinned
/// until a wait takes it.
pub(crate) fn child_exited(pid: i32) -> io::Result<bool> {
    let child = child(pid).ok_or(rustix::io::Errno::CHILD)?;
    let options = rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOHANG | rustix::process::WaitIdOptions::NOWAIT;
    loop {
        // NOHANG answers None while the child runs.
        // HOST(pure): NOHANG and NOWAIT: looks at the child's state, reaps nothing
        match rustix::process::waitid(rustix::process::WaitId::Pid(child), options) {
            Ok(status) => return Ok(status.is_some()),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// SIGNAL to PID, or to a process group when negative.
pub(crate) fn signal(pid: i32, signal: i32) -> io::Result<()> {
    // HOST(via process_signal): sent by the primitive that signals or stops a process
    crate::host::kill(pid, signal)
}

/// SIGINT, or with HARD SIGKILL, to child PID's group, else to the child.
pub(crate) fn stop_child(pid: i32, hard: bool) {
    let name = if hard { libc::SIGKILL } else { libc::SIGINT };
    let _ = signal(-pid, name).or_else(|_| signal(pid, name));
}

/// What wait status W says.
pub(crate) fn change(w: i32) -> Change {
    if libc::WIFSTOPPED(w) {
        Change::Stopped(libc::WSTOPSIG(w))
    } else if libc::WIFEXITED(w) {
        Change::Exited(libc::WEXITSTATUS(w))
    } else if libc::WIFSIGNALED(w) {
        Change::Signaled { signal: libc::WTERMSIG(w), core: libc::WCOREDUMP(w) }
    } else {
        Change::Unknown
    }
}

/// How wait status W says a process ended: by which signal, or with which
/// exit code.
#[expect(clippy::unnecessary_wraps, reason = "Windows gives no status")]
pub(crate) fn ending(w: i32) -> Option<(&'static str, i32)> {
    Some(if libc::WIFSIGNALED(w) { ("signal", libc::WTERMSIG(w)) } else { ("exit", libc::WEXITSTATUS(w)) })
}

/// The null device, as an output's end.
pub(crate) fn null_end() -> io::Result<OwnedFd> {
    crate::host::open_output("/dev/null", crate::host::OpenOptions::new().write(true)).map(OwnedFd::from)
}

/// The peer of FD's socket sees the end of input.
pub(crate) fn end_output(fd: BorrowedFd<'_>) {
    // HOST(escape): the peer sees the end of input (`process-send-eof`)
    let _ = rustix::net::shutdown(fd, rustix::net::Shutdown::Write);
}

/// emacs_read: Ok(0) at end of file.
pub(crate) fn read(fd: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        // HOST(take): a process's output; every caller's descriptor is nonblocking or polled ready
        match rustix::io::read(fd, &mut *buf) {
            Err(rustix::io::Errno::INTR) => {}
            read => return Ok(read?),
        }
    }
}

/// One nonblocking write: bytes written, 0 when it would block.
pub(crate) fn write(fd: BorrowedFd<'_>, buf: &[u8]) -> io::Result<usize> {
    loop {
        match send_or_write(fd, buf) {
            Err(rustix::io::Errno::INTR) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(0),
            written => return Ok(written?),
        }
    }
}

/// write(2), except that a socket never raises SIGPIPE.
fn send_or_write(fd: BorrowedFd<'_>, buf: &[u8]) -> rustix::io::Result<usize> {
    // HOST(escape, via process_flush): a process or network send
    match rustix::net::send(fd, buf, rustix::net::SendFlags::NOSIGNAL) {
        // HOST(escape, via process_flush): a process or network send
        Err(rustix::io::Errno::NOTSOCK) => rustix::io::write(fd, buf),
        sent => sent,
    }
}

/// Poll FDS (descriptor, events) for at most TIMEOUT; the revents of each.
/// A thread waiting, for a host's blocking wait, until one of a set of
/// process descriptors (`Vm::process_wait_fds') is ready, which it reports
/// once through READY; dropping it ends the wait.  The descriptors must
/// stay open meanwhile, as they do while the VM runs no Lisp.
pub struct ProcessWatch {
    cancel: std::os::unix::net::UnixStream,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ProcessWatch {
    pub fn start(mut fds: Vec<(RawFd, i16)>, ready: impl FnOnce() + Send + 'static) -> io::Result<Self> {
        // HOST(std::net, pure): in-process: ProcessWatch's cancel pair, a socket pair private to this process
        // that stops its own poll thread; it reaches no host fact
        let (cancel, stop) = std::os::unix::net::UnixStream::pair()?;
        // HOST(pure): starts a thread of this process, no outside resource (rule 5)
        let thread = std::thread::Builder::new().name("process-watch".into()).spawn(move || {
            use std::os::fd::AsRawFd;
            fds.push((stop.as_raw_fd(), libc::POLLIN));
            loop {
                let Ok(revents) = poll(&fds, None) else { return };
                let (watched, stopped) = revents.split_at(revents.len() - 1);
                if stopped[0] != 0 { return; }
                if watched.iter().any(|&r| r != 0) {
                    ready();
                    return;
                }
            }
        })?;
        Ok(Self { cancel, thread: Some(thread) })
    }
}

impl Drop for ProcessWatch {
    fn drop(&mut self) {
        use std::io::Write;
        // HOST(pure): in-process: wakes ProcessWatch's poll thread through its private pair, which no outside party sees
        let _ = (&self.cancel).write_all(&[0]);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

/// poll(2) of SET for at most MILLIS: its count, or -1 with errno set.
fn raw_poll(set: &mut [libc::pollfd], millis: i32) -> i32 {
    if millis != 0 {
        // HOST(block): the process wait
        // UNSAFE(rustix's poll takes borrowed descriptors; these are numbers polled across threads)
        // SAFETY: poll reads and writes the `set.len()' pollfds `set' owns. A
        // descriptor is only a number to it: one closed meanwhile answers
        // POLLNVAL, and no memory is reached through it.
        unsafe { libc::poll(set.as_mut_ptr(), set.len() as libc::nfds_t, millis) }
    } else {
        // HOST(pure): a poll with no timeout, which never waits: a query
        // UNSAFE(rustix's poll takes borrowed descriptors; these are numbers polled across threads)
        // SAFETY: as the wait's, returning at once.
        unsafe { libc::poll(set.as_mut_ptr(), set.len() as libc::nfds_t, 0) }
    }
}

/// FDS's events, for at most MILLIS (-1: no bound, 0: none, a query).
pub(super) fn poll_sources(fds: &[(RawFd, i16)], millis: i32) -> io::Result<Vec<i16>> {
    poll_millis(fds, millis, raw_poll)
}

/// FDS's events, polled by RAW (`raw_poll') for at most MILLIS (-1: no
/// bound, 0: none, a query that never waits).  A wait is metered, its
/// error taken inside the meter: the meter's end can change errno.
fn poll_millis(fds: &[(RawFd, i16)], millis: i32, raw: fn(&mut [libc::pollfd], i32) -> i32) -> io::Result<Vec<i16>> {
    let mut set: Vec<libc::pollfd> = fds.iter().map(|&(fd, events)| libc::pollfd { fd, events, revents: 0 }).collect();
    let polled = |set: &mut [libc::pollfd]| match raw(set, millis) {
        n if n < 0 => Err(last_error()),
        n => Ok(n),
    };
    if millis != 0 {
        crate::host::blocking("poll", "block", || polled(&mut set))?;
    } else {
        polled(&mut set)?;
    }
    Ok(set.iter().map(|p| p.revents).collect())
}

/// ADDRESS in GNU's families; None for another.
fn decode_sockaddr(address: rustix::net::SocketAddrAny) -> Option<Address> {
    match address.address_family() {
        rustix::net::AddressFamily::INET => {
            let v4 = std::net::SocketAddrV4::try_from(address).ok()?;
            Some(Address::V4(v4.ip().octets(), v4.port()))
        }
        rustix::net::AddressFamily::INET6 => {
            let v6 = std::net::SocketAddrV6::try_from(address).ok()?;
            Some(Address::V6(v6.ip().segments(), v6.port()))
        }
        rustix::net::AddressFamily::UNIX => Some(Address::Local(local_name(&address))),
        _ => None,
    }
}

/// A local socket's name, as the LEN bytes of ADDRESS hold it past the
/// family: a NUL ends a path; a Linux abstract name keeps its leading NUL
/// and may hold NULs; an unnamed socket's is empty. Read from the bytes,
/// not through rustix's `SocketAddrUnix`, which reads an unnamed socket as
/// an empty abstract name and indexes past `sun_path` for a path that
/// fills it.
fn local_name(address: &rustix::net::SocketAddrAny) -> Vec<u8> {
    let offset = std::mem::offset_of!(libc::sockaddr_un, sun_path);
    let len = (address.addr_len() as usize).min(size_of::<libc::sockaddr_un>());
    // UNSAFE(rustix's SocketAddrAny has no safe view of its bytes, and its unix decoding misreads these)
    // SAFETY: the storage is a sockaddr_storage the kernel filled, with
    // its first ADDR_LEN bytes initialised; LEN is at most that and at
    // most a sockaddr_un, which the storage is sized for.
    let bytes = unsafe { std::slice::from_raw_parts(address.as_ptr().cast::<u8>(), len) };
    let path = bytes.get(offset..).unwrap_or_default();
    match path.first() {
        Some(&b) if b != 0 => path.split(|&b| b == 0).next().unwrap_or(path).to_vec(),
        _ => path.to_vec(),
    }
}

/// getsockname (LOCAL) or getpeername of the socket FD.
pub(crate) fn socket_address(fd: BorrowedFd<'_>, local: bool) -> io::Result<Option<Address>> {
    // HOST(pure): a socket's address: a query
    let address = if local { Some(rustix::net::getsockname(fd)?) } else { rustix::net::getpeername(fd)? };
    Ok(address.and_then(decode_sockaddr))
}

/// server_accept_connection's accept: the connection, close-on-exec, with
/// the peer's address.
pub(crate) fn accept(listener: BorrowedFd<'_>) -> io::Result<(OwnedFd, Option<Address>)> {
    // HOST(via process_accept): the connection
    let (fd, address) = crate::host::accept(listener)?;
    Ok((fd, address.and_then(decode_sockaddr)))
}

/// SO_ERROR of the socket FD: how its nonblocking connect ended.
pub(crate) fn socket_error(fd: BorrowedFd<'_>) -> i32 {
    // HOST(take): reads and clears SO_ERROR: a nonblocking connect's outcome, consumed
    match rustix::net::sockopt::socket_error(fd) {
        Ok(Ok(())) => 0,
        Ok(Err(error)) | Err(error) => error.raw_os_error(),
    }
}

/// emacs_get_tty_pgrp: the foreground group of the pty on FD.
pub(crate) fn tty_pgrp(fd: BorrowedFd<'_>) -> Option<i32> {
    // HOST(pure): a terminal's foreground process group: a query
    rustix::termios::tcgetpgrp(fd).ok().map(rustix::process::Pid::as_raw_nonzero).map(std::num::NonZeroI32::get)
}

/// gnulib sig2str's name for SIGNUM on GNU/Linux: the first name its table
/// gives the number, or RTMIN+N / RTMAX-N in the real-time range.
pub(crate) fn signal_name(signum: i32) -> Option<String> {
    const NAMES: [&str; 32] = ["EXIT", "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV",
        "USR2", "PIPE", "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ",
        "VTALRM", "PROF", "WINCH", "POLL", "PWR", "SYS"];
    if let Some(name) = usize::try_from(signum).ok().and_then(|i| NAMES.get(i)) { return Some((*name).into()); }
    let (min, max) = (libc::SIGRTMIN(), libc::SIGRTMAX());
    if !(min..=max).contains(&signum) { return None; }
    Some(if signum <= min + (max - min) / 2 {
        if signum == min { "RTMIN".into() } else { format!("RTMIN+{}", signum - min) }
    } else if signum == max { "RTMAX".into() } else { format!("RTMAX-{}", max - signum) })
}

/// SIGNUM_BOUND: the largest signal number.
pub(crate) fn signal_bound() -> i32 { libc::SIGRTMAX() }

/// Signal names GNU's `signal-process' accepts (sysdep.c sys_siglist order).
pub(crate) fn signal_number(name: &str) -> Option<i32> {
    let name = name.strip_prefix("SIG").or_else(|| name.strip_prefix("sig")).unwrap_or(name);
    Some(match name.to_ascii_uppercase().as_str() {
        "HUP" => libc::SIGHUP, "INT" => libc::SIGINT, "QUIT" => libc::SIGQUIT, "ILL" => libc::SIGILL,
        "ABRT" | "IOT" => libc::SIGABRT, "TRAP" => libc::SIGTRAP, "EMT" => return None,
        "FPE" => libc::SIGFPE, "KILL" => libc::SIGKILL, "BUS" => libc::SIGBUS, "SEGV" => libc::SIGSEGV,
        "SYS" => libc::SIGSYS, "PIPE" => libc::SIGPIPE, "ALRM" => libc::SIGALRM, "TERM" => libc::SIGTERM,
        "URG" => libc::SIGURG, "STOP" => libc::SIGSTOP, "TSTP" => libc::SIGTSTP, "CONT" => libc::SIGCONT,
        "CHLD" | "CLD" => libc::SIGCHLD, "TTIN" => libc::SIGTTIN, "TTOU" => libc::SIGTTOU, "IO" | "POLL" => libc::SIGIO,
        "XCPU" => libc::SIGXCPU, "XFSZ" => libc::SIGXFSZ, "VTALRM" => libc::SIGVTALRM, "PROF" => libc::SIGPROF,
        "WINCH" => libc::SIGWINCH, "USR1" => libc::SIGUSR1, "USR2" => libc::SIGUSR2, "PWR" => libc::SIGPWR,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An interrupted metered wait is a wake with no events, though the
    /// meter's end changes errno before the wait's caller could read it.
    #[test]
    fn an_interrupted_wait_wakes_whatever_errno_the_meter_leaves() {
        static ENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        fn interrupted(_: &mut [libc::pollfd], _: i32) -> i32 {
            errno::set_errno(errno::Errno(libc::EINTR));
            -1
        }
        fn clobbered() {
            ENDED.store(true, std::sync::atomic::Ordering::Relaxed);
            errno::set_errno(errno::Errno(libc::EAGAIN));
        }
        let woke = crate::host::as_evaluator(Some(clobbered as fn()), || woken(poll_millis(&[(0, libc::POLLIN)], 10, interrupted), 1));
        assert!(ENDED.load(std::sync::atomic::Ordering::Relaxed), "the wait was metered");
        assert_eq!(woke.ok(), Some(vec![0]), "an empty wake");
    }

    /// A bound path, an abstract name with a NUL in it, and an unnamed
    /// socket each read back as GNU's process.c names them.
    #[test]
    fn local_socket_names_keep_their_shape() {
        use std::os::unix::net::{SocketAddr, UnixDatagram};
        use std::os::linux::net::SocketAddrExt;
        use std::os::fd::AsFd;
        let dir = std::env::temp_dir().join(format!("romacs-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s");
        let named = UnixDatagram::bind(&path).unwrap();
        let name = |fd: &UnixDatagram| match socket_address(fd.as_fd(), true).unwrap() {
            Some(Address::Local(name)) => name,
            _ => panic!("not a local address"),
        };
        assert_eq!(name(&named), path.as_os_str().as_encoded_bytes());
        let abstract_name = format!("romacs\0names-{}", std::process::id()).into_bytes();
        let hidden = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(&abstract_name).unwrap()).unwrap();
        assert_eq!(name(&hidden), [&[0], &abstract_name[..]].concat());
        assert_eq!(name(&UnixDatagram::unbound().unwrap()), b"");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The child's /proc state letter, or None once no such process exists.
    fn state(pid: i32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(") ").and_then(|(_, rest)| rest.chars().next())
    }

    fn poll_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::yield_now();
        }
    }

    fn refuse(_: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(libc::EAGAIN))
    }

    // A refused thread start keeps the orphan registered, once, unreaped;
    // the next handoff starts the thread, which reaps it and unlinks its file.
    #[test]
    fn reaper_keeps_orphans_until_a_later_start() {
        let reaper: &'static Reaper = Box::leak(Box::default());
        let dir = std::env::temp_dir().join(format!("romacs-reaper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("orphan");
        std::fs::write(&file, "").unwrap();
        let pid = std::process::Command::new("true").spawn().unwrap().id() as i32;
        reaper.adopt(vec![Orphan { pid, pidfd: crate::host::pidfd_open(pid), file: None }], refuse);
        reaper.adopt(vec![Orphan { pid, pidfd: crate::host::pidfd_open(pid), file: Some(file.clone()) }], refuse);
        assert!(reaper.lock().wake.is_none());
        assert_eq!(reaper.lock().orphans.iter().map(|o| o.pid).collect::<Vec<_>>(), [pid]);
        poll_until("the orphan to exit", || state(pid) == Some('Z'));
        assert!(file.exists());
        reaper.adopt(Vec::new(), spawn_reaper);
        assert!(reaper.lock().wake.is_some());
        poll_until("the orphan to be reaped", || reaper.lock().orphans.is_empty());
        let pid = rustix::process::Pid::from_raw(pid).unwrap();
        assert_eq!(rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG).err(), Some(rustix::io::Errno::CHILD));
        assert!(!file.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
