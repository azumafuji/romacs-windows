//! The active cursor's place and its frame's focus. The cursor is drawn
//! where the frame puts it, the frame it arrives in: nothing here moves
//! it between frames. Blinking is Lisp's: GNU's blink-cursor-mode turns a
//! window's cursor off in the frame.

/// Where the active cursor stands: the IME's anchor and the chrome's.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CursorTarget {
    pub(super) window_id: i64,
    pub(super) x: f32,
    pub(super) y: f32,
    /// The width of the cell it stands on.
    pub(super) cell: f32,
    pub(super) height: f32,
    /// Which frame owns this cursor (0 = root frame, non-zero = child `frame_id`)
    pub(super) frame_id: u64,
}

impl CursorTarget {
    /// A cursor on the cell at X, Y, CELL by HEIGHT.
    pub(super) fn new(window_id: i64, (x, y, cell, height): (f32, f32, f32, f32), frame_id: u64) -> Self {
        Self { window_id, x, y, cell, height, frame_id }
    }
}

/// A frame window's active cursor and whether the frame has the focus,
/// which `romacs-cursor-look` shows as a lit or a ghosted cursor.
#[derive(Debug)]
pub(super) struct CursorState {
    target: Option<CursorTarget>,
    focused: bool,
}

impl Default for CursorState {
    fn default() -> Self {
        Self { target: None, focused: true }
    }
}

impl CursorState {
    /// Put the cursor at TARGET; whether it changed (needs redraw).
    pub(super) fn set_target(&mut self, target: CursorTarget) -> bool {
        let changed = self.target.as_ref() != Some(&target);
        self.target = Some(target);
        changed
    }

    pub(super) fn target_cloned(&self) -> Option<CursorTarget> {
        self.target.clone()
    }

    pub(super) fn clear_target(&mut self) {
        self.target = None;
    }

    /// Whether the frame has the focus as its cursor shows it.
    pub(super) fn focused(&self) -> bool {
        self.focused
    }

    /// The frame gained or lost the focus; whether that changed (needs
    /// redraw). A window made without the focus is told so as it appears.
    pub(super) fn set_focused(&mut self, focused: bool) -> bool {
        let changed = focused != self.focused;
        self.focused = focused;
        changed
    }
}

#[cfg(test)]
mod tests;
