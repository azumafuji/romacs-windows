//! Frame geometry and pane header parameters.
use super::Frame;
use romacs_core::window_geometry::{CellSize, Rect};

/// A top-level frame's native geometry, as its window and its last
/// layout left it. Unused on a child frame, whose size is its own.
#[derive(Clone, Copy, romacs_snapshot::Snapshot)]
pub(crate) struct TopGeometry {
    /// Device pixels per logical pixel on this root's current output.
    pub device_scale: f32,
    pub width: u32,
    pub height: u32,
    /// The mini-window's height in lines (xdisp.c `resize_mini_window`).
    pub mini_lines: u32,
    /// The pixels the last layout left below the root windows for the
    /// mini-window: none while a child frame hosts it.
    pub mini_reserved: u32,
    /// The text area at the last layout, tab bar included.
    pub text_area: [u32; 2],
    /// The pane headers' height as the host measured their row (0 before
    /// one did: a canonical line), one for every pane of the frame.
    pub header_height: u32,
}
impl Default for TopGeometry {
    fn default() -> Self {
        Self { device_scale: 1.0, width: 640, height: 480, mini_lines: 1, mini_reserved: 0, text_area: [640, 480], header_height: 0 }
    }
}

/// A child frame's placement and size request, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChildGeometry {
    pub left: i32,
    pub top: i32,
    /// The text area's size.
    pub width: u32,
    pub height: u32,
    pub border: u32,
}

impl Frame {
    /// Apply a child's text size, keeping at least one line and two columns.
    /// Fringes widen the text area (GNU `FRAME_TEXT_TO_PIXEL_WIDTH`). Its
    /// root window takes what the minibuffer leaves inside the border.
    pub(super) fn place_child(
        &mut self,
        request: ChildGeometry,
        cell: CellSize,
        [left, right]: [u32; 2],
        mini_height: u32,
    ) -> Rect {
        let width = request.width.max(2 * cell.column) + left + right;
        let height = request.height.max(cell.line).max(mini_height);
        let border = request.border;
        (self.left, self.top, self.border) = (request.left, request.top, border);
        (self.width, self.height) = (width + 2 * border, height + 2 * border);
        Rect::new(border, border + mini_height, width, height - mini_height)
    }

    /// Recover the text size before changing a fringe or moving the child.
    pub(super) fn child_geometry(&self, [left, right]: [u32; 2]) -> ChildGeometry {
        ChildGeometry {
            left: self.left,
            top: self.top,
            width: self.width - 2 * self.border - left - right,
            height: self.height - 2 * self.border,
            border: self.border,
        }
    }
}

impl ChildGeometry {
    /// The hosted minibuffer starts just inside the child's top border.
    pub(super) fn minibuffer_rect(self, (x, y): (i32, i32), width: u32, height: u32) -> Rect {
        let inset = |n: i32| u32::try_from(i64::from(n) + i64::from(self.border)).unwrap_or(0);
        Rect::new(inset(x), inset(y), width, height)
    }
}

/// How a root frame's panes show their pane headers, as its
/// `romacs-pane-header` parameter says: `pill` (the tab a rounded pill,
/// a hairline across the room before the right side), `strip` (a flat
/// strip, the focused pane's marked by an accent bar), else none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum PaneHeaderStyle { #[default] None, Pill, Strip }

impl PaneHeaderStyle {
    /// How its headers are drawn: as a strip in `Strip`, else as pills.
    pub(crate) fn shape(self) -> romacs_layout_input::HeaderShape {
        if self == Self::Strip { romacs_layout_input::HeaderShape::Strip } else { romacs_layout_input::HeaderShape::Pill }
    }
}

/// Where a root frame's pane headers put a buffer's `header-line-format`,
/// as its `romacs-pane-header-header-line` parameter says: `embed` (the
/// default) on the right of the pane's header, `below` as its own band
/// under it, `replace` in place of it, as GNU shows a header line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum PaneHeaderLineMode { #[default] Embed, Below, Replace }

/// A root frame's pane header parameters: their style
/// (`romacs-pane-header`) and where a header line goes
/// (`romacs-pane-header-header-line`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct PaneHeaderParams {
    pub style: PaneHeaderStyle,
    pub header_line: PaneHeaderLineMode,
}

impl PaneHeaderParams {
    /// These parameters with the one NAME names set from VALUE, a symbol's
    /// name (none for another value); None when NAME is neither.
    pub(crate) fn with(self, name: &str, value: Option<&str>) -> Option<Self> {
        Some(match name {
            "romacs-pane-header" => Self { style: match value { Some("pill") => PaneHeaderStyle::Pill, Some("strip") => PaneHeaderStyle::Strip, _ => PaneHeaderStyle::None }, ..self },
            "romacs-pane-header-header-line" => Self { header_line: match value { Some("below") => PaneHeaderLineMode::Below, Some("replace") => PaneHeaderLineMode::Replace, _ => PaneHeaderLineMode::Embed }, ..self },
            _ => return None,
        })
    }
}
