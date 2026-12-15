//! Window changes since the last redisplay. The signature skips an
//! unchanged layout. Otherwise the diff determines which callbacks
//! `lisp/vm/window-change.el` runs before updating the record.
use super::{internal, Out, Windows};
use crate::known::Known;
use crate::prim::Fault;
use crate::{Result, Value, Vm};

/// A window as the record keeps it: the window, its buffer, its pixel
/// width and height, its body's pixel width and height, and the device
/// scale's bits, so a new scale is a size change though no size is.
type State = [Value; 7];

/// Switching buffers also counts as a size change. A new window has no old buffer.
enum WindowChange {
    Unchanged,
    Resized,
    Switched(Option<Value>),
}

impl WindowChange {
    fn local_calls(
        self,
        [on_buffer, on_size, on_selection, on_state]: [Value; 4],
        buffer: Value,
        selection: bool,
        mut call: impl FnMut(Value, Value, bool),
    ) {
        if let Self::Switched(previous) = self {
            if let Some(old) = previous { call(on_buffer, old, false); }
            call(on_buffer, buffer, false);
        }
        if !matches!(self, Self::Unchanged) { call(on_size, buffer, true); }
        if selection { call(on_selection, buffer, true); }
        if selection || !matches!(self, Self::Unchanged) { call(on_state, buffer, true); }
    }
}

impl Windows<'_> {
    fn window_change(&self, state: &State, old_states: Value) -> WindowChange {
        let [window, buffer, ..] = *state;
        let Some(old) = self.change_assq(window, old_states) else {
            return WindowChange::Switched(None);
        };
        let old_buffer = self.change_nth(old, 1);
        if old_buffer != buffer {
            WindowChange::Switched(Some(old_buffer))
        } else if self.change_same_sizes(state, old) {
            WindowChange::Unchanged
        } else {
            WindowChange::Resized
        }
    }

    /// The calls window.c's run would make now, in its order: for a window,
    /// (local SYMBOL BUFFER WINDOW CHECK-LIVE), its buffer's SYMBOL
    /// functions with WINDOW, which CHECK-LIVE says need WINDOW still live;
    /// for a frame that changed, (frame FRAME BUFFER SIZE SELECTION
    /// DELETED), what changed in it. Nil when no frame changed.
    pub(crate) fn window_change_plan(&mut self) -> Out {
        let record = self.change_global(Known::ChangeRecord);
        let (old_frame, old_window) = (self.change_global(Known::OldSelectedFrame), self.change_global(Known::OldSelectedWindow));
        let selected_frame = self.frame();
        let selected_window = self.vm.frame(selected_frame).map_err(internal)?.selected;
        let selected_frame_change = selected_frame != old_frame;
        let [local, frame_call, on_buffer, on_size, on_selection, on_state, tooltip] =
            [Known::Local, Known::Frame, Known::BufferChangeFunctions, Known::SizeChangeFunctions,
             Known::SelectionChangeFunctions, Known::StateChangeFunctions, Known::Tooltip]
                .map(|name| self.vm.known_symbol(name));
        let hooks = [on_buffer, on_size, on_selection, on_state];
        let mut plan = vec![];
        for frame in self.vm.frames() {
            if self.vm.frame(frame).map_err(internal)?.parameters.iter().any(|&(key, value)| key == tooltip && value != Value::NIL) {
                continue;
            }
            let recorded = self.change_assq(frame, record);
            let (old_selected, old_states) = match recorded {
                Some(entry) => (self.change_nth(entry, 1), self.change_nth(entry, 2)),
                None => (Value::NIL, Value::NIL),
            };
            let states = self.change_states(frame)?;
            let window_change = recorded.is_none() || !self.change_same(&states, old_states);
            let frame_selected_change = selected_frame_change && (frame == old_frame || frame == selected_frame);
            let frame_selected = self.vm.frame(frame).map_err(internal)?.selected;
            let selected_window_change = old_selected != frame_selected;
            if !(window_change || frame_selected_change || selected_window_change) {
                continue;
            }
            let (mut buffer_change, mut size_change) = (false, false);
            for state in &states {
                let [window, buffer, ..] = *state;
                let change = if window_change { self.window_change(state, old_states) } else { WindowChange::Unchanged };
                let selection = (frame_selected_change && (window == old_window || window == selected_window))
                    || (selected_window_change && (window == old_selected || window == frame_selected));
                buffer_change |= matches!(change, WindowChange::Switched(_));
                size_change |= !matches!(change, WindowChange::Unchanged);
                change.local_calls(hooks, buffer, selection, |symbol, target, check| {
                    plan.push(self.vm.list_value(&[local, symbol, target, window, Value::from_bool(check)]));
                });
            }
            let deleted = states.len() < self.change_length(old_states);
            let flags = [buffer_change, size_change, frame_selected_change || selected_window_change, deleted].map(Value::from_bool);
            plan.push(self.vm.list_value(&[frame_call, frame, flags[0], flags[1], flags[2], flags[3]]));
        }
        Ok(self.vm.list_value(&plan))
    }

    /// window.c `window_change_record`: each live frame's selected window and
    /// its windows' states, then the selected window and frame.
    pub(crate) fn window_change_record(&mut self) -> Out {
        let selected_frame = self.frame();
        let mut entries = vec![];
        for frame in self.vm.frames() {
            let selected = self.vm.frame(frame).map_err(internal)?.selected;
            let states = self.change_states(frame)?;
            let states: Vec<Value> = states.iter().map(|state| self.vm.list_value(state)).collect();
            let states = self.vm.list_value(&states);
            entries.push(self.vm.list_value(&[frame, selected, states]));
        }
        let record = self.vm.list_value(&entries);
        let selected_window = self.vm.frame(selected_frame).map_err(internal)?.selected;
        for (name, value) in [(Known::ChangeRecord, record), (Known::OldSelectedWindow, selected_window), (Known::OldSelectedFrame, selected_frame)] {
            let slot = self.vm.known_slot(name);
            self.vm.set_var(slot, value);
        }
        Ok(Value::NIL)
    }

    /// FRAME's live windows' states, in `window-list FRAME t` order from its
    /// first window: its live leaves, then its mini-window when it is its
    /// own and live.
    fn change_states(&mut self, frame: Value) -> std::result::Result<Vec<State>, Fault> {
        let mut windows = vec![];
        self.frame_windows(frame, &mut windows)?;
        windows.retain(|&window| self.get(window).is_ok_and(super::Window::live));
        windows.into_iter().map(|window| {
            let (buffer, width, height) = { let w = self.get(window)?; (w.buffer, w.width, w.height) };
            let body_width = self.window_body_size(window, Value::TRUE, true)?;
            let body_height = self.window_body_size(window, Value::TRUE, false)?;
            let scale = Self::int(i64::from(self.vm.top_geometry(self.vm.top_frame(frame)).map_err(internal)?.device_scale.to_bits()))?;
            Ok([window, buffer, Self::int(i64::from(width))?, Self::int(i64::from(height))?, body_width, body_height, scale])
        }).collect()
    }

    /// NAME's global value, nil while it is unbound.
    fn change_global(&mut self, name: Known) -> Value {
        let slot = self.vm.known_slot(name);
        match self.vm.var(slot) { Value::UNBOUND => Value::NIL, value => value }
    }

    /// `assq`: the element of LIST whose car is KEY.
    fn change_assq(&self, key: Value, mut list: Value) -> Option<Value> {
        while let Some((element, rest)) = self.vm.cons_pair_if(list) {
            if self.vm.cons_pair_if(element).is_some_and(|(car, _)| car == key) {
                return Some(element);
            }
            list = rest;
        }
        None
    }

    /// `nth` N of LIST, nil past its end.
    fn change_nth(&self, mut list: Value, n: usize) -> Value {
        for _ in 0..n {
            list = self.vm.cons_pair_if(list).map_or(Value::NIL, |(_, rest)| rest);
        }
        self.vm.cons_pair_if(list).map_or(Value::NIL, |(car, _)| car)
    }

    fn change_length(&self, mut list: Value) -> usize {
        let mut n = 0;
        while let Some((_, rest)) = self.vm.cons_pair_if(list) {
            n += 1;
            list = rest;
        }
        n
    }

    /// Whether STATES are the recorded OLD, state by state (`equal' of
    /// windows, buffers and fixnums is `eq').
    fn change_same(&self, states: &[State], mut old: Value) -> bool {
        for state in states {
            let Some((recorded, rest)) = self.vm.cons_pair_if(old) else { return false };
            if !self.change_same_from(state, recorded, 0) { return false; }
            old = rest;
        }
        old == Value::NIL
    }

    /// Whether STATE's sizes are the recorded OLD's.
    fn change_same_sizes(&self, state: &State, old: Value) -> bool {
        self.change_same_from(state, old, 2)
    }

    /// Whether STATE from FIRST on is the recorded list OLD from FIRST on.
    fn change_same_from(&self, state: &State, old: Value, first: usize) -> bool {
        let mut tail = old;
        for (i, &value) in state.iter().enumerate() {
            let Some((recorded, rest)) = self.vm.cons_pair_if(tail) else { return false };
            if i >= first && recorded != value { return false; }
            tail = rest;
        }
        tail == Value::NIL
    }
}

impl Vm {
    /// `redisplay_internal`'s `run_window_change_functions`, which every
    /// redisplay's frame snapshot runs first (display.rs). The diff is
    /// native (`window/change.rs`); Lisp (lisp/vm/window-change.el, once it
    /// is installed) runs only the calls a change made due, then the
    /// record is taken however they end. The signature gate skips even the
    /// diff while nothing it covers changed.
    pub(crate) fn run_window_change_functions(&mut self) -> Result<()> {
        if self.window_change_unchanged()? { return Ok(()); }
        self.window_change_calls()?;
        self.window_change_seen_now()
    }
    /// The calls a window change made due, and their record.
    fn window_change_calls(&mut self) -> Result<()> {
        let plan = Windows::new(self).window_change_plan().map_err(crate::watchers::fault_text)?;
        if plan != Value::NIL {
            let run = "(lambda (plan) (and (fboundp 'romacs--window-change-run)
                         (unwind-protect
                             (condition-case err (romacs--window-change-run plan)
                               (error (message \"Error in window change functions: %S\" err)))
                           (romacs--window-change-record))))";
            // REENTRY(call_prepared_source_propagating, clean): PLAN is only the call's argument; its value is discarded
            self.call_prepared_source_propagating(run, &[plan])?;
        }
        Ok(())
    }
    /// The signature the window change functions saw: the next run's gate.
    pub(crate) fn window_change_seen_now(&mut self) -> Result<()> {
        let (numbers, objects) = self.window_change_signature()?;
        let objects = self.allocate_object(crate::data::Object::Vector(objects));
        let slot = self.known_slot(Known::ChangeSeen);
        self.set_var(slot, objects);
        self.window_state.change_seen = numbers;
        Ok(())
    }
    /// Whether the signature is the one the last run left: its numbers
    /// equal, and its objects `eq` the ones kept in a slot, which the
    /// collector updates as it moves them.
    pub(crate) fn window_change_unchanged(&mut self) -> Result<bool> {
        let (numbers, objects) = self.window_change_signature()?;
        if numbers != self.window_state.change_seen { return Ok(false); }
        let slot = self.known_slot(Known::ChangeSeen);
        Ok(matches!(self.object_if(self.var(slot)), Some(crate::data::Object::Vector(seen)) if *seen == objects))
    }

    /// What `window_change_record` keeps, for the run's gate: the selected
    /// frame, and each frame with its selected window and its windows'
    /// buffers, pixel boxes and what their body sizes also depend on (their
    /// parameters and fringes, whether their buffers show a mode or header
    /// line and where its pane header puts it, the frame's divider widths and
    /// pane header style, whether a window system is open, the faces' revision
    /// the frame's line and column, the device scale). The numbers, then the objects,
    /// compared by `eq`: a collection that moves them leaves it as it was.
    fn window_change_signature(&mut self) -> Result<(Vec<u64>, Vec<Value>)> {
        let mut numbers = vec![self.display_state.face_revision, u64::from(self.window_state.line), u64::from(self.window_state.column),
                               u64::from(self.ui.window_system_open())];
        let mut objects = vec![self.frame_value_peek()];
        let lines = [self.known_slot(Known::ModeLineFormat), self.known_slot(Known::HeaderLineFormat)];
        for frame in self.frames() {
            let Ok(f) = self.frame(frame) else { continue };
            numbers.extend([u64::from(f.native.device_scale.to_bits()), u64::from(f.dividers[0]), u64::from(f.dividers[1]), f.pane_header.style as u64, f.pane_header.header_line as u64]);
            objects.extend([frame, f.selected]);
            let mut pending = vec![f.root, f.minibuffer];
            while let Some(window) = pending.pop() {
                let (placement, Ok(w)) = (self.window_header_placement(window)? as u64, self.window(window)) else { continue };
                let buffer = w.buffer;
                numbers.extend([u64::from(w.x), u64::from(w.y), u64::from(w.width), u64::from(w.height),
                                u64::from(w.left_margin), u64::from(w.right_margin), w.parameters.len() as u64, placement]);
                numbers.extend(self.window_fringe_widths(window).unwrap_or_default().map(u64::from));
                objects.extend([window, buffer]);
                objects.extend(w.parameters.iter().flat_map(|&(k, v)| [k, v]));
                pending.extend(w.children.iter().copied());
                if buffer != Value::NIL {
                    for slot in lines {
                        let format = self.value_in_buffer(slot, buffer)?;
                        numbers.push(if format == Value::TRUE { 2 } else { u64::from(format != Value::NIL && format != Value::UNBOUND) });
                    }
                }
            }
        }
        Ok((numbers, objects))
    }
}
