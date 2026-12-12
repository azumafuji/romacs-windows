//! What prims/process_wait.rs reads of the VM by slot: the variables and
//! symbols of its `WAIT_NAMES', and a process's bytes read.
use super::*;
use crate::subprocess::Slot;
use std::os::fd::AsRawFd;

impl Leaf<'_> {
    /// Incidental reads into a claimed buffer stay in the pipe. Only
    /// the default filter has a known destination. An explicit wait on
    /// this process or a send needing pipe space must still make progress.
    pub(super) fn output_holder(&mut self, proc: Value) -> Option<&mut crate::owner_turn::ParkedTurn> {
        if self.vm.owner_turns.waiting.is_empty() { return None; }
        let filter = self.known_symbol(crate::Known::InternalDefaultProcessFilter);
        let process = self.process(proc).ok()?;
        if process.get(Slot::Filter) != filter { return None; }
        let buffer = process.get(Slot::Buffer);
        let holder = self.vm.claim_holder(buffer.index(0).ok()?.checked_sub(1)?)?;
        let channel = self.process_read_fd(proc);
        self.vm.owner_turns.waiting.get_mut(&holder).filter(|turn| !turn.pumps_output(channel))
    }

    /// The status pass drains the pipe before calling the sentinel.
    /// Keep both pending without making idle polls wake on the same tick.
    pub(crate) fn defer_notification(&mut self, proc: Value) -> bool {
        let Some(holder) = self.output_holder(proc) else { return false };
        holder.deferred_status = true;
        true
    }

    /// Output held in the pipe cannot delay another process's sentinel.
    pub(crate) fn process_input_pending(&mut self) -> std::result::Result<bool, Fault> {
        let mut fds = Vec::new();
        for proc in self.process_values() {
            if self.output_holder(proc).is_some() { continue; }
            let Some(channel) = self.channel_mut(proc).filter(|c| c.reading) else { continue };
            if channel.tls.as_deref_mut().is_some_and(|s| s.active && s.plaintext_pending()) {
                return Ok(true);
            }
            if let Some(fd) = &channel.infd { fds.push((fd.as_raw_fd(), libc::POLLIN)); }
        }
        let revents = crate::subprocess::poll_now(&fds).map_err(|e| self.file_errno("Failed select", &e))?;
        Ok(revents.iter().any(|&r| r != 0))
    }

    /// The value of the wait's variable K (prims/process_wait.rs), nil
    /// while void.
    pub(crate) fn wait_value(&mut self, k: crate::Known) -> std::result::Result<Value, Fault> {
        let value = self.vm.variable_value(self.vm.known_captured(k)).map_err(Fault::Error)?;
        Ok(if value == Value::UNBOUND { Value::NIL } else { value })
    }
    /// The wait's symbol K (prims/process_wait.rs).
    pub(crate) fn wait_symbol(&self, k: crate::Known) -> Value {
        Value::reference(self.vm.known_captured(k) + 1, 7)
    }
    /// A named wait that parks may share PROC's output wake. A wait
    /// that blocks in place leaves it to the parked turns.
    pub(crate) fn parked_process_fd(&self, proc: Value) -> Option<std::os::fd::RawFd> {
        let fd = self.process_read_fd(proc)?;
        (self.vm.may_park() && self.vm.turn_blocks_at().is_none()).then_some(fd)
    }
    /// PROC's `nbytes-read'.
    pub(crate) fn process_nbytes(&self, proc: Value) -> std::result::Result<i64, Fault> {
        Ok(i64::try_from(self.process(proc)?.nbytes_read).unwrap_or(i64::MAX))
    }
}
