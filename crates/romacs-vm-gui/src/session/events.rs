//! One pass resumes ready commands, takes the input already present, and
//! yields to redisplay. A parked prompt goes straight back to its waiters.
use super::CommandLoop;
use crate::{close_window, command_input, echo, exit, latency, leave_evaluator_busy,
            native, native_admission, prompt, queue, reply, report_command, roots, run_surface_event,
            service_native, shutdown_editor, tab_bar_click, terminate, timers, tracing, tracked};
use romacs_display_protocol::frame_time::EventTime;
use romacs_display_runtime::thread_comm::InputEvent;
use romacs_vm::{CommandEvent, CommandOutcome, Vm};
use romacs_vm_gui::presentation::{self, PassInput};
use serde_json::json;
use std::time::Instant;

enum Batch {
    Parked,
    Yield(usize),
    End(exit::Exit),
}

fn window_closed() -> exit::Exit { exit::Exit::new("window-close", "", 0) }
fn gui_quit() -> exit::Exit { exit::Exit::new("gui-quit", "", 0) }

impl CommandLoop<'_> {
    pub(super) fn run(mut self, vm: &mut Vm) -> Result<exit::Exit, String> {
        let live = self.session.options.live;
        let requests = (!live).then(super::transport::requests);
        let end = loop {
            if live && let Some(end) = self.resume(vm)? { break end; }
            let remaining = match self.batch(vm)? {
                Batch::Parked => continue,
                Batch::Yield(remaining) => remaining,
                Batch::End(end) => break end,
            };
            if let Some(requests) = &requests {
                if !self.handle_request(vm, requests)? { break exit::Exit::new("stdin-closed", "", 0); }
            } else if let Some(end) = self.after_batch(vm, remaining)? {
                return Ok(end);
            }
        };
        shutdown_editor(vm, self.session.sender, end)
    }

    fn resume(&mut self, vm: &mut Vm) -> Result<Option<exit::Exit>, String> {
        let host = self.session.host;
        let sender = self.session.sender;
        terminate(vm, host, self.view.lend())?;
        // Background callbacks are Lisp the loop runs, and may prompt.
        let lent = self.view.lend();
        let (native, closed) = lent.run(host, |_| service_native(vm));
        let native = native?;
        if native.ran { sender.evaluator_idle(); }
        if native.shown || native.ran { self.trigger.after_lisp(vm, native.shown, &mut self.view.presentation, &self.previous, sender, host)?; }
        if closed && close_window(vm, host, self.view.lend())? {
            return Ok(Some(window_closed()));
        }
        // Parked commands whose waits ended, or a C-g in their buffers quit.
        for (id, woke) in self.waits.take_turns(vm, Instant::now()) {
            let lent = self.view.lend();
            let (outcome, closed) = lent.run(host, |live| live.resume_command_turn(vm, id, woke, &mut self.waits));
            leave_evaluator_busy(vm, sender);
            match outcome {
                Ok(Some(outcome)) => report_command(outcome, self.session.last_presentation())?,
                Ok(None) => {}
                Err(error) => echo::show(vm, &error)?,
            }
            self.trigger.after_lisp(vm, true, &mut self.view.presentation, &self.previous, sender, host)?;
            if closed && close_window(vm, host, self.view.lend())? {
                return Ok(Some(window_closed()));
            }
            if vm.variable_non_nil("romacs-gui-quit-requested") == Some(true) {
                return Ok(Some(gui_quit()));
            }
        }
        Ok(None)
    }

    fn batch(&mut self, vm: &mut Vm) -> Result<Batch, String> {
        let host = self.session.host;
        let sender = self.session.sender;
        let live = self.session.options.live;
        // Limit this pass to input already here, including keys taken by reads.
        let available = sender.input().len();
        romacs_vm_gui::watchdog::input_taken();
        presentation::admit(&mut queue(host), sender.input().try_iter().take(available).filter(|event| !sender.input_discarded(event)), available);
        let mut unread_budget = presentation::UNREAD_PER_PASS;
        loop {
            if vm.parked_prompt().is_some() { return Ok(Batch::Parked); }
            // Drop the queue borrow before Lisp or a nested read can use it.
            let input = presentation::next_pass_input(vm, live, &mut queue(host), &mut unread_budget);
            let end = match input {
                PassInput::Unread => {
                    vm.timer_stop_idle();
                    self.command(vm, None, None, Instant::now())?
                }
                PassInput::Host(event) => self.event(vm, event)?,
                PassInput::Yield => return Ok(Batch::Yield(unread_budget)),
            };
            if let Some(end) = end { return Ok(Batch::End(end)); }
        }
    }

    fn event(&mut self, vm: &mut Vm, event: InputEvent) -> Result<Option<exit::Exit>, String> {
        let host = self.session.host;
        let live = self.session.options.live;
        let root = native::event_root(&event).filter(|id| *id != 0).unwrap_or_else(|| vm.selected_root_id());
        if live && root != vm.selected_root_id() && vm.root_size(root).is_none()
            && !native::releases(&event) { return Ok(None); }
        if prompt::closes(&event) {
            if live && root != 0 && roots::close(vm, root)? {
                self.view.presentation.changed();
                return Ok(None);
            }
            // A server's closed window may report its end twice.
            if !host.borrow().window_shown() { return Ok(None); }
            if !live || close_window(vm, host, self.view.lend())? {
                return Ok(Some(window_closed()));
            }
            return Ok(None);
        }
        let (event, delivery, ingress) = native_admission(event);
        // read_char's timer_stop_idle: Emacs is idle until a key arrives.
        if live && timers::ends_idle(&event, Some(&self.previous.frame.snapshot)) { vm.timer_stop_idle(); }
        let command_start = Instant::now();
        if live && roots::window_event(vm, host, &self.session.engine, &event, root, (&mut self.view.width, &mut self.view.height))? {
            self.view.presentation.changed();
            return Ok(None);
        }
        // A click on the tab bar runs its binding there and then; a
        // window's press, a pane header's among them, ends in its release.
        let held = host.borrow().pressed && native::releases(&event);
        let click = if live && !held { tab_bar_click(host.borrow().roots.shown(root, &self.previous), &event) } else { None };
        if let Some(click) = click {
            if let Err(error) = vm.select_root(root).and_then(|()| vm.eval_source(&click)) { echo::show(vm, &error)?; }
            self.view.presentation.changed();
            return Ok(None);
        }
        // A surface's special event (`prompt::surface_special`) runs its binding, then the
        // frame repaints. Its callbacks may read input: the keys queued ahead.
        if live && prompt::surface_special(&event) {
            let lent = self.view.lend();
            if run_surface_event(vm, host, lent, &event, (self.session.sender, &mut self.trigger, &self.previous))? {
                return Ok(Some(window_closed()));
            }
            return Ok(None);
        }
        if live && root == vm.selected_root_id() && terminal_key(vm, &event, ingress)? { return Ok(None); }
        // The Lisp command loop reads the key itself, from the host keyboard's queue.
        let (raw, key) = command_input(event, live, &host.borrow().roots.shown(root, &self.previous).frame.snapshot, held);
        let Some(key) = key else { return Ok(None) };
        if let Some(raw) = raw { queue(host).push_front(tracked(raw, delivery)); }
        self.command(vm, Some(key), ingress, command_start)
    }

    fn command(&mut self, vm: &mut Vm, first: Option<CommandEvent>, received: Option<EventTime>,
               command_start: Instant) -> Result<Option<exit::Exit>, String> {
        let host = self.session.host;
        let sender = self.session.sender;
        let live = self.session.options.live;
        self.trigger.command();
        let outcome = if live {
            let lent = self.view.lend();
            let (outcome, closed) = lent.run(host, |live| live.host_command_turn(vm, first.as_ref(), &mut self.waits));
            leave_evaluator_busy(vm, sender);
            if closed && close_window(vm, host, self.view.lend())? {
                return Ok(Some(window_closed()));
            }
            outcome
        } else {
            // No host keyboard here: each key is one complete
            // sequence, whose read ends at once past it.
            vm.eval_source("(set-buffer (window-buffer (selected-window)))")?;
            vm.command_event(first.expect("a host key")).map(Some)
        };
        if live && vm.variable_non_nil("romacs-gui-quit-requested") == Some(true) {
            return Ok(Some(gui_quit()));
        }
        let command_ns = command_start.elapsed().as_nanos();
        if !live { self.paint_key(vm, received, command_start, command_ns)?; }
        let diagnostic_start = tracing().then(Instant::now);
        let reply_ns = self.report(outcome, diagnostic_start)?;
        if live && let (Some(trace), Some(ingress), Some(start)) = (&mut host.borrow_mut().trace, received, diagnostic_start) {
            let ready = Instant::now();
            trace.delivered(ingress, latency::Stages { start: command_start, ready, command_ns,
                diagnostic_ns: ready.duration_since(start).as_nanos() - reply_ns, reply_ns });
        }
        Ok(None)
    }

    fn report(&self, outcome: Result<Option<CommandOutcome>, String>, diagnostic_start: Option<Instant>) -> Result<u128, String> {
        let reply_start = diagnostic_start.map(|_| Instant::now());
        match outcome {
            Ok(Some(outcome)) => report_command(outcome, self.session.last_presentation())?,
            Ok(None) => return Ok(0),
            Err(error) => reply(&json!({"native_error":error,"presentation":self.session.last_presentation()}))?,
        }
        Ok(reply_start.map_or(0, |start| start.elapsed().as_nanos()))
    }
}

/// A key the command loop would only send to the selected terminal can
/// bypass the command loop once the keymaps have decided.
fn terminal_key(vm: &mut Vm, event: &InputEvent, ingress: Option<EventTime>) -> Result<bool, String> {
    if !matches!(event, InputEvent::Key { pressed: true, .. }) { return Ok(false); }
    let Some(key) = native::translate(event.clone()) else { return Ok(false) };
    let fast_start = Instant::now();
    let fast = vm.terminal_passthrough_key(&key);
    if tracing() {
        crate::diagnostic_line(&json!({"diagnostic":"terminal-passthrough","taken":fast == Ok(true),"ns":fast_start.elapsed().as_nanos()}));
    }
    match fast {
        Ok(true) => {
            if let Some(ingress) = ingress { romacs_vm_gui::watchdog::key_taken(ingress); }
            return Ok(true);
        }
        Ok(false) => {}
        Err(error) => echo::show(vm, &error)?,
    }
    Ok(false)
}
