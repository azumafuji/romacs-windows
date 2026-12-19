//! End-of-pass redisplay and wait policy for a live session.
use super::CommandLoop;
use crate::{cycle_ended, echo, exit, host_wait, next_presentation, pass_done, presentation, queue,
            quit, roots, run_non_command, service_unread_yield, shutdown_editor, timers};
use crate::render::{Wait, changed_frame, paint};
use romacs_vm::Vm;
use romacs_vm_gui::live_image;
use std::time::{Duration, Instant};

impl CommandLoop<'_> {
    pub(super) fn after_batch(&mut self, vm: &mut Vm, unread_budget: usize) -> Result<Option<exit::Exit>, String> {
        let host = self.session.host;
        let sender = self.session.sender;
        let paints = self.session.paints();
        // A paint retired this pass lets the idle auto-save in, though a
        // repainting timer has already submitted the next.
        roots::synchronize(vm, paints, &mut self.view.presentation, (&mut self.view.width, &mut self.view.height))?;
        let retired = roots::retire_selected(paints, &mut self.view.presentation, &self.previous);
        if self.view.presentation.first_settled(self.first) { host.borrow_mut().report_ready()?; }
        // Pixels landed, a parse a window waits on did, a spell check
        // changed what a window marks, a publication left images to
        // send, or the renderer lost its images (a device reset woke
        // this wait): paint again.
        if vm.land_images()? || vm.land_treesit() || vm.land_spell() || self.session.images.borrow().behind(sender) { self.view.presentation.changed(); }
        let redraw = self.view.presentation.after_batch(host.borrow().roots.independent()) && host.borrow().window_shown();
        if redraw && !self.redisplay(vm)? { return Ok(None); }
        pass_done(vm, &mut host.borrow_mut().trace);
        // A frame left work for the next: built at once when nothing in
        // flight will wake the loop (a kept frame that matched the last).
        if vm.deferred_parse_done() && self.view.presentation.owe() { return Ok(None); }
        if queue(host).is_empty() && sender.input().is_empty() && !vm.unread_pending() {
            return self.idle(vm, retired);
        }
        if unread_budget == 0 && vm.unread_pending() {
            // An unread batch spent its budget: service ready process
            // output and ripe non-idle timers without entering idle mode.
            let lent = self.view.lend();
            if let Some(end) = service_unread_yield(vm, host, lent, &mut self.waits, &mut self.trigger, &self.previous, sender)? {
                return shutdown_editor(vm, sender, end).map(Some);
            }
        }
        Ok(None)
    }

    /// False if the selected root disappeared while redisplay ran. The
    /// next pass must retry immediately, before settling keys or idling.
    fn redisplay(&mut self, vm: &mut Vm) -> Result<bool, String> {
        let host = self.session.host;
        let sender = self.session.sender;
        let paints = self.session.paints();
        let snapshot_start = Instant::now();
        roots::prepare(vm, &mut self.waits, paints, &mut self.view.presentation, (&mut self.view.width, &mut self.view.height))?;
        let root = vm.selected_root_id();
        roots::peers(vm, host, &self.session.engine, paints)?;
        let result = if host.borrow().roots.visible(root) {
            let Some(next) = roots::selected(vm, paints, root, self.session.options.g1, self.view.width, self.view.height)? else {
                vm.redisplay_done(snapshot_start.elapsed());
                self.view.presentation.changed();
                return Ok(false);
            };
            let snapshot_ns = snapshot_start.elapsed().as_nanos();
            let lost = self.session.images.borrow().must_repaint(sender, next.snapshot.id);
            let painted_id = host.borrow().painted.as_ref().map_or(0, |p| p.2);
            if let Some(next) = changed_frame(vm, &self.previous, next, painted_id, lost)? {
                self.trigger.changed(vm, &self.view.presentation);
                let presentation = next_presentation(host)?;
                self.previous = paint(&mut self.session.engine.borrow_mut(), vm, paints, presentation, next, Wait::No, &mut self.paint_timings)?;
                Some((snapshot_start, snapshot_ns, presentation))
            } else { None }
        } else { None };
        self.trigger.accept(vm)?;
        // The evaluator's part: the frame's snapshot, layout and
        // submission; the render thread draws it meanwhile.
        vm.redisplay_done(snapshot_start.elapsed());
        cycle_ended(result, &mut self.view.presentation, vm, host, &mut self.paint_timings);
        Ok(true)
    }

    fn idle(&mut self, vm: &mut Vm, retired: bool) -> Result<Option<exit::Exit>, String> {
        let host = self.session.host;
        let sender = self.session.sender;
        // read_char: with no key to read, idle and run ripe timers;
        // after any ran, check again before blocking, redisplaying
        // if it left the frame stale (trigger.rs).
        // A timer may read input (`read-event' with a timeout, a
        // prompt) as a command may, so it gets the same handoff.
        let auto_save = retired || self.view.presentation.in_flight().is_none()
            || self.view.presentation.stalled(presentation::render_stall());
        let lent = self.view.lend();
        // Timers run non-command Lisp: the first C-g queues as an
        // ordinary key (like GNU's inhibit-quit), and a second C-g
        // while the same pass is still running force-quits it.
        let Some(idle) = run_non_command(vm, host, lent, sender, |vm| {
            timers::idle_turns(vm, &mut self.waits, auto_save)
        })? else {
            return shutdown_editor(vm, sender, exit::Exit::new("window-close", "", 0)).map(Some);
        };
        let idle = idle.unwrap_or_else(|error| {
            let _ = echo::show(vm, &format!("Timer: {error}"));
            timers::Idle { ran: true, message: false, delay: None }
        });
        // After any ran, check again before blocking.
        if idle.ran || idle.message {
            if idle.message { echo::sync_current_message(vm)?; }
            // What the message changed on screen (its toast, the
            // echo area's text) the trigger's check sees; a message
            // sent again shows as it was and asks for no cycle.
            self.trigger.after_lisp(vm, false, &mut self.view.presentation, &self.previous, sender, host)?;
            return Ok(None);
        }
        // An event the idle pass took from the channel to see it
        // (`input-pending-p', an idle collection giving way to a
        // key) is queued here now: read it rather than wait.
        if !queue(host).is_empty() { return Ok(None); }
        // A C-g typed in a waiting command's buffer, or a claim handed
        // to one, resumes it at the top.
        if vm.parked_prompt().is_some() { host.borrow_mut().prompt_quits(|root| vm.quit_prompt_wait(root)); }
        if vm.turn_wakes_pending() { return Ok(None); }
        if !self.waits.is_empty() && super::TurnWaits::closed_prefixes(vm).next().is_some() { return Ok(None); }
        Ok(self.wait(vm, idle.delay))
    }

    fn wait(&self, vm: &mut Vm, delay: Option<Duration>) -> Option<exit::Exit> {
        let host = self.session.host;
        let sender = self.session.sender;
        // read_char's wait_reading_process_output also selects on
        // the processes: one ready wakes the loop to read it.
        let mut processes = vm.process_wait_fds();
        processes.extend(self.waits.fds());
        // A termination signal whose wake other work took: back to the top.
        if romacs_vm::host::termination_signal(true).is_some() { return None; }
        // A user signal `debug-on-event' names sets `quit-flag': its
        // quit key runs into the debugger.
        vm.take_debug_event();
        if vm.take_quit_key() { host.borrow_mut().enqueue(quit::quit_key(vm.selected_root_id())); return None; }
        // A live image's pass steps here first, while nothing else is due.
        let next = timers::sooner(self.view.presentation.wait(presentation::render_stall()), delay);
        let turn = self.waits.deadline().map(|deadline| deadline.saturating_duration_since(Instant::now()));
        match live_image::wait(vm, sender.input(), &self.session.native_ready, timers::sooner(next, turn), &processes) {
            host_wait::Wake::Input(event) => if !sender.input_discarded(&event) { host.borrow_mut().enqueue(event); },
            host_wait::Wake::Closed => return Some(exit::Exit::new("host-input-closed", "", 1)),
            host_wait::Wake::Native | host_wait::Wake::Process | host_wait::Wake::Timeout => {},
        }
        None
    }
}
