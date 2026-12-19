//! Keyboard input read in the middle of an evaluation: the wait in GNU's
//! keyboard.c `read_char` (redisplay, then `wait_reading_process_output`).
//!
//! While a prompt waits, the collector traces the suspended engines'
//! registers and code. Redisplay Lisp such as a mode-line `:eval` can
//! run and collect. The host exchanges plain frame data and events.
//!
//! A VM with no host attached keeps batch GNU's behaviour: the primitive
//! returns nil (end of input), and `read-from-minibuffer` outside a keyboard
//! macro reads a line of the attached batch input (`batch_input.rs`), or
//! signals `(end-of-file "Error reading from stdin")` with none.
use crate::brand::{Gc, Mx};
use crate::gc::RootFrame;
use crate::loader::Out;
use crate::{CommandEvent, Result, Value, Vm, quit, threaded};

/// keyboard.c `quit_char`: C-g. `set-quit-char` changes it only for a text
/// terminal, which Romacs has none of.
pub const QUIT_CHAR: i64 = 7;

mod paint;
pub use paint::{HostFrame, PeerScene};

/// What the host answers a read with.
#[derive(Clone, Debug, PartialEq)]
pub enum HostEvent {
    /// A complete input event, GNU's encoding (an integer or a symbol name).
    Key(CommandEvent),
    /// A key from the platform, with the instant it was delivered
    /// (`InputDelivery::ingress`): the command step reading it claims it.
    NativeKey(CommandEvent, romacs_display_protocol::frame_time::EventTime),
    /// The frame was resized, or its device scale changed; the read redisplays and keeps waiting.
    Resize { width: u32, height: u32, scale: f32 },
    /// The frame is gone: the read signals `quit` so every level unwinds.
    Closed,
    /// The host could not open this frame's native window.
    WindowFailed,
    /// Native background state changed.
    Background,
    /// A descriptor `HostInput::watch_processes` named is ready: the read
    /// ends as a timeout does, for Lisp to read it.
    Process,
    /// The read's time limit passed first.
    Timeout,
    /// The frame gained (true) or lost focus: keyboard.c's `FOCUS_IN_EVENT`
    /// and `FOCUS_OUT_EVENT`, read as GNU's special events.
    Focus(bool),
    /// The renderer's event about native model ID, read as `(romacs-model ID TYPE PLIST)` (`display_host/models.rs`).
    Model { id: u32, event: romacs_display_protocol::model::ModelEvent },
    /// The renderer's event about document view ID, read as `(romacs-document ID TYPE PLIST)` (`display_host/documents.rs`).
    Document { id: u32, event: romacs_display_protocol::document::DocumentEvent },
    /// A key's edge, read as `(romacs-key-edge CODE PRESSED REPEAT MODIFIERS)` (`display_host/key_edges.rs`).
    KeyEdge(romacs_display_protocol::key_edge::KeyEdge),
    /// The pointer over a surface, read as `(romacs-surface-pointer ID KIND ...)` (`display_host/surface_pointer.rs`).
    SurfacePointer(romacs_display_protocol::surface_pointer::SurfacePointerEvent),
    /// A surface stream's end, read as `(romacs-surface-stream-ended ID REASON)` (`display_host/surface_streams.rs`).
    SurfaceStreamEnded { stream_id: u64, reason: romacs_display_protocol::SurfaceStreamEnd },
}

/// The embedder's keyboard, screen, and optional native clipboard.
pub trait HostInput {
    /// True when an event is already queued. GNU's `read_char` does not
    /// redisplay while input is pending (keyboard.c, `detect_input_pending`).
    fn input_pending(&mut self) -> bool;
    /// True when a key press is queued: what ends an idle collection while
    /// it is still marking (`Vm::collect_garbage_until_key`). A host that
    /// cannot tell keys from other events answers whether any is queued.
    fn key_pending(&mut self) -> bool {
        self.input_pending()
    }
    /// Paint `frame` and return the layout's window ends to commit
    /// (`Vm::display_apply_layout`).
    ///
    /// # Errors
    ///
    /// Returns an error if the host cannot lay out or publish the frame.
    fn redisplay(&mut self, frame: HostFrame<'_>) -> std::result::Result<Vec<crate::WindowEnd>, String>;
    /// A peer may change while this host is reading a key.
    fn peer_scene(&mut self, _id: u64) -> PeerScene { PeerScene::Hidden }
    ///
    /// # Errors
    /// Returns an error if the host cannot lay out or publish the peer.
    fn redisplay_peer(&mut self, _frame: romacs_layout_input::FrameSnapshot, _title: Option<String>, _accepted: crate::DisplayAcceptance) -> Result<Vec<crate::WindowEnd>> {
        Ok(Vec::new())
    }
    /// Block until the next event, or until TIMEOUT passes (`Timeout`).
    ///
    /// # Errors
    ///
    /// Returns an error if the host cannot wait for or read an event.
    fn next_event(&mut self, timeout: Option<std::time::Duration>) -> std::result::Result<HostEvent, String>;
    /// The native keys the evaluator settled (typing.rs), handed over as a
    /// read settles them, so a host records a prompt's keys while it runs.
    /// Value: those the host did not take, which `Vm::take_typing_outcomes`
    /// gives later; by default, all.
    fn typing_settled(&mut self, outcomes: Vec<crate::KeyOutcome>) -> Vec<crate::KeyOutcome> {
        outcomes
    }

    /// The process descriptors the next `next_event' also waits on, as
    /// wait_reading_process_output selects on them with the keyboard:
    /// one ready ends it with `Process'.  A host that cannot wait on them
    /// ignores them, and process output waits for Lisp's own waits.
    fn watch_processes(&mut self, _fds: &[(crate::subprocess::endpoint::WaitSource, i16)]) {}
    /// Whether the last paint left images to send and was drawn: paint
    /// again before waiting for input.
    fn images_behind(&mut self) -> bool { false }

    /// Read CLIPBOARD text with a bounded wait and without running Lisp.
    /// A successful read with no text returns `None`.
    ///
    /// # Errors
    ///
    /// Returns an error if the clipboard is unavailable or the read fails.
    fn clipboard_text(&mut self) -> std::result::Result<Option<String>, String> {
        Err("native clipboard is unavailable".into())
    }

    /// Publish CLIPBOARD text with a bounded wait and without running Lisp.
    ///
    /// # Errors
    ///
    /// Returns an error if the clipboard is unavailable or the write fails.
    fn set_clipboard_text(&mut self, _text: &str) -> std::result::Result<(), String> {
        Err("native clipboard is unavailable".into())
    }

    /// Whether the display shows frame-by-frame animation
    /// (`romacs--display-animates`): None until it knows its adapter.  A
    /// host with no window, every test's, shows none.
    fn display_animates(&mut self) -> Option<bool> {
        Some(false)
    }

    /// Ask about or change the host frame's native window
    /// (`romacs--native-window`): whether one shows after the request is
    /// taken, None when the host has no native windows. A server session
    /// hides and shows it; a session that is its window only reports it.
    fn native_window(&mut self, _root: u64, _action: NativeWindow) -> Option<bool> {
        None
    }

    /// The most recent native outputs and the root frames on each.
    fn monitors(&mut self) -> Vec<romacs_display_protocol::Monitor> { Vec::new() }

    /// Where the pointer is over the host frame, in pixels: GNU's
    /// `mouse_position_hook`.  None with no pointer there, or no display.
    fn pointer(&mut self) -> Option<(i32, i32)> {
        None
    }

    /// Whether the host shows top-level frames beyond the first, each in
    /// a window of its own that it shows, hides and iconifies as the frame
    /// is: what lets `make-frame` make one, and a top-level frame hide. A
    /// host without, every batch run's, keeps one frame, always visible.
    fn top_level_frames(&mut self) -> bool { false }
    /// The id of the top-level frame whose window the event `next_event`
    /// last returned came from (keyboard.c's event `frame_or_window`),
    /// None for one from no frame, or a host without frames.
    fn event_frame(&mut self) -> Option<u64> { None }
    /// Ask the host to give the window of the top-level frame whose id is
    /// FRAME the input focus (`x-focus-frame`); the compositor may refuse.
    fn focus_frame(&mut self, _frame: u64) {}
    /// The last close was a frame event. Further reads still have a window.
    fn keep_reading(&mut self) {}
    /// What the host's display saw of native key repeat since the last
    /// take (`romacs--take-key-repeats`), None with no display.
    fn take_key_repeats(&mut self) -> Option<romacs_display_protocol::key_repeat_log::KeyRepeatCounts> {
        None
    }
    /// Keep window, focus, resize and renderer notifications, and the
    /// suffixes of sequences parked on the frames in READERS.
    fn discard_input(&mut self, _readers: &[u64]) {}
}

/// What `romacs--native-window` asks of the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeWindow {
    /// Whether the window shows.
    Query,
    /// Show it, made anew when it was closed, and ask for the focus.
    Show,
    /// Close it and keep the session.
    Hide,
}

/// The Lisp variable that tells the minibuffer a host keyboard exists.
pub(crate) const HOST_INPUT_VARIABLE: &str = "romacs--host-input";

impl crate::ui::Ui {
    /// Keep compiled idle work in step with keyboard.c's idle timer.
    pub(crate) fn set_idle_since(&mut self, since: Option<std::time::Instant>) {
        self.idle_since = since;
        crate::compiled_lisp::note_idle(since);
    }

    /// Monitor and typing requests can also reach the host inside a wait.
    fn keyboard<R>(&mut self, f: impl FnOnce(&mut (dyn HostInput + 'static)) -> R) -> Option<R> {
        self.with(|ui| match &mut ui.host_wait {
            Some(wait) => Some(f(wait.host.as_mut())),
            None => ui.host_input.as_mut().map(|host| f(host.as_mut())),
        }).flatten()
    }

    pub(crate) fn monitor_outputs(&mut self) -> Vec<romacs_display_protocol::Monitor> {
        self.keyboard(HostInput::monitors).unwrap_or_default()
    }

    /// Drop input, leaving window and renderer notifications queued.
    pub(crate) fn discard_input(&mut self, readers: &[u64]) {
        if self.deferred_key.as_ref().is_some_and(|(_, root)| !readers.contains(root)) {
            self.deferred_key = None;
        }
        self.with(|ui| {
            if let Some(host) = &mut ui.host_input { host.discard_input(readers); }
            else if let Some(wait) = &mut ui.host_wait { wait.host.discard_input(readers); }
        });
    }
}

impl Vm {
    /// Whether the host has a key press queued (`HostInput::key_pending`).
    pub fn host_key_pending(&mut self) -> bool {
        self.ui.with_input(HostInput::key_pending).unwrap_or(false)
    }

    /// Attach (Some) or detach (None) the host keyboard. While attached,
    /// `read-from-minibuffer` outside a keyboard macro reads its keys here.
    pub fn set_host_input(&mut self, host: Option<Box<dyn HostInput>>) {
        let attached = if host.is_some() { Value::TRUE } else { Value::NIL };
        self.ui.set(host.map(|host| Box::new(crate::host_calls::Counted(host)) as Box<dyn HostInput>), |ui| &mut ui.host_input);
        self.declare_special_raw(HOST_INPUT_VARIABLE, attached);
    }

    /// `prepare_menu_bars`'s call of `pre-redisplay-function`, with the windows
    /// to redisplay. Lisp runs only when it would do something: never for
    /// nil or `ignore`, nor for `simple.el`'s default while no window's
    /// buffer has work on `pre-redisplay-functions`. Whether Lisp ran.
    pub(crate) fn run_pre_redisplay(&mut self) -> Result<bool> {
        let Some(windows) = self.pre_redisplay_call()? else { return Ok(false) };
        // REENTRY(call_prepared_source_propagating, clean): WINDOWS is only the call's argument; its value is discarded, and frame_snapshot holds no Value across it
        self.call_prepared_source_propagating("(lambda (windows) (and (fboundp 'romacs--pre-redisplay) (romacs--pre-redisplay windows)))", &[windows])?;
        Ok(true)
    }
    /// The windows argument `romacs--pre-redisplay` takes now, when it has
    /// anything to do.
    pub(crate) fn pre_redisplay_call(&mut self) -> Result<Option<Value>> {
        let slot = self.known_slot(crate::known::Known::PreRedisplayFunction);
        let function = self.variable_value(slot)?;
        if matches!(function, Value::NIL | Value::UNBOUND) || function == self.known_symbol(crate::known::Known::Ignore) { return Ok(None); }
        if function == self.known_symbol(crate::known::Known::RunPreRedisplayFunctions) && !self.pre_redisplay_has_work()? { return Ok(None); }
        self.pre_redisplay_windows().map(Some)
    }
    /// Whether `pre-redisplay-functions', in any shown buffer, holds more
    /// than GNU's region overlay, which `romacs--native-region' leaves to
    /// the native highlight unless a package wraps it (rect.el). A window
    /// whose region a wrapper drew keeps its highlight, overlays to remove
    /// once the mark goes; the native one's answer is no overlay.
    fn pre_redisplay_has_work(&mut self) -> Result<bool> {
        let (hook, mark) = (self.known_slot(crate::known::Known::PreRedisplayFunctions), self.known_slot(crate::known::Known::MarkActive));
        let (region, global) = (self.known_symbol(crate::known::Known::UpdateRegionHighlight), self.default_value(hook)?);
        let highlight = self.known_slot(crate::known::Known::HighlightRegionFunction);
        let native = self.variable_value(highlight)? == self.known_symbol(crate::known::Known::NativeRegion);
        let (overlay, token) = (self.known_symbol(crate::known::Known::InternalRegionOverlay), self.known_symbol(crate::known::Known::NativeRegionToken));
        let saved = self.buffer_cell();
        let mut work = false;
        for window in self.displayed_windows() {
            let w = self.window(window)?;
            let (buffer, shown) = (w.buffer, w.parameters.iter().any(|&(k, v)| k == overlay && v != Value::NIL && v != token));
            self.set_buffer_cell(buffer);
            let (value, marked) = (self.variable_value(hook), self.variable_value(mark));
            self.set_buffer_cell(saved);
            let (value, marked) = (value?, marked? != Value::NIL);
            let functions = |vm: &Self, list: Value| vm.list_values(list).unwrap_or_else(|_| vec![list]);
            let mut members = functions(self, value);
            if members.contains(&Value::TRUE) { members.extend(functions(self, global)); }
            work |= members.iter().any(|&f| match f {
                Value::NIL | Value::TRUE | Value::UNBOUND => false,
                f if f == region => !native && (marked || shown),
                _ => true,
            });
        }
        Ok(work)
    }
    /// Every leaf window of every frame shown, the mini-windows too: what
    /// any redisplay may show. A hidden frame (a child frame kept for a
    /// layer, a toast or a chip between uses) is not redisplayed, as GNU
    /// redisplays only visible frames, so its windows run no
    /// `pre-redisplay-functions`.
    pub(crate) fn displayed_windows(&self) -> Vec<Value> {
        let mut out = vec![];
        for frame in self.frames().into_iter().filter(|&frame| self.frame_shown(frame)) {
            let Ok(f) = self.frame(frame) else { continue };
            let mut pending = vec![f.root, f.minibuffer];
            while let Some(window) = pending.pop() {
                let Ok(w) = self.window(window) else { continue };
                if w.children.is_empty() { if !out.contains(&window) { out.push(window); } } else { pending.extend(w.children.iter().copied()); }
            }
        }
        out
    }
    /// keyboard.c `timer_stop_idle`: the host read a key for a command.
    pub fn timer_stop_idle(&mut self) {
        self.ui.set_idle_since(None);
    }

    /// How long until the next `timer.el` timer is due, from the lists as
    /// they are now: zero when one is ripe, None when none is valid. Idle
    /// timers count only while Emacs is idle (`romacs--timer-start-idle`).
    /// What `romacs--timer-delay` answers, for a wait to block until.
    ///
    /// # Errors
    ///
    /// When a timer list's variable cannot be read.
    pub fn next_timer_deadline(&mut self) -> Result<Option<std::time::Duration>> {
        let mut cx = crate::prim::Leaf::new(self);
        let nanos = crate::prim::prims::timer::next_deadline(&mut cx).map_err(crate::watchers::fault_text)?;
        Ok(nanos.map(|nanos| std::time::Duration::from_nanos(u64::try_from(nanos.max(0)).unwrap_or(u64::MAX))))
    }

    pub(crate) fn current_message(&mut self) -> Result<Value> {
        let noninteractive = self.known_slot(crate::known::Known::Noninteractive);
        let message = self.known_slot(crate::known::Known::EchoAreaMessage);
        self.current_message_at(noninteractive, message)
    }

    /// `current_message`, the slots of `noninteractive` and the echo area's
    /// message already resolved.
    pub(crate) fn current_message_at(&mut self, noninteractive: usize, message: usize) -> Result<Value> {
        // In batch, message writes to stderr and the echo area stays empty.
        if !matches!(self.variable_value(noninteractive)?, Value::NIL | Value::UNBOUND) {
            return Ok(Value::NIL);
        }
        Ok(match self.variable_value(message)? {
            Value::UNBOUND => Value::NIL,
            value => value,
        })
    }

    /// Whether the stock echo sync has nothing to show.
    ///
    /// Rule: advice on public functions must still dispatch. The answer is
    /// "current" only while the `current-message' and `minibuffer-depth'
    /// symbols the echo Lisp calls hold their own primitives and are still
    /// the ones their names read as; otherwise the wait takes its full path,
    /// which calls them. That covers changes made after the built-in echo
    /// Lisp is installed (advice, `fset', `unintern', aliasing); altering the
    /// reader (including `read-symbol-shorthands'), the evaluator or core
    /// macros before that install is outside this contract, as GC timing is.
    /// A pending read may skip the private
    /// `romacs--echo-sync' and `romacs--wait-state', advice included, and a
    /// collection or `post-gc-hook' those calls would have caused may move.
    pub(crate) fn echo_current(&mut self) -> bool {
        if !self.echo_functions_original() {
            return false;
        }
        if self.names.get("romacs--echo-sync").is_none_or(|&slot| self.function_void(slot)) {
            return true;
        }
        let shown = self.slot("romacs--echo-shown");
        let Ok(shown) = self.variable_value(shown) else { return false };
        if shown == Value::UNBOUND {
            return false;
        }
        let Ok(message) = self.current_message() else { return false };
        let level = self.slot("romacs--minibuf-level");
        message == shown || self.variable_value(level).ok()
            .and_then(Value::integer_value).is_some_and(|depth| depth > 0)
    }

    fn echo_functions_original(&self) -> bool {
        // Compiled Lisp calls the symbol it was read with, so the check reads
        // the symbols captured at startup, not whatever the names read as now:
        // an uninterned original may be advised while a namesake holds the
        // primitive. A name that no longer reads as its captured symbol means
        // Lisp read since may call another one, so that answers no as well.
        // A subr Value indexes its unique descriptor, whichever symbol holds it.
        [crate::known::Known::CurrentMessage, crate::known::Known::MinibufferDepth].into_iter().all(|k| {
            let (name, slot) = (k.name(), self.known_captured(k));
            self.names.get(name) == Some(&slot) && crate::prim::name(self.slots[slot].function) == Some(name)
        })
    }

    /// The event a keyboard read returns at once for a quit already
    /// pending (`Vm::take_read_quit`), if any.
    fn read_quit_event(&mut self) -> Option<HostEvent> {
        match self.take_read_quit() {
            quit::ReadQuit::Key => Some(HostEvent::Key(CommandEvent::Character(QUIT_CHAR))),
            quit::ReadQuit::Thrown => Some(HostEvent::Timeout),
            quit::ReadQuit::None => None,
        }
    }

}

/// A host wait in progress (`wait_for_event`): the host, moved out of
/// `host_input` so a nested read and the collector see none, as before; the
/// read's time limit; and, once it came, the event that ends the wait.
pub(crate) struct HostWait {
    host: Box<dyn HostInput>,
    deadline: Option<std::time::Instant>,
    /// The event, and the id of the top-level frame it came from.
    event: Option<(HostEvent, Option<u64>)>,
}

impl crate::ui::Ui {
    /// Lend the host to the outermost read. A nested read sees no keyboard.
    fn begin_wait(&mut self, deadline: Option<std::time::Instant>) -> bool {
        self.with(|ui| {
            let Some(host) = ui.host_input.take() else { return false };
            ui.host_wait = Some(HostWait { host, deadline, event: None });
            true
        }).unwrap_or(false)
    }

    fn waiting<R>(&mut self, f: impl FnOnce(&mut HostWait) -> R) -> R {
        self.with(|ui| ui.host_wait.as_mut().map(f)).flatten().expect("a host wait in progress")
    }

    fn read_key(&mut self, quit: Option<HostEvent>, timeout: Option<std::time::Duration>) -> (Result<HostEvent>, Option<u64>) {
        if let Some(event) = quit { return (Ok(event), None); }
        if let Some((event, id)) = self.deferred_key.take() { return (Ok(event), Some(id)); }
        self.waiting(|wait| {
            let event = wait.host.next_event(timeout);
            (event, wait.host.event_frame())
        })
    }

    fn end_wait(&mut self, event: HostEvent, frame: Option<u64>) -> bool {
        self.waiting(|wait| wait.event = Some((event, frame)));
        true
    }

    /// Restore the keyboard even when the wait failed before receiving an event.
    fn restore_keyboard(&mut self, waited: Result<()>) -> Result<(HostEvent, Option<u64>)> {
        let event = self.with(|ui| {
            let HostWait { host, event, .. } = ui.host_wait.take()?;
            ui.host_input = Some(host);
            Some(event)
        }).flatten().expect("a host wait in progress");
        waited?;
        Ok(event.expect("a wait ends with its event"))
    }
}

/// What a host wait's deadline depends on besides the clock, as
/// `romacs--wait-state` (`lisp/vm/keyboard.el`) sees it: empty before the
/// Lisp half is installed.
const WAIT_STATE: &str = "(lambda () (and (fboundp 'romacs--wait-state) (romacs--wait-state)))";
/// The echo area brought up to date (`romacs--echo-sync`): whether it changed.
const ECHO_SYNC: &str = "(lambda () (and (fboundp 'romacs--echo-sync) (romacs--echo-sync)))";

/// `romacs--read-host-event` &optional SECONDS NODISPLAY, lent from its
/// engine as `load` is (`Nested::Loader`): redisplay unless NODISPLAY or
/// input is pending, then wait for one event, or nil once SECONDS pass; its
/// value goes to OUT. Lisp runs timers between reads (`lisp/vm/keyboard.el`).
/// The wait requests Lisp and runs leaves. Keep its calls out of opcode dispatch.
#[inline(never)]
pub(crate) fn wait_for_event<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, args: &RootFrame, out: Out<'_>) -> Result<()> {
    let Some(display) = m.leaf(args, take_host)? else { return Ok(()) };
    let waited = wait(m, gc.by_ref(), display);
    m.leaf((waited, out), finish)
}

/// The read's arguments; with a host attached, the host moved to the wait
/// (`HostWait`) and whether to redisplay, else None and the read is nil.
/// Moved, not borrowed: a read cannot re-enter itself, because no Lisp runs
/// inside the wait but its own (a redisplay's), which sees no host and so
/// end of input, nil.
fn take_host(vm: &mut Vm, args: &RootFrame) -> Result<Option<bool>> {
    const MAX_SECONDS: u32 = 1_000_000_000;
    let args = vm.rooted_values(args);
    if args.len() > 2 {
        return Err("wrong primitive arity".into());
    }
    let display = args.get(1).is_none_or(|&v| v == Value::NIL);
    let deadline = match args.first() {
        None => None,
        Some(&v) if v == Value::NIL => None,
        Some(&v) => {
            let wait = match (v.integer_value(), vm.object_if(v)) {
                (Some(n), _) => std::time::Duration::from_secs(n.clamp(0, i64::from(MAX_SECONDS)).cast_unsigned()),
                (None, Some(crate::data::Object::Float(n))) => {
                    std::time::Duration::try_from_secs_f64(n.clamp(0.0, f64::from(MAX_SECONDS))).unwrap_or_default()
                }
                _ => return Err("romacs--read-host-event: SECONDS is not a number".into()),
            };
            Some(crate::host::monotonic() + wait)
        }
    };
    Ok(vm.ui.begin_wait(deadline).then_some(display))
}

/// The wait (GNU `read_char`'s redisplay, then `wait_reading_process_output`),
/// done once `HostWait::event` holds what ends it.
fn wait<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, display: bool) -> Result<()> {
    // A C-g that came before the read is the quit character at once, as
    // read_char returns it.
    if m.leaf((), |vm, ()| vm.read_quit_event().is_some_and(|event| vm.ui.end_wait(event, None))) {
        return Ok(());
    }
    let mut redraw = display;
    loop {
        redraw |= m.leaf((), |vm, ()| vm.poll_terminal_output())?;
        // An image decoded off the VM landed: the frame shows it.
        redraw |= land_images(m, gc.by_ref())?;
        // So did the parse a redisplay left a window plain for.
        redraw |= m.leaf((), |vm, ()| vm.land_treesit());
        // GNU redisplay_internal does nothing while `inhibit-redisplay'
        // is non-nil, as it is around Lisp that redisplay itself calls,
        // and waits for pending input; but GNU's `message' displays the
        // echo area at once, input pending or not (xdisp.c
        // message3_nolog, echo_area_display): a message left during
        // this wait (a timer's) is shown, and painted, before the input
        // that may clear it is read. With input pending and the echo
        // current there is nothing to show, so the block is skipped, as
        // read_char skips redisplay (`Vm::echo_current').
        if redraw && m.leaf((), |vm, ()| {
            Ok::<_, String>(!(vm.redisplay_inhibited()? || (vm.echo_current() && vm.ui.waiting(|wait| wait.host.input_pending()))))
        })? {
            match crate::command_loop::non_command_scope(m, gc.by_ref(), show_before_read)? {
                BeforeRead::Painted => redraw = false,
                BeforeRead::NotPainted => (),
                BeforeRead::Ended => return Ok(()),
            }
        }
        // The paint sent a bounded share of new images: paint the rest
        // before waiting, while no input waits and redisplay may run.
        if m.leaf((), |vm, ()| {
            let behind = vm.ui.waiting(|wait| wait.host.images_behind() && !wait.host.input_pending());
            Ok::<_, String>(behind && !vm.redisplay_inhibited()?)
        })? {
            redraw = true;
            continue;
        }
        // A user signal `debug-on-event' names, which woke this wait:
        // the command reading quits into the debugger now, as GNU's
        // enters it at once, not at the read's next key.
        m.leaf((), |vm, ()| if vm.take_debug_event() { vm.poll_quit() } else { Ok(()) })?;
        let (resize, done) = m.leaf((), next_event)?;
        if let Some((frame, width, height)) = resize {
            crate::command_loop::non_command_scope(m, gc.by_ref(), |m, gc| threaded::resize(m, gc, (frame, width, height)))?;
            redraw = true;
        }
        if done {
            return Ok(());
        }
    }
}

enum BeforeRead { Painted, NotPainted, Ended }

fn show_before_read<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>) -> Result<BeforeRead> {
    // Echo and redisplay hooks can change the timers or unread queues the
    // deadline depends on. Let Lisp compute the deadline again when they do.
    let before = wait_state(m, gc.by_ref())?;
    let echoed = synchronize_echo(m, gc.by_ref())?;
    let paint_needed = echoed || !m.leaf((), |vm, ()| vm.ui.waiting(|wait| wait.host.input_pending()));
    if paint_needed {
        threaded::redisplay(m, gc.by_ref(), (), |vm, (), (started, frame)| paint::paint(vm, started, frame))?;
    }
    if wait_state(m, gc.by_ref())? != before {
        m.leaf((), |vm, ()| vm.ui.end_wait(HostEvent::Timeout, None));
        return Ok(BeforeRead::Ended);
    }
    Ok(if paint_needed { BeforeRead::Painted } else { BeforeRead::NotPainted })
}

fn synchronize_echo<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>) -> Result<bool> {
    threaded::call_source(m, gc, ECHO_SYNC, None, (), |_, (), echoed| echoed.map(|value| value != Value::NIL))
}

/// Keep the two deadlines as bits across a possible moving collection.
/// Advice returning something else retains the printed comparison.
type WaitState = std::result::Result<(bool, Option<u64>, Option<u64>), String>;

fn wait_state<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>) -> Result<WaitState> {
    threaded::call_source(m, gc, WAIT_STATE, None, (), |vm, (), state| {
        let state = state?;
        let deadline = |value| match vm.object_if(value) {
            Some(crate::data::Object::Float(n)) => Some(Some(n.to_bits())),
            _ if value == Value::NIL => Some(None),
            _ => None,
        };
        if let Ok((unread, tail)) = vm.cons_pair(state)
            && matches!(unread, Value::NIL | Value::TRUE)
            && let Ok((timer, tail)) = vm.cons_pair(tail)
            && let Ok((idle, Value::NIL)) = vm.cons_pair(tail)
            && let (Some(timer), Some(idle)) = (deadline(timer), deadline(idle))
        {
            return Ok(Ok((unread == Value::TRUE, timer, idle)));
        }
        vm.display(state).map(Err)
    })
}

/// `Vm::land_images` within the wait: the decodes that finished landed, and
/// each loader's error logged to *Messages* unshown, its Lisp a request.
/// Whether any decode finished.
fn land_images<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>) -> Result<bool> {
    let (messages, landed) = m.leaf((), |vm, ()| vm.image_completions());
    if !messages.is_empty() {
        crate::command_loop::non_command_scope(m, gc, |m, mut gc| {
            for message in messages {
                let frame = m.leaf(message.as_str(), |vm, message| {
                    let text = vm.allocate_object(crate::data::Object::String(Box::new(crate::data::LispString::new(message))));
                    vm.root_frame(&[text])
                });
                let logged = threaded::call_source(m, gc.by_ref(), crate::prim::IMAGE_ERROR_LOG, Some(&frame), (), |_, (), logged| logged.map(|_| ()));
                m.leaf(frame, Vm::drop_frame);
                logged?;
            }
            Ok::<_, String>(())
        })?;
    }
    Ok(landed)
}

/// The keys settled so far, to the host (`HostInput::typing_settled`).
fn hand_typing(vm: &mut Vm) {
    let mut outcomes = vm.take_typing_outcomes();
    if outcomes.is_empty() { return; }
    vm.ui.keyboard(|host| outcomes = host.typing_settled(std::mem::take(&mut outcomes)));
    vm.keep_typing_outcomes(outcomes);
}

/// The host's next event, waited for with the evaluator idle: a C-g typed now
/// is this read's key, not a quit (quit.rs), while the Lisp around the wait
/// (the redisplay's) stays quittable, as GNU's is. A resize to apply, and
/// whether the wait is over, its event in `HostWait::event`.
fn next_event(vm: &mut Vm, (): ()) -> Result<(Option<crate::threaded::Resize>, bool)> {
    let deadline = vm.ui.waiting(|wait| wait.deadline);
    let mut timeout = deadline.map(|end| end.saturating_duration_since(crate::host::monotonic()));
    let mut fds = vm.input_wait_fds(vm.process_turn());
    let own = fds.len();
    // Watch parked peers too. Only an untouched prompt can lend them the VM.
    let (buried, buried_deadline) = vm.owner_turns.watch_buried(vm.reads.first_prompt_key());
    let watching = !buried.is_empty() || buried_deadline.is_some();
    fds.extend(buried);
    if let Some(end) = buried_deadline {
        let left = end.saturating_duration_since(crate::host::monotonic());
        timeout = Some(timeout.map_or(left, |timeout| timeout.min(left)));
    }
    vm.ui.waiting(|wait| wait.host.watch_processes(&fds));
    let busy = vm.mutator.quit.busy_state();
    if busy != crate::quit::BusyState::Idle {
        vm.pause_busy();
    }
    if vm.mutator.quit.forced() {
        if busy != crate::quit::BusyState::Idle { vm.mutator.quit.set_busy_state(busy); }
        return Ok((None, vm.ui.end_wait(HostEvent::Timeout, None)));
    }
    let quit = vm.read_quit_event();
    let (event, frame) = vm.ui.read_key(quit, timeout);
    if busy != crate::quit::BusyState::Idle {
        vm.mutator.quit.set_busy_state(busy);
    }
    let event = event?;
    if watching && only_buried_ready(vm, &fds[..own], deadline, &event) { return Ok((None, false)); }
    if frame.is_some_and(|id| id != vm.selected_root_id() && vm.root_size(id).is_none()) {
        if matches!(event, HostEvent::Closed) { vm.ui.waiting(|wait| wait.host.keep_reading()); }
        return Ok((None, false));
    }
    Ok(match event {
        HostEvent::Resize { width, height, scale } => {
            vm.set_root_scale(frame.unwrap_or_else(|| vm.selected_root_id()), scale);
            (Some((frame, width, height)), false)
        }
        // A completed background command ends the wait as a timeout does:
        // Lisp may run its callback between commands
        // (command_loop/idle.rs).
        // Page events too (browser_host.rs).
        HostEvent::Background if vm.background_processes_ready() || vm.browser_events_pending() => (None, vm.ui.end_wait(HostEvent::Timeout, None)),
        HostEvent::Background => (None, false),
        // Lisp reads it (command_loop/idle.rs).
        HostEvent::Process => (None, vm.ui.end_wait(HostEvent::Timeout, None)),
        HostEvent::SurfaceStreamEnded { stream_id, .. } if vm.surface_stream_detached(stream_id) => (None, false),
        event => (None, vm.ui.end_wait(event, frame)),
    })
}

fn only_buried_ready(vm: &mut Vm, own: &[(crate::subprocess::endpoint::WaitSource, i16)], deadline: Option<std::time::Instant>, event: &HostEvent) -> bool {
    vm.owner_turns.see_buried_ready();
    if vm.reads.first_prompt_key() { return false; }
    match event {
        HostEvent::Process => !crate::subprocess::poll_now(own).is_ok_and(|events| events.iter().any(|&event| event != 0)),
        HostEvent::Timeout => deadline.is_none_or(|end| end > crate::host::monotonic()),
        _ => false,
    }
}

/// EVENT as a key read now, and a pointer's age: from its native arrival
/// to now, for its click count. A native key is its command step's from
/// here (typing.rs).
fn from_native(vm: &mut Vm, event: HostEvent) -> (HostEvent, std::time::Duration) {
    match event {
        HostEvent::NativeKey(key @ CommandEvent::Pointer(_), ingress) => {
            let age = romacs_display_protocol::frame_time::observe_platform_now().saturating_since(ingress);
            (HostEvent::Key(key), age)
        }
        HostEvent::NativeKey(key, ingress) => {
            vm.typing_read(ingress);
            hand_typing(vm);
            (HostEvent::Key(key), std::time::Duration::ZERO)
        }
        event => (event, std::time::Duration::ZERO),
    }
}

/// The wait's end, whatever ended it: the host back in `host_input`, then
/// the event as the read's value in OUT.
fn finish(vm: &mut Vm, (waited, out): (Result<()>, Out<'_>)) -> Result<()> {
    let (event, frame) = vm.ui.restore_keyboard(waited)?;
    // kbd_buffer_get_event: a key from a frame neither the last event's
    // nor selected is read after the `switch-frame' event it brings.
    if let (HostEvent::Key(_) | HostEvent::NativeKey(..), Some(id)) = (&event, frame)
        && let Some(switch) = vm.note_event_frame(id)
    {
        vm.ui.deferred_key = Some((event, id));
        vm.set_rooted(out.0, out.1, switch);
        return Ok(());
    }
    let (event, age) = from_native(vm, event);
    // kbd_buffer_store_event: input inside `while-no-input' sets
    // `quit-flag' to `throw-on-input', for the next safepoint to throw.
    if let HostEvent::Key(_) = event { vm.note_input_for_throw(); }
    let value = match event {
        HostEvent::Key(CommandEvent::Character(c)) => Value::integer(c)?,
        HostEvent::Key(CommandEvent::Named(name)) => vm.intern(&name),
        HostEvent::Key(CommandEvent::Pointer(event)) => event.value(vm, age)?,
        HostEvent::Timeout => Value::NIL,
        HostEvent::NativeKey(..) => unreachable!("a native key is a key above"),
        // make_lispy_focus_in / make_lispy_focus_out: (focus-in FRAME),
        // the frame whose window it is, else the selected one.
        HostEvent::WindowFailed => vm.window_failure_event(frame.unwrap_or_else(|| vm.selected_root_id()))?,
        HostEvent::Focus(focused) => {
            let kind = vm.intern(if focused { "focus-in" } else { "focus-out" });
            let frame = frame.and_then(|id| vm.frame_of_id(id).ok()).unwrap_or_else(|| vm.frame_value_peek());
            vm.list_value(&[kind, frame])
        }
        // A native model's event: the special event `(romacs-model ID TYPE PLIST)`.
        HostEvent::Model { id, event } => vm.model_event_value(id, &event),
        HostEvent::Document { id, event } => vm.document_event_value(id, &event),
        HostEvent::KeyEdge(edge) => vm.key_edge_value(edge),
        HostEvent::SurfaceStreamEnded { stream_id, reason } => vm.surface_stream_ended_value(stream_id, reason)?,
        HostEvent::SurfacePointer(pointer) => vm.take_surface_pointer(pointer)?,
        HostEvent::Resize { .. } | HostEvent::Background | HostEvent::Process => unreachable!("background events are consumed by the wait"),
        // A window of one of several visible top-level frames closed:
        // GNU's `(delete-frame (FRAME))' special event, which
        // `handle-delete-frame' answers by deleting it.
        HostEvent::Closed if let Some(closing) = frame.and_then(|id| vm.frame_of_id(id).ok()) && vm.other_frames(closing, false)? => {
            vm.ui.with_input(HostInput::keep_reading);
            let (head, inner) = (vm.intern("delete-frame"), vm.list_value(&[closing]));
            vm.list_value(&[head, inner])
        }
        HostEvent::Closed => {
            vm.note_owner_terminal_closed();
            // Its data tells it from a C-g's (`command_loop::idle`'s `event`).
            let (quit, closed) = (vm.intern("quit"), vm.intern("frame-closed"));
            vm.mutator.propagated_escape = Some(threaded::Escape::Signal(quit, closed));
            return Err("quit: frame closed while reading input".into());
        }
    };
    vm.set_rooted(out.0, out.1, value);
    Ok(())
}

#[cfg(test)]
mod tests;
