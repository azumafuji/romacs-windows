//! The native host's view of the top-level frames ("roots"): each is one
//! native window, addressed by its frame id (`frame-id`). Read from the
//! frames themselves; nothing here is kept beside them.
use crate::{Result, Value, Vm};

/// A live top-level frame as its native window should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeRoot {
    /// Its frame id (`frame-id`), 1 for the initial frame.
    pub id: u64,
    /// Its native size in pixels.
    pub width: u32,
    pub height: u32,
    /// Whether it has a native window: shown or iconified.
    pub visible: bool,
    /// Whether that window is minimized (`frame-visible-p` says `icon`).
    pub iconified: bool,
    /// Whether it was last told it has the focus (`frame-focus-state`).
    pub focused: bool,
}

/// frame.el's `handle-focus-in` or `handle-focus-out`, through
/// `special-event-map`, as a host focus event runs them.
const FOCUS: &str = "(lambda (frame focused) (romacs--run-special-event (list (if focused 'focus-in 'focus-out) frame)))";

/// frame.el's `handle-delete-frame`, through `special-event-map`.
const CLOSE: &str = "(lambda (frame) (romacs--run-special-event (list 'delete-frame (list frame))))";

impl Vm {
    /// The selected frame's top-level frame's id, 1 before the frames exist.
    pub fn selected_root_id(&self) -> u64 {
        self.frame(self.selected_top_frame()).map_or(1, |f| f.id)
    }

    /// Match the selected root after a redisplay callback without walking the frame list.
    pub fn selected_root_matches(&self, id: u64, width: u32, height: u32) -> bool {
        self.frame(self.selected_top_frame()).is_ok_and(|f| f.live && f.id == id
            && f.native.width == width && f.native.height == height)
    }

    /// Whether more than one live top-level frame exists, hidden ones
    /// counted. Allocates nothing.
    pub fn has_multiple_roots(&self) -> bool {
        self.frame_list().filter(|&f| self.frame(f).is_ok_and(|f| f.live && f.parent == Value::NIL)).nth(1).is_some()
    }

    /// The bootstrap window is still the only native window Lisp wants.
    pub fn initial_root_only(&self) -> bool {
        let mut roots = self.frame_list().filter_map(|f| self.frame(f).ok())
            .filter(|f| f.live && f.parent == Value::NIL);
        roots.next().is_some_and(|f| f.id == 1 && f.visible && !f.iconified) && roots.next().is_none()
    }

    /// The size of an existing native root. Queued events can outlive it.
    pub fn root_size(&self, id: u64) -> Option<(u32, u32)> {
        let root = self.frame(self.frame_of_id(id).ok()?).ok()?;
        (root.live && root.parent == Value::NIL).then_some((root.native.width, root.native.height))
    }

    /// Only a close which could end the session takes priority over
    /// unread keys. A stale event has no authority over a live frame.
    pub fn last_visible_root(&mut self, id: u64) -> bool {
        self.root_of_id(id).is_ok_and(|root| matches!(self.other_frames(root, false), Ok(false)))
    }

    /// A mouse action on a frame's chrome acts in that frame.
    ///
    /// # Errors
    /// Returns an error if the root or its selected window is unavailable.
    pub fn select_root(&mut self, id: u64) -> Result<()> {
        let root = self.root_of_id(id)?;
        self.select_frame_value(root, true)
    }

    /// The live top-level frames, hidden ones included, newest first; none
    /// before the frames exist.
    pub fn native_roots(&mut self) -> Vec<NativeRoot> {
        let focus = self.intern("last-focus-update");
        self.top_frames().into_iter().filter_map(|f| self.frame(f).ok()).map(|f| NativeRoot {
            id: f.id,
            width: f.native.width,
            height: f.native.height,
            visible: f.visible || f.iconified,
            iconified: f.iconified,
            focused: f.parameters.iter().any(|&(k, v)| k == focus && v == Value::TRUE),
        }).collect()
    }

    /// The live top-level frame whose id is ID.
    pub(crate) fn root_of_id(&mut self, id: u64) -> Result<Value> {
        self.ensure_windows()?;
        let frame = self.frame_of_id(id)?;
        if self.frame(frame)?.parent != Value::NIL { return Err(format!("frame {id} is not a top-level frame")); }
        Ok(frame)
    }

    /// The native window of top-level frame ID gained (FOCUSED) or lost the
    /// focus: its focus event runs, which records `frame-focus-state`, runs
    /// the focus hooks and, gaining it, queues the frame's `switch-frame`.
    ///
    /// # Errors
    /// Returns an error for an invalid root or a failure of the focus handler.
    pub fn focus_root(&mut self, id: u64, focused: bool) -> Result<()> {
        let frame = self.root_of_id(id)?;
        let focused = if focused { Value::TRUE } else { Value::NIL };
        // REENTRY(call_prepared_source_raw, clean): its arguments are rooted by the call and not used after it
        self.call_prepared_source_raw(FOCUS, &[frame, focused]).map(drop)
    }

    /// The native window of top-level frame ID was closed. With another
    /// visible or iconified top-level frame, GNU's `(delete-frame (FRAME))`
    /// special event runs (`handle-delete-frame`) and the answer is true;
    /// with none it is false and nothing ran: the host ends the session,
    /// as closing its last window does.
    ///
    /// # Errors
    /// Returns an error for an invalid root or a failure of the delete handler.
    pub fn close_root(&mut self, id: u64) -> Result<bool> {
        let frame = self.root_of_id(id)?;
        if !self.other_frames(frame, false)? { return Ok(false); }
        // REENTRY(call_prepared_source_raw, clean): its argument is rooted by the call and not used after it
        self.call_prepared_source_raw(CLOSE, &[frame])?;
        Ok(true)
    }

    pub(crate) fn window_failure_event(&mut self, id: u64) -> Result<Value> {
        let frame = self.root_of_id(id)?;
        let kind = self.intern("romacs-window-failed");
        Ok(self.list_value(&[kind, frame]))
    }

    /// Offer the failed native window to the same special event as a read.
    ///
    /// # Errors
    /// Returns an error if the frame is gone or its recovery handler fails.
    pub fn window_failed(&mut self, id: u64) -> Result<()> {
        let event = self.window_failure_event(id)?;
        // REENTRY(call_prepared_source_raw, clean): only the rooted argument is live
        self.call_prepared_source_raw("(lambda (event) (romacs--run-special-event event))", &[event]).map(drop)
    }

    /// As in `gui_consider_frame_title`, count other native windows, even
    /// minimized ones. A child layer never changes its parent's title.
    pub(crate) fn prepare_title(&mut self, id: u64) {
        let other = self.frame_list().any(|frame| self.frame(frame).is_ok_and(|f| {
            f.id != id && f.live && f.parent == Value::NIL && (f.visible || f.iconified)
        }));
        self.forwarded.set_multiple_frames(other);
    }

    /// The title of FRAME in its selected window's buffer. Only the
    /// formatted string crosses to the native host.
    ///
    /// # Errors
    /// Returns an error if the frame is gone or its title cannot be formatted.
    pub fn frame_title_for(&mut self, frame: u64) -> Result<Option<String>> {
        let value = self.with_frame_selected(frame, |vm| {
            vm.prepare_title(frame);
            // Cache the form directly. A lambda wrapper expands the live
            // lambda macro and needs a fresh expansion on every redisplay.
            // REENTRY(eval_source_raw, clean): frame and buffer are rooted by with_frame_selected
            vm.eval_source_raw("(format-mode-line frame-title-format)")
        })?;
        Ok(self.str_view(value).and_then(|text| text.as_str()).map(str::to_owned))
    }

    /// Run CALL in the frame and buffer whose caption is being built.
    /// Even the selected root can have a background turn's buffer current.
    /// Like GNU's `update_tab_bar`, change no window point or input history.
    /// Restore the previous frame and buffer while they are still live.
    pub(crate) fn with_frame_selected(&mut self, frame: u64, call: impl FnOnce(&mut Vm) -> Result<Value>) -> Result<Value> {
        let target = self.frame_of_id(frame)?;
        let slot = self.known_slot(crate::known::Known::SelectedFrame);
        let (selected, current) = (self.var(slot), self.buffer_cell());
        let buffer = self.window(self.frame(target)?.selected)?.buffer;
        if selected == target && current == buffer { return call(self); }
        let saved = self.root_frame(&[selected, current]);
        self.set_var(slot, target);
        self.set_buffer_cell(buffer);
        let returned = call(self);
        let [selected, current] = self.release_frame(saved);
        if self.frame(selected).is_ok_and(|f| f.live) { self.set_var(slot, selected); }
        if self.buffer_state(current).is_ok_and(|state| state.live) { self.set_buffer_cell(current); }
        returned
    }
}
