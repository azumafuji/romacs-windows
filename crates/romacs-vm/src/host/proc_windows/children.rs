//! The children Romacs started, by pid: what the kernel's unreaped children
//! are on Linux. Each child's process handle and job are held here from its
//! spawn until Romacs takes its exit (`ended`), so its pid cannot name
//! another process meanwhile, and nothing here is ever done to a pid this
//! table does not hold: a pid alone is no authority over a process.
//!
//! A child's exit code is the status Romacs reads (`subprocess/windows.rs`
//! `change`): its own code, or [`TERMINATED`] with the signal Romacs ended
//! it for.
use super::{job, registry};
use romacs_core::turn::SourceKey;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};

/// The exit codes Romacs ends a child with: this, with the signal (1, 9 or
/// 15) in the low byte. A Romacs code (NTSTATUS's customer bit, "RM"), so a
/// child's own exit seldom has it; one that does reads as that signal.
pub(crate) const TERMINATED: u32 = 0xE052_4D00;
/// The status of a child whose exit code could not be read: -1.
const UNKNOWN: u32 = u32::MAX;

struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
    /// Its wait source, readable once the reactor took its exit.
    exit: SourceKey,
    /// The signal Romacs ended it for, once it did.
    ended_by: Option<i32>,
}

static CHILDREN: Mutex<BTreeMap<u32, Child>> = Mutex::new(BTreeMap::new());

/// Jobs whose release failed after their child's own exit: kept open, so
/// what they hold is not ended now; it ends with this session, when the
/// jobs close. A failure the documentation does not foresee, kept rather
/// than kill, and reported on standard error.
static KEPT: Mutex<Vec<OwnedHandle>> = Mutex::new(Vec::new());

fn children() -> MutexGuard<'static, BTreeMap<u32, Child>> {
    CHILDREN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether PROCESS has exited.
fn has_exited(process: &OwnedHandle) -> bool {
    // UNSAFE(std's Child alone waits on a process handle, and this one is no Child)
    // SAFETY: an open process handle; a zero timeout only looks.
    unsafe { WaitForSingleObject(process.as_raw_handle(), 0) == WAIT_OBJECT_0 }
}

/// Hold child PID's PROCESS handle and JOB, with its EXIT source, until its
/// exit is taken.
pub(super) fn adopt(pid: u32, process: OwnedHandle, job: OwnedHandle, exit: SourceKey) {
    children().insert(pid, Child { process, job, exit, ended_by: None });
}

/// Whether CHILD has ended. While its exit source holds, as the reactor saw
/// it: after every completion queued before its exit, so its last output is
/// read ahead when Lisp learns of the exit. Once that source is closed (a
/// deleted child's), by its process handle.
fn has_ended(child: &Child) -> bool {
    registry::exit_seen(child.exit).unwrap_or_else(|| has_exited(&child.process))
}

/// Whether child PID has exited, its exit left for `ended`: true too for a
/// pid that is no child of Romacs's.
// HOST(pure): looks at a child's state, reaps nothing
pub(crate) fn exited_now(pid: u32) -> bool {
    children().get(&pid).is_none_or(has_ended)
}

/// PID's exit code once it exited, taken: its handles closed. A child that
/// exited by itself has its job let go first, so what it left running lives
/// on, as on Linux; if Windows refuses that, the job is kept (`KEPT`), what
/// it holds then ends with this session, and the refusal is reported. One
/// Romacs ended has its job closed, which ends what is still in it. A code
/// that cannot be read is -1. None while it runs, and for a pid that is no
/// child of Romacs's.
// HOST(take): takes a child's exit
pub(crate) fn ended(pid: u32) -> Option<u32> {
    let child = {
        let mut children = children();
        if !children.get(&pid).is_some_and(has_ended) { return None; }
        children.remove(&pid)?
    };
    let mut code = 0u32;
    // UNSAFE(std's Child alone reads an exit code, and this one is no Child)
    // SAFETY: an open process handle of a process that exited.
    let read = unsafe { GetExitCodeProcess(child.process.as_raw_handle(), &raw mut code) } != 0;
    if child.ended_by.is_none() && let Err(error) = job::release(&child.job) {
        // Kept first: a report that fails must not close the job.
        KEPT.lock().unwrap_or_else(PoisonError::into_inner).push(child.job);
        let _ = writeln!(io::stderr(), "romacs: the job of child {pid} could not let go ({error}); what it left running ends with this session");
    }
    Some(if read { code } else { UNKNOWN })
}

/// Ctrl-Break to child PID's process group, which shares this process's
/// console: what Ctrl-C is to a terminal's group, the one event a group
/// receives.
///
/// A child that already exited, not yet reaped, has nothing to interrupt,
/// as Unix ignores `kill`'s answer then.
///
/// # Errors
/// PID is no child of Romacs's; this session has no console to carry the
/// event (in Romacs's words); or Windows's.
// HOST(escape): an interrupt a child sees
pub(crate) fn interrupt(pid: u32) -> io::Result<()> {
    crate::host::record::gate(|| format!("interrupt {pid}"))?;
    let children = children();
    let Some(child) = children.get(&pid) else { return Err(io::Error::from(io::ErrorKind::NotFound)) };
    if has_exited(&child.process) { return Ok(()); }
    if !super::spawn::console_attached() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Interrupting a process needs a console it shares with Romacs, and this session has none"));
    }
    // UNSAFE(std sends no console event)
    // SAFETY: PID is the group id of a running child this table holds, held
    // under its lock, never 0, which would name every process on the console.
    let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) } != 0;
    let error = io::Error::last_os_error();
    drop(children);
    if sent { Ok(()) } else { Err(error) }
}

/// End child PID and the processes still in its job, for SIGNAL: its exit
/// code then records it ([`TERMINATED`]).
///
/// # Errors
/// PID is no child of Romacs's; or Windows's.
// HOST(escape): ends a child and its job's processes
pub(crate) fn terminate(pid: u32, signal: i32) -> io::Result<()> {
    crate::host::record::gate(|| format!("signal {signal} to {pid}"))?;
    let mut children = children();
    let child = children.get_mut(&pid).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    job::kill(&child.job, TERMINATED | (signal.cast_unsigned() & 0xff))?;
    child.ended_by = Some(signal);
    Ok(())
}

/// A new wait source for child PID's exit, as a pidfd is on Linux: its own
/// registration of a duplicate of the child's process handle, owned by the
/// caller. None for a pid that is no child of Romacs's.
// HOST(acquisition): a duplicate handle and its registration
pub(crate) fn watch(pid: u32) -> Option<io::Result<SourceKey>> {
    let process = children().get(&pid).map(|child| child.process.try_clone())?;
    Some(process.and_then(registry::add_process))
}

/// Child PID, started not to be waited for (`call-process`'s destination
/// 0), let go of now: its job no longer ends it when closed, so it outlives
/// the call and this session, as Linux's does. If Windows refuses, it stays
/// one this session ends, and the refusal is reported.
// HOST(escape): a child's processes no longer end with its job
pub(crate) fn let_go(pid: u32) {
    let released = children().get(&pid).map(|child| job::release(&child.job));
    if let Some(Err(error)) = released {
        let _ = writeln!(io::stderr(), "romacs: child {pid} could not be let go ({error}); it ends with this session");
    }
}

/// Child PID's exit code, waited for in place: `ended`'s, once it exited.
/// None for a pid that is no child of Romacs's.
// HOST(block): waits for a child to exit
pub(crate) fn wait(pid: u32) -> Option<u32> {
    let process = children().get(&pid).map(|child| child.process.try_clone())?.ok()?;
    // UNSAFE(std's Child alone waits on a process handle, and this one is no Child)
    // SAFETY: a duplicate of the child's process handle, open while it is waited on.
    unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
    ended(pid)
}

/// Let go of child PID at its VM's end: its handles close, and its job, if
/// it still holds processes, ends them (kill-on-close), as Linux hangs up a
/// live child's group then.
// HOST(escape): a live child's job ends with its VM
pub(crate) fn forget(pid: u32) {
    drop(children().remove(&pid));
}
