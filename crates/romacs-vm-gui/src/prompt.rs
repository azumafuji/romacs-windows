//! The GUI's keyboard for prompts read in the middle of a command
//! (romacs_vm::HostInput): GNU keyboard.c `read_char' redisplays, then
//! waits. The evaluator thread already owns the VM and the input channel, so
//! the wait is a plain blocking receive on that channel; the redisplay uses
//! the same layout engine and presentation sequence as the outer loop.
//!
//! Shared state is per evaluator thread (Rc/RefCell). Its queue is the outer
//! loop's only one, so keys typed ahead of a prompt reach it in order, and a
//! key any read took from the channel (an `input-pending-p` in a redisplay,
//! the look a collection takes) stays queued for the loop. A RefCell borrow
//! held across a dispatch would panic the moment a prompt waits: a re-entry
//! is loud, never silent.
use romacs_display_runtime::paint_host::PaintSender;
use romacs_display_runtime::thread_comm::{InputCutoff, InputEvent};
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, PointerAction};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// A painted frame: snapshot, selected window, presentation, window ends, text animations.
pub type Painted = (Rc<romacs_layout_input::FrameSnapshot>, Option<u64>, u64, Vec<romacs_vm::WindowEnd>,
                    Vec<(u64, romacs_display_protocol::text_animation::TextAnimation)>);

#[derive(Default)]
pub struct Shared {
    /// Events received but not yet dispatched: the outer loop's one input
    /// queue (main.rs `queue`), which every read takes from and adds to.
    pub pending: VecDeque<InputEvent>,
    /// Last presentation id submitted, by either loop.
    pub presentation: u64,
    /// The launch screen while it shows (loading.rs): whichever loop
    /// paints first ends it (`end_loading`).
    pub loading: Option<crate::loading::Loading>,
    /// Launchers type on ready. Either loop can retire the first paint.
    pub launch_reply: Option<Box<dyn FnOnce() -> Result<(), String>>>,
    /// The paint in flight and when its oldest undrawn paint was submitted
    /// (presentation.rs): the outer loop's, until a prompt's own replaces it.
    pub in_flight: Option<(u64, std::time::Instant)>,
    /// Set when a prompt's drawn paint settled the outer loop's in-flight
    /// one (a later presentation drawn settles every earlier).
    pub settled: Option<u64>,
    /// Latest frame geometry seen by the prompt.
    pub size: Option<(u32, u32)>,
    pub closed: bool,
    /// Under --trace-latency, the keys' records, which both loops write
    /// as keys settle (latency.rs).
    pub trace: Option<crate::latency::Trace>,
    /// The frame either loop last painted, its selected window (none when
    /// no window it shows is selected), presentation, window ends and text
    /// animations: an unchanged redisplay answers these again
    /// (`Shared::unchanged`), and pointer input is routed over the frame.
    pub painted: Option<Painted>,
    /// A server session's window (`romacs--native-window'), None in a
    /// session that is its window.
    pub server: Option<ServerWindow>,
    /// The window was shown or hidden since the loop last looked: what it
    /// had in flight is gone with the old window.
    pub window_changed: bool,
    /// A read took a button's press, and its release has not come.
    pub pressed: bool,
    /// The window's title, and what it was last worked out on (title.rs).
    pub title: crate::title::Title,
}

/// A server's window: whether one shows, and the size the next is made at.
pub struct ServerWindow {
    pub shown: bool,
    pub size: (u32, u32),
    pub title: String,
}

impl Shared {
    pub fn on_launch(&mut self, first: u64, after: Option<impl FnOnce() + 'static>) {
        self.launch_reply = Some(Box::new(move || {
            crate::startup::mark_phase("first-paint");
            crate::reply(serde_json::json!({"ready":true,"presentation":first}))?;
            if let Some(after) = after { after(); }
            Ok(())
        }));
    }

    pub fn report_ready(&mut self) -> Result<(), String> {
        if let Some(reply) = self.launch_reply.take() { reply()?; }
        Ok(())
    }

    /// A startup command can read before the outer loop sees a render.
    /// Release the launcher before blocking for the key it will send.
    fn launch_wait(&mut self) -> Result<Option<Duration>, String> {
        if self.launch_reply.is_none() { return Ok(None); }
        if self.settled.is_none() && let Some((_, since)) = self.in_flight
            && let Some(left) = crate::presentation::render_stall().checked_sub(since.elapsed()) {
            return Ok(Some(left));
        }
        self.report_ready()?;
        Ok(None)
    }

    /// End the launch screen, if it shows: the next paint follows every
    /// frame it submitted.
    pub fn end_loading(&mut self) {
        if let Some(loading) = self.loading.take() { self.presentation = self.presentation.max(loading.finish()); }
    }

    /// The window ends of the paint on screen when FRAME, its SELECTED
    /// window and ANIMATIONS show just what it shows, with nothing presented
    /// since: such a redisplay submits no frame. The paint is either loop's,
    /// so the read after a prefix key repaints nothing.
    pub fn unchanged(&self, frame: &romacs_layout_input::FrameSnapshot, selected: u64,
                     animations: &[(u64, romacs_display_protocol::text_animation::TextAnimation)]) -> Option<Vec<romacs_vm::WindowEnd>> {
        let (painted, shown, presentation, ends, drawn_over) = self.painted.as_ref()?;
        (*presentation == self.presentation && self.in_flight.is_none_or(|(p, _)| p == *presentation)
            && *shown == Some(selected) && crate::frames_alike(painted, frame) && drawn_over == animations).then(|| ends.clone())
    }

    /// The frame either loop last painted, if it is still on screen.
    pub fn on_screen(&self) -> Option<&romacs_layout_input::FrameSnapshot> {
        self.painted.as_ref().map(|(frame, ..)| &**frame)
    }

    /// Whether painting has a window to go to.
    pub fn window_shown(&self) -> bool {
        self.server.as_ref().is_none_or(|server| server.shown)
    }
}

pub struct GuiHost {
    pub shared: Rc<RefCell<Shared>>,
    pub sender: Arc<PaintSender>,
    pub engine: Rc<RefCell<romacs_layout::LayoutEngine>>,
    pub images: crate::fonts::residency::Shared,
    pub native_ready: crossbeam_channel::Receiver<()>,
    /// The process descriptors the next wait also watches.
    pub processes: Vec<(std::os::fd::RawFd, i16)>,
}

/// Drain the input channel and drop queued user input up to CUTOFF, keeping
/// window/renderer notifications and any post-cutoff user input in order.
fn discard_pending(
    shared: &mut Shared,
    input: &crossbeam_channel::Receiver<InputEvent>,
    cutoff: &InputCutoff,
    cut: u64,
) {
    take_arrivals(shared, input, Some(cutoff));
    shared.pending.retain(|event| !InputCutoff::is_discarded_at(event, cut));
}

/// Whether EVENT closes the window.
#[must_use]
pub fn closes(event: &InputEvent) -> bool {
    romacs_vm_gui::presentation::is_window_close(event)
}

/// What one transport event means to a waiting prompt. By reference: a
/// tracked event's receipt must not be cloned or dropped here, only consumed
/// with the event itself. PAINTED is the frame on screen, and PRESSED
/// whether a press a read took is held, for a pointer's.
/// A window's SCALE-FACTOR as the VM keeps its device scale.
#[expect(clippy::cast_possible_truncation, reason = "a display scale factor fits in f32")]
pub fn device_scale(scale_factor: f64) -> f32 { scale_factor as f32 }

fn classify(event: &InputEvent, painted: Option<&romacs_layout_input::FrameSnapshot>, pressed: bool) -> Option<HostEvent> {
    match event {
        // A platform key keeps its ingress for the command step reading it.
        InputEvent::Tracked { event, delivery } => match (classify(event, painted, pressed)?, delivery.ingress()) {
            (HostEvent::Key(key), Some(ingress)) => Some(HostEvent::NativeKey(key, ingress)),
            (event, _) => Some(event),
        },
        InputEvent::WindowClose { .. } => Some(HostEvent::Closed),
        &InputEvent::WindowFocus { focused, .. } => Some(HostEvent::Focus(focused)),
        // The read runs it as a special event (`romacs-model').
        InputEvent::Model { id, event } => Some(HostEvent::Model { id: *id, event: event.clone() }),
        InputEvent::Document { id, event } => Some(HostEvent::Document { id: *id, event: event.clone() }),
        &InputEvent::KeyEdge(edge) => Some(HostEvent::KeyEdge(edge)),
        &InputEvent::SurfaceStreamEnded { stream_id, reason } => Some(HostEvent::SurfaceStreamEnded { stream_id, reason }),
        &InputEvent::SurfacePointer(pointer) => Some(HostEvent::SurfacePointer(pointer)),
        &InputEvent::WindowResize { width, height, scale_factor, .. } if width > 0 && height > 0 => {
            Some(HostEvent::Resize { width, height, scale: device_scale(scale_factor) })
        }
        &InputEvent::Key { ref key, modifiers, pressed, emacs_frame_id } => crate::native::translate(
            InputEvent::Key { key: *key, modifiers, pressed, emacs_frame_id },
        )
        .map(HostEvent::Key),
        // A click on a bar is the loop's; one on a window is input.
        event if crate::native::reaches_reader(event, painted, pressed) => crate::native::translate(event.clone()).map(HostEvent::Key),
        _ => None,
    }
}

/// Whether EVENT is a special event a read runs and never returns
/// (focus, a native model's): GNU's `input-pending-p` leaves them out
/// (`readable_events` with `READABLE_EVENTS_FILTER_EVENTS`), so they neither
/// end `sit-for` nor throw out of `while-no-input`.
fn special(event: &InputEvent) -> bool {
    match event {
        InputEvent::Tracked { event, .. } => special(event),
        InputEvent::WindowFocus { .. } => true,
        event => surface_special(event),
    }
}

/// Whether EVENT is one [`run_special`] runs: a model's, document view's,
/// key edge's, surface pointer's or surface stream end's.
pub fn surface_special(event: &InputEvent) -> bool {
    matches!(event, InputEvent::Model { .. } | InputEvent::Document { .. } | InputEvent::KeyEdge(_) | InputEvent::SurfacePointer(_) | InputEvent::SurfaceStreamEnded { .. })
}

/// Run EVENT, a model's, document view's, key edge's, surface pointer's or
/// surface stream end's, as the special event it is, between commands; any other event is
/// not one.
///
/// # Errors
/// What its binding signalled, or a quit.
pub fn run_special(vm: &mut romacs_vm::Vm, event: &InputEvent) -> Result<(), String> {
    match event {
        InputEvent::Model { id, event } => vm.run_model_event(*id, event),
        InputEvent::Document { id, event } => vm.run_document_event(*id, event),
        &InputEvent::KeyEdge(edge) => vm.run_key_edge(edge),
        &InputEvent::SurfaceStreamEnded { stream_id, reason } => vm.run_surface_stream_ended(stream_id, reason),
        &InputEvent::SurfacePointer(pointer) => vm.run_surface_pointer(pointer),
        _ => Ok(()),
    }
}

/// What SHARED records of an event a prompt read: the frame closing, or its size.
fn note(shared: &mut Shared, event: &HostEvent) {
    match *event {
        HostEvent::Closed => shared.closed = true,
        HostEvent::Resize { width, height, .. } => shared.size = Some((width, height)),
        HostEvent::Key(CommandEvent::Pointer(ref event)) | HostEvent::NativeKey(CommandEvent::Pointer(ref event), _) => match event.action {
            PointerAction::Press(_) => shared.pressed = true,
            PointerAction::Release(_) => shared.pressed = false,
            PointerAction::Wheel { .. } => {}
        },
        HostEvent::Key(_) | HostEvent::NativeKey(..) | HostEvent::Background | HostEvent::Process | HostEvent::Timeout | HostEvent::Focus(_)
        | HostEvent::Model { .. } | HostEvent::Document { .. } | HostEvent::KeyEdge(_) | HostEvent::SurfacePointer(_) | HostEvent::SurfaceStreamEnded { .. } => {}
    }
}

/// A prompt's next event within TIMEOUT: a queued one, else what INPUT
/// brings, a terminal's or a process's readiness, or the timeout.  Events a
/// prompt ignores (releases, lone modifiers) go on waiting, on PROCESSES too.
fn next_event(shared: &std::cell::RefCell<Shared>, input: &crossbeam_channel::Receiver<InputEvent>,
              cutoff: Option<&InputCutoff>, native: &crossbeam_channel::Receiver<()>, timeout: Option<Duration>,
              processes: &[(std::os::fd::RawFd, i16)]) -> Result<HostEvent, String> {
    let deadline = timeout.map(|timeout| std::time::Instant::now() + timeout);
    loop {
        let queued = next_queued(&mut shared.borrow_mut());
        let event = match queued {
            Next::Closed => return Ok(HostEvent::Closed),
            Next::Event(event) => event,
            // A termination signal whose wake other work took still ends the prompt.
            Next::Wait if romacs_vm::host::termination_signal(true).is_some() => {
                shared.borrow_mut().closed = true;
                return Ok(HostEvent::Closed);
            }
            Next::Wait => {
                let left = deadline.map(|end| end.saturating_duration_since(std::time::Instant::now()));
                match crate::host_wait::wait(input, native, left, processes) {
                    crate::host_wait::Wake::Input(event) => {
                        if cutoff.is_some_and(|c| c.is_discarded(&event)) { continue; }
                        event
                    }
                    // A termination signal ends the prompt as a closed frame
                    // does; the loop then runs `kill-emacs' (main.rs terminate).
                    crate::host_wait::Wake::Native if romacs_vm::host::termination_signal(true).is_some() => {
                        shared.borrow_mut().closed = true;
                        return Ok(HostEvent::Closed);
                    }
                    crate::host_wait::Wake::Native => return Ok(HostEvent::Background),
                    crate::host_wait::Wake::Process => return Ok(HostEvent::Process),
                    crate::host_wait::Wake::Closed => return Err("input closed while reading".into()),
                    crate::host_wait::Wake::Timeout => return Ok(HostEvent::Timeout),
                }
            },
        };
        let classified = { let shared = shared.borrow(); classify(&event, shared.on_screen(), shared.pressed) };
        if let Some(classified) = classified {
            if let HostEvent::NativeKey(_, ingress) = &classified {
                romacs_vm_gui::watchdog::key_taken(*ingress);
            }
            note(&mut shared.borrow_mut(), &classified);
            return Ok(classified);
        }
    }
}

/// What a read takes next from the shared queue, without touching the channel.
#[derive(Debug)]
enum Next { Closed, Event(InputEvent), Wait }

/// Closing is sticky: once the frame is gone every later read answers Closed
/// at once (Lisp may catch the first `quit' and prompt again; that prompt must
/// not wait on a channel no window feeds any more).
fn next_queued(shared: &mut Shared) -> Next {
    if shared.closed {
        return Next::Closed;
    }
    match shared.pending.pop_front() {
        Some(event) => Next::Event(event),
        None => Next::Wait,
    }
}

/// What the last window showed is gone with it: the next paint is whole,
/// and nothing it had in flight will be drawn.
fn forget_window(shared: &mut Shared) {
    shared.window_changed = true;
    shared.in_flight = None;
    shared.painted = None;
    shared.pressed = false;
}

impl GuiHost {
    /// Move every queued channel event into `pending`, in order. Each stays
    /// for whoever handles it: a prompt's read skips what it ignores
    /// (releases, activations), and the loop takes the clicks on its bars
    /// that no read returns.
    fn drain(&mut self) {
        take_arrivals(&mut self.shared.borrow_mut(), self.sender.input(), Some(self.sender.input_cutoff()));
    }
}

/// The events INPUT holds now, queued in SHARED after those already there,
/// skipping any user input already past CUTOFF.
fn take_arrivals(shared: &mut Shared, input: &crossbeam_channel::Receiver<InputEvent>, cutoff: Option<&InputCutoff>) {
    let available = input.len();
    shared.pending.extend(
        input.try_iter().take(available).filter(|event| !cutoff.is_some_and(|c| c.is_discarded(event))),
    );
}

/// Whether SHARED's queue holds input a read returns: GNU's
/// `input-pending-p`, which counts no special event and nothing a read
/// skips. A closed frame is not repainted, so it counts too.
fn input_waits(shared: &Shared) -> bool {
    shared.closed || shared.pending.iter().any(|event| classify(event, shared.on_screen(), shared.pressed).is_some() && !special(event))
}

/// Whether SHARED's queue holds a key press that ends idleness.
fn key_waits(shared: &Shared) -> bool {
    shared.closed || shared.pending.iter().any(|event| crate::timers::ends_idle(event, shared.on_screen()))
}

impl GuiHost {
    /// Settle the prompt's paint in flight once the renderer has drawn it,
    /// noting it (`prompt-drawn`, what harnesses wait on for a prompt on
    /// screen). Never waits. True while a paint is still undrawn.
    fn settle_drawn(&self) -> bool {
        let mut shared = self.shared.borrow_mut();
        let Some((presentation, _)) = shared.in_flight else { return false };
        if self.sender.wait_for_render(romacs_display_runtime::paint_host::INITIAL_FRAME, presentation, Duration::ZERO).is_err() { return true; }
        shared.in_flight = None;
        shared.settled = Some(presentation);
        if crate::diagnostics() {
            crate::diagnostic_line(&serde_json::json!({"diagnostic":"prompt-drawn","presentation":presentation}));
        }
        false
    }
}

impl HostInput for GuiHost {
    fn clipboard_text(&mut self) -> Result<Option<String>, String> {
        self.sender.clipboard_text()
    }

    fn set_clipboard_text(&mut self, text: &str) -> Result<(), String> {
        self.sender.set_clipboard_text(text)
    }

    fn display_animates(&mut self) -> Option<bool> {
        romacs_vm_gui::presentation::display_animates(&self.sender)
    }

    fn pointer(&mut self) -> Option<(i32, i32)> {
        // The evaluator's host reads the pointer over the one frame it shows.
        self.sender.pointer().and_then(|(frame, at)| (frame == romacs_display_runtime::paint_host::INITIAL_FRAME).then_some(at))
    }

    fn take_key_repeats(&mut self) -> Option<romacs_display_protocol::key_repeat_log::KeyRepeatCounts> {
        Some(self.sender.take_key_repeats())
    }

    fn native_window(&mut self, action: romacs_vm::NativeWindow) -> Option<bool> {
        let mut shared = self.shared.borrow_mut();
        let Some(server) = shared.server.as_mut() else {
            // A session that is its window shows it while it runs.
            if action == romacs_vm::NativeWindow::Show { let _ = self.sender.raise(romacs_display_runtime::paint_host::INITIAL_FRAME); }
            return Some(true);
        };
        let shown = server.shown;
        match action {
            romacs_vm::NativeWindow::Query => {}
            romacs_vm::NativeWindow::Show if shown => { let _ = self.sender.raise(romacs_display_runtime::paint_host::INITIAL_FRAME); }
            romacs_vm::NativeWindow::Show => {
                let (width, height) = server.size;
                let made = self.sender.realize(romacs_display_runtime::paint_host::INITIAL_FRAME, width, height, server.title.clone())
                    .and_then(|ready| ready.recv_timeout(Duration::from_secs(30)).map_err(|e| e.to_string())?);
                match made {
                    Ok(()) => {
                        server.shown = true;
                        shared.closed = false;
                        forget_window(&mut shared);
                    }
                    Err(error) => eprintln!("romacs: server window: {error}"),
                }
            }
            romacs_vm::NativeWindow::Hide if !shown => {}
            romacs_vm::NativeWindow::Hide => {
                if let Err(error) = self.sender.hide(romacs_display_runtime::paint_host::INITIAL_FRAME) { eprintln!("romacs: server window: {error}"); }
                server.shown = false;
                forget_window(&mut shared);
            }
        }
        Some(shared.window_shown())
    }

    fn images_behind(&mut self) -> bool {
        // Pixels landed, or the renderer lost the images it had (a device
        // reset woke this read): paint again. Not while a paint is in
        // flight (a stalled render is not spun on), nor with no window to
        // paint. A paint drawn since (its render woke this read) is
        // settled first, so the next batch of images goes on.
        self.settle_drawn();
        let shared = self.shared.borrow();
        self.images.borrow().must_repaint(self.sender.as_ref()) && shared.in_flight.is_none() && shared.window_shown()
    }

    fn input_pending(&mut self) -> bool {
        self.drain();
        input_waits(&self.shared.borrow())
    }

    fn key_pending(&mut self) -> bool {
        self.drain();
        key_waits(&self.shared.borrow())
    }

    fn discard_input(&mut self) {
        let cut = self.sender.discard_input();
        discard_pending(&mut self.shared.borrow_mut(), self.sender.input(), self.sender.input_cutoff(), cut);
    }

    fn redisplay(&mut self, frame: HostFrame<'_>) -> Result<Vec<romacs_vm::WindowEnd>, String> {
        // As the loop's changed_frame: a redisplay that leaves the frame as
        // either loop last painted it, with nothing presented since,
        // submits no frame and answers that paint's window ends.
        // A server with no window shows nothing; the layout stays as it is.
        if !self.shared.borrow().window_shown() { return Ok(Vec::new()); }
        self.shared.borrow_mut().end_loading();
        let unchanged = self.shared.borrow().unchanged(&frame.frame, frame.selected, &frame.text_animations);
        if let Some(ends) = unchanged && !self.images.borrow().must_repaint(self.sender.as_ref()) {
            return Ok(ends);
        }
        let presentation = {
            let mut shared = self.shared.borrow_mut();
            shared.presentation = shared.presentation.checked_add(1).ok_or("presentation exhausted")?;
            shared.presentation
        };
        let snapshot = Rc::new(frame.frame.clone());
        let (glyphs, ends, receipt) = crate::paint_prompt(&mut self.engine.borrow_mut(), &self.sender, &self.images, presentation, (&frame, &snapshot))?;
        *frame.submission = Some(receipt);
        let submitted = std::time::Instant::now();
        // Handed to the renderer, never waited for: the evaluator goes on to
        // its key while the frame draws, and a paint not yet drawn is
        // replaced by this one (the command channel's mailbox). The paint
        // stays in flight until a read sees it drawn (`settle_drawn'); a
        // drawn paint settles every earlier one.
        let drawn = {
            self.settle_drawn();
            let mut shared = self.shared.borrow_mut();
            let since = shared.in_flight.map_or(submitted, |(_, since)| since);
            let drawn = self.sender.wait_for_render(romacs_display_runtime::paint_host::INITIAL_FRAME, presentation, Duration::ZERO).is_ok();
            shared.in_flight = (!drawn).then_some((presentation, since));
            if drawn { shared.settled = Some(presentation); }
            shared.painted = Some((snapshot, Some(frame.selected), presentation, ends.clone(), frame.text_animations.clone()));
            drawn
        };
        if crate::diagnostics() { crate::diagnostic_line(&serde_json::json!({"diagnostic":"prompt-paint","presentation":presentation,
                "selected":frame.selected,"drawn":drawn,
                "minibuffer":frame.frame.windows.iter().chain(frame.frame.children.iter().flat_map(|c| &c.windows))
                    .find(|w| w.snapshot.id == frame.minibuffer).map(|w| w.snapshot.text.utf8.clone()),
                // Each child frame's other windows' text: the layers shown.
                "layers":frame.frame.children.iter().map(|c| c.windows.iter().filter(|w| w.snapshot.id != frame.minibuffer)
                    .map(|w| w.snapshot.text.utf8.clone()).collect::<Vec<_>>()).collect::<Vec<_>>(),
                "glyphs":glyphs})
        ); }
        Ok(ends)
    }

    fn watch_processes(&mut self, fds: &[(std::os::fd::RawFd, i16)]) {
        self.processes = fds.to_vec();
    }

    fn next_event(&mut self, timeout: Option<Duration>) -> Result<HostEvent, String> {
        self.sender.evaluator_idle();
        // The descriptors this read watches, through every wait it makes.
        let processes = std::mem::take(&mut self.processes);
        // A paint drawn while the prompt waited woke the wait as background
        // work (`PaintSender::on_render'): each read settles it, so nothing
        // polls for it.
        self.settle_drawn();
        let launch = self.shared.borrow_mut().launch_wait()?;
        let wait = crate::timers::sooner(timeout, launch);
        let event = next_event(&self.shared, self.sender.input(), Some(self.sender.input_cutoff()), &self.native_ready, wait, &processes)?;
        // A stall deadline wakes this read without expiring its Lisp timeout.
        if matches!(event, HostEvent::Timeout) && wait != timeout { return Ok(HostEvent::Background); }
        Ok(event)
    }

    /// A prompt's keys are recorded as they settle, not when it ends.
    fn typing_settled(&mut self, outcomes: Vec<romacs_vm::KeyOutcome>) -> Vec<romacs_vm::KeyOutcome> {
        crate::settle_typing(outcomes, &mut self.shared.borrow_mut().trace);
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_startup_prompt_releases_the_launcher_before_reading_its_answer() {
        let replies = Rc::new(std::cell::Cell::new(0));
        let sent = replies.clone();
        let mut shared = Shared {
            launch_reply: Some(Box::new(move || { sent.set(sent.get() + 1); Ok(()) })),
            in_flight: Some((7, std::time::Instant::now())),
            ..Shared::default()
        };
        shared.settled = Some(7);
        shared.in_flight = Some((8, std::time::Instant::now()));
        assert_eq!(shared.launch_wait().unwrap(), None);
        assert_eq!(replies.get(), 1);
        shared.report_ready().unwrap();
        assert_eq!(replies.get(), 1, "the outer loop cannot announce twice");
    }

    #[test]
    fn a_closed_frame_answers_every_later_read_at_once() {
        let mut shared = Shared::default();
        shared.pending.push_back(InputEvent::WindowClose { emacs_frame_id: 0 });
        shared.pending.push_back(InputEvent::WindowClose { emacs_frame_id: 0 });
        let Next::Event(event) = next_queued(&mut shared) else { panic!("queued event first") };
        assert_eq!(classify(&event, None, false), Some(HostEvent::Closed));
        shared.closed = true; // what GuiHost::note records for that event
        for _ in 0..3 {
            assert!(matches!(next_queued(&mut shared), Next::Closed), "a later read must not wait");
        }
        assert_eq!(shared.pending.len(), 1, "nothing more is consumed once closed");
        assert!(matches!(next_queued(&mut Shared::default()), Next::Wait));
    }

    /// Looking for input leaves every event queued, in order: a click on
    /// a pane header is the loop's though no read returns it, and a key
    /// release stays ahead of the key after it. Only what a read returns
    /// is input. The look used to drop every event a prompt ignores.
    #[test]
    fn looking_for_input_keeps_every_event() {
        use romacs_display_runtime::host_types::FrontendKey;
        use romacs_display_runtime::thread_comm::{PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
        let click = InputEvent::PositionedPointer(PositionedPointerInput {
            position: PointerPosition { x: 17.0, y: 765.0, target_frame_id: 1 }, target: PointerTarget::Unpresented,
            action: PointerAction::Button { button: 1, pressed: false, modifiers: 0 } });
        let key = |pressed| InputEvent::Key { key: FrontendKey::Character('a'), modifiers: 0, pressed, emacs_frame_id: 1 };
        let (sender, input) = crossbeam_channel::unbounded();
        let mut shared = Shared::default();
        sender.send(click).unwrap();
        sender.send(key(false)).unwrap();
        take_arrivals(&mut shared, &input, None);
        assert!(!input_waits(&shared) && !key_waits(&shared), "a click and a release are no input");
        sender.send(key(true)).unwrap();
        take_arrivals(&mut shared, &input, None);
        assert!(input_waits(&shared) && key_waits(&shared));
        let kinds: Vec<_> = shared.pending.iter().map(|event| match event {
            InputEvent::PositionedPointer(_) => "click",
            InputEvent::Key { pressed: false, .. } => "release",
            InputEvent::Key { pressed: true, .. } => "key",
            _ => "other",
        }).collect();
        assert_eq!(kinds, ["click", "release", "key"]);
    }

    #[test]
    fn a_key_taken_behind_a_click_meets_the_stall() {
        use romacs_display_protocol::{frame_time::observe_platform_now, input_progress::InputDelivery};
        use romacs_display_runtime::host_types::FrontendKey;
        use romacs_display_runtime::thread_comm::{PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
        // This starts the process-wide watchdog. Other prompt tests wait
        // for input too, so run with its own queue and watchdog thread.
        const CHILD: &str = "ROMACS_PROMPT_STALL_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "prompt::tests::a_key_taken_behind_a_click_meets_the_stall", "--nocapture"])
                .env(CHILD, "1").output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("1 passed"),
                    "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        let watchdog = std::time::Instant::now();
        romacs_vm_gui::watchdog::start(Duration::from_millis(1), watchdog);
        let ingress = observe_platform_now();
        let (keys, input) = crossbeam_channel::unbounded();
        keys.send(InputEvent::PositionedPointer(PositionedPointerInput {
            position: PointerPosition { x: 17.0, y: 17.0, target_frame_id: 1 }, target: PointerTarget::Unpresented,
            action: PointerAction::Button { button: 1, pressed: true, modifiers: 0 },
        })).unwrap();
        keys.send(InputEvent::Tracked {
            event: Box::new(InputEvent::Key { key: FrontendKey::Character('a'), modifiers: 0, pressed: true, emacs_frame_id: 1 }),
            delivery: InputDelivery::with_ingress(Some(ingress)),
        }).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        let event = next_event(&RefCell::new(Shared::default()), &input, None, &crossbeam_channel::never(), Some(Duration::ZERO), &[]);
        assert!(matches!(event, Ok(HostEvent::NativeKey(_, at)) if at == ingress), "{event:?}");
        let (lines, _) = romacs_vm::host::take_stalls(true);
        let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(line["met"], "key", "{lines:?}");
        assert!(line["met_ms"].as_u64().unwrap() >= 2, "{line}");
    }

    /// A queued special event is not input: only an event a read returns is.
    #[test]
    fn special_events_are_not_pending_input() {
        let model = InputEvent::Model { id: 3, event: romacs_display_protocol::model::ModelEvent::Readiness { current: true, rev: 1, req: 0 } };
        let focus = InputEvent::WindowFocus { focused: true, emacs_frame_id: 0 };
        assert!(special(&model) && special(&focus));
        assert!(!special(&InputEvent::WindowClose { emacs_frame_id: 0 }));
    }

    /// A read that first gets an event a prompt ignores (a key release)
    /// goes on watching its processes: output that arrives next ends the
    /// read at once, not at its time limit.
    #[test]
    fn an_ignored_event_keeps_the_processes_watched() {
        use romacs_display_runtime::host_types::FrontendKey;
        use std::os::fd::AsRawFd;
        // poll.h's POLLIN, as `Vm::process_wait_fds' gives it for output.
        const POLLIN: i16 = 0x1;
        let (keys, input) = crossbeam_channel::unbounded::<InputEvent>();
        let (_terminals, terminal) = crossbeam_channel::bounded::<()>(1);
        keys.send(InputEvent::Key { key: FrontendKey::Character('a'), modifiers: 0, pressed: false, emacs_frame_id: 0 }).unwrap();
        let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        let wrote = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            std::io::Write::write_all(&mut writer, b"output").unwrap();
            writer
        });
        let shared = RefCell::new(Shared::default());
        let start = std::time::Instant::now();
        let event = next_event(&shared, &input, None, &terminal, Some(Duration::from_secs(3)), &[(reader.as_raw_fd(), POLLIN)]);
        assert!(matches!(event, Ok(HostEvent::Process)), "{event:?}");
        assert!(start.elapsed() < Duration::from_secs(1), "the read waited {:?}", start.elapsed());
        drop(wrote.join());
    }

    /// A focus change during a Lisp read reaches the read as GNU's special
    /// event instead of being dropped (keyboard.el runs its binding).
    #[test]
    fn focus_changes_reach_a_lisp_read() {
        for focused in [true, false] {
            let event = InputEvent::WindowFocus { focused, emacs_frame_id: 0 };
            assert_eq!(classify(&event, None, false), Some(HostEvent::Focus(focused)));
        }
    }

    /// A prompt's redisplay of the frame the loop just painted submits
    /// nothing: the read after a prefix key repaints no copy of the screen.
    /// A changed frame, another selected window or a presentation since
    /// does submit.
    #[test]
    fn the_loops_unchanged_frame_is_not_repainted() {
        let mut vm = romacs_vm::Vm::new();
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        crate::startup::initialize(&mut vm).unwrap();
        let painted = crate::frame(&mut vm, false, 1200, 800).unwrap();
        let selected = painted.selected.unwrap();
        let mut shared = Shared { presentation: 7, in_flight: Some((7, std::time::Instant::now())), ..Shared::default() };
        crate::record_painted(&mut shared, crate::Shown { frame: painted, ends: vec![], presentation: 7, tab_bar: vec![] });
        let again = crate::frame(&mut vm, false, 1200, 800).unwrap();
        assert_eq!(shared.unchanged(&again.snapshot, selected, &again.animations), Some(vec![]));
        assert_eq!(shared.unchanged(&again.snapshot, selected + 1, &again.animations), None, "another selected window");
        vm.eval_source("(insert \"x\")").unwrap();
        let changed = crate::frame(&mut vm, false, 1200, 800).unwrap();
        assert_eq!(shared.unchanged(&changed.snapshot, selected, &changed.animations), None, "a changed frame");
        shared.presentation = 8;
        assert_eq!(shared.unchanged(&again.snapshot, selected, &again.animations), None, "a presentation since");
    }

    /// A paint showing no window selected (Lisp selected one on a hidden
    /// frame) still records the frame on screen, so clicks over it reach a
    /// read; no prompt redisplay takes it for unchanged.
    #[test]
    fn a_paint_with_none_selected_stays_on_screen() {
        let mut vm = romacs_vm::Vm::new();
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        crate::startup::initialize(&mut vm).unwrap();
        let mut painted = crate::frame(&mut vm, false, 1200, 800).unwrap();
        let selected = painted.selected.take().unwrap();
        let again = crate::frame(&mut vm, false, 1200, 800).unwrap();
        let mut shared = Shared { presentation: 7, in_flight: Some((7, std::time::Instant::now())), ..Shared::default() };
        crate::record_painted(&mut shared, crate::Shown { frame: painted, ends: vec![], presentation: 7, tab_bar: vec![] });
        assert!(shared.on_screen().is_some_and(|frame| crate::frames_alike(frame, &again.snapshot)));
        assert_eq!(shared.unchanged(&again.snapshot, selected, &again.animations), None);
    }

    /// A native model's event during a Lisp read reaches the read, which
    /// runs it as the special event `romacs-model`, instead of being dropped.
    #[test]
    fn model_events_reach_a_lisp_read() {
        let event = romacs_display_protocol::model::ModelEvent::Readiness { current: true, rev: 2, req: 1 };
        assert_eq!(classify(&InputEvent::Model { id: 3, event: event.clone() }, None, false), Some(HostEvent::Model { id: 3, event }));
    }

    /// A surface stream's end reaches a Lisp read as its special event, and
    /// is no pending input.
    #[test]
    fn a_surface_stream_end_reaches_a_lisp_read() {
        let reason = romacs_display_protocol::SurfaceStreamEnd::Closed;
        let event = InputEvent::SurfaceStreamEnded { stream_id: 5, reason };
        assert_eq!(classify(&event, None, false), Some(HostEvent::SurfaceStreamEnded { stream_id: 5, reason }));
        assert!(special(&event) && surface_special(&event));
    }

    /// `discard-input` drops queued keys and clicks at or before the cutoff
    /// while preserving window notifications and post-cutoff user input in order.
    #[test]
    fn discard_pending_drops_user_input_and_keeps_system_events() {
        use romacs_display_protocol::input_progress::InputDelivery;
        use romacs_display_runtime::host_types::FrontendKey;
        use romacs_display_runtime::thread_comm::{PointerAction, PointerPosition, PointerTarget, PositionedPointerInput};
        let (sender, input) = crossbeam_channel::unbounded();
        let mut shared = Shared::default();
        let cutoff = InputCutoff::default();
        let cc = InputEvent::Tracked {
            delivery: InputDelivery::new().with_generation(cutoff.current()),
            event: Box::new(InputEvent::Key { key: FrontendKey::Character('c'), modifiers: 2, pressed: true, emacs_frame_id: 1 }),
        };
        let late_cc = InputEvent::Tracked {
            delivery: InputDelivery::new().with_generation(cutoff.current()),
            event: Box::new(InputEvent::Key { key: FrontendKey::Character('c'), modifiers: 2, pressed: true, emacs_frame_id: 1 }),
        };
        let click = InputEvent::PositionedPointer(PositionedPointerInput {
            position: PointerPosition { x: 10.0, y: 10.0, target_frame_id: 1 }, target: PointerTarget::Unpresented,
            action: PointerAction::Button { button: 1, pressed: true, modifiers: 0 },
        });
        shared.pending.push_back(cc);
        shared.pending.push_back(InputEvent::WindowResize { width: 800, height: 600, scale_factor: 1.0, emacs_frame_id: 1 });
        sender.send(click).unwrap();
        sender.send(InputEvent::WindowFocus { focused: true, emacs_frame_id: 1 }).unwrap();
        let cut = cutoff.discard_now();
        let post_x = InputEvent::Tracked {
            delivery: InputDelivery::new().with_generation(cutoff.current()),
            event: Box::new(InputEvent::Key { key: FrontendKey::Character('x'), modifiers: 0, pressed: true, emacs_frame_id: 1 }),
        };
        sender.send(post_x).unwrap();
        sender.send(InputEvent::WindowClose { emacs_frame_id: 1 }).unwrap();
        discard_pending(&mut shared, &input, &cutoff, cut);
        // A stale pre-cutoff key arriving late off the channel is still dropped.
        sender.send(late_cc).unwrap();
        take_arrivals(&mut shared, &input, Some(&cutoff));
        let kept: Vec<_> = shared.pending.iter().map(|e| match e {
            InputEvent::WindowResize { .. } => "resize",
            InputEvent::WindowFocus { .. } => "focus",
            InputEvent::WindowClose { .. } => "close",
            InputEvent::Tracked { event, .. } if matches!(&**event, InputEvent::Key { key: FrontendKey::Character('x'), .. }) => "post-x",
            _ => "other",
        }).collect();
        assert_eq!(kept, ["resize", "focus", "post-x", "close"]);
    }
}
