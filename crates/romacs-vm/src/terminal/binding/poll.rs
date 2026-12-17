//! Poll new, changed and killed terminals, and deliver events in creation order.

use super::{TerminalBinding, TerminalRegistry};
use crate::{TerminalHost, Vm};

impl TerminalRegistry {
    pub(crate) fn schedule(&mut self, session: u64) {
        if let Some(binding) = self.get_by_session(session) {
            self.ready.insert((binding.order, session));
        }
    }

    pub(crate) fn next_event(&mut self) -> Option<&mut TerminalBinding> {
        let (_, session) = self.events.pop_first()?;
        let index = self.by_session[&session];
        Some(&mut self.bindings[index])
    }
}

impl Vm {
    /// Whether idle/background service work is needed, including hidden terminals.
    pub fn has_terminals(&self) -> bool {
        !self.terminal_bindings.is_empty()
    }

    /// Whether any terminal has undrained metadata or sideband events.
    pub fn has_terminal_events(&self) -> bool {
        !self.terminal_bindings.events.is_empty()
    }

    /// Apply publications to their buffers; return whether a displayed buffer changed.
    ///
    /// # Errors
    /// Returns an error if applying a publication to its buffer fails.
    pub fn poll_terminal_output(&mut self) -> Result<bool, String> {
        let Ok(ready) = self.ui.with_terminal(TerminalHost::changed_sessions) else {
            return Ok(false);
        };
        for session in ready {
            self.terminal_bindings.schedule(session);
        }
        if self.terminal_bindings.ready.is_empty() {
            return Ok(false);
        }
        self.ensure_windows()?;
        let mut changed = false;
        while let Some(key @ (_, session)) = self.terminal_bindings.ready.first().copied() {
            let index = self.terminal_bindings.by_session[&session];
            let buffer = self.terminal_bindings.bindings[index].buffer;
            if !self.live_buffer_value(buffer) {
                self.close_terminal_binding(session)?;
                changed |= self.buffer_text_is_displayed(buffer)?;
                continue;
            }
            let update = self.poll_terminal_session(index, session);
            if self.terminal_bindings.bindings[index].has_events() {
                self.terminal_bindings.events.insert(key);
            }
            let repaint = update?;
            self.terminal_bindings.ready.remove(&key);
            if repaint {
                changed |= self.buffer_text_is_displayed(buffer)?;
            }
        }
        Ok(changed)
    }

    fn poll_terminal_session(&mut self, index: usize, session: u64) -> Result<bool, String> {
        let update = self.ui.with_terminal(|host| host.publication(session))??;
        let mut repaint = self.apply_terminal_output(index, update)?;
        if self.terminal_bindings.bindings[index].was_running
            && !self.terminal_input_state(session).is_ok_and(|state| state.running)
        {
            self.terminal_bindings.bindings[index].note_exit();
            repaint = true;
        }
        Ok(repaint)
    }
}
