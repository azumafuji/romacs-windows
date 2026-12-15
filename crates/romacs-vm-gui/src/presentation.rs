use std::time::{Duration, Instant};
use romacs_display_runtime::thread_comm::InputEvent;

/// Whether SENDER's window shows animation drawn frame by frame: on a GPU,
/// and on a software rasterizer, every headless harness's, only when
/// `ROMACS_LAYER_ANIMATION` is 1 or more, as for layers.  None until the
/// window has chosen its adapter.
pub fn display_animates(sender: &romacs_display_runtime::paint_host::PaintSender) -> Option<bool> {
    let forced = || std::env::var("ROMACS_LAYER_ANIMATION").ok().and_then(|v| v.parse::<f32>().ok()).is_some_and(|n| n >= 1.0);
    sender.software_adapter().map(|software| !software || forced())
}

/// A pass's input: the AVAILABLE events of INCOMING that arrived before it
/// join the loop's QUEUE; later arrivals wait for the next pass, so input
/// that keeps coming never postpones a dirty presentation.
pub fn admit(
    queue: &mut std::collections::VecDeque<InputEvent>,
    incoming: impl Iterator<Item = InputEvent>,
    available: usize,
) {
    queue.extend(incoming.take(available));
}

/// Maximum Lisp unread-queue turns run in one inner input pass before
/// yielding to the outer loop so painting, signals, and host input (`C-g`,
/// window close) cannot be starved by a command re-queuing unread events.
pub const UNREAD_PER_PASS: usize = 64;

/// What the inner input loop runs next in a pass.
#[derive(Debug)]
pub enum PassInput {
    /// A Lisp unread queue holds the next event.
    Unread,
    /// A host event from the loop's queue or a pending quit key.
    Host(InputEvent),
    /// End this pass and return to the outer loop.
    Yield,
}

/// Whether EVENT is a keyboard event (press or release), unwrapping `Tracked`.
fn is_key_event(event: &InputEvent) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => is_key_event(event),
        InputEvent::Key { .. } => true,
        _ => false,
    }
}

/// Whether EVENT is a native window close, unwrapping `Tracked`.
#[must_use]
pub fn is_window_close(event: &InputEvent) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => is_window_close(event),
        InputEvent::WindowClose { .. } => true,
        _ => false,
    }
}

/// Remove the preempting event at POS from QUEUE, discarding only keyboard
/// events queued ahead of it so non-key host state transitions (resizes,
/// focus changes, pointer releases, surface events) and events after POS
/// stay in order.
fn take_preempting(
    queue: &mut std::collections::VecDeque<InputEvent>,
    pos: usize,
) -> Option<InputEvent> {
    let event = queue.remove(pos)?;
    let mut index = 0;
    queue.retain(|queued| {
        let keep = index >= pos || !is_key_event(queued);
        index += 1;
        keep
    });
    Some(event)
}

/// Choose the next input for one pass of the GUI command loop.
/// A pending out-of-band quit (`C-g`), or a queued `C-g` or window-close ahead
/// of a spinning unread queue, takes precedence; both clear the unread queues
/// (as GNU's `command_loop_1` replaces `unread-command-events` on `C-g`, and
/// so a close confirmation prompt is not immediately cancelled by unread input)
/// and discard only keyboard events queued ahead of the preempting event.
pub fn next_pass_input(
    vm: &mut romacs_vm::Vm,
    live: bool,
    queue: &mut std::collections::VecDeque<InputEvent>,
    unread_budget: &mut usize,
) -> PassInput {
    if live && vm.take_quit_key() {
        let root = vm.selected_root_id();
        if vm.quit_prompt_wait(root) { return PassInput::Yield; }
        vm.clear_unread_events();
        return PassInput::Host(crate::quit::quit_key(root));
    }
    if live && vm.unread_pending() {
        let quit = queue.iter().position(|event| crate::quit::is_quit_char(event)
            && crate::native::event_root(event).is_none_or(|id| vm.root_size(id).is_some()));
        let terminal = || queue.iter().position(|event| is_window_close(event)
            && crate::native::event_root(event).is_none_or(|id| vm.last_visible_root(id)));
        if let Some(pos) = quit.or_else(terminal) {
            vm.clear_unread_events();
            return take_preempting(queue, pos).map_or(PassInput::Yield, PassInput::Host);
        }
        if *unread_budget == 0 {
            return PassInput::Yield;
        }
        *unread_budget -= 1;
        return PassInput::Unread;
    }
    queue.pop_front().map_or(PassInput::Yield, PassInput::Host)
}

/// How long a submitted paint may go undrawn before the render counts as
/// stalled: a window the compositor does not draw (another workspace,
/// minimized) gets no frame callbacks, so its paint waits until it shows.
/// A stall never ends the session; it stops blocking waits on the render.
/// `ROMACS_RENDER_STALL_MS` sets it (tests); 2 s otherwise.
pub fn render_stall() -> Duration {
    static STALL: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *STALL.get_or_init(|| Duration::from_millis(
        std::env::var("ROMACS_RENDER_STALL_MS").ok().and_then(|ms| ms.parse().ok()).unwrap_or(2000)))
}

#[derive(Default)]
pub struct Presentation {
    dirty: bool,
    /// How many times a frame was asked for (`changed`).
    changes: u64,
    /// The paint submitted and not yet drawn, and when the oldest undrawn
    /// paint it stands for was submitted.
    in_flight: Option<(u64, Instant)>,
    /// The current stall has been reported.
    warned: bool,
}

impl Presentation {
    pub fn changed(&mut self) { self.dirty = true; self.changes += 1; }

    /// How many times a frame was asked for: a frame built after only one
    /// request shows that request's changes alone.
    #[must_use]
    pub fn changes(&self) -> u64 { self.changes }

    #[must_use]
    pub fn ready(&self) -> bool { self.dirty && self.in_flight.is_none() }

    /// A frame is due, drawn now or once the one in flight is.
    #[must_use]
    pub fn pending(&self) -> bool { self.dirty }

    /// A frame left work for the next (`Vm::deferred_parse_done`): ask for
    /// it, and whether it can be built at once, none being in flight, as
    /// when the frame that left it matched the one on screen. The loop then
    /// builds it rather than wait for input that may never come; a paint in
    /// flight wakes the loop when it retires.
    pub fn owe(&mut self) -> bool {
        self.changed();
        self.ready()
    }

    /// With several native surfaces a compositor may never acknowledge
    /// the selected one. Its newer scenes coalesce in its own mailbox.
    #[must_use]
    pub fn after_batch(&self, peers: bool) -> bool {
        self.pending() && (self.in_flight.is_none() || peers)
    }

    /// Keys one at a time (`Commands::dispatch`), for tests.
    ///
    /// # Errors
    /// Propagates errors from key dispatch, echo area updates and last-sexp evaluation.
    pub fn command(
        &mut self,
        vm: &mut romacs_vm::Vm,
        commands: &mut crate::command::Commands,
        event: romacs_vm::CommandEvent,
    ) -> Result<Option<romacs_vm::CommandOutcome>, String> {
        let in_prefix = commands.in_prefix();
        let first = event.clone();
        self.around(vm, in_prefix, Some(&first), crate::echo::clear, |vm| commands.dispatch(vm, event))
    }

    /// One command whose keys the Lisp command loop reads (`Vm::host_command`),
    /// FIRST being the host key that starts it, if one does.
    ///
    /// # Errors
    /// Propagates errors from the host command loop or its echo and evaluation handlers.
    pub fn host_command(&mut self, vm: &mut romacs_vm::Vm, first: Option<&romacs_vm::CommandEvent>) -> Result<Option<romacs_vm::CommandOutcome>, String> {
        // read_char ends the message when it reads the key, once an input
        // method can still refer to it; the display follows after the command.
        self.around(vm, false, first, |_| Ok(()), |vm| vm.host_command().map(Some))
    }

    /// `host_command` as a turn that may park at its wait (`Vm::run_command_turn`):
    /// None then, the turn in WAITS until the host resumes it.
    ///
    /// # Errors
    /// Propagates errors starting the turn or running its command handlers.
    pub fn host_command_turn(&mut self, vm: &mut romacs_vm::Vm, first: Option<&romacs_vm::CommandEvent>,
                             waits: &mut crate::turn_waits::TurnWaits) -> Result<Option<romacs_vm::CommandOutcome>, String> {
        self.around(vm, false, first, |_| Ok(()), |vm| {
            let id = waits.next_id();
            Ok(match vm.run_command_turn(id)? {
                romacs_vm::CommandStep::Ended(outcome) => Some(outcome),
                romacs_vm::CommandStep::Waiting(wait) => { waits.park(id, wait); None }
            })
        })
    }

    /// Command turn ID, parked at its wait, resumed with WOKE: its outcome
    /// once it ends, None when it parks again. No key starts it, so the
    /// echo area and a pending confirmation stay as they are.
    ///
    /// # Errors
    /// Propagates errors resuming the Lisp or command turn or updating its echo area.
    pub fn resume_command_turn(&mut self, vm: &mut romacs_vm::Vm, id: romacs_core::TurnId, woke: romacs_core::Woke,
                               waits: &mut crate::turn_waits::TurnWaits) -> Result<Option<romacs_vm::CommandOutcome>, String> {
        self.changed();
        if waits.take_lisp(id) {
            if let romacs_core::Step::Waiting(wait) = vm.resume_turn(id, woke)? { waits.park_lisp(id, wait); }
            crate::echo::show_current_message(vm)?;
            return Ok(None);
        }
        let outcome = match vm.resume_command_turn(id, woke)? {
            romacs_vm::CommandStep::Ended(outcome) => Some(outcome),
            romacs_vm::CommandStep::Waiting(wait) => { waits.park(id, wait); None }
        };
        crate::echo::show_current_message(vm)?;
        Ok(outcome)
    }

    fn around(
        &mut self,
        vm: &mut romacs_vm::Vm,
        in_prefix: bool,
        first: Option<&romacs_vm::CommandEvent>,
        clear: fn(&mut romacs_vm::Vm) -> Result<(), String>,
        run: impl FnOnce(&mut romacs_vm::Vm) -> Result<Option<romacs_vm::CommandOutcome>, String>,
    ) -> Result<Option<romacs_vm::CommandOutcome>, String> {
        self.changed();
        vm.window_buffer_current()?;
        // A confirmation belongs only to the next answer in its original buffer.
        // Unlike GNU's reprompt, other input cancels before ordinary dispatch;
        // clearing the echo area must never leave invisible discard consent.
        if vm.variable_non_nil("romacs-gui-pending") == Some(true) {
            let answer = matches!(first, Some(romacs_vm::CommandEvent::Character(121 | 110 | 7))) && !in_prefix;
            // Two fixed forms, so the VM's source cache compiles each once.
            vm.eval_source(if answer {
                "(and (fboundp 'romacs-gui--cancel-pending-unless) (romacs-gui--cancel-pending-unless t))"
            } else {
                "(and (fboundp 'romacs-gui--cancel-pending-unless) (romacs-gui--cancel-pending-unless nil))"
            })?;
        }
        // What the display shows now is what the command's end replaces.
        crate::echo::begin(vm)?;
        // GNU's command loop clears the previous message when a new command
        // starts, not on each key of a prefix sequence.
        if !in_prefix { clear(vm)?; }
        // A command's signal reached `command-error-function' in the
        // command loop, whose default left its message like any other.
        let outcome = run(vm);
        // The display clears only now, so the message a command leaves
        // again keeps it (a toast stays up, unbuilt).
        crate::echo::show_current_message(vm)?;
        crate::eval_last_sexp::after_command(vm)?;
        outcome
    }

    /// Ask Lisp whether the window may close.
    ///
    /// # Errors
    /// Returns a Lisp error if the quit command or its confirmation state cannot be evaluated.
    pub fn window_close(&mut self, vm: &mut romacs_vm::Vm) -> Result<bool, String> {
        if vm.eval_source("(fboundp 'romacs-gui-quit)")?.is_nil() { return Ok(true); }
        self.changed();
        vm.eval_source("(set-buffer (window-buffer (selected-window))) (romacs-gui-quit)")?;
        let quit = vm.eval_source("romacs-gui-quit-requested")? != romacs_vm::Fixed::NIL;
        if !quit && vm.variable_non_nil("romacs-gui-pending") == Some(true) {
            vm.clear_unread_events();
        }
        Ok(quit)
    }

    /// The frame matched the last one painted: nothing to present.
    pub fn unchanged(&mut self) { self.dirty = false; }

    pub fn submitted(&mut self, presentation: u64, now: Instant) {
        self.dirty = false;
        // Replacing an unacknowledged paint must not postpone idle
        // auto-save or start a fresh stall warning on every timer tick.
        let since = self.in_flight.map_or(now, |(_, oldest)| oldest);
        self.in_flight = Some((presentation, since));
    }

    #[must_use]
    pub fn in_flight(&self) -> Option<(u64, Instant)> { self.in_flight }

    /// A prompt's paint left in flight (main.rs `Lent`): it becomes this
    /// loop's when none of its own is; an undrawn one of its own stays, since
    /// the prompt's later presentation drawn settles it (and the latency
    /// trace retires it by its own id).
    pub fn lent_back(&mut self, in_flight: Option<(u64, Instant)>) {
        if self.in_flight.is_none() { self.in_flight = in_flight; }
    }

    /// The in-flight paint has waited past STALL for its render.
    #[must_use]
    pub fn stalled(&self, stall: Duration) -> bool {
        self.in_flight.is_some_and(|(_, since)| since.elapsed() >= stall)
    }

    /// Once per stall: the paint waiting and for how long.
    pub fn stall_warning(&mut self, stall: Duration) -> Option<(u64, Duration)> {
        let (presentation, since) = self.in_flight.filter(|_| !self.warned && self.stalled(stall))?;
        self.warned = true;
        Some((presentation, since.elapsed()))
    }

    /// PRESENTATION rendered, whether the loop saw it or a prompt settled
    /// it first (main.rs `Lent`): it settles the paint in flight, or an
    /// earlier one it superseded.
    pub fn completed(&mut self, presentation: u64) {
        if self.in_flight.is_some_and(|(actual, _)| actual <= presentation) {
            self.in_flight = None;
            self.warned = false;
        }
    }

    /// A launcher may send keys once the first paint has retired, or the
    /// host has reported a hidden window. A prompt may have retired it
    /// and already submitted a different paint.
    #[must_use]
    pub fn first_settled(&self, first: u64) -> bool {
        self.warned || self.in_flight.is_none_or(|(id, _)| id != first)
    }

    /// How long to block for input while a paint is in flight: until it
    /// would count as stalled, so the stall is told when it begins. The
    /// paint's completion wakes the wait itself (`PaintSender::on_render`),
    /// so nothing polls for it; None otherwise, and once stalled (a hidden
    /// window may stay undrawn for hours): until input or a wake.
    #[must_use]
    pub fn wait(&self, stall: Duration) -> Option<Duration> {
        // The deadline can pass between checking the stall and going idle.
        if self.warned { return None; }
        self.in_flight.map(|(_, since)| stall.saturating_sub(since.elapsed()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> romacs_vm::Vm {
        let mut vm = romacs_vm::Vm::new();
        vm.set_collection_floor(1);
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        crate::startup::initialize(&mut vm).unwrap();
        crate::eval_last_sexp::install(&mut vm).unwrap();
        vm.eval_source("(erase-buffer)").unwrap();
        vm
    }

    /// A frame that left work for the next and matched the one on screen
    /// has nothing in flight to wake the loop: the owed frame is built at
    /// once. One that was submitted is owed once its paint retires.
    #[test]
    fn an_owed_frame_is_built_at_once_unless_a_paint_is_in_flight() {
        let mut live = Presentation::default();
        live.changed();
        live.unchanged();
        assert!(live.owe(), "an unchanged kept frame owes the next at once");
        let mut live = Presentation::default();
        live.changed();
        live.submitted(1, Instant::now());
        assert!(!live.owe() && live.pending(), "a submitted one owes it once its paint retires");
    }

    struct PromptKeys(std::collections::VecDeque<char>);

    impl romacs_vm::HostInput for PromptKeys {
        fn input_pending(&mut self) -> bool { false }

        fn redisplay(&mut self, _: romacs_vm::HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> {
            Ok(vec![])
        }

        fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<romacs_vm::HostEvent, String> {
            self.0.pop_front()
                .map(|code| romacs_vm::HostEvent::Key(key(code)))
                .ok_or_else(|| "prompt input exhausted".into())
        }
    }

    #[test]
    fn prompt_quit_shows_gnus_message_and_the_command_loop_continues() {
        let mut vm = workspace();
        vm.set_host_input(Some(Box::new(PromptKeys(['\x07', 'z', '\n'].into()))));
        vm.eval_source(r#"
            (defun presentation-prompt () (interactive)
              (setq presentation-answer (read-string "P: ")))
            (global-set-key [presentation-prompt] 'presentation-prompt)
        "#).unwrap();
        let mut commands = crate::command::Commands::default();
        let mut presentation = Presentation::default();
        let event = || romacs_vm::CommandEvent::Named("presentation-prompt".into());
        let quit = presentation.command(&mut vm, &mut commands, event());
        assert_eq!(crate::echo::text(&mut vm).unwrap(), "Quit", "{quit:?}");
        let quit = quit.unwrap().unwrap();
        assert_eq!(quit.signal.as_ref().unwrap().condition, "minibuffer-quit");
        assert_eq!(quit.signal.as_ref().unwrap().data, "nil");
        assert!(quit.bell && presentation.ready());
        assert_eq!(vm.eval_source("(eq (selected-window) (minibuffer-window))").unwrap().display().unwrap(), "nil");
        let next = presentation.command(&mut vm, &mut commands, event()).unwrap().unwrap();
        assert!(next.signal.is_none(), "{next:?}");
        assert_eq!(vm.eval_source("presentation-answer").unwrap().display().unwrap(), "\"z\"");
        assert_eq!(crate::echo::text(&mut vm).unwrap(), "");
        presentation.command(&mut vm, &mut commands, key('a')).unwrap();
        assert_eq!(vm.eval_source("(buffer-string)").unwrap().display().unwrap(), "\"a\"");
    }

    /// The close question and its answer are the echo area's message, which
    /// the idle pass's sync (`romacs--echo-sync`, timers.rs) keeps: the
    /// message current before the question (C-g's "Quit") must not have
    /// the answer erased once the next key's read cleared it.
    #[test]
    fn a_close_question_and_its_answer_keep_the_echo_area() {
        let mut vm = workspace();
        vm.set_echo_area_host(true);
        vm.set_host_input(Some(Box::new(PromptKeys(['n'].into()))));
        let mut presentation = Presentation::default();
        vm.eval_source("(setq buffer-file-name \"/nonexistent/close-question\") (insert \"unsaved\") (message \"Quit\")").unwrap();
        crate::echo::show_current_message(&mut vm).unwrap();
        assert!(!presentation.window_close(&mut vm).unwrap(), "a modified file asks first");
        crate::echo::sync_current_message(&mut vm).unwrap();
        assert!(crate::echo::text(&mut vm).unwrap().starts_with("Modified file buffers exist;"), "THE_QUESTION_SHOWS");
        presentation.host_command(&mut vm, Some(&key('n'))).unwrap();
        assert_eq!(vm.eval_source("romacs-gui-pending").unwrap().display().unwrap(), "nil", "N_ANSWERS");
        crate::echo::sync_current_message(&mut vm).unwrap();
        assert_eq!(crate::echo::text(&mut vm).unwrap(), "Cancelled", "THE_ANSWER_STAYS_AFTER_THE_IDLE_SYNC");
    }

    fn native_key(code: char) -> InputEvent {
        use romacs_display_runtime::host_types::FrontendKey;
        InputEvent::Key {
            key: FrontendKey::Character(code),
            modifiers: 0,
            pressed: true,
            emacs_frame_id: 1,
        }
    }

    fn key(code: char) -> romacs_vm::CommandEvent {
        crate::native::translate(native_key(code)).unwrap()
    }

    #[test]
    fn finite_input_batch_does_not_starve_dirty_presentation_under_continuous_arrivals() {
        let mut pending = std::collections::VecDeque::new();
        let mut presentation = Presentation::default();
        let mut arrivals = std::iter::repeat_with(|| native_key('a'));
        admit(&mut pending, &mut arrivals, 3);
        assert_eq!(pending.len(), 3);
        pending.clear();
        presentation.changed();
        pending.push_back(arrivals.next().unwrap());
        let mut submissions = 0;
        let submitted = presentation.after_batch(false).then(|| {
            submissions += 1;
            assert_eq!(pending.len(), 1);
            2
        }).expect("new arrivals cannot postpone submission after the finite batch");
        presentation.submitted(submitted, Instant::now());
        assert_eq!(submissions, 1);
        assert_eq!(presentation.in_flight().unwrap().0, 2);
        presentation.changed();
        assert!(!presentation.after_batch(false));
        assert!(presentation.after_batch(true));
    }

    #[test]
    fn busy_renderer_does_not_lose_or_reorder_native_commands() {
        let mut vm = workspace();
        let mut commands = crate::command::Commands::default();
        let mut presentation = Presentation::default();
        presentation.submitted(1, Instant::now());
        let collections = vm.heap_stats().collections;
        for event in ['a', 'Δ', '\x02', 'λ'].into_iter().map(native_key) {
            let event = crate::native::translate(event).unwrap();
            let outcome = presentation.command(&mut vm, &mut commands, event).unwrap().unwrap();
            assert!(!outcome.bell, "{outcome:?}");
            assert!(!presentation.ready());
            vm.collect_garbage();
        }
        let value = vm.eval_source("(list (buffer-string) (point))").unwrap();
        assert_eq!(value.display().unwrap(), "(\"aλΔ\" 3)");
        assert!(vm.heap_stats().collections > collections);
        presentation.completed(1);
        assert!(presentation.ready());
        let snapshot = vm.frame_snapshot(1200, 800).unwrap();
        assert_eq!(snapshot.windows[0].snapshot.text.utf8, "aλΔ");
        assert_eq!(snapshot.windows[0].snapshot.point_byte, 3);
    }

    #[test]
    fn owned_presentation_keeps_text_point_and_layout_consistent_across_gc_and_later_input() {
        let mut vm = workspace();
        let mut commands = crate::command::Commands::default();
        let mut presentation = Presentation::default();
        for code in ['a', 'Δ', '\x02', 'λ'] {
            presentation.command(&mut vm, &mut commands, key(code)).unwrap();
        }
        let snapshot = vm.frame_snapshot(1200, 800).unwrap();
        let mut engine = romacs_layout::LayoutEngine::new().unwrap();
        let (before, _) = engine.layout_frame(&std::rc::Rc::new(snapshot.clone()), 2, None).unwrap();
        presentation.submitted(2, Instant::now());
        presentation.command(&mut vm, &mut commands, key('!')).unwrap();
        vm.collect_garbage();
        assert_eq!(snapshot.windows[0].snapshot.text.utf8, "aλΔ");
        assert_eq!(snapshot.windows[0].snapshot.point_byte, 3);
        let (after, _) = engine.layout_frame(&std::rc::Rc::new(snapshot.clone()), 2, None).unwrap();
        assert_eq!(format!("{:?}", before.window_cursors), format!("{:?}", after.window_cursors));
        assert_eq!(format!("{:?}", before.glyph_list()), format!("{:?}", after.glyph_list()));
        let next = vm.frame_snapshot(1200, 800).unwrap();
        assert_eq!(next.windows[0].snapshot.text.utf8, "aλ!Δ");
        assert_eq!(next.windows[0].snapshot.point_byte, 4);
        assert_ne!(snapshot, next);
        presentation.completed(2);
        assert!(presentation.ready());
    }

    #[test]
    fn signals_after_mutation_still_schedule_a_presentation() {
        let mut vm = workspace();
        vm.eval_source("(defun presentation-fail () (interactive) (insert \"!\") (error \"failed\")) (global-set-key [102] 'presentation-fail)").unwrap();
        let mut commands = crate::command::Commands::default();
        let mut presentation = Presentation::default();
        let outcome = presentation.command(&mut vm, &mut commands, key('f')).unwrap().unwrap();
        assert_eq!(outcome.signal.unwrap().condition, "error");
        assert!(presentation.ready());
        let snapshot = vm.frame_snapshot(1200, 800).unwrap();
        assert_eq!(snapshot.windows[0].snapshot.text.utf8, "!");
        assert_eq!(snapshot.windows[0].snapshot.point_byte, 1);
    }

    #[test]
    fn startup_waits_for_the_first_paint_or_its_stall_without_losing_the_deadline() {
        let mut live = Presentation::default();
        assert!(live.first_settled(1), "server without a window");
        live.submitted(1, Instant::now());
        assert!(!live.first_settled(1));
        assert_eq!(live.wait(Duration::ZERO), Some(Duration::ZERO));
        live.stall_warning(Duration::ZERO);
        assert!(live.first_settled(1));
        assert_eq!(live.wait(Duration::ZERO), None);
        live.completed(1);
        live.submitted(2, Instant::now());
        assert!(!live.first_settled(2));
        live.completed(2);
        live.lent_back(Some((3, Instant::now())));
        assert!(live.first_settled(2), "a prompt settled it");
    }

    /// A window the compositor stops drawing: its paint stays in flight,
    /// later commands coalesce behind it, the stall is told once, and the
    /// render that comes when it shows again releases the newest frame.
    #[test]
    fn an_undrawn_paint_stalls_without_ending_and_releases_when_drawn() {
        let stall = Duration::from_millis(20);
        let mut presentation = Presentation::default();
        presentation.submitted(7, Instant::now());
        assert!(!presentation.stalled(stall) && presentation.stall_warning(stall).is_none());
        assert!(presentation.wait(stall).is_some_and(|left| left > Duration::from_millis(1) && left <= stall), "waits for the stall, not a poll");
        std::thread::sleep(stall);
        for _ in 0..3 { presentation.changed(); }
        assert!(presentation.stalled(stall) && !presentation.ready(), "commands coalesce while undrawn");
        assert_eq!(presentation.stall_warning(stall).map(|(p, _)| p), Some(7));
        assert_eq!(presentation.stall_warning(stall), None, "one warning per stall");
        assert_eq!(presentation.wait(stall), None, "nothing polls while hidden: the render wakes the wait");
        presentation.completed(7);
        assert!(presentation.ready(), "the frame drawn on showing releases the newest");
        presentation.submitted(8, Instant::now());
        std::thread::sleep(stall);
        assert_eq!(presentation.stall_warning(stall).map(|(p, _)| p), Some(8), "a new stall is told again");
    }

    #[test]
    fn commands_coalesce_before_snapshot_and_wait_for_matching_completion() {
        let now = Instant::now();
        let mut presentation = Presentation::default();
        presentation.submitted(1, now);
        presentation.changed();
        presentation.changed();
        assert!(!presentation.ready(), "input must not trigger per-command layout while rendering");
        presentation.completed(0);
        assert!(!presentation.ready(), "stale completion cannot release a frame");
        presentation.completed(1);
        assert!(presentation.ready(), "dirty commands must survive renderer completion");
        presentation.submitted(2, now);
        presentation.completed(2);
        assert!(!presentation.ready());
    }

    #[test]
    fn a_dead_frame_does_not_discard_another_frames_unread_or_native_keys() {
        let mut vm = workspace();
        for event in [InputEvent::WindowClose { emacs_frame_id: 7 }, crate::quit::quit_key(7)] {
            vm.eval_source("(setq unread-command-events (list ?a))").unwrap();
            let mut queue = std::collections::VecDeque::from([native_key('b'), event]);
            let mut budget = UNREAD_PER_PASS;
            let input = next_pass_input(&mut vm, true, &mut queue, &mut budget);
            assert!(matches!(input, PassInput::Unread));
            assert!(vm.unread_pending());
            assert!(matches!(queue.front(), Some(InputEvent::Key { emacs_frame_id: 1, .. })));
        }
    }

    #[test]
    fn a_replaced_paint_preserves_the_oldest_unanswered_deadline() {
        let mut live = Presentation::default();
        let now = Instant::now();
        let stall = Duration::from_secs(2);
        live.submitted(1, now.checked_sub(stall).expect("two seconds before now"));
        live.submitted(2, now);
        assert!(live.stalled(stall), "a repainting timer must not postpone idle auto-save");
        assert_eq!(live.stall_warning(stall).map(|(p, _)| p), Some(2));
        live.submitted(3, now);
        assert!(live.stall_warning(stall).is_none());
        live.completed(3);
        assert!(live.in_flight().is_none());
    }

    #[test]
    fn unread_pass_yields_when_budget_is_spent_without_dropping_queues() {
        let mut vm = workspace();
        vm.eval_source("(setq unread-command-events (list ?a))").unwrap();
        let mut queue = std::collections::VecDeque::from([InputEvent::Key {
            key: romacs_display_runtime::host_types::FrontendKey::Character('b'),
            modifiers: 0,
            pressed: true,
            emacs_frame_id: 1,
        }]);
        let mut budget = 2;
        assert!(matches!(next_pass_input(&mut vm, true, &mut queue, &mut budget), PassInput::Unread));
        assert!(matches!(next_pass_input(&mut vm, true, &mut queue, &mut budget), PassInput::Unread));
        assert!(matches!(next_pass_input(&mut vm, true, &mut queue, &mut budget), PassInput::Yield));
        assert_eq!(budget, 0);
        assert!(vm.unread_pending());
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn quit_key_clears_unread_queues_and_breaks_unread_priority() {
        let mut vm = workspace();
        vm.eval_source("(setq unread-command-events (list ?a) unread-post-input-method-events (list ?b) unread-input-method-events (list ?c))").unwrap();
        let signal = vm.quit_signal();
        vm.enter_busy();
        assert!(signal.interrupt());
        vm.leave_busy();
        let mut queue = std::collections::VecDeque::new();
        let mut budget = UNREAD_PER_PASS;
        let got = next_pass_input(&mut vm, true, &mut queue, &mut budget);
        assert!(matches!(got, PassInput::Host(ref ev) if crate::quit::is_quit_char(ev)));
        assert!(!vm.unread_pending());
    }

    #[test]
    fn queued_quit_and_window_close_preempt_unread_spin() {
        let mut vm = workspace();
        vm.eval_source("(setq unread-command-events (list ?a))").unwrap();
        let other = InputEvent::Key {
            key: romacs_display_runtime::host_types::FrontendKey::Character('x'),
            modifiers: 0,
            pressed: true,
            emacs_frame_id: 1,
        };
        let mut queue = std::collections::VecDeque::from([other, crate::quit::quit_key(1)]);
        let mut budget = UNREAD_PER_PASS;
        let got = next_pass_input(&mut vm, true, &mut queue, &mut budget);
        assert!(matches!(got, PassInput::Host(ref ev) if crate::quit::is_quit_char(ev)));
        assert!(!vm.unread_pending());
        assert!(queue.is_empty());

        vm.eval_source("(setq unread-command-events (list ?a))").unwrap();
        let mut queue = std::collections::VecDeque::from([InputEvent::WindowClose { emacs_frame_id: 1 }]);
        let got = next_pass_input(&mut vm, true, &mut queue, &mut budget);
        assert!(matches!(got, PassInput::Host(InputEvent::WindowClose { emacs_frame_id: 1 })));
        assert!(!vm.unread_pending());
    }

    #[test]
    fn tracked_quit_preempts_unread_spin_and_preserves_non_key_host_events() {
        use romacs_display_protocol::input_progress::InputDelivery;
        use romacs_display_runtime::thread_comm::{PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
        let wrap = |event| InputEvent::Tracked { delivery: InputDelivery::new(), event: Box::new(event) };
        let mut vm = workspace();
        vm.eval_source("(setq unread-command-events (list ?a) unread-post-input-method-events (list ?b))").unwrap();
        let resize = InputEvent::WindowResize { width: 900, height: 700, scale_factor: 2.0, emacs_frame_id: 1 };
        let focus = InputEvent::WindowFocus { focused: true, emacs_frame_id: 1 };
        let release = InputEvent::PositionedPointer(PositionedPointerInput {
            position: PointerPosition { x: 10.0, y: 20.0, target_frame_id: 1 },
            target: PointerTarget::Unpresented,
            action: PointerAction::Button { button: 1, pressed: false, modifiers: 0 },
        });
        let mut queue = std::collections::VecDeque::from([
            wrap(native_key('x')),
            resize,
            native_key('y'),
            focus,
            release,
            wrap(crate::quit::quit_key(1)),
            wrap(native_key('z')),
        ]);
        let mut budget = UNREAD_PER_PASS;
        let got = next_pass_input(&mut vm, true, &mut queue, &mut budget);
        assert!(matches!(got, PassInput::Host(ref ev) if crate::quit::is_quit_char(ev)));
        assert!(!vm.unread_pending());
        assert_eq!(queue.len(), 4);
        assert!(matches!(queue[0], InputEvent::WindowResize { width: 900, height: 700, .. }));
        assert!(matches!(queue[1], InputEvent::WindowFocus { focused: true, .. }));
        assert!(matches!(queue[2], InputEvent::PositionedPointer(PositionedPointerInput {
            action: PointerAction::Button { button: 1, pressed: false, .. }, ..
        })));
        assert!(matches!(queue[3], InputEvent::Tracked { ref event, .. }
            if matches!(&**event, InputEvent::Key { key: romacs_display_runtime::host_types::FrontendKey::Character('z'), .. })));
    }

    #[test]
    fn window_close_confirmation_survives_unread_spin_and_accepts_answer() {
        use romacs_display_protocol::input_progress::InputDelivery;
        let wrap = |event| InputEvent::Tracked { delivery: InputDelivery::new(), event: Box::new(event) };
        let mut vm = workspace();
        vm.set_echo_area_host(true);
        vm.set_host_input(Some(Box::new(PromptKeys(['y'].into()))));
        vm.eval_source("(setq buffer-file-name \"/nonexistent/close-spin\") (insert \"unsaved\")
                        (setq unread-command-events (list ?a))").unwrap();
        let mut queue = std::collections::VecDeque::from([
            wrap(native_key('x')),
            InputEvent::WindowResize { width: 800, height: 600, scale_factor: 1.0, emacs_frame_id: 1 },
            InputEvent::WindowClose { emacs_frame_id: 1 },
        ]);
        let mut budget = UNREAD_PER_PASS;
        let got = next_pass_input(&mut vm, true, &mut queue, &mut budget);
        assert!(matches!(got, PassInput::Host(InputEvent::WindowClose { emacs_frame_id: 1 })));
        assert!(!vm.unread_pending());
        assert_eq!(queue.len(), 1);
        assert!(matches!(queue[0], InputEvent::WindowResize { width: 800, height: 600, .. }));

        // Also cover window_close opening a confirmation when unread events exist directly.
        vm.eval_source("(setq unread-command-events (list ?a))").unwrap();
        let mut presentation = Presentation::default();
        assert!(!presentation.window_close(&mut vm).unwrap(), "modified file asks first");
        assert_eq!(vm.variable_non_nil("romacs-gui-pending"), Some(true));
        assert!(!vm.unread_pending(), "confirmation clears unread queues so it is not cancelled");

        let mut empty = std::collections::VecDeque::new();
        assert!(matches!(next_pass_input(&mut vm, true, &mut empty, &mut budget), PassInput::Yield));
        presentation.host_command(&mut vm, Some(&key('y'))).unwrap();
        assert_eq!(vm.variable_non_nil("romacs-gui-pending"), Some(false));
        assert_eq!(vm.variable_non_nil("romacs-gui-quit-requested"), Some(true));
    }
}
