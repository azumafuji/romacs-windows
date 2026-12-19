//! The root frame's pane headers: one marked band atop each pane, rendered
//! from its own window's state and kept per window (`HeaderRecord`) under
//! the key of what it shows (`HeaderKey`), so a change in one pane's buffer
//! never expands another's header again; their palettes merged into the
//! frame's one (`PaneHeaders::faces`).
use super::render::{BarState, HeaderBand};
use super::spec::{BarItem, Builtin, HeaderLook};
use crate::{Known, Result, Value, Vm, frame::PaneHeaderStyle, window::HeaderPlacement};
use romacs_layout_input::{Face, FaceHandle, HeaderShape, PaneHeaderSnapshot, PaneHeaders, PlacedWindowSnapshot};

/// Where point and the region are (`Vm::window_motion`): point, the
/// start, the buffer's text, the active mark's position and the height.
pub(super) type Motion = (i64, i64, u64, Option<i64>, u32);

/// A value's content as `Vm::content_key` gives it.
type Content = (u64, u64);

/// What a pane header's expansion depends on (`Vm::header_key`): its look,
/// segments, icons and faces, its columns, what asked its buffer's mode
/// lines to update, and its buffer as the built-in segments read it. Not
/// point nor the buffer's text, unless its segments show where point is.
/// Every part is content or a stable identity, none a moving object's
/// handle: a collection alone expands no header again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeaderKey {
    look: HeaderLook,
    spec: super::spec::SpecKey,
    icons: u64,
    faces: (u64, u64),
    columns: usize,
    stamp: u64,
    buffer: (u64, u64, [bool; 3]),
    mode: (Content, Content, (u64, u64, Content)),
    vars: Vec<Content>,
    frame_wide: (usize, bool, bool),
    /// Shared by position, selection and a dynamic embedded header line.
    motion: Option<Motion>,
    header_line: (HeaderPlacement, Content),
}

/// A window's pane header as last expanded: its renderer's state, the key
/// it was expanded under, its band in its own faces, its hairline's face
/// and its width and height (`Vm::refresh_header`).
#[derive(Default)]
pub(crate) struct HeaderRecord {
    pub(super) state: BarState,
    pub(super) painted: Option<(HeaderKey, HeaderBand)>,
    pub(super) width: u32,
    pub(super) height: u32,
}

/// Where a pane header goes: its window's id, look and box, and the
/// columns its text fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HeaderPlace {
    pub(super) id: u64,
    pub(super) look: HeaderLook,
    pub(super) rect: (u32, u32, u32, u32),
    pub(super) columns: usize,
}

impl Vm {
    /// The pane headers of top-level frame FRAME over its WINDOWS, as
    /// placed: none while it shows none. Each window's is expanded again
    /// only when its key moved.
    pub(crate) fn pane_headers_snapshot(&mut self, frame: u64, windows: &[PlacedWindowSnapshot]) -> Result<Option<PaneHeaders>> {
        let top = self.frame_of_id(frame)?;
        let style = self.frame(top)?.pane_header.style;
        if style == PaneHeaderStyle::None || !self.ui.window_system_open() {
            for placed in windows { self.pane_headers.forget(placed.snapshot.id); }
            return Ok(None);
        }
        let plan = self.pane_header_plan(top, windows, style)?;
        // The plan is a subsequence of this root's windows. A window
        // without a band drops its own click target, never a peer's.
        let mut planned = plan.iter().map(|place| place.id).peekable();
        for window in windows {
            let id = window.snapshot.id;
            if planned.next_if_eq(&id).is_none() { self.pane_headers.forget(id); }
        }
        let accent = if style == PaneHeaderStyle::Strip { self.display_face("romacs-pane-focus").ok().map(|f| f.foreground) } else { None };
        let mut out = PaneHeaders { faces: vec![], headers: Vec::with_capacity(plan.len()) };
        for place in plan {
            let mut record = self.pane_headers.0.remove(&place.id).unwrap_or_default();
            let header = self.refresh_header(place, &mut record).map(|band| band.snapshot(&mut out.faces, place, accent));
            self.pane_headers.0.insert(place.id, record);
            out.headers.push(header?);
        }
        Ok(Some(out))
    }

    /// Where top-level frame TOP's pane headers go over its WINDOWS in
    /// STYLE: atop each window that wants one (`window_tab_line_height`),
    /// across its pane's box; a pill in the body's corner of each
    /// `float` pane but the active one (`HeaderPlace::floating`). The frame-wide
    /// state is the active pane's header's, else the most recently used
    /// pane's that has one, never a floating pill's.
    fn pane_header_plan(&mut self, top: Value, windows: &[PlacedWindowSnapshot], style: PaneHeaderStyle) -> Result<Vec<HeaderPlace>> {
        let (active, focused) = self.active_pane_window(top)?;
        let active = self.window(active)?.id;
        let mut places = Vec::with_capacity(windows.len());
        for placed in windows {
            let Some(v) = self.live_window(placed.snapshot.id) else { continue };
            let tab = self.window_tab_line_height(v)?;
            let active = placed.snapshot.id == active;
            let column = self.window_state.column;
            if tab > 0 {
                let look = HeaderLook { active, focused: active && focused, host: false, shape: style.shape() };
                places.push((HeaderPlace::above(placed, look, tab, column), self.window(v)?.use_time));
            } else if !active && self.window_header_placement(v)? == HeaderPlacement::FloatUnfocused
                && let Some(place) = HeaderPlace::floating(placed, self.float_header_height()?, column)
            {
                places.push((place, 0));
            }
        }
        Ok(HeaderPlace::choose_host(places))
    }

    /// Keep a window's last full band and lend it directly to the frame.
    fn refresh_header<'a>(&mut self, place: HeaderPlace, record: &'a mut HeaderRecord) -> Result<&'a HeaderBand> {
        let window = self.live_window(place.id).ok_or("pane header of a deleted window")?;
        record.state.look = Some(place.look);
        let key = self.header_key(window, &mut record.state, place.columns)?;
        // A resize within the same columns paints the right side elsewhere:
        // a click places by the width painted now.
        (record.width, record.height) = (place.rect.2, place.rect.3);
        let (band, built) = super::refresh_band(&mut record.painted, key, || {
            self.render_header_band(&mut record.state, window, place.columns)
        })?;
        if built { self.display_state.stats.headers_built += 1; }
        Ok(band)
    }

    /// Whether the pane headers of top-level frame TOP over its WINDOWS
    /// still show what SHOWN painted: the same places, and each window's
    /// key the one its header was expanded under. Runs no Lisp.
    pub(crate) fn pane_headers_current(&mut self, top: Value, windows: &[PlacedWindowSnapshot], shown: Option<&PaneHeaders>) -> Result<bool> {
        let style = self.frame(top)?.pane_header.style;
        if style == PaneHeaderStyle::None || !self.ui.window_system_open() { return Ok(shown.is_none()); }
        let plan = self.pane_header_plan(top, windows, style)?;
        let Some(shown) = shown else { return Ok(plan.is_empty()) };
        if plan.len() != shown.headers.len() { return Ok(false); }
        for (place, header) in plan.into_iter().zip(&shown.headers) {
            if (place.id, place.rect) != (header.window, (header.x, header.y, header.width, header.height)) { return Ok(false); }
            let (Some(window), Some(mut record)) = (self.live_window(place.id), self.pane_headers.0.remove(&place.id)) else { return Ok(false) };
            record.state.look = Some(place.look);
            let key = self.header_key(window, &mut record.state, place.columns);
            let same = key.map(|key| record.painted.as_ref().is_some_and(|(old, _)| *old == key));
            self.pane_headers.0.insert(place.id, record);
            if !same? { return Ok(false); }
        }
        Ok(true)
    }

    /// What WINDOW's header shows under STATE's look at COLUMNS depends on
    /// (`HeaderKey`), its spec brought up to date first.
    fn header_key(&mut self, window: Value, state: &mut BarState, columns: usize) -> Result<HeaderKey> {
        self.sync_bar_spec(state)?;
        self.sync_bar_icons(state);
        let look = state.look.unwrap_or_default();
        let buf = self.window(window)?.buffer;
        let table = self.window_faces(window)?;
        let vars = state.spec.iter().filter_map(|item| match item { BarItem::Var { slot, .. } => Some(*slot), _ => None })
            .map(|slot| self.bar_var(slot, buf).map(|v| self.content_key(v))).collect::<Result<Vec<_>>>()?;
        let frame_wide = if look.host { self.frame_wide_facts(buf)? } else { (0, false, false) };
        let placement = self.window_header_placement(window)?;
        let (format, mut motion) = if placement == HeaderPlacement::EmbedHeaderLine {
            let format = self.raw_header_line_format(window)?;
            (self.content_key(format), self.header_line_motion(window, format)?)
        } else { ((0, 0), None) };
        if motion.is_none() && state.spec.iter().any(|i| matches!(i, BarItem::Builtin(Builtin::Position | Builtin::Selection, _))) {
            motion = Some(self.window_motion(window)?);
        }
        Ok(HeaderKey {
            look, spec: state.spec_epoch, icons: state.icon_epoch, faces: (self.display_state.face_revision, table.id()), columns,
            stamp: self.mode_line_stamp(buf), buffer: self.header_buffer_facts(buf)?,
            mode: (self.bar_known(Known::ModeName, buf).map(|v| self.content_key(v))?, self.bar_known(Known::VcMode, buf).map(|v| self.content_key(v))?, self.buffer_process_key(buf)),
            vars, frame_wide, motion, header_line: (placement, format),
        })
    }

    /// Where WINDOW's point, region and text are, for a header line FORMAT
    /// that reads more than itself (an `:eval', a `%' construct, a
    /// variable), as a band expanded at each redisplay would follow them;
    /// none for a string of its own text alone (`literal_format`).
    pub(super) fn header_line_motion(&mut self, window: Value, format: Value) -> Result<Option<Motion>> {
        if self.str_view(format).is_some_and(|s| super::embed::literal_format(s.bytes())) { return Ok(None); }
        self.window_motion(window).map(Some)
    }

    /// BUF's identity as a header shows it: the buffer's stable id, its
    /// name's hash, and whether it is modified, read-only and narrowed.
    fn header_buffer_facts(&mut self, buf: Value) -> Result<(u64, u64, [bool; 3])> {
        let read_only = self.bar_known_on(Known::BufferReadOnly, buf)?;
        let text = self.text(buf)?;
        let (state, accessible, len) = (text.state(), text.accessible(), text.len_bytes());
        let narrowed = accessible.start.0 > 0 || accessible.end.0 < len;
        let (name, flags) = (super::name_hash(state.name.as_deref()), [state.modified(), read_only, narrowed]);
        Ok((self.assign_busy_buffer_id(buf).unwrap_or(0), name, flags))
    }

    /// The frame-wide state the host's header shows: the recursive edit's
    /// depth, a macro recording and overwrite mode.
    fn frame_wide_facts(&mut self, buf: Value) -> Result<(usize, bool, bool)> {
        Ok((self.effective_recursive_depth(), self.bar_known_on(Known::DefiningKbdMacro, buf)?, self.bar_known_on(Known::OverwriteMode, buf)?))
    }

    /// Where WINDOW's point and region are (`Motion`).
    fn window_motion(&mut self, window: Value) -> Result<Motion> {
        let w = self.window(window)?;
        let (start, buf, height) = (w.start, w.buffer, w.height);
        let start = self.marker_position_value(start)?.integer_value().unwrap_or(1);
        let point = self.window_point_value(window)?.integer_value().unwrap_or(1);
        let modiff = self.text(buf)?.state().modiff;
        let mark = if self.bar_known_on(Known::MarkActive, buf)? {
            let marker = self.buffer_mark_value(buf);
            Some(marker.and_then(|m| self.marker_position_value(m).ok()?.integer_value()).unwrap_or(0))
        } else { None };
        Ok((point, start, modiff, mark, height))
    }

    /// Lay the frame out again once its ordinary headers' row, measured
    /// for their faces in HEADERS (`ordinary_faces`), and their shape's
    /// room (`HeaderShape::room`) take another height than the last:
    /// whether it did. A floating pill's face takes no part: its row is
    /// its own (`float_header_height`), over its pane's body.
    pub(crate) fn refit_pane_headers(&mut self, top: Value, headers: Option<&PaneHeaders>) -> Result<bool> {
        let Some(faces) = headers.map(ordinary_faces).filter(|faces| !faces.is_empty()) else { return Ok(false) };
        if !self.display_state.hosted || !self.ui.has_layout() { return Ok(false); }
        let revision = self.display_state.face_revision;
        let measured = match &self.display_state.header_fit {
            Some((r, fit, height)) if *r == revision && *fit == faces => *height,
            _ => {
                let count = u32::try_from(faces.len()).map_err(|_| "too many pane header faces")?;
                let height = self.face_row_height(faces.clone(), (0..count).map(FaceHandle).collect())?;
                self.display_state.header_fit = Some((revision, faces, height));
                height
            }
        };
        let height = measured + self.frame(top)?.pane_header.style.shape().room();
        if measured == 0 || height == self.top_geometry(top)?.header_height { return Ok(false); }
        self.top_geometry_mut(top)?.header_height = height;
        Ok(true)
    }
}

/// The faces HEADERS' ordinary (not floating) headers draw their text in,
/// each once: their band's own and their runs'.
fn ordinary_faces(headers: &PaneHeaders) -> Vec<Face> {
    let mut faces: Vec<Face> = vec![];
    let used = headers.headers.iter().filter(|h| h.shape != HeaderShape::Float)
        .flat_map(|h| std::iter::once(h.face).chain(h.text.face_runs.iter().map(|r| r.face)));
    for face in used.filter_map(|h| headers.faces.get(h.0 as usize)) {
        if !faces.contains(face) { faces.push(face.clone()); }
    }
    faces
}

impl HeaderPlace {
    /// An ordinary header spans the whole pane including its insets.
    fn above(placed: &PlacedWindowSnapshot, look: HeaderLook, tab: u32, column: u32) -> Self {
        let (left, right) = placed.snapshot.chrome.insets();
        let width = left + placed.snapshot.width + right;
        let columns = romacs_layout_input::band_columns(width, column);
        Self { id: placed.snapshot.id, look, rect: (placed.x - left, placed.y - tab, width, tab), columns }
    }

    /// The active pane hosts frame-wide indicators when it has a band.
    /// Otherwise the most recently used ordinary pane hosts them.
    fn choose_host(places: Vec<(Self, u64)>) -> Vec<Self> {
        let host = places.iter().filter(|(p, _)| !p.look.floating())
            .max_by_key(|(p, used)| (p.look.active, *used)).map(|(p, _)| p.id);
        places.into_iter().map(|(mut place, _)| {
            place.look.host = Some(place.id) == host;
            place
        }).collect()
    }
}

impl HeaderBand {
    /// Publish this band in the frame's palette, leaving its own palette
    /// and click spans in the window. Floating headers have no hairline.
    fn snapshot(&self, faces: &mut Vec<Face>, place: HeaderPlace, focus: Option<[u8; 3]>) -> PaneHeaderSnapshot {
        let map: Vec<_> = self.faces.iter().map(|face| {
            let at = faces.iter().position(|f| f == face).unwrap_or_else(|| { faces.push(face.clone()); faces.len() - 1 });
            FaceHandle(u32::try_from(at).unwrap_or(u32::MAX))
        }).collect();
        let moved = |h: FaceHandle| map.get(h.0 as usize).copied().unwrap_or(FaceHandle(0));
        let mut text = self.text.clone();
        for run in &mut text.face_runs { run.face = moved(run.face); }
        let (x, y, width, height) = place.rect;
        let accent = if place.look.shape == HeaderShape::Strip && place.look.focused {
            focus.or_else(|| self.faces.first().map(|f| f.foreground))
        } else { None };
        PaneHeaderSnapshot {
            window: place.id, x, y, width, height,
            text,
            face: moved(FaceHandle(0)), marks: self.marks.clone(), shape: place.look.shape,
            rule: self.rule.filter(|_| !place.look.floating()).map(moved), accent,
        }
    }
}
