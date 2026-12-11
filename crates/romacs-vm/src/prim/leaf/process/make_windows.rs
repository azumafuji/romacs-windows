//! What makes a process, a terminal, a pipe or a socket: nothing on Windows
//! yet, and each is refused with the `file-error' a failed one signals. So a
//! process object there has no child and no channel, and what signals, ends
//! or sizes one answers as Unix does for such an object.
#[expect(clippy::wildcard_imports, reason = "a part of the module above, split by system")]
use super::*;
use crate::subprocess::endpoint::Endpoint;

impl Leaf<'_> {
    /// WHAT, as "Processes are", refused as DOING, with DATA after the text.
    fn refused(&mut self, doing: &str, what: &str, data: Value) -> Fault {
        self.file_errno_data(doing, &crate::host::unavailable(what), data)
    }
    /// create_process: refused.
    pub(crate) fn process_spawn(&mut self, proc: Value, _: &[Vec<u8>], _: &[Vec<u8>], _: &[u8], _: Value) -> Out {
        self.process(proc)?;
        Err(self.refused("Creating a process", "Processes are", Value::NIL))
    }
    /// create_pty: refused. Where Unix has no terminal to give, the process
    /// is made without one; here that would pass for a process.
    pub(crate) fn process_pty_only(&mut self, proc: Value) -> Out {
        self.process(proc)?;
        Err(self.refused("Opening pty", "Terminals are", Value::NIL))
    }
    /// make-pipe-process's two pipes: refused.
    pub(crate) fn process_pipe(&mut self, proc: Value) -> Out {
        self.process(proc)?;
        Err(self.refused("Creating pipe", "Pipes are", Value::NIL))
    }
    /// make-network-process's socket: refused, a :nowait one too, which a
    /// `failed' status would pass off as a connection that was tried.
    pub(crate) fn process_network(&mut self, proc: Value, server: bool, _: bool, _: Target, contact: Value) -> Out {
        self.process(proc)?;
        Err(self.refused(if server { "make server process failed" } else { "make client process failed" }, "Network connections are", contact))
    }
    /// call_process's child: refused.
    #[expect(clippy::too_many_arguments, reason = "Unix's, which takes them all")]
    pub(crate) fn call_process_spawn(&mut self, _: &[Vec<u8>], _: &[Vec<u8>], _: &[u8], _: &[u8],
                                     _: CallOutput, _: CallOutput, _: bool) -> Result<Option<(i32, Option<Endpoint>)>> {
        Err(self.refused("Creating a process", "Processes are", Value::NIL))
    }
    /// process_send_signal: PROC is no subprocess, or not active, as on Unix
    /// for one without a child or a channel.
    pub(crate) fn process_send_signal(&mut self, proc: Value, _: i32, _: Value) -> Out {
        self.signal_target(proc)?;
        Err(self.refused("Signalling a process", "Signals are", Value::NIL))
    }
    /// delete-process's kill: nothing runs and nothing is open, so there is
    /// no more to do, as on Unix for such a process.
    pub(crate) fn process_kill_for_delete(&mut self, proc: Value) -> Result<bool> {
        self.process(proc)?;
        self.process_mut(proc).raw_status = None;
        Ok(false)
    }
    /// Fset_process_window_size: nil, as on Unix for a process with no
    /// terminal.
    pub(crate) fn process_window_size(&mut self, proc: Value, _: u16, _: u16) -> Out {
        self.process(proc)?;
        Ok(Value::NIL)
    }
}
