//! Window settings that move together when splitting, saving or restoring a view.

/// `set-window-fringes` permits either width to fall back to the frame.
/// A sibling inherits the widths and placement but not persistence.
#[derive(Clone, Copy, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct Fringes {
    pub(super) widths: [Option<u32>; 2],
    pub(crate) outside_margins: bool,
    pub(super) persistent: bool,
}

/// Horizontal scrolling can invalidate the last displayed end. A manual
/// scroll suspends automatic scrolling until point moves. A forced start
/// holds for one redisplay.
#[derive(Clone, Copy, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Viewport {
    pub(crate) hscroll: i64,
    pub(crate) min_hscroll: i64,
    pub(crate) suspended: bool,
    /// `window-end` without UPDATE returns the last distance from the
    /// buffer end even when that layout is stale.
    pub(crate) distance: usize,
    pub(crate) current: bool,
    pub(crate) force_start: bool,
}

impl Viewport {
    pub(crate) fn reset_hscroll(&mut self) {
        self.hscroll = 0;
        self.min_hscroll = 0;
        self.suspended = false;
    }

    pub(super) fn scroll_to(&mut self, columns: i64) {
        if self.hscroll != columns { self.current = false; }
        self.hscroll = columns;
        self.suspended = true;
    }

    pub(crate) fn change_buffer(&mut self) {
        self.distance = 0;
        self.current = false;
    }

    pub(super) fn set_start(&mut self, force: bool) {
        self.current = false;
        self.force_start |= force;
    }

    pub(super) fn record_end(&mut self, distance: usize) {
        self.distance = distance;
        self.current = true;
    }
}
