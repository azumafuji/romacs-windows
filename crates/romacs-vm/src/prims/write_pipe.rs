//! A FIFO is opened nonblocking by write-region. Its turn owns the open
//! descriptor and the exact unsent suffix until completion or cancellation.
use super::{Fault, Leaf, Next, Step, Value, write_coding as w};
use super::file_error::file_errno;
use super::fileio::write_complete;
use super::leaf::{PreparedWrite, STALL_LIMIT, WriteCursor};
use crate::prim::PendingIo;
#[cfg(unix)]
use crate::quit::Quit;
use crate::quit::WaitRecord;
use std::fs::File;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use romacs_core::ClaimKey;

pub(crate) struct Output {
    key: ClaimKey,
    file: File,
    cursor: WriteCursor,
    deadline: Option<std::time::Instant>,
}

#[cfg(unix)]
fn identity(metadata: &std::fs::Metadata) -> Option<ClaimKey> {
    metadata.file_type().is_fifo().then(|| ClaimKey::Output {
        device: metadata.dev(), inode: metadata.ino(),
    })
}

#[cfg(windows)]
fn identity(_metadata: &std::fs::Metadata) -> Option<ClaimKey> {
    None
}

/// The opened object decides, even if a lock hook changed the name.
pub(super) fn pipe_key(file: &File) -> Option<ClaimKey> {
    crate::host::blocking("output-kind", "pure", || crate::host::file_metadata(file)).as_ref().ok().and_then(identity)
}

/// Lock files identify the entire process. Queue before Lisp's lock-file
/// or cancelling a second write could unlock the first one's file.
pub(super) fn before_lock(cx: &mut Leaf<'_>, r: &[Value]) -> Next {
    if cx.can_park_file_io() || cx.vm_mut().has_outputs() {
        let path = cx.file_name_path(r[w::FILENAME])?;
        let stat = crate::host::blocking("output-target", "pure", || crate::host::metadata(path));
        if let Some(key) = stat.as_ref().ok().and_then(identity) {
            return lock(cx, r, key);
        }
    }
    Ok(super::fileio::lock_output(cx, r))
}

fn lock(cx: &mut Leaf<'_>, r: &[Value], key: ClaimKey) -> Next {
    let park = cx.can_park_file_io();
    if cx.vm_mut().wait_for_output(key, park)? {
        return Ok(Step::Park {
            wait: Box::new(WaitRecord::claim(key)), then: granted, saved: cx.step_vec(r),
        });
    }
    Ok(super::fileio::lock_output(cx, r))
}

fn granted(cx: &mut Leaf<'_>, _: Value, r: &[Value]) -> Next {
    cx.job_look()?;
    let key = cx.vm_mut().mutator_rest.output_claims.last().copied()
        .ok_or_else(|| Fault::Error("Lost output claim".into()))?;
    lock(cx, r, key)
}

pub(super) fn start(cx: &mut Leaf<'_>, r: &[Value], file: File, prepared: PreparedWrite, key: ClaimKey) -> Next {
    let cursor = match cx.fileio_cursor(prepared) {
        Ok(cursor) => cursor,
        Err(fault) => {
            drop(file);
            return write_complete(cx, r, Err(fault));
        }
    };
    round(cx, r, Output { key, file, cursor, deadline: None })
}

impl Output {
    fn advance(&mut self, cx: &mut Leaf<'_>, name: Value) -> Result<Option<WaitRecord>, Fault> {
        let active = cx.job_look()?;
        if cx.vm_mut().wait_for_output(self.key, true)? {
            return Ok(Some(WaitRecord::claim(self.key)));
        }
        let before = self.cursor.written();
        if self.cursor.advance(&mut self.file).map_err(|e| file_errno(cx, "Write error", name, &e))? {
            return Ok(None);
        }
        let now = crate::host::monotonic();
        if before != self.cursor.written() { self.deadline = None; }
        let end = *self.deadline.get_or_insert(now + STALL_LIMIT);
        if now >= end {
            let error = std::io::Error::from_raw_os_error(libc::ETIMEDOUT);
            return Err(file_errno(cx, "Write error", name, &error));
        }
        #[cfg(unix)]
        {
            let quit = if active { Quit::Due } else { Quit::Never };
            let fds = vec![(self.file.as_raw_fd(), libc::POLLOUT)];
            let mut wait = WaitRecord::child(fds, None, quit, active).at("write-region");
            wait.deadline = Some(end);
            Ok(Some(wait))
        }
        #[cfg(windows)]
        {
            let _ = (active, end);
            unreachable!("no FIFO pipe writes on Windows")
        }
    }
}

fn round(cx: &mut Leaf<'_>, r: &[Value], mut output: Output) -> Next {
    match output.advance(cx, r[w::FILENAME]) {
        Ok(None) => write_complete(cx, r, Ok(output.file)),
        Ok(Some(wait)) => {
            cx.vm_mut().mutator_rest.pending_io = Some(Box::new(PendingIo::Pipe(output)));
            Ok(Step::Park { wait: Box::new(wait), then: polled, saved: cx.step_vec(r) })
        }
        Err(fault) => {
            drop(output);
            write_complete(cx, r, Err(fault))
        }
    }
}

fn polled(cx: &mut Leaf<'_>, woke: Value, r: &[Value]) -> Next {
    let Some(PendingIo::Pipe(output)) = cx.vm_mut().mutator_rest.pending_io.take().map(|io| *io) else {
        return Err(Fault::Error("Lost output descriptor".into()));
    };
    if let Err(errno) = crate::park::woke_events(cx, woke) {
        drop(output);
        let fault = file_errno(cx, "Write error", r[w::FILENAME], &std::io::Error::from_raw_os_error(errno));
        return write_complete(cx, r, Err(fault));
    }
    round(cx, r, output)
}
