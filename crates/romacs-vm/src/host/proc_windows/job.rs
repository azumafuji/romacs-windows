//! A child's job: the counterpart of the process group `setsid` gives a child
//! on Linux. Closing it ends the processes still in it (kill-on-close), so a
//! killed child's managed descendants end with it, and so do a live child's
//! when the editor ends. A process may break away when it asks, so a job
//! contains only the descendants that stay assigned to it. After a normal
//! exit the job lets go (`release`): Linux leaves what an exited child
//! started running. Where Windows refuses that, the job is kept open
//! instead, and what it holds ends with the session (`children::ended`).
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::System::JobObjects::{CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject};

/// A new job that ends its processes when its last handle closes, and lets a
/// process break away when it asks.
pub(super) fn new() -> io::Result<OwnedHandle> {
    // UNSAFE(std has no job objects)
    // SAFETY: an anonymous job with the default security.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() { return Err(io::Error::last_os_error()); }
    // UNSAFE(std owns a handle only from a raw one)
    // SAFETY: a handle CreateJobObjectW returned, owned from here.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    limit(&job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK)?;
    Ok(job)
}

/// Closing JOB no longer ends what is in it: after the child's normal exit.
pub(super) fn release(job: &OwnedHandle) -> io::Result<()> {
    limit(job, JOB_OBJECT_LIMIT_BREAKAWAY_OK)
}

/// End every process in JOB now, with exit code CODE.
pub(super) fn kill(job: &OwnedHandle, code: u32) -> io::Result<()> {
    // UNSAFE(std has no job objects)
    // SAFETY: the job's handle, open.
    if unsafe { TerminateJobObject(job.as_raw_handle(), code) } == 0 { return Err(io::Error::last_os_error()); }
    Ok(())
}

fn limit(job: &OwnedHandle, flags: u32) -> io::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = flags;
    let size = u32::try_from(std::mem::size_of_val(&limits)).map_err(io::Error::other)?;
    // UNSAFE(std has no job objects)
    // SAFETY: the job's handle, open, and a limit structure of the size given.
    if unsafe { SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
