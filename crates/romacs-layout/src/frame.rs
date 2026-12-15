//! Paint a root frame or one of its child layers. The engine retains the
//! root's window glyphs through blinks, point moves and bar-only updates.
use super::{LayoutEngine, Store, color, differ, face_at, ink, new_frame, px, window, window_cursor};
use crate::bars::paint_bars;
use crate::catalog::stamp;
use crate::shape::{Shape, hide_cursors_off, place_busy_logo, placed_windows};
use romacs_display_protocol::{
    Color, DisplayFrameId, FaceId, FrameGlyphBuffer, FrameGlyphBuilder, ParentFrameRect,
    PresentedFramePlacement, Rect,
};
use romacs_layout_input::{ChildFrameSnapshot, FrameSnapshot, OneColumn, WindowEnd};
use std::rc::Rc;

/// A frame laid out with every cursor, as if none were turned off.
pub(super) struct Laid {
    snapshot: Rc<FrameSnapshot>,
    cursor: Option<(u64, Color)>,
    pub(super) frame: FrameGlyphBuffer,
    /// Where in FRAME its windows end and its bars begin.
    bars: Bars,
    ends: Vec<WindowEnd>,
}

/// What a frame held when its windows were laid out and its bars were
/// not yet: its rounded fills, the first face id after its windows' faces,
/// and its fonts. Its bars' glyphs are their own (`Glyphs::begin_bars`).
struct Bars {
    fills: usize,
    faces: u32,
    fonts: Vec<romacs_display_protocol::font::ResolvedFontId>,
}

impl Bars {
    fn of(frame: &FrameGlyphBuffer, faces: u32) -> Self {
        Bars { fills: frame.rounded_fills.len(), faces, fonts: frame.fonts.keys().copied().collect() }
    }

    /// Restore the faces and glyphs the windows alone published.
    fn undo(&self, frame: &mut FrameGlyphBuffer) {
        frame.rows.drop_bars();
        frame.rounded_fills.truncate(self.fills);
        frame.faces.retain(|id, _| id.get() < self.faces);
        frame.char_fonts.retain(|id, _| id.get() < self.faces);
        frame.shaped_clusters.retain(|id, _| id.get() < self.faces);
        frame.fonts.retain(|id, _| self.fonts.contains(id));
    }
}

impl LayoutEngine {
    /// SNAPSHOT laid out at PRESENTATION. A frame that differs from the last
    /// one only in which cursors are off (GNU's blink, `internal-show-cursor`)
    /// is not laid out again: the last layout shows it, less those cursors.
    ///
    /// # Errors
    /// Returns an error for an invalid frame or presentation, or if a
    /// window or bar cannot be laid out with the available fonts.
    pub fn layout_frame(&mut self, snapshot: &Rc<FrameSnapshot>, presentation: u64, cursor: Option<(u64, Color)>) -> Result<(FrameGlyphBuffer, Vec<WindowEnd>), String> {
        self.store.adopt_catalog();
        // Another frame or font catalog invalidates the retained layout.
        if self.last.as_ref().is_some_and(|last| last.frame.font_catalog_generation != self.store.catalog || last.snapshot.id != snapshot.id) {
            self.last = None;
        }
        let last = match &mut self.last {
            Some(last) if last.cursor == cursor && last.snapshot.lays_out_like(snapshot) => last,
            Some(last) if last.cursor == cursor && last.can_reuse_windows(snapshot) => {
                // Refresh edits the retained frame in place. On failure it
                // no longer represents the snapshot that would reuse it.
                if let Err(error) = last.refresh(snapshot, &mut self.store) {
                    self.last = None;
                    return Err(error);
                }
                last
            }
            slot => {
                let (mut frame, bars, ends) = paint_frame(Shape::root(snapshot), presentation, cursor, 0, &mut self.store)?;
                frame.layout_identity = next_layout_identity();
                slot.insert(Laid { snapshot: Rc::clone(snapshot), cursor, frame, bars, ends })
            }
        };
        let mut frame = last.frame.clone();
        stamp(&mut frame, snapshot.id, presentation, self.store.catalog)?;
        frame.background_alpha = snapshot.background_alpha;
        frame.busy_logo_foreground = snapshot.chrome.focus.map(color);
        frame.busy_plate = snapshot.chrome.busy_plate.map(|(ink, radius)| (color(ink), radius));
        hide_cursors_off(&mut frame, &snapshot.windows);
        Ok((frame, last.ends.clone()))
    }

    /// SNAPSHOT's child frames laid out at PRESENTATION, each its own frame
    /// placed over the root frame, lowest first, and their windows' ends.
    /// The root frame's layout never depends on them.
    ///
    /// # Errors
    /// Returns an error if a child has an invalid placement, presentation
    /// or stacking index, or if laying out its windows fails.
    pub fn layout_children(&mut self, snapshot: &FrameSnapshot, presentation: u64, cursor: Option<(u64, Color)>) -> Result<(Vec<FrameGlyphBuffer>, Vec<WindowEnd>), String> {
        let mut frames = Vec::with_capacity(snapshot.children.len());
        let mut ends = Vec::new();
        for (z, child) in snapshot.children.iter().enumerate() {
            let z = i32::try_from(z).map_err(|_| "too many child frames")?;
            let (frame, child_ends) = layout_child(snapshot, child, presentation, z, cursor, &mut self.store)?;
            frames.push(frame);
            ends.extend(child_ends);
        }
        Ok((frames, ends))
    }
}

impl Laid {
    /// A growing face table moves band face IDs even when all faces seen
    /// in both snapshots still agree. Only reuse the bands at the same IDs.
    fn can_reuse_windows(&self, next: &FrameSnapshot) -> bool {
        let old = &self.snapshot;
        old.tab_bar.is_some() == next.tab_bar.is_some()
            && old.pane_headers.is_some() == next.pane_headers.is_some()
            && old.windows_lay_out_like(next, false)
            && old.windows.iter().zip(&next.windows).all(|(a, b)| a.snapshot.faces.len() == b.snapshot.faces.len())
    }

    fn refresh(&mut self, next: &Rc<FrameSnapshot>, store: &mut Store) -> Result<(), String> {
        store.frame_rules(next);
        let bars = self.snapshot.tab_bar != next.tab_bar || self.snapshot.pane_headers != next.pane_headers;
        if bars { self.bars.undo(&mut self.frame); }
        // The windows agree apart from point. A bar-only update walks none.
        if !bars || self.snapshot.windows.iter().zip(&next.windows).any(|(a, b)| a.snapshot.point_byte != b.snapshot.point_byte) {
            self.move_cursors(next, store)?;
        }
        if bars {
            paint_bars(&mut self.frame, next, store, self.bars.faces)?;
            self.frame.layout_identity = next_layout_identity();
        }
        if store.check {
            let (mut whole, _, _) = paint_frame(Shape::root(next), self.frame.presentation_id.get(), self.cursor, 0, store)?;
            whole.layout_identity = self.frame.layout_identity;
            if whole != self.frame {
                store.mismatch(&format!("a frame of moved cursors paints otherwise than a whole one: {}", differ(&whole, &self.frame)));
            }
        }
        self.snapshot = Rc::clone(next);
        Ok(())
    }

    fn move_cursors(&mut self, next: &FrameSnapshot, store: &mut Store) -> Result<(), String> {
        self.frame.window_cursors.clear();
        self.ends.clear();
        store.cache.begin();
        for placed in &next.windows {
            let origin = (px::of(placed.x), px::of(placed.y));
            let cursor = window_cursor(placed, self.cursor);
            let paint = window::Paint::Cursor(&mut self.frame);
            self.ends.push(store.kept(&OneColumn, |kept| window::append_window(&placed.snapshot, paint, kept, origin, ink::Room::default(), cursor))?);
        }
        store.cache.finish();
        Ok(())
    }
}

/// A fresh `FrameGlyphBuffer::layout_identity`: every new layout gets
/// one, and a frame reused from the last layout keeps it.
fn next_layout_identity() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// SHAPE laid out with every cursor its windows own, on or off, its
/// windows' ink reaching into the PADDING round them no window owns.
fn paint_frame(shape: Shape<'_>, presentation: u64, cursor: Option<(u64, Color)>, padding: u32, store: &mut Store) -> Result<(FrameGlyphBuffer, Bars, Vec<WindowEnd>), String> {
    let (snapshot, windows, busy_caption) = (shape.root, shape.windows, shape.chrome.and_then(|chrome| chrome.busy_caption));
    store.frame_rules(snapshot);
    let first = windows.first().ok_or("empty frame")?;
    let mut frame = new_frame(snapshot.id, shape.size.0, shape.size.1, presentation, store.catalog)?;
    frame.background = color(first.snapshot.faces.first().ok_or("missing face")?.background);
    frame.busy_caption = busy_caption.map(|ink| (color(ink), FaceId::of_default()));
    let mut ends = Vec::with_capacity(windows.len());
    let paddings = ink::paddings(windows, shape.size.0, padding);
    let mut next_face = 0u32;
    store.cache.begin();
    for (placed, &padding) in placed_windows(windows, shape.size).zip(&paddings) {
        let placed = placed?;
        let cursor = window_cursor(placed, cursor);
        let echo_face = (placed.snapshot.id == shape.minibuffer()).then_some(next_face);
        ends.push(store.window(&placed.snapshot, Some((&mut frame, &mut next_face)), ((px::of(placed.x), px::of(placed.y)), padding), cursor, &snapshot.no_font, &OneColumn)?);
        if let (Some(ink), Some(face)) = (busy_caption, echo_face.map(FaceId::new))
            && frame.faces.contains_key(&face)
        {
            frame.busy_caption = Some((color(ink), face));
        }
    }
    store.cache.finish();
    let bars = Bars::of(&frame, next_face);
    // A child frame has no bars, nor panes.
    if shape.chrome.is_some() { paint_bars(&mut frame, snapshot, store, next_face)?; }
    place_busy_logo(&mut frame, shape, &ends);
    Ok((frame, bars, ends))
}

/// SNAPSHOT's windows as panes (VM2-PANE-CHROME): each window's box (its
/// text area, margins and fringes, not its dividers) but the
/// mini-window's, with the frame's corners and hairline, the selected
/// window's edge in the focus colour and the others dimmed; none in GNU's
/// look.
pub(super) fn panes(snapshot: &FrameSnapshot) -> Vec<romacs_display_protocol::Pane> {
    let chrome = &snapshot.chrome;
    if !chrome.drawn() { return vec![]; }
    snapshot.windows.iter().filter(|placed| placed.snapshot.id != chrome.minibuffer).map(|placed| {
        let (left, right) = placed.snapshot.chrome.insets();
        let selected = placed.snapshot.id == chrome.selected;
        let edge = if selected { chrome.focus.or(chrome.border) } else { chrome.border };
        // A pane's box holds its header, the tab-line slot above its body; a floating one sits on the body.
        let header = snapshot.pane_headers.iter().flat_map(|h| &h.headers).find(|h| h.window == placed.snapshot.id && h.shape != romacs_layout_input::HeaderShape::Float).map_or(0, |h| h.height);
        let y = placed.y.saturating_sub(header);
        romacs_display_protocol::Pane {
            bounds: Rect::new(px::of(placed.x - left), px::of(y), px::of(left + placed.snapshot.width + right), px::of(placed.y - y + placed.snapshot.height)),
            radius: px::of(chrome.radius),
            edge: edge.map(color),
            dim: if selected { 0.0 } else { chrome.dim },
        }
    }).collect()
}

/// CHILD of SNAPSHOT as a frame of its own: its windows inside its border,
/// on its background, placed over the root frame at stacking Z. A child
/// window has the cursor only when it is the selected window.
fn layout_child(snapshot: &FrameSnapshot, child: &ChildFrameSnapshot, presentation: u64, z: i32, cursor: Option<(u64, Color)>, store: &mut Store) -> Result<(FrameGlyphBuffer, Vec<WindowEnd>), String> {
    if child.id == 0 || child.id == snapshot.id || child.windows.is_empty() { return Err("invalid child frame".into()); }
    let cursor = cursor.filter(|(id, _)| child.windows.iter().any(|w| w.snapshot.id == *id))
        .map(|(id, root)| (id, child.cursor_color.map_or(root, color)));
    let padding = if child.radius > 0 { child.border } else { 0 };
    let (mut frame, _, ends) = paint_frame(Shape::child(snapshot, child), presentation, cursor, padding, store)?;
    frame.background = color(child.background);
    frame.background_alpha = child.background_alpha;
    frame.border_width = px::of(child.border);
    frame.border_color = color(child.border_color);
    frame.frame_placement = PresentedFramePlacement::new(
        DisplayFrameId::new(child.id), frame.presentation_id, Some(DisplayFrameId::new(snapshot.id)),
        ParentFrameRect::new(px::signed(i64::from(child.x)), px::signed(i64::from(child.y)), frame.width, frame.height).map_err(|e| e.to_string())?, z,
    );
    hide_cursors_off(&mut frame, &child.windows);
    frame.layer = layer_look(child, &ends, &snapshot.chrome.style);
    // A rounded layer is light, not chrome: its border is padding, unpainted,
    // and a hairline parts its stacked windows (a picker's input from its list).
    if child.radius > 0 {
        frame.border_width = 0.0;
        separate_windows(child, &mut frame);
    }
    Ok((frame, ends))
}

/// How CHILD looks, with its selection band where ENDS laid its rows.
fn layer_look(child: &ChildFrameSnapshot, ends: &[WindowEnd], style: &romacs_layout_input::Style) -> romacs_display_protocol::Layer {
    romacs_display_protocol::Layer {
        selection: child.selection.and_then(|row| selection_band(child, ends.first()?, row, style)),
        radius: px::of(child.radius),
        glow: child.glow.map(color),
        glow_light: style.glow,
        shadow: child.shadow.then_some(style.shadow),
        outline: child.outline.map(color),
    }
}

/// A 1px line across CHILD above each of its windows but the topmost, in
/// its background lifted 15% toward the default foreground.
fn separate_windows(child: &ChildFrameSnapshot, frame: &mut FrameGlyphBuffer) {
    let Some(top) = child.windows.iter().map(|w| w.y).min() else { return };
    let Some(fg) = child.windows.first().and_then(|w| w.snapshot.faces.first()).map(|f| f.foreground) else { return };
    // Mix 3/20 foreground and round to the nearest channel, ties up.
    let channel = |i: usize| (17 * u32::from(child.background[i]) + 3 * u32::from(fg[i]) + 10) / 20;
    let line = Color::from_pixel(channel(0) << 16 | channel(1) << 8 | channel(2));
    let mut frame = FrameGlyphBuilder::new(frame);
    for placed in child.windows.iter().filter(|w| w.y > top && w.snapshot.height > 0) {
        frame.add_background(0.0, px::of(placed.y) - 1.0, px::of(child.width), 1.0, line);
    }
}

/// The band row ROW of CHILD's first window shows its selection in, laid
/// out as END: a picker's selected row (Zed's inset `ListItem`, ideas and
/// values only): the window's width and up to 4px of the padding either
/// side, the row's height, STYLE's corners, in the background of the face
/// at the row's start; none past the rows shown or under a header line.
fn selection_band(child: &ChildFrameSnapshot, end: &WindowEnd, row: u32, style: &romacs_layout_input::Style) -> Option<romacs_display_protocol::SelectionBand> {
    let placed = child.windows.first()?;
    let window = &placed.snapshot;
    let row = end.rows.get(row as usize).filter(|_| window.header_line.is_none())?;
    let face = face_at(&window.text, row.start, 0) as usize;
    let x = px::of(placed.x);
    let inset = x.min(4.0);
    Some(romacs_display_protocol::SelectionBand {
        x: x - inset, y: px::of(placed.y) + row.y, width: px::of(window.width) + 2.0 * inset, height: row.height,
        radius: style.band_radius,
        color: color(window.faces.get(face)?.background),
    })
}
