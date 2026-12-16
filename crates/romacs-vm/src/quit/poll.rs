//! Quit polls in native loops and Lisp, and the escapes they raise.
use super::{ESCAPED, NativeStop, QuitSignal};
use crate::{Known, Value, Vm, threaded::Escape};

impl Vm {
    /// The one poll of a long native loop, between steps it can stop at,
    /// as GNU's C loops call `maybe_quit`: an inspect request is answered
    /// and the loop goes on; a quit, inside a primitive Lisp called that
    /// declared its loop's stops consistent (`Leaf::quittable`), is
    /// `maybe_quit`'s, so what the loop did stays done. A C-g counts only
    /// while `inhibit-quit` is nil, a debug event whatever it is, as
    /// `handle_user_signal` clears it. A loop that cannot hold the VM between
    /// its steps (a comparator, a C library's callback) asks
    /// [`Self::native_stop`] instead, stops at a consistent point, and polls
    /// here.
    // Out of line: a loop reaches it once a chunk, never on its short path.
    #[cold]
    pub(crate) fn native_poll(&mut self) -> std::result::Result<(), crate::prim::Fault> {
        if !self.native_quit_wanted() { return Ok(()); }
        self.quit_fault()
    }

    /// Whether a native poll quits now: a press, or `quit-flag` already set
    /// (a C-g an `inhibit-quit` held, then released), while `inhibit-quit`
    /// is nil (under it either stays pending), or a debug event whatever it
    /// is. GNU's `maybe_quit` reads `Vquit_flag` the same way.
    fn native_quit_wanted(&mut self) -> bool {
        if crate::host::inspect_pending() { self.with_site_leaf(|vm| vm.inspect_capture()); }
        if !self.mutator.native_quit || !self.native_quit_reached() { return false; }
        crate::gap_probe::safepoint(Some(self));
        let [flag, inhibit, _] = self.quit_variables();
        let press = self.mutator.quit.forced() || ((self.mutator.quit.due() || flag != Value::NIL) && inhibit == Value::NIL);
        press || crate::host::user_signal_waiting(self.debug_event_mask())
    }

    /// [`Self::native_poll`] for a loop whose failures are text (the
    /// reader, a primitive the engine runs as a kernel): inside a scope its
    /// own entry granted ([`Self::inside_quit_scope`]), where the caller
    /// raises the escape it leaves in `propagated_escape`, as
    /// [`Self::poll_quit`] leaves it; the failure is [`ESCAPED`]. Reached
    /// without one (a native caller's kernel, as process output's),
    /// it only answers inspections.
    // Out of line, as `native_poll`.
    #[cold]
    pub(crate) fn native_poll_text(&mut self) -> crate::Result<()> {
        if !self.native_quit_wanted() { return Ok(()); }
        self.escape_pending().map_err(|_| ESCAPED.into())
    }

    /// A gated kernel's poll at one of its chunk boundaries, which a call
    /// shorter than a chunk never reaches. SCOPED when the engine's own
    /// call target called the kernel, which raises the poll's escape as it
    /// raises a scope's (`primitive_value`): the scope is granted here, at
    /// the first poll, rather than around every call, since no poll comes
    /// earlier. Otherwise the poll is `native_poll_text`'s in whatever scope
    /// the caller holds.
    #[cold]
    #[inline(never)]
    pub(crate) fn kernel_poll<const SCOPED: bool>(&mut self) -> crate::Result<()> {
        if SCOPED { self.inside_quit_scope(Self::native_poll_text) } else { self.native_poll_text() }
    }

    /// [`Self::native_stop_due`] for a gated kernel ([`Self::kernel_poll`]):
    /// SCOPED, its own entry is the scope, whatever the flag says.
    pub(crate) fn kernel_stop_due<const SCOPED: bool>(&self) -> bool {
        (SCOPED || self.mutator.native_quit) && self.own_stop_due()
    }

    /// BODY outside any quit scope, the caller's restored after. A scope is
    /// granted only at a primitive's own entry (`Leaf::quittable`) and ends
    /// at any entry below it: Lisp its native code runs (`execute_args`, the
    /// one way native code enters Lisp) and a primitive it enters natively
    /// (a subr watcher). A primitive Lisp calls so starts outside one, and a
    /// predicate's `puthash` never quits inside the caller's scope. Lisp a
    /// primitive calls by `Step::Call` runs after the scope has closed.
    #[inline]
    pub(crate) fn outside_quit_scope<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.mutator.native_quit, false);
        let result = body(self);
        self.mutator.native_quit = outer;
        result
    }

    /// BODY inside a quit scope, granted at a primitive's own entry where
    /// its caller raises the escape a poll leaves (`Leaf::quittable` for a
    /// leaf, the engine's call target for a kernel, the reader's entry).
    #[expect(clippy::inline_always, reason = "format's and equal's call targets grant it every call: out of line, its closure shim showed in the short calls' instruction profiles")]
    #[inline(always)]
    pub(crate) fn inside_quit_scope<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.mutator.native_quit, true);
        let result = body(self);
        self.mutator.native_quit = outer;
        result
    }

    /// `maybe_quit` inside a primitive: its escape as the primitive's
    /// fault, a `throw-on-input` throw left in `propagated_escape`.
    pub(crate) fn quit_fault(&mut self) -> std::result::Result<(), crate::prim::Fault> {
        match self.maybe_quit() {
            Some(escape) => Err(self.quit_as_fault(escape)),
            None => Ok(()),
        }
    }

    /// Row queries run with a borrowed view. Once it is released, raise
    /// the escape their poll or display iterator left for the caller.
    pub(crate) fn rows_fault(&mut self, error: String) -> crate::prim::Fault {
        if error == ESCAPED && let Some(escape) = self.mutator.propagated_escape.take() {
            return self.quit_as_fault(escape);
        }
        crate::prim::Fault::Error(error)
    }

    fn quit_as_fault(&mut self, escape: Escape) -> crate::prim::Fault {
        match escape {
            Escape::Signal(condition, data) => crate::prim::Fault::Signal(condition, data),
            other => {
                self.mutator.propagated_escape = Some(other);
                crate::prim::Fault::Escape
            }
        }
    }

    /// At a child's wait, take one physical press. A second still belongs
    /// to the stop. Report a spent call budget so its owner bounds cleanup.
    pub(crate) fn native_poll_child(&mut self) -> (Option<crate::prim::Fault>, bool) {
        if crate::host::inspect_pending() { self.with_site_leaf(|vm| vm.inspect_capture()); }
        if let Err(fault) = self.stop_at_wait() { return (Some(fault), true); }
        if !self.mutator.native_quit || !self.native_quit_reached() { return (None, false); }
        crate::gap_probe::safepoint(Some(self));
        if !self.quit_poll_due() && !crate::host::user_signal_waiting(self.debug_event_mask()) {
            return (None, false);
        }
        let (escape, expired) = self.maybe_quit_taking(QuitSignal::take_one);
        (escape.map(|e| self.quit_as_fault(e)), expired)
    }

    /// [`NativeStop::due`] for a loop that holds the VM borrowed: the same
    /// answer, with nothing taken from the VM to ask it.
    pub(crate) fn native_stop_due(&self) -> bool {
        self.mutator.native_quit && self.own_stop_due()
    }

    /// [`Self::native_stop_due`] for a walk its own primitive asked to poll
    /// (`equal` in `Mode::Polled`): that primitive's entry is the scope,
    /// whatever the flag says, and every other caller of the walk asks
    /// nothing.
    pub(crate) fn own_stop_due(&self) -> bool {
        if !self.native_quit_reached() { return false; }
        crate::gap_probe::safepoint(None);
        let [flag, inhibit, _] = self.quit_variables();
        self.mutator.quit.forced()
            || (inhibit == Value::NIL && (self.mutator.quit.pressed() || self.mutator.quit.deadline_current() || flag != Value::NIL))
            || crate::host::user_signal_waiting(self.debug_event_mask())
    }

    /// What [`Self::native_poll`] would quit for, as a probe a loop can ask
    /// without the VM: armed only where the poll would act, so a stop it
    /// asks for always ends in `quit`.
    pub(crate) fn native_stop(&self) -> NativeStop {
        let [flag, inhibit, _] = self.quit_variables();
        let armed = self.mutator.quit.busy() && self.mutator.native_quit;
        let inhibited = inhibit != Value::NIL;
        NativeStop {
            quit: (armed && (!inhibited || self.mutator.quit.non_command())).then(|| self.mutator.quit.clone()),
            inhibited,
            latched: armed && !inhibited && flag != Value::NIL,
            debug_events: if armed { self.debug_event_mask() } else { 0 },
        }
    }
    /// Whether a quit raised in a native loop would be acted on: the
    /// evaluator is busy. A form compiling runs Lisp only in its macros'
    /// expansions, whose quit, a safepoint's or a native poll's, the
    /// compiler already defers to the form's reach (`expansion_failed`).
    pub(crate) fn native_quit_reached(&self) -> bool {
        self.mutator.quit.busy()
    }

    /// GNU `maybe_quit` at a safepoint, with `handle_interrupt` for each press
    /// the host counted: the escape to raise, or None to go on. A macro
    /// expanding while a form compiles quits too: the expansion runs where
    /// GNU's would, inside the handlers around the form's reach or around
    /// the load, and its escape propagates to them.
    pub(crate) fn maybe_quit(&mut self) -> Option<Escape> {
        self.maybe_quit_taking(QuitSignal::take).0
    }

    fn maybe_quit_taking(&mut self, take: fn(&QuitSignal) -> u32) -> (Option<Escape>, bool) {
        if !self.mutator.quit.busy() {
            return (None, false);
        }
        self.take_debug_event();
        if self.mutator.quit.take_force_quit() {
            self.set_quit_variable("inhibit-quit", Value::NIL);
        }
        for _ in 0..take(&self.mutator.quit) {
            self.handle_interrupt();
        }
        // A resumed turn whose window went signals, `inhibit-quit' or not:
        // it must not run on in the user's (`turn_selection.rs`).
        if let Some(escape) = self.take_window_lost() {
            self.set_quit_variable("quit-flag", Value::NIL);
            return (Some(escape), false);
        }
        // A call's budget spent is its C-g (`romacs--call-deadline').
        let expired = self.mutator.quit.take_deadline();
        if expired {
            self.set_quit_variable("quit-flag", Value::TRUE);
        }
        let [flag, inhibit, throw_on_input] = self.quit_variables();
        if flag == Value::NIL && throw_on_input != Value::NIL && self.ui.input_pending() {
            self.set_quit_variable("quit-flag", throw_on_input);
            let (escape, next_expired) = self.maybe_quit_taking(take);
            return (escape, expired || next_expired);
        }
        if flag == Value::NIL || inhibit != Value::NIL {
            return (None, expired);
        }
        // process_quit_flag.
        self.set_quit_variable("quit-flag", Value::NIL);
        self.mutator.mark_quit();
        if flag == throw_on_input {
            return (Some(Escape::Throw(flag, Value::TRUE)), expired);
        }
        let quit = self.intern("quit");
        (Some(Escape::Signal(quit, Value::NIL)), expired)
    }

    /// `maybe_quit` for Rust that runs between Lisp evaluations (the
    /// loader between forms): the escape left for the caller to propagate.
    pub(crate) fn poll_quit(&mut self) -> crate::Result<()> {
        crate::gap_probe::safepoint(Some(self));
        if !self.quit_poll_due() {
            return Ok(());
        }
        self.escape_pending()
    }

    /// `maybe_quit`'s escape, if any, left in `propagated_escape`.
    fn escape_pending(&mut self) -> crate::Result<()> {
        match self.maybe_quit() {
            None => Ok(()),
            Some(escape) => {
                self.mutator.propagated_escape = Some(escape);
                self.mutator.propagated_escape_hooked = false;
                Err("Quit".into())
            }
        }
    }

    /// An isolate's interrupt or termination is pending
    /// (`host::interrupt_pending`), for its process's own mutator only
    /// (`Mutator::process_signals`): a second mutator never takes it.
    pub(crate) fn process_interrupt_pending(&self) -> bool {
        self.mutator.process_signals && crate::host::interrupt_pending()
    }
    /// `host::safepoint_pending`, for its process's own mutator only.
    pub(crate) fn process_safepoint_pending(&self) -> bool {
        self.mutator.process_signals && crate::host::safepoint_pending()
    }

    /// keyboard.c `handle_user_signal` for a signal that arrived since the
    /// last look, from a busy evaluator's safepoint, a read's wait or a
    /// host's idle loop: one whose event `debug-on-event` names is taken
    /// and quits into the debugger ([`Self::debug_event`]); any other stays
    /// an input event for the next read. Whether one was taken.
    pub fn take_debug_event(&mut self) -> bool {
        // A second mutator leaves the process's signals to its own one.
        if !self.mutator.process_signals { return false; }
        crate::host::clear_user_signal_arrival();
        let taken = crate::host::take_user_signals(self.debug_event_mask());
        if taken {
            self.debug_event();
        }
        taken
    }

    /// The user signals `debug-on-event` names, as a mask of
    /// `host::USER_SIGNAL_NAMES`: what a native probe stops for. None for a
    /// mutator that is not its process's own (`Mutator::process_signals`).
    pub(crate) fn debug_event_mask(&self) -> u8 {
        if !self.mutator.process_signals { return 0; }
        let [variable, events @ ..] = [Known::DebugOnEvent, Known::Sigusr2, Known::Sigusr1].map(|k| self.known_captured(k));
        let value = self.var(variable);
        events.iter().enumerate().fold(0, |mask, (i, &slot)| if value == Value::reference(slot + 1, 7) { mask | 1 << i } else { mask })
    }

    /// Whether `debug-on-event` names EVENT.
    pub(crate) fn debugs_on(&self, event: &str) -> bool {
        crate::host::USER_SIGNAL_NAMES.iter().position(|&name| name == event)
            .is_some_and(|i| self.debug_event_mask() & 1 << i != 0)
    }

    /// keyboard.c `handle_user_signal`'s "enter the debugger in many ways":
    /// `debug-on-next-call` and `debug-on-quit` on, `inhibit-quit` off and
    /// `quit-flag` set, so the next safepoint quits into the debugger.
    pub(crate) fn debug_event(&mut self) {
        self.set_quit_variable("debug-on-next-call", Value::TRUE);
        self.set_quit_variable("debug-on-quit", Value::TRUE);
        self.set_quit_variable("inhibit-quit", Value::NIL);
        self.set_quit_variable("quit-flag", Value::TRUE);
    }

    /// keyboard.c `handle_interrupt` for a graphical frame: `quit-flag` set,
    /// and the third `C-g` in a row that found it set clears `inhibit-quit`.
    pub(crate) fn handle_interrupt(&mut self) {
        let pending = self.quit_variables()[0] != Value::NIL;
        self.mutator.force_quit_count = if pending { self.mutator.force_quit_count.saturating_add(1) } else { 1 };
        if self.mutator.force_quit_count == 3 {
            self.set_quit_variable("inhibit-quit", Value::NIL);
        }
        self.set_quit_variable("quit-flag", Value::TRUE);
    }
}
