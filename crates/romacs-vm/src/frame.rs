//! Lisp identity and ownership for the initial display device and its
//! frames. No TTY is claimed: the initial terminal has no native TTY top
//! frame. A top-level frame is one the display shows in a window of its
//! own and owns its native geometry (`TopGeometry'); a child frame
//! (`parent-frame') is painted over its parent and never resizes its
//! windows (ledger/divergences VM2-CHILD-FRAME).
use crate::{data::Object, Result, Value, Vm};
use romacs_core::window_geometry::{CellSize, Rect};
pub(super) const SELECTED_FRAME: &str = "#:vm2-frame";
/// keyboard.c `internal_last_event_frame`.
const LAST_EVENT_FRAME: &str = "#:vm2-last-event-frame";
/// keyboard.c `unread_switch_frame`.
pub(crate) const UNREAD_SWITCH_FRAME: &str = "#:vm2-unread-switch-frame";
/// The fringe width a frame parameter of nil or a non-integer gives
/// (frame.c `gui_set_left_fringe`).
pub(crate) const DEFAULT_FRINGE: u32 = 8;
/// Live frames, newest first: GNU's `Vframe_list` (frame.c:1438).
pub(crate) const FRAME_LIST: &str = "#:vm2-frame-list";
mod geometry;
pub(super) use geometry::TopGeometry;
pub(crate) use geometry::{ChildGeometry, PaneHeaderLineMode, PaneHeaderParams, PaneHeaderStyle};
mod buffers;
mod roots; pub use roots::NativeRoot;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameVisibility { Visible, Hidden, Iconified }
/// The MINIFRAME argument to `next-frame` and `previous-frame`.
enum FrameFilter {
    Any,
    Visible,
    VisibleOrIconified,
    Window { window: Value, owner: Value },
}
#[expect(clippy::struct_excessive_bools, reason = "snapshots preserve separate live, visibility, iconification and minibuffer flags")]
#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: frame accessors
pub(super) struct Frame {
    pub root: Value,
    pub selected: Value,
    pub minibuffer: Value,
    pub terminal: Value,
    pub parameters: Vec<(Value, Value)>,
    pub live: bool,
    /// The display's identity for this frame: 1 for the initial frame.
    pub id: u64,
    /// The parent frame, nil for the top-level frame.
    pub parent: Value,
    /// A child frame's outer position in its parent's native area and its
    /// native size, in pixels. A top-level frame's size is its `native`.
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// GNU `FRAME_INTERNAL_BORDER_WIDTH`: the border a child frame draws
    /// (`child-frame-border-width`), or the top-level frame's
    /// `internal-border-width` around its text area (frame.h:1796).
    pub border: u32,
    pub visible: bool,
    /// Whether a top-level frame is iconified (`frame-visible-p' says
    /// `icon'): invisible, its window minimized.
    pub iconified: bool,
    /// Stacking among siblings: a higher one is drawn above a lower one.
    pub z: i64,
    /// GNU `f->focus_frame' (`redirect-frame-focus'), nil when unredirected.
    pub focus: Value,
    /// What the `alpha-background` setter last applied (frame.c:6098).
    pub alpha_background: f32,
    /// Whether this child frame hosts the minibuffer window
    /// (`romacs--host-minibuffer`): the window sits on the top edge of its
    /// text area and its root window takes the rest.
    pub hosts_minibuffer: bool,
    /// GNU `FRAME_LEFT_FRINGE_WIDTH` and `FRAME_RIGHT_FRINGE_WIDTH`: the
    /// pixels a window without its own fringe widths gives each fringe on
    /// a window-system frame, 8 until `left-fringe` or `right-fringe` sets
    /// them (frame.c `gui_set_left_fringe`).
    pub fringes: [u32; 2],
    /// GNU `FRAME_TAB_BAR_LINES`: the lines of the tab bar above the root
    /// window, as `tab-bar-lines` set them (pgtkfns.c `pgtk_set_tab_bar_lines`).
    pub tab_bar_lines: u32,
    /// GNU `FRAME_RIGHT_DIVIDER_WIDTH` and `FRAME_BOTTOM_DIVIDER_WIDTH`:
    /// the pixels `right-divider-width` and `bottom-divider-width` give
    /// the dividers between its windows (frame.c `gui_set_right_divider_width`).
    pub dividers: [u32; 2],
    /// How its panes show pane headers and header lines
    /// (`romacs-pane-header`, VM2-PANE-HEADER).
    pub pane_header: PaneHeaderParams,
    /// A top-level frame's native geometry.
    pub native: TopGeometry,
    /// Its own buffer order, its `buffer-list` parameters (`frame/buffers.rs`).
    pub buffers: buffers::FrameBuffers,
}
impl Frame {
    /// A live frame showing ROOT over MINIBUFFER on TERMINAL, a child of
    /// PARENT unless it is nil, and visible if it is: one place yet.
    fn new([root, minibuffer, terminal, parent]: [Value; 4], parameters: Vec<(Value, Value)>, id: u64, buffers: buffers::FrameBuffers) -> Self {
        Self {
            root, selected: root, minibuffer, terminal, parameters, live: true, id, parent, buffers,
            left: 0, top: 0, width: 0, height: 0, border: 0, visible: parent == Value::NIL, z: id.cast_signed(), focus: Value::NIL,
            alpha_background: 1.0, hosts_minibuffer: false, fringes: [DEFAULT_FRINGE; 2], tab_bar_lines: 0, dividers: [0; 2],
            pane_header: PaneHeaderParams::default(), native: TopGeometry::default(), iconified: false,
        }
    }
    fn parameter_non_nil(&self, key: Value) -> bool {
        self.parameters.iter().any(|&(k, v)| k == key && v != Value::NIL)
    }
    /// GNU `candidate_frame` includes a window a frame shares, owns or
    /// redirects focus to.
    fn accepts(&self, frame: Value, filter: &FrameFilter) -> bool {
        match *filter {
            FrameFilter::Any => true,
            FrameFilter::Visible => self.visible,
            FrameFilter::VisibleOrIconified => self.visible || self.iconified,
            FrameFilter::Window { window, owner } =>
                self.minibuffer == window || owner == frame || (self.focus != Value::NIL && owner == self.focus),
        }
    }
    pub fn visit_values(&mut self, f: &mut impl FnMut(&mut Value)) {
        for v in [&mut self.root, &mut self.selected, &mut self.minibuffer, &mut self.terminal, &mut self.parent,
                  &mut self.focus, &mut self.buffers.list, &mut self.buffers.buried] { f(v); }
        for (k, v) in &mut self.parameters { f(k); f(v); }
    }
    pub fn storage_bytes(&self) -> usize {
        size_of::<Self>() + self.parameters.capacity() * size_of::<(Value, Value)>()
    }
}
#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: terminal accessors
pub(super) struct Terminal {
    pub frame: Value,
    pub live: bool,
    /// Coding system names of `TERMINAL_TERMINAL_CODING` and
    /// `TERMINAL_KEYBOARD_CODING` (terminal.c `create_terminal` defaults).
    #[expect(clippy::struct_field_names, reason = "the snapshot distinguishes GNU terminal coding from keyboard coding")]
    pub terminal_coding: Value,
    pub keyboard_coding: Value,
    /// The parameter alist (terminal.c `param_alist`).
    pub params: Value,
}
impl Terminal {
    pub fn visit_values(&mut self, f: &mut impl FnMut(&mut Value)) {
        f(&mut self.frame); f(&mut self.terminal_coding); f(&mut self.keyboard_coding); f(&mut self.params);
    }
    pub fn storage_bytes(&self) -> usize { size_of_val(self) }
}
impl Vm {
    pub(super) fn frame_value_peek(&self) -> Value {
        self.known_slot_peek(crate::known::Known::SelectedFrame).map_or(Value::UNBOUND, |i| self.var(i))
    }
    /// The top-level frame FRAME is, or is a descendant of.
    pub(super) fn top_frame(&self, frame: Value) -> Value {
        self.frame_chain(frame).last().unwrap_or(frame)
    }
    /// The selected frame's top-level frame, unbound before
    /// `ensure_windows`.
    pub(super) fn selected_top_frame(&self) -> Value {
        let selected = self.frame_value_peek();
        if selected == Value::UNBOUND { selected } else { self.top_frame(selected) }
    }
    /// The live frame whose display identity is ID: what code that runs
    /// Lisp keeps across it, as a collection may move the frame.
    pub(super) fn frame_of_id(&self, id: u64) -> Result<Value> {
        self.frame_list().find(|&f| self.frame(f).is_ok_and(|f| f.id == id)).ok_or_else(|| format!("no live frame {id}"))
    }
    /// Top-level frame ROOT's native geometry.
    pub(super) fn top_geometry(&self, root: Value) -> Result<TopGeometry> {
        Ok(self.frame(root)?.native)
    }
    pub(super) fn top_geometry_mut(&mut self, root: Value) -> Result<&mut TopGeometry> {
        Ok(&mut self.frame_mut(root)?.native)
    }
    pub(super) fn selected_frame_value(&mut self) -> Result<Value> {
        self.ensure_windows()?;
        Ok(self.frame_value_peek())
    }
    pub(super) fn frame(&self, value: Value) -> Result<&Frame> {
        match self.object_if(value) {
            Some(Object::Frame(f)) => Ok(f),
            _ => Err("frame required".into()),
        }
    }
    /// Top-level frame ROOT's background opacity, as painting presents it.
    pub(crate) fn frame_background_alpha(&mut self, root: Value) -> Result<f32> {
        self.ensure_windows()?;
        Ok(self.frame(root)?.alpha_background)
    }
    pub(super) fn frame_mut(&mut self, value: Value) -> Result<&mut Frame> {
        match value.object_index_if().and_then(|index| self.objects.get_entry_mut(index)) {
            Some(Object::Frame(f)) => Ok(f),
            _ => Err("frame required".into()),
        }
    }
    /// Live frames, newest first.
    pub(super) fn frames(&self) -> Vec<Value> {
        self.frame_list().collect()
    }
    /// Live frames, newest first, read in place: no copy of the list.
    pub(super) fn frame_list(&self) -> impl Iterator<Item = Value> + '_ {
        self.list_prefix(self.frame_list_head())
    }
    pub(super) fn frame_list_head(&self) -> Value {
        self.known_slot_peek(crate::known::Known::FrameList).map_or(Value::NIL, |i| self.var(i))
    }
    fn set_frames(&mut self, frames: &[Value]) {
        let list = self.list_value(frames);
        let slot = self.known_slot(crate::known::Known::FrameList);
        self.set_var(slot, list);
    }
    /// FRAME's parent chain, nearest first.
    pub(super) fn frame_ancestors(&self, frame: Value) -> Vec<Value> {
        self.frame_chain(frame).skip(1).collect()
    }
    /// FRAME, then its parent chain, nearest first.
    fn frame_chain(&self, frame: Value) -> impl Iterator<Item = Value> + '_ {
        std::iter::successors(Some(frame), |&f| self.frame(f).ok().map(|f| f.parent).filter(|&parent| parent != Value::NIL))
    }
    pub(super) fn allocate_initial_frame(&mut self, root: Value, minibuffer: Value) -> Result<()> {
        let (undecided, no_conversion) = (self.intern("undecided"), self.intern("no-conversion"));
        let terminal = self.allocate_object(Object::Terminal(Box::new(Terminal {
            frame: Value::NIL, live: true, terminal_coding: undecided, keyboard_coding: no_conversion, params: Value::NIL,
        })));
        // make_initial_frame (frame.c:1441) names the initial frame F1.
        let name = (self.intern("name"), self.make_lisp_string(b"F1".to_vec(), false));
        let buffers = { let shown = self.window(root)?.buffer; self.frame_buffers_showing(shown) };
        let frame = self.allocate_object(Object::Frame(Box::new(Frame { z: 0, ..Frame::new([root, minibuffer, terminal, Value::NIL], vec![name], 1, buffers) })));
        let Object::Terminal(t) = self.object_mut(terminal)? else { unreachable!() };
        t.frame = frame;
        let slot = self.known_slot(crate::known::Known::SelectedFrame);
        self.set_var(slot, frame);
        let slot = self.slot("#:vm2-last-nonminibuffer-frame");
        self.set_var(slot, frame);
        self.set_frames(&[frame]);
        self.window_mut(root)?.frame = frame;
        self.window_mut(minibuffer)?.frame = frame;
        Ok(())
    }
    /// A new invisible child frame of PARENT showing BUFFER in one window,
    /// sharing PARENT's minibuffer window (pgtkfns.c x-create-frame with a
    /// `parent-frame`); PARAMETERS are stored as given, newest first.
    pub(super) fn allocate_child_frame(&mut self, parent: Value, buffer: Value, geometry: ChildGeometry,
                                       parameters: Vec<(Value, Value)>) -> Result<Value> {
        self.ensure_windows()?;
        let parent_frame = self.frame(parent)?;
        let (minibuffer, terminal) = (parent_frame.minibuffer, parent_frame.terminal);
        let root = self.allocate_window_showing(buffer)?;
        let frame = self.install_frame([root, minibuffer, terminal, parent], buffer, parameters, false)?;
        self.set_child_geometry(frame, geometry)?;
        Ok(frame)
    }
    /// A new visible top-level frame on the selected frame's terminal
    /// showing BUFFER in its one window, over a mini-window of its own or
    /// MINI, another frame's it borrows (frame.c `make_frame`,
    /// `make_frame_without_minibuffer`); PARAMETERS stored as given, newest
    /// first. Its geometry is set by the caller.
    pub(super) fn allocate_top_frame(&mut self, buffer: Value, mini: Option<Value>,
                                     parameters: Vec<(Value, Value)>) -> Result<Value> {
        self.ensure_windows()?;
        let terminal = self.frame(self.selected_top_frame())?.terminal;
        let root = self.allocate_window_showing(buffer)?;
        let minibuffer = if let Some(window) = mini { window } else {
            // make_frame: the mini-window shows the first minibuffer.
            let name = " *Minibuf-0*";
            let buffer = self.named_buffer(name).map_or_else(|| self.create_named_buffer(name, false), Ok)?;
            let window = self.allocate_window(buffer)?;
            self.window_mut(window)?.mini = true;
            window
        };
        let frame = self.install_frame([root, minibuffer, terminal, Value::NIL], buffer, parameters, mini.is_none())?;
        self.display_state.invalidate();
        Ok(frame)
    }
    fn install_frame(&mut self, parts: [Value; 4], buffer: Value, parameters: Vec<(Value, Value)>, own_mini: bool) -> Result<Value> {
        self.window_state.next_frame += 1;
        let id = self.window_state.next_frame;
        let buffers = self.frame_buffers_showing(buffer);
        let frame = self.allocate_object(Object::Frame(Box::new(Frame::new(parts, parameters, id, buffers))));
        let [root, minibuffer, ..] = parts;
        self.window_mut(root)?.frame = frame;
        if own_mini { self.window_mut(minibuffer)?.frame = frame; }
        let mut frames = self.frames();
        frames.insert(0, frame);
        self.set_frames(&frames);
        Ok(frame)
    }
    /// keyboard.c `internal_last_event_frame`: the frame the last input
    /// event came from, nil before any.
    pub(crate) fn last_event_frame(&self) -> Value {
        self.names.get(LAST_EVENT_FRAME).map(|&i| self.var(i)).filter(|&v| v != Value::UNBOUND).unwrap_or(Value::NIL)
    }
    /// Forget the last event's frame (`internal_last_event_frame` nil), so the
    /// next event names its frame anew; `last-event-frame` keeps it.
    fn forget_last_event_frame(&mut self) {
        let slot = self.slot(LAST_EVENT_FRAME);
        self.set_var(slot, Value::NIL);
    }
    /// Note FRAME as the last event's, and `last-event-frame` with it.
    fn set_last_event_frame(&mut self, frame: Value) {
        for name in [LAST_EVENT_FRAME, "last-event-frame"] {
            let slot = self.slot(name);
            self.set_var(slot, frame);
        }
    }
    /// keyboard.c `make_lispy_switch_frame`: `(switch-frame FRAME)`.
    fn switch_frame_event(&mut self, frame: Value) -> Value {
        let head = self.intern("switch-frame");
        self.list_value(&[head, frame])
    }
    /// A native window supplies input for its selected child, too. Record
    /// the source in `last-event-frame`, but keep that child selected even
    /// when a focus change replaces an unread switch.
    fn record_event_frame(&mut self, source: Value, redirect: Option<Value>, replace: bool) -> Option<Value> {
        let frame = redirect.unwrap_or(source);
        let changed = frame != self.last_event_frame();
        self.set_last_event_frame(frame);
        if !changed && !replace { return None; }
        let selected = self.frame_value_peek();
        let target = if redirect.is_none() && frame == self.selected_top_frame() { selected } else { frame };
        (replace || target != selected).then(|| self.switch_frame_event(target))
    }
    /// `kbd_buffer_get_event`: apply `redirect-frame-focus` before the key.
    pub(crate) fn note_event_frame(&mut self, id: u64) -> Option<Value> {
        let frame = self.frame_of_id(id).ok()?;
        let focus = self.frame(frame).map_or(Value::NIL, |f| f.focus);
        let redirect = (focus != Value::NIL && self.frame(focus).is_ok_and(|f| f.live)).then_some(focus);
        self.record_event_frame(frame, redirect, false)
    }
    /// keyboard.c `Finternal_handle_focus_in`: replace any unread switch.
    pub(crate) fn handle_focus_in(&mut self, frame: Value) {
        let slot = self.slot(UNREAD_SWITCH_FRAME);
        if let Some(event) = self.record_event_frame(frame, None, self.unread_switch_frame_waits_at(slot)) {
            self.set_var(slot, event);
        }
    }
    /// `read_char`'s `unread_switch_frame`, taken: the `switch-frame` event a
    /// focus change or a delayed key sequence left, else nil.
    pub(crate) fn take_unread_switch_frame(&mut self) -> Value {
        let slot = self.slot(UNREAD_SWITCH_FRAME);
        match self.replace_var(slot, Value::NIL) { Value::UNBOUND => Value::NIL, event => event }
    }
    /// Whether a `switch-frame` waits in `unread_switch_frame`, SLOT its
    /// variable's (`UNREAD_SWITCH_FRAME`, resolved once by the caller).
    pub(crate) fn unread_switch_frame_waits_at(&self, slot: usize) -> bool {
        !matches!(self.var(slot), Value::NIL | Value::UNBOUND)
    }
    /// `read_key_sequence`'s `delayed_switch_frame` at its end: EVENT is
    /// read next.
    pub(crate) fn set_unread_switch_frame(&mut self, event: Value) {
        let slot = self.slot(UNREAD_SWITCH_FRAME);
        self.set_var(slot, event);
    }
    /// frame.el `frame-use-time': the highest `window-use-time' of any
    /// window in FRAME's window tree, 0 for none.
    pub(crate) fn frame_use_time(&self, frame: Value) -> u64 {
        let mut leaves = vec![];
        let root = self.frame(frame).map_or(Value::NIL, |f| f.root);
        if self.window_leaves(root, &mut leaves).is_err() { return 0; }
        leaves.into_iter().filter_map(|w| self.window(w).ok().map(|w| w.use_time)).max().unwrap_or(0)
    }
    /// Live top-level frames, newest first.
    fn live_top_frames(&self) -> impl Iterator<Item = Value> + '_ {
        self.frame_list().filter(|&f| self.frame(f).is_ok_and(|f| f.live && f.parent == Value::NIL))
    }
    pub(crate) fn top_frames(&self) -> Vec<Value> { self.live_top_frames().collect() }
    /// frame.c `other_frames`: whether a top-level frame other than FRAME,
    /// without a `delete-before` parameter, is visible or iconified, or
    /// with FORCE exists at all: what lets FRAME be deleted. Child frames
    /// count for nothing.
    pub(super) fn other_frames(&mut self, frame: Value, force: bool) -> Result<bool> {
        let delete_before = self.intern("delete-before");
        for other in self.live_top_frames() {
            if other == frame { continue; }
            let candidate = self.frame(other)?;
            if !candidate.parameter_non_nil(delete_before) && (candidate.visible || candidate.iconified || force) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// After delete-frame's checks and hooks, retire descendants first.
    /// A child hands selection to its parent and returns a hosted minibuffer.
    /// A top-level frame already gave up selection and loses its own mini-window.
    fn retire_frame(&mut self, frame: Value) -> Result<()> {
        let target = self.frame(frame)?;
        if !target.live { return Ok(()); }
        let parent = target.parent;
        let top_level = parent == Value::NIL;
        if !top_level && target.hosts_minibuffer {
            self.host_minibuffer(self.top_frame(frame), None)?;
        }
        let children: Vec<_> = self.frame_list().filter(|&f| self.frame(f).is_ok_and(|f| f.parent == frame)).collect();
        for child in children { self.retire_frame(child)?; }
        if !top_level && self.frame_value_peek() == frame {
            self.select_frame_value(parent, false)?;
        }
        let target = self.frame(frame)?;
        let (root, minibuffer) = (target.root, target.minibuffer);
        self.retire_window(root)?;
        if top_level && self.window(minibuffer).is_ok_and(|w| w.frame == frame) {
            self.retire_window(minibuffer)?;
        }
        let f = self.frame_mut(frame)?;
        (f.live, f.visible) = (false, false);
        if top_level { f.iconified = false; }
        (f.root, f.selected, f.buffers) = (Value::NIL, Value::NIL, buffers::FrameBuffers::NONE);
        let frames: Vec<_> = self.frame_list().filter(|&f| f != frame).collect();
        self.set_frames(&frames);
        if top_level { self.display_state.frame_deleted(); } else { self.display_state.invalidate(); }
        Ok(())
    }
    /// Lay out only this child's windows. A hosted minibuffer belongs
    /// to the top-level frame, so its rectangle uses that frame's origin.
    pub(super) fn set_child_geometry(&mut self, frame: Value, request: ChildGeometry) -> Result<()> {
        let cell = CellSize { line: self.window_state.line.max(1), column: self.window_state.column.max(1) };
        let host = if self.frame(frame)?.hosts_minibuffer {
            let top = self.frame(self.top_frame(frame))?;
            Some((top.minibuffer, top.native.mini_lines.max(1) * cell.line))
        } else { None };
        let fringes = self.frame_fringes(frame)?;
        let child = self.frame_mut(frame)?;
        let area = child.place_child(request, cell, fringes, host.map_or(0, |(_, height)| height));
        let root = child.root;
        let mut geometry = vec![];
        if area.height >= cell.line {
            self.plan_window_geometry(root, area, (0, 0), cell, &mut geometry)?;
        } else if self.window(root)?.live() {
            geometry.push((root, Rect { height: 0, ..area }));
        } else {
            return Err("a split child frame cannot give the minibuffer all its lines".into());
        }
        if let Some((mini, height)) = host {
            let rect = request.minibuffer_rect(self.frame_origin(frame)?, area.width, height);
            geometry.push((mini, rect));
        }
        self.apply_window_geometry(geometry)?;
        self.display_state.invalidate();
        Ok(())
    }
    /// FRAME's fringe widths, none on a frame without a window system
    /// (`fringes_shown`).
    pub(crate) fn frame_fringes(&self, frame: Value) -> Result<[u32; 2]> {
        Ok(if self.fringes_shown() { self.frame(frame)?.fringes } else { [0, 0] })
    }
    /// A child frame's geometry request as it stands.
    pub(super) fn child_geometry(&self, frame: Value) -> Result<ChildGeometry> {
        Ok(self.frame(frame)?.child_geometry(self.frame_fringes(frame)?))
    }
    /// FRAME's native size in pixels.
    pub(super) fn frame_native(&self, frame: Value) -> Result<(u32, u32)> {
        let f = self.frame(frame)?;
        Ok(if f.parent == Value::NIL { (f.native.width, f.native.height) } else { (f.width, f.height) })
    }
    /// Select FRAME and its selected window (frame.c `do_switch_frame`).
    pub(super) fn select_frame_value(&mut self, frame: Value, record: bool) -> Result<()> {
        let previous = self.frame_value_peek();
        let window = self.frame(frame)?.selected;
        self.select_window_value(window, record)?;
        // do_switch_frame: the next event makes a `switch-frame' to the
        // frame it comes from, so typing selecting a frame (`(select-window
        // (frame-root-window (make-frame)))') did not follow still reaches
        // the frame typed in; selecting an ancestor of the frame before
        // keeps it, as typing in a child frame is its root's.
        if !self.frame_chain(previous).any(|f| f == frame) {
            self.forget_last_event_frame();
        }
        // do_switch_frame: no frame here is minibuffer-only.
        let slot = self.slot("#:vm2-last-nonminibuffer-frame");
        self.set_var(slot, frame);
        Ok(())
    }
    /// Whether FRAME shows: it and its ancestors are live and visible.
    pub(super) fn frame_shown(&self, frame: Value) -> bool {
        self.frame_chain(frame).all(|f| self.frame(f).is_ok_and(|f| f.visible && f.live))
    }
    /// FRAME's outer position in the top-level frame.
    pub(super) fn frame_origin(&self, frame: Value) -> Result<(i32, i32)> {
        self.frame_chain(frame).try_fold((0, 0), |(x, y), f| self.frame(f).map(|f| (x + f.left, y + f.top)))
    }
    /// Top-level frame ROOT's live descendants in stacking order, lowest
    /// first: a frame's children above it, siblings by creation unless
    /// raised or lowered. GNU leaves stacking to the window manager;
    /// `z-group` is not read.
    pub(crate) fn child_frames_bottom_up(&self, root: Value) -> Vec<Value> {
        let mut frames: Vec<Value> = self.frame_list()
            .filter(|&f| f != root && self.frame(f).is_ok_and(|f| f.live) && self.top_frame(f) == root).collect();
        self.stack(&mut frames);
        frames
    }
    /// Those of `child_frames_bottom_up` that show (`frame_shown`), in
    /// that order: what a frame snapshot of ROOT paints over its windows.
    /// OUT gets them, emptied first: a caller that keeps OUT allocates
    /// nothing once it has held the most frames shown.
    pub(crate) fn shown_child_frames(&self, root: Value, out: &mut Vec<Value>) {
        out.clear();
        out.extend(self.frame_list().filter(|&f| f != root && self.frame_shown(f) && self.top_frame(f) == root));
        self.stack(out);
    }
    /// FRAMES, child frames, lowest first. A stable sort of up to 20
    /// frames sorts in place.
    fn stack(&self, frames: &mut [Value]) {
        frames.sort_by_key(|&f| (self.frame_chain(f).count(), self.frame(f).map_or(0, |f| f.z)));
    }
    /// The live child frame of top-level frame ROOT hosting its
    /// minibuffer window.
    pub(crate) fn minibuffer_host(&self, root: Value) -> Option<Value> {
        self.frame_list().find(|&f| self.frame(f).is_ok_and(|x| x.live && x.hosts_minibuffer) && self.top_frame(f) == root)
    }
    /// Let child frame HOST of top-level frame ROOT show ROOT's minibuffer
    /// window on its top edge, or with None give the window back its line
    /// at ROOT's bottom. Either way ROOT's windows are laid out again: a
    /// hosted minibuffer takes none of their lines.
    pub(super) fn host_minibuffer(&mut self, root: Value, host: Option<Value>) -> Result<()> {
        let old = self.minibuffer_host(root);
        if old == host { return Ok(()); }
        if let Some(frame) = old { self.frame_mut(frame)?.hosts_minibuffer = false; }
        if let Some(frame) = host { self.frame_mut(frame)?.hosts_minibuffer = true; }
        for frame in old.into_iter().chain(host) {
            let geometry = self.child_geometry(frame)?;
            self.set_child_geometry(frame, geometry)?;
        }
        self.relayout_top_frame(root)?;
        self.display_state.invalidate();
        Ok(())
    }
    /// Keep a hosting FRAME's top in place as the minibuffer window's lines
    /// change: the frame grows or shrinks by the difference downward.
    pub(super) fn refit_minibuffer_host(&mut self, frame: Value) -> Result<()> {
        let top = self.top_frame(frame);
        let line = self.window_state.line.max(1);
        let wanted = i64::from(self.top_geometry(top)?.mini_lines.max(1) * line);
        let delta = wanted - i64::from(self.window(self.frame(top)?.minibuffer)?.height);
        let mut geometry = self.child_geometry(frame)?;
        geometry.height = u32::try_from(i64::from(geometry.height) + delta).unwrap_or(0);
        self.set_child_geometry(frame, geometry)
    }
}
type Out = std::result::Result<Value, crate::prim::Fault>;
use crate::prim::Fault;
fn internal(e: String) -> Fault { Fault::Error(e) }
/// The frame surface `prims/frame.rs` declares beyond window.rs's: child
/// frames (GNU frame.c and pgtkfns.c x-create-frame).
impl crate::window::Windows<'_> {
    /// `Finternal_handle_focus_in` for FRAME (frame.rs `Vm::handle_focus_in`).
    pub(crate) fn handle_focus_in(&mut self, frame: Value) { self.vm.handle_focus_in(frame) }
    pub(crate) fn take_unread_switch_frame(&mut self) -> Value { self.vm.take_unread_switch_frame() }
    pub(crate) fn unread_switch_frame_pending(&mut self) -> bool {
        let slot = self.vm.slot(UNREAD_SWITCH_FRAME);
        self.vm.unread_switch_frame_waits_at(slot)
    }
    pub(crate) fn set_unread_switch_frame(&mut self, event: Value) { self.vm.set_unread_switch_frame(event) }
    /// Whether the host shows top-level frames beyond the first.
    pub(crate) fn host_top_level_frames(&mut self) -> bool {
        self.vm.ui.top_level_frames()
    }
    /// The selected frame's top-level frame.
    pub(crate) fn selected_top_frame(&mut self) -> Value {
        self.vm.selected_top_frame()
    }
    /// Whether frames show fringes (`Vm::fringes_shown`).
    pub(crate) fn fringes_shown(&self) -> bool {
        self.vm.fringes_shown()
    }
    /// FRAME's display identity (`frame-id`).
    pub(crate) fn frame_display_id(&mut self, frame: Value) -> std::result::Result<u64, Fault> {
        Ok(self.vm.frame(frame).map_err(internal)?.id)
    }
    /// The frame window V is on.
    pub(crate) fn window_frame_of(&mut self, v: Value) -> Out {
        Ok(self.vm.window(v).map_err(internal)?.frame)
    }
    /// Whether V is a live minibuffer window.
    pub(crate) fn is_minibuffer_window(&self, v: Value) -> bool {
        self.vm.window(v).is_ok_and(|w| w.mini && w.live())
    }
    /// The minibuffer window a frame made with `(minibuffer . nil)' uses
    /// (make_frame_without_minibuffer): `default-minibuffer-frame''s when
    /// it is a live frame with one of its own, else the selected frame's.
    pub(crate) fn default_minibuffer_window(&mut self) -> Out {
        let slot = self.vm.slot("default-minibuffer-frame");
        let named = self.vm.variable_value(slot).map_err(internal)?;
        if let Ok(f) = self.vm.frame(named) && f.live && self.vm.owns_minibuffer(named) == Ok(true) {
            return Ok(f.minibuffer);
        }
        Ok(self.vm.frame(self.vm.frame_value_peek()).map_err(internal)?.minibuffer)
    }
    /// GNU `make_frame` starts with the current buffer unless it is a minibuffer.
    fn initial_frame_buffer(&self) -> Value {
        let current = self.vm.buffer_cell();
        if self.vm.minibuffer_window_buffer() == Some(current) {
            self.vm.named_buffer("*scratch*").unwrap_or(current)
        } else { current }
    }
    /// A top-level frame with MINI or its own mini-window, laid out at
    /// the selected frame's size until the caller sizes it.
    pub(crate) fn create_top_frame(&mut self, mini: Option<Value>, parameters: Vec<(Value, Value)>) -> Out {
        let frame = self.vm.allocate_top_frame(self.initial_frame_buffer(), mini, parameters).map_err(internal)?;
        self.vm.relayout_top_frame(frame).map_err(internal)?;
        Ok(frame)
    }
    /// Size top-level FRAME for a text area WIDTH by HEIGHT pixels: its
    /// native size adds its fringes, tab bar and internal border.
    pub(crate) fn size_top_frame(&mut self, frame: Value, width: u32, height: u32) -> std::result::Result<(), Fault> {
        let (line, column) = (self.vm.window_state.line.max(1), self.vm.window_state.column.max(1));
        let [left, right] = self.vm.frame_fringes(frame).map_err(internal)?;
        let border = 2 * self.vm.host_border(frame);
        let tab_bar = self.vm.tab_bar_lines(frame) * line;
        let native = (width.max(2 * column) + left + right + border, height.max(2 * line) + tab_bar + border);
        self.vm.set_top_frame_geometry(frame, native.0, native.1, line, column).map_err(internal)
    }
    /// Only a host managing its own top-level windows can hide or iconify them.
    pub(crate) fn set_top_frame_visibility(&mut self, frame: Value, state: FrameVisibility) -> std::result::Result<(), Fault> {
        if !self.vm.ui.window_system_open() || !self.vm.ui.top_level_frames() { return Ok(()); }
        let f = self.vm.frame_mut(frame).map_err(internal)?;
        let (visible, iconified) = (state == FrameVisibility::Visible, state == FrameVisibility::Iconified);
        if (f.visible, f.iconified) != (visible, iconified) {
            (f.visible, f.iconified) = (visible, iconified);
            self.vm.display_state.invalidate();
        }
        if visible { Ok(()) } else { self.leave_hidden_top_frame(frame) }
    }
    /// Whether top-level FRAME is iconified.
    pub(crate) fn frame_iconified(&mut self, frame: Value) -> std::result::Result<bool, Fault> {
        let frame = self.decode_live_frame(frame)?;
        Ok(self.vm.frame(frame).map_err(internal)?.iconified)
    }
    /// frame.c `other_frames` for FRAME.
    pub(crate) fn other_frames(&mut self, frame: Value, force: bool) -> std::result::Result<bool, Fault> {
        self.vm.other_frames(frame, force).map_err(internal)
    }
    /// `next-frame' (BACKWARD, `previous-frame') from FRAME, nil for the
    /// selected one, with MINIFRAME (frame.c:2415).
    pub(crate) fn next_frame(&mut self, frame: Value, miniframe: Value, backward: bool) -> Out {
        let frame = self.decode_live_frame(frame)?;
        let mut frames = self.vm.frames();
        if frames.iter().all(|&f| f == frame) { return Ok(frame); }
        if backward { frames.reverse(); }
        let no_other = self.vm.intern("no-other-frame");
        let filter = if miniframe == self.vm.intern("visible") {
            FrameFilter::Visible
        } else if miniframe.integer_value() == Some(0) {
            FrameFilter::VisibleOrIconified
        } else if let Some(Object::Window(w)) = self.vm.object_if(miniframe) {
            FrameFilter::Window { window: miniframe, owner: w.frame }
        } else { FrameFilter::Any };
        let (mut passed, mut first) = (false, None);
        for id in frames {
            if id == frame { passed = true; continue; }
            let candidate = self.vm.frame(id).map_err(internal)?;
            if candidate.parameter_non_nil(no_other) || !candidate.accepts(id, &filter) { continue; }
            if passed { return Ok(id); }
            first.get_or_insert(id);
        }
        Ok(first.unwrap_or(frame))
    }
    /// A surrogate minibuffer cannot be deleted while another frame
    /// outside its subtree uses its minibuffer window.
    pub(crate) fn minibuffer_borrower(&self, frame: Value) -> Option<Value> {
        self.vm.frame_list().find(|&f| {
            !self.vm.frame_chain(f).any(|ancestor| ancestor == frame)
                && self.vm.frame(f).ok().and_then(|x| self.vm.window(x.minibuffer).ok()).is_some_and(|w| w.frame == frame)
        })
    }
    /// The frame that takes the selection from top-level FRAME, about to
    /// go (frame.c `delete_frame`): with MRU the most recently used other
    /// visible frame (frame.el `get-mru-frame`, by `frame-use-time`), else
    /// the first other visible top-level frame, else any other.
    pub(crate) fn successor_frame(&mut self, frame: Value, mru: bool) -> Out {
        let vm = &*self.vm;
        let usable = |f: Value| f != frame && vm.top_frame(f) != frame && vm.frame(f).is_ok_and(|x| x.live && x.visible);
        if mru && let Some(latest) = vm.frame_list().filter(|&f| usable(f)).max_by_key(|&f| vm.frame_use_time(f)) {
            return Ok(latest);
        }
        let mut others = vm.live_top_frames().filter(|&f| f != frame).peekable();
        let first = others.peek().copied();
        others.find(|&f| usable(f)).or(first).ok_or_else(|| Fault::Error("Attempt to delete the only frame".into()))
    }
    /// Delete top-level FRAME, no longer selected, and its descendants;
    /// `last-nonminibuffer-frame` leaves it for the selected frame.
    pub(crate) fn delete_top_frame(&mut self, frame: Value) -> std::result::Result<(), Fault> {
        self.vm.retire_frame(frame).map_err(internal)?;
        let slot = self.vm.slot("#:vm2-last-nonminibuffer-frame");
        if self.vm.frame(self.vm.var(slot)).map_or(true, |f| !f.live) {
            self.vm.set_var(slot, self.vm.frame_value_peek());
        }
        Ok(())
    }
    /// Ask the host to focus top-level FRAME's window (`x-focus-frame`).
    pub(crate) fn focus_frame(&mut self, frame: Value) -> std::result::Result<(), Fault> {
        let frame = self.decode_live_frame(frame)?;
        let top = self.vm.top_frame(frame);
        let id = self.vm.frame(top).map_err(internal)?.id;
        self.vm.ui.with_input(|host| host.focus_frame(id));
        Ok(())
    }
    /// A live child frame, or GNU's error for the top-level frame CALLER cannot
    /// change.
    fn child(&mut self, frame: Value) -> std::result::Result<Option<Value>, Fault> {
        let frame = self.decode_live_frame(frame)?;
        Ok((self.vm.frame(frame).map_err(internal)?.parent != Value::NIL).then_some(frame))
    }
    pub(crate) fn create_child_frame(&mut self, parent: Value, geometry: ChildGeometry, parameters: Vec<(Value, Value)>) -> Out {
        let parent = self.decode_live_frame(parent)?;
        self.vm.allocate_child_frame(parent, self.initial_frame_buffer(), geometry, parameters).map_err(internal)
    }
    pub(crate) fn frame_minibuffer_window(&mut self, frame: Value) -> Out {
        let frame = self.decode_live_frame(frame)?;
        Ok(self.vm.frame(frame).map_err(internal)?.minibuffer)
    }
    pub(crate) fn frame_parent(&mut self, frame: Value) -> Out {
        let frame = self.decode_live_frame(frame)?;
        Ok(self.vm.frame(frame).map_err(internal)?.parent)
    }
    pub(crate) fn frame_ancestor_p(&mut self, ancestor: Value, descendant: Value) -> Out {
        let (a, d) = (self.decode_live_frame(ancestor)?, self.decode_live_frame(descendant)?);
        Ok(Value::from_bool(self.vm.frame_chain(d).skip(1).any(|f| f == a)))
    }
    /// A child frame's geometry, nil for the top-level frame.
    pub(crate) fn child_geometry(&mut self, frame: Value) -> std::result::Result<Option<ChildGeometry>, Fault> {
        self.child(frame)?.map(|f| self.vm.child_geometry(f)).transpose().map_err(internal)
    }
    /// Place or size child FRAME; the top-level frame's geometry is the host
    /// window's, which Lisp does not change.
    pub(crate) fn set_child_geometry(&mut self, frame: Value, geometry: ChildGeometry) -> std::result::Result<(), Fault> {
        if let Some(frame) = self.child(frame)? {
            self.vm.set_child_geometry(frame, geometry).map_err(internal)?;
        }
        Ok(())
    }
    pub(crate) fn frame_visible(&mut self, frame: Value) -> std::result::Result<bool, Fault> {
        let frame = self.decode_live_frame(frame)?;
        Ok(self.vm.frame(frame).map_err(internal)?.visible)
    }
    /// Show or hide child FRAME, a hidden one keeping no selection
    /// (`leave_hidden_frame`); the top-level frame stays visible (VM2-FRAME-VIS).
    pub(crate) fn set_frame_visible(&mut self, frame: Value, visible: bool) -> std::result::Result<(), Fault> {
        let Some(frame) = self.child(frame)? else { return Ok(()) };
        let f = self.vm.frame_mut(frame).map_err(internal)?;
        if f.visible != visible {
            f.visible = visible;
            self.vm.display_state.invalidate();
        }
        if visible { Ok(()) } else { self.leave_hidden_frame(frame) }
    }
    /// frame.c:3652: the visible frames, oldest first.
    pub(crate) fn visible_frames(&mut self) -> Out {
        self.decode_live_frame(Value::NIL)?;
        let frames: Vec<Value> = self.vm.frames().into_iter().rev().filter(|&f| self.vm.frame(f).is_ok_and(|f| f.visible)).collect();
        Ok(self.vm.list_value(&frames))
    }
    /// Raise (or lower) child FRAME above (below) its siblings.
    pub(crate) fn restack(&mut self, frame: Value, raise: bool) -> std::result::Result<(), Fault> {
        let Some(frame) = self.child(frame)? else { return Ok(()) };
        self.vm.window_state.next_frame += 1;
        let z = self.vm.window_state.next_frame.cast_signed();
        self.vm.frame_mut(frame).map_err(internal)?.z = if raise { z } else { -z };
        self.vm.display_state.invalidate();
        Ok(())
    }
    pub(crate) fn redirect_frame_focus(&mut self, frame: Value, focus: Value) -> Out {
        let frame = self.decode_live_frame(frame)?;
        if focus != Value::NIL && self.vm.frame(focus).is_err() { return Err(Fault::Wrong("framep", focus)); }
        self.vm.frame_mut(frame).map_err(internal)?.focus = focus;
        Ok(Value::NIL)
    }
    pub(crate) fn frame_focus(&mut self, frame: Value) -> Out {
        let frame = self.decode_live_frame(frame)?;
        Ok(self.vm.frame(frame).map_err(internal)?.focus)
    }
    /// `romacs--host-minibuffer`: child FRAME shows the minibuffer window
    /// on the top edge of its text area, or with FRAME nil the window
    /// returns to its line at the frame's bottom.
    pub(crate) fn host_minibuffer(&mut self, frame: Value) -> Out {
        let host = if frame == Value::NIL { None } else {
            Some(self.child(frame)?.ok_or_else(|| Fault::Error("Only a child frame hosts the minibuffer window".into()))?)
        };
        let root = match host { Some(host) => self.vm.top_frame(host), None => self.vm.selected_top_frame() };
        self.vm.host_minibuffer(root, host).map_err(internal)?;
        Ok(frame)
    }
    /// The child frame hosting FRAME's top-level minibuffer, or nil.
    pub(crate) fn minibuffer_host(&mut self, frame: Value) -> Out {
        let frame = self.decode_live_frame(frame)?;
        Ok(self.vm.minibuffer_host(self.vm.top_frame(frame)).unwrap_or(Value::NIL))
    }
    /// Whether FRAME (nil, the selected one) is a live child frame.
    pub(crate) fn is_child_frame(&mut self, frame: Value) -> std::result::Result<bool, Fault> {
        Ok(self.child(frame)?.is_some())
    }
    /// frame.c `delete_frame`'s deletion, once `delete-frame-functions` ran:
    /// FRAME and its descendants die. A frame already dead is left alone;
    /// the top-level frame is the sole frame GNU would refuse to delete.
    pub(crate) fn delete_frame(&mut self, frame: Value, force: Value) -> Out {
        let frame = if frame == Value::NIL { self.decode_live_frame(frame)? } else { frame };
        let target = self.vm.frame(frame).map_err(|_| Fault::Wrong("framep", frame))?;
        if !target.live { return Ok(Value::NIL); }
        if target.parent == Value::NIL {
            return Err(Fault::Error(if force == Value::NIL { "Attempt to delete the sole visible or iconified frame" }
                                    else { "Attempt to delete the only frame" }.into()));
        }
        self.vm.retire_frame(frame).map_err(internal)?;
        Ok(Value::NIL)
    }
}
