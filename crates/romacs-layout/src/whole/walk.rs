//! Walk the whole window's text in order, from the start of its first
//! line. Even before window-start we need the width of earlier rows for
//! word breaks, tab stops and stretches.

use super::{WordBreaks, shown_advance, shown_at, shown_rise, shows_box};
use crate::chrome::Chrome;
use crate::fringe::RowMarks;
use crate::wrap::AT_ROW_TOP;
use crate::{BoxStep, CursorRect, Glyphs, Shown, advance, box_step, color, edges, escaped, face_at,
            glyph, ink, publish_selected_glyph, px, relief_strips, set_glyph_box_edges, settle_row,
            shows_glyphs, tree};
use romacs_display_protocol::{BoxVerticalEdges as Edges, CharCell, Color, FaceId, FrameGlyphBuffer,
                              FrameGlyphBuilder, ImageId, ImageSourceRect, Px, Rect, StretchLook, SurfaceId};
use romacs_font::FontResolver;
use romacs_layout_input::{Face, InlineImage, LineWrap, PointPlace, Row, Stretch, WindowEnd, WindowSnapshot};

/// Position on the row under construction. X includes the gutter X0 and
/// excludes CONTINUED, the width of earlier rows of this line. CUT is
/// the unscrolled position of the right truncation glyph when present.
struct Pen {
    start: usize,
    x0: f32,
    x: f32,
    y: f32,
    height: f32,
    hpos: usize,
    shift: f32,
    continued: f32,
    cut: Option<f32>,
    continuation: bool,
    drawing: bool,
}

impl Pen {
    fn reset(&mut self, gutter: f32, top: f32, height: f32) {
        (self.x0, self.x, self.y, self.height, self.hpos) = (gutter, gutter, top, height, 0);
    }

    /// The cursor sits on the leftmost glyph if its position is hidden.
    fn cursor_x(&self, x: f32) -> f32 {
        if let Some(cut) = self.cut { cut - self.shift }
        else if x < self.x0 + self.shift { self.x0 }
        else { x - self.shift }
    }

    fn place(&self, x: f32, left: bool, eol: bool) -> PointPlace {
        PointPlace { x: self.cursor_x(x), line_x: x + self.continued, gutter: self.x0,
                     truncated_left: left, truncated_right: self.cut.is_some(), at_eol: eol }
    }
}

/// Glyphs settle on one baseline at a row's end. Box runs and composed
/// sequences continue through a row break.
struct Ink {
    first: usize,
    settle: bool,
    images: Vec<(usize, f32)>,
    box_open: bool,
    inside: usize,
    cluster_rise: (f32, f32),
}

#[derive(Default)]
struct Cursor {
    rect: Option<CursorRect>,
    /// Point inside a sequence shows on its first glyph.
    composed: (f32, f32, Option<u32>),
    /// On this row, point scrolled off the left awaits the first glyph in view.
    first_in_view: Option<usize>,
}

struct Walk<'a> {
    chrome: &'a Chrome<'a>,
    room: ink::Room,
    mode: LineWrap,
    point_line: usize,
    special: char,
    left_glyph: char,
    dollar: f32,
    last_x: f32,
    breaks: WordBreaks,
    pen: Pen,
    ink: Ink,
    cursor: Cursor,
    end: WindowEnd,
    marks: Vec<RowMarks>,
}

/// Break and paint rows up to the bottom of the area, inclusive of the
/// first position on a continuation just below it.
pub(super) fn layout(chrome: &Chrome<'_>, frame: &mut FrameGlyphBuilder<'_>, resolver: &mut FontResolver, padding: ink::Room)
                     -> (WindowEnd, Vec<RowMarks>, Option<CursorRect>) {
    let snapshot = chrome.snapshot;
    let text = &snapshot.text.utf8;
    let start = line_start(text, snapshot.start_byte);
    let mut walk = Walk::new(chrome, frame, padding, start);
    let mut stretches = snapshot.stretches.iter().peekable();
    let mut images = snapshot.images.iter().peekable();
    for (offset, ch) in text[start..].char_indices() {
        let byte = start + offset;
        let starting = walk.starting(byte, ch);
        if walk.pen.drawing && walk.pen.y >= chrome.area.height { break; }
        if walk.pen.drawing || starting { walk.end.end = byte + ch.len_utf8(); }
        let at_point = (walk.pen.drawing || starting) && byte == snapshot.point_byte;
        if ch == '\n' {
            if at_point { walk.end_of_line(false); }
            walk.newline(frame, byte);
            continue;
        }
        while stretches.next_if(|s| s.byte < byte).is_some() {}
        while images.next_if(|i| i.byte < byte).is_some() {}
        let stretch = stretches.next_if(|s| s.byte == byte);
        let image = images.next_if(|i| i.byte == byte);
        // Beyond truncation, only point's x on this line still counts.
        if walk.pen.cut.is_some() && !(walk.pen.drawing && walk.pen.start >= walk.point_line && byte < snapshot.point_byte) {
            if at_point { walk.truncated_point(chrome.metrics[0].0); }
            continue;
        }
        let character = walk.character(frame, byte, ch, stretch, image);
        walk.place(frame, resolver, &character, starting, at_point);
    }
    walk.finish(frame);
    (walk.end, walk.marks, walk.cursor.rect)
}

fn line_start(text: &str, byte: usize) -> usize {
    text[..byte].rfind('\n').map_or(0, |at| at + 1)
}

fn shift(snapshot: &WindowSnapshot, point_line: usize, line: usize) -> f32 {
    px::of(if line == point_line { snapshot.hscroll.point_row } else { snapshot.hscroll.rows })
}

impl<'a> Walk<'a> {
    fn new(chrome: &'a Chrome<'a>, frame: &FrameGlyphBuffer, padding: ink::Room, start: usize) -> Self {
        let snapshot = chrome.snapshot;
        let area = chrome.area;
        let point_line = line_start(&snapshot.text.utf8, snapshot.point_byte);
        let mode = if snapshot.hscroll.is_zero() { snapshot.wrap } else { LineWrap::Truncate };
        let [truncation, continuation] = snapshot.chrome.line_glyphs;
        let left_glyph = truncation.unwrap_or('$');
        let special = if mode == LineWrap::Truncate { left_glyph } else { continuation.unwrap_or('\\') };
        // Fringes carry the indicators when present. Otherwise reserve
        // their glyphs' widths in the text area (GNU display_line).
        let (ascent, height, cell, _) = chrome.metrics[0];
        let width = |ch| advance(frame, FaceId::new(chrome.face_base), ch, cell);
        let last_x = area.width - if snapshot.chrome.right_fringe == 0 { width(special) } else { 0.0 };
        let dollar = if snapshot.chrome.left_fringe == 0 { width(left_glyph) } else { 0.0 };
        let boxes = shows_box(&snapshot.faces, &snapshot.text);
        let x0 = chrome.gutter(start).0;
        let drawing = start == snapshot.start_byte;
        Self {
            chrome, room: ink::Room::of(&snapshot.chrome, padding), mode, point_line, special, left_glyph, dollar, last_x,
            breaks: WordBreaks { row: start, continued: 0.0, next: None, done: mode != LineWrap::Word, boxes, box_open: false },
            pen: Pen { start: snapshot.start_byte, x0, x: x0, y: -px::of(snapshot.vscroll_px), height, hpos: 0,
                       shift: shift(snapshot, point_line, start), continued: 0.0, cut: None, continuation: !drawing, drawing },
            ink: Ink { first: frame.rows.len(), settle: false, images: vec![], box_open: false, inside: 0, cluster_rise: (ascent, height) },
            cursor: Cursor::default(),
            end: WindowEnd { id: snapshot.id, end: snapshot.start_byte, visible_end: snapshot.start_byte,
                             body_height: area.height, rows: vec![], origin_y: area.y, point: None },
            marks: vec![],
        }
    }

    /// A window start inside a nonempty row waits for its first character
    /// to decide where the row above broke.
    fn starting(&mut self, byte: usize, ch: char) -> bool {
        let snapshot = self.chrome.snapshot;
        if self.pen.drawing || byte < snapshot.start_byte { return false; }
        if Px(self.pen.x) != Px(self.pen.x0) && ch != '\n' { return true; }
        self.pen.drawing = true;
        self.pen.reset(self.chrome.gutter(byte).0, -px::of(snapshot.vscroll_px), self.chrome.metrics[0].1);
        false
    }

    fn newline(&mut self, frame: &mut FrameGlyphBuilder<'_>, byte: usize) {
        let snapshot = self.chrome.snapshot;
        if self.pen.drawing {
            if self.chrome.area.height > 0.0
                && let Ok(i) = snapshot.text.extends.binary_search_by_key(&byte, |e| e.byte as usize) {
                self.extend(frame, snapshot.text.extends[i].face.0);
            }
            self.finish_row(frame, byte + 1, Break::Newline);
            if let Some(place) = self.end.point.as_mut().filter(|_| self.pen.start <= snapshot.point_byte && snapshot.point_byte <= byte) {
                place.truncated_right = self.pen.cut.is_some();
            }
            self.pen.start = byte + 1;
        }
        self.ink.box_open = false;
        let pen = &mut self.pen;
        pen.continuation = false;
        pen.reset(self.chrome.gutter(byte + 1).0, pen.y + pen.height, self.chrome.metrics[0].1);
        pen.shift = shift(snapshot, self.point_line, byte + 1);
        pen.continued = 0.0;
        pen.cut = None;
    }

    fn finish(&mut self, frame: &mut FrameGlyphBuilder<'_>) {
        let snapshot = self.chrome.snapshot;
        let len = snapshot.text.utf8.len();
        if snapshot.point_byte == len && self.end.end == len { self.end_of_line(self.pen.start == len); }
        if let Some(place) = self.end.point.as_mut().filter(|_| self.pen.start <= snapshot.point_byte) {
            place.truncated_right |= self.pen.cut.is_some();
        }
        if self.end.end == len {
            if self.pen.y < self.chrome.area.height && let Some(extend) = snapshot.text.extends.last().filter(|e| e.byte as usize == len) {
                self.extend(frame, extend.face.0);
            }
            // The final row holds the text's end position too.
            self.finish_row(frame, len + 1, Break::End);
        }
    }

    /// The extend face fills the row beyond the text up to the area's edge.
    fn extend(&self, frame: &mut FrameGlyphBuilder<'_>, face: u32) {
        let pen = &self.pen;
        let area = self.chrome.area;
        let from = (pen.x - pen.shift).max(pen.x0);
        if pen.cut.is_none() && pen.y < area.height && pen.y + pen.height > 0.0 && area.width > from {
            let fill = color(self.chrome.snapshot.faces[face as usize].background);
            let top = area.y + pen.y;
            frame.add_stretch((area.x + from, top, frame.slot_row(top)), (area.width - from, pen.height), fill,
                              FaceId::new(self.chrome.face_base + face), StretchLook::default());
        }
    }

    /// Full visibility is measured before settling a row's baselines.
    /// The left truncation glyph is added after settling, on this row.
    fn finish_row(&mut self, frame: &mut FrameGlyphBuilder<'_>, next: usize, kind: Break) {
        let (pen, ink, chrome) = (&mut self.pen, &mut self.ink, self.chrome);
        let area = chrome.area;
        if self.end.visible_end == pen.start && pen.y >= 0.0 && pen.y + pen.height <= area.height {
            self.end.visible_end = next;
        }
        if kind == Break::End && pen.y >= area.height { return; }
        pen.height = settle_row(frame, ink.first, (area.y + pen.y, pen.height), ink.settle, &ink.images,
                                (chrome.metrics, chrome.face_base), (&mut self.cursor.rect, pen.y));
        let truncated = kind != Break::Wrap && pen.cut.is_some();
        ink::clip_row(frame, ink.first, area, self.room, pen.shift > 0.0, truncated);
        self.end.rows.push(Row { start: pen.start, y: pen.y, height: pen.height });
        let scrolled = pen.shift > 0.0 && (kind != Break::End || pen.start < chrome.snapshot.text.utf8.len());
        if kind == Break::Wrap {
            self.marks.push(RowMarks::wrapped(pen.continuation));
        } else {
            self.marks.push(RowMarks::last(pen.continuation, scrolled, truncated));
            if scrolled && self.dollar > 0.0 && pen.y + chrome.metrics[0].1 > 0.0 {
                glyph(frame, self.left_glyph, area.x + pen.x0, area.y + pen.y, chrome.metrics[0], FaceId::new(chrome.face_base));
            }
        }
        ink.first = frame.rows.len();
        ink.settle = false;
        ink.images.clear();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Break { Newline, Wrap, End }

/// A character and its glyph metrics before deciding whether it wraps.
struct Character<'s> {
    byte: usize,
    ch: char,
    index: usize,
    id: FaceId,
    shown: Shown,
    stretch: Option<&'s Stretch>,
    ascent: f32,
    height: f32,
    step: BoxStep,
    opening: bool,
}

impl Walk<'_> {
    fn character<'s>(&mut self, frame: &FrameGlyphBuffer, byte: usize, ch: char, stretch: Option<&'s Stretch>,
                     image: Option<&InlineImage>) -> Character<'s> {
        let snapshot = self.chrome.snapshot;
        let handle = face_at(&snapshot.text, byte, 0);
        let id = FaceId::new(self.chrome.face_base + handle);
        let index = handle as usize;
        let (ascent, height, cell, _) = self.chrome.metrics[index];
        let shown = match image {
            Some(image) => Shown::Image(*image),
            None => shown_at(&snapshot.text, (byte, ch), stretch.map(|s| s.width), &mut self.ink.inside, frame, id, cell),
        };
        let (ascent, height) = match &shown {
            Shown::Image(i) => (px::signed(i.ascent), px::signed(i.ascent + i.descent)),
            _ if escaped(&snapshot.text, byte, ch) => (ascent, height),
            _ => shown_rise(frame, id, (&snapshot.text.utf8, byte, ch), &shown, (ascent, height), &mut self.ink.cluster_rise),
        };
        let opening = !self.ink.box_open;
        let step = if self.breaks.boxes {
            box_step(&snapshot.faces, &snapshot.text, (0, index), (byte, ch), shows_glyphs(&shown), self.ink.box_open, false)
        } else { BoxStep::NONE };
        self.ink.box_open = step.open;
        Character { byte, ch, index, id, shown, stretch, ascent, height, step, opening }
    }

    /// The position of a TAB counts from after the gutter at the start
    /// of the line, even on a continuation.
    fn width(&self, frame: &FrameGlyphBuffer, item: &Character<'_>) -> f32 {
        let pen = &self.pen;
        let limit = (self.mode != LineWrap::Truncate).then_some(self.last_x);
        shown_advance(frame, &item.shown, item.id, self.chrome.metrics[item.index], self.chrome.snapshot.tab_width,
                      (pen.x, pen.x + pen.continued, pen.x0), limit) + item.step.lead + item.step.trail
    }

    fn place(&mut self, frame: &mut FrameGlyphBuilder<'_>, resolver: &mut FontResolver, item: &Character<'_>, starting: bool, at_point: bool) {
        let truncate = self.mode == LineWrap::Truncate;
        let ruled = item.stretch.is_some_and(|s| s.rule.is_some());
        let edge = (truncate && ruled).then_some(self.last_x + self.pen.shift);
        let mut width = tree::rule_fit(self.width(frame, item), self.pen.x, edge);
        if self.pen.cut.is_some() { self.pen.x += width; return; }
        let chrome = self.chrome;
        let breaking = match self.mode {
            LineWrap::Word => self.breaks.at(item.byte, chrome, frame, self.last_x),
            LineWrap::Window => self.pen.hpos > 0 && self.pen.x + width > self.last_x && !matches!(item.shown, Shown::Inside),
            LineWrap::Truncate => false,
        };
        if breaking || starting {
            self.wrap(frame, item, breaking, starting);
            width = self.width(frame, item);
        }
        let pen = &mut self.pen;
        pen.height = pen.height.max(item.height);
        let (ascent, height, ..) = chrome.metrics[item.index];
        self.ink.settle |= (item.ascent, item.height) != (ascent, height) && !matches!(item.shown, Shown::Image(_));
        let visible = pen.drawing && chrome.area.height > 0.0 && pen.y < chrome.area.height
            && (pen.y + item.height > 0.0 || item.stretch.is_some_and(|s| s.tree.is_some())) && pen.x - pen.shift < chrome.area.width;
        if truncate && pen.x + width > self.last_x + pen.shift && item.shown.truncates() {
            if visible && chrome.snapshot.chrome.right_fringe == 0 {
                glyph(frame, self.special, chrome.area.x + pen.x - pen.shift, chrome.area.y + pen.y, chrome.metrics[0], FaceId::new(chrome.face_base));
            }
            pen.cut = Some(pen.x);
            if at_point { self.truncated_point(item.ascent); }
        } else {
            let x = pen.x;
            self.paint(frame, resolver, item, width, visible && self.in_from_left(x, width), at_point);
            if !matches!(item.shown, Shown::Stretch(_)) || width > 0.0 { self.pen.hpos += 1; }
        }
        // Past the truncation the rest of the line still counts toward point's x.
        self.pen.x += width;
    }

    /// Starting in the middle of a row forces a break. A TAB that did
    /// not fit continues from the text area's edge.
    fn wrap(&mut self, frame: &mut FrameGlyphBuilder<'_>, item: &Character<'_>, breaking: bool, starting: bool) {
        let chrome = self.chrome;
        if breaking && self.pen.drawing {
            if chrome.snapshot.chrome.right_fringe == 0 && self.pen.y < chrome.area.height && self.pen.y + chrome.metrics[0].1 > 0.0 {
                glyph(frame, self.special, chrome.area.x + self.pen.x, chrome.area.y + self.pen.y, chrome.metrics[0], FaceId::new(chrome.face_base));
            }
            self.finish_row(frame, item.byte, Break::Wrap);
            self.pen.start = item.byte;
        }
        let pen = &mut self.pen;
        pen.continuation = true;
        pen.continued += if breaking && matches!(item.shown, Shown::Tab) { self.last_x } else { pen.x };
        let top = if starting { -px::of(chrome.snapshot.vscroll_px) } else { pen.y + pen.height };
        pen.reset(chrome.gutter(item.byte).0, top, chrome.metrics[0].1);
        pen.drawing |= starting;
        if breaking && pen.drawing && top >= chrome.area.height { self.end.end = item.byte; }
    }

    fn left_mark(&self) -> f32 {
        if self.pen.shift > 0.0 { self.dollar } else { 0.0 }
    }

    /// Clipped glyphs may show their right half, but cannot overlap a
    /// line number or the left truncation glyph.
    fn in_from_left(&self, x: f32, advance: f32) -> bool {
        let left = self.pen.x0 + self.pen.shift;
        x + advance > left && (x >= left + self.left_mark() || (self.chrome.snapshot.line_numbers.is_none() && self.left_mark() == 0.0))
    }

    fn end_of_line(&mut self, empty: bool) {
        let pen = &self.pen;
        let place = pen.place(pen.x, pen.shift > 0.0 && !empty, true);
        let (ascent, _, cell, _) = self.chrome.metrics[0];
        self.cursor.rect = Some((place.x, pen.y, cell, pen.height, ascent, None));
        self.end.point = Some(place);
    }

    fn truncated_point(&mut self, ascent: f32) {
        let pen = &self.pen;
        let place = pen.place(pen.x, pen.shift > 0.0, false);
        let cell = CharCell { x: place.x, width: self.chrome.metrics[0].2, byte: None };
        self.cursor.rect = Some((place.x, pen.y, cell.width, pen.height, ascent, Some(cell)));
        self.end.point = Some(place);
    }

    /// A visible position takes its own cell. A position scrolled out on
    /// the left shows on the truncation glyph or the first glyph in view.
    fn point(&mut self, item: &Character<'_>, width: f32, cursor: f32, byte: Option<u32>) {
        let pen = &self.pen;
        let inside = matches!(item.shown, Shown::Inside);
        let (x, cursor, byte) = if inside { self.cursor.composed } else { (pen.x, cursor, byte) };
        let place = pen.place(x, pen.shift > 0.0, false);
        let in_view = self.in_from_left(x, if inside { cursor } else { width });
        let mark = self.left_mark();
        let (_, height, cell, _) = self.chrome.metrics[0];
        self.cursor.rect = Some(if !in_view && mark > 0.0 {
            (pen.x0, pen.y, mark, height, AT_ROW_TOP, Some(CharCell { x: pen.x0, width: mark, byte: None }))
        } else {
            let at = if in_view {
                shows_glyphs(&item.shown).then_some(CharCell { x: x - pen.shift, width: cursor, byte })
            } else {
                self.cursor.first_in_view = Some(pen.start);
                None
            };
            let width = if Px(place.x) == Px(x - pen.shift) { cursor } else { cell };
            (place.x, pen.y, width, pen.height, item.ascent, at)
        });
        self.end.point = Some(place);
    }
}

impl Walk<'_> {
    /// Each glyph records the source byte relative to this row's start.
    fn paint(&mut self, frame: &mut FrameGlyphBuilder<'_>, resolver: &mut FontResolver, item: &Character<'_>, width: f32, visible: bool, at_point: bool) {
        let pen = &self.pen;
        let byte = item.byte.checked_sub(pen.start).and_then(|at| u32::try_from(at).ok());
        let mark = frame.rows.len();
        let cursor = match &item.shown {
            Shown::Tab | Shown::Stretch(_) => {
                let tab = matches!(item.shown, Shown::Tab);
                if visible && (tab || width > 0.0) { self.stretch(frame, item, width); }
                // A stretch cursor is no wider than a column.
                let cell = self.chrome.metrics[0].2;
                if tab { width.min(cell) } else { width.clamp(0.0, cell) }
            }
            Shown::Image(image) => {
                if visible {
                    let slot = Rect::new(self.chrome.area.x - pen.shift + pen.x, self.chrome.area.y + pen.y, width, item.height);
                    paint_image(frame, image, slot, &self.chrome.snapshot.faces[item.index], item.id);
                    // The slot and every component of the image move together.
                    self.ink.images.extend((mark..frame.rows.len()).map(|at| (at, item.ascent)));
                }
                width
            }
            Shown::Glyphs(glyphs) => self.glyphs(frame, item, *glyphs, visible),
            Shown::Composed { end, advance } => {
                if visible { self.composed(frame, resolver, item, *end, *advance); }
                self.cursor.composed = (pen.x, *advance + item.step.lead, byte);
                *advance + item.step.lead
            }
            Shown::Inside => 0.0,
        };
        frame.set_char_bytes(mark, byte);
        if visible && !matches!(item.shown, Shown::Inside) {
            self.ink.settle |= shows_glyphs(&item.shown) && item.step.top > 0.0;
            if self.cursor.first_in_view == Some(pen.start) {
                self.cursor.first_in_view = None;
                if let Some(rect) = self.cursor.rect.as_mut() {
                    let cell = CharCell { x: pen.x - pen.shift, width: cursor, byte };
                    (rect.4, rect.5) = (item.ascent, shows_glyphs(&item.shown).then_some(cell));
                }
            }
        }
        if at_point { self.point(item, width, cursor, byte); }
    }

    fn stretch(&self, frame: &mut FrameGlyphBuilder<'_>, item: &Character<'_>, width: f32) {
        let x = self.chrome.area.x - self.pen.shift + self.pen.x;
        let y = self.chrome.area.y + self.pen.y;
        let fill = color(self.chrome.snapshot.faces[item.index].background);
        let look = StretchLook {
            edges: if item.step.boxed { edges(item.opening, item.step.ends) } else { Edges::Both },
            tree: item.stretch.and_then(|s| s.tree.as_ref()).map(|t| Box::new(tree::connector(t))),
            rule: item.stretch.and_then(|s| s.rule).map(tree::rule),
        };
        frame.add_stretch((x, y, frame.slot_row(y)), (width, item.height), fill, item.id, look);
    }

    /// The left side of a box is a spacer. Its right side belongs to the
    /// last glyph, and the cursor covers the first glyph and its sides.
    fn glyphs(&self, frame: &mut FrameGlyphBuilder<'_>, item: &Character<'_>, glyphs: Glyphs, visible: bool) -> f32 {
        let area = self.chrome.area;
        let (ox, top) = (area.x - self.pen.shift, area.y + self.pen.y);
        if visible { self.leading_side(frame, item, ox + self.pen.x, top); }
        let step = &item.step;
        let cell = self.chrome.metrics[item.index].2;
        let (mut at, mut first) = (self.pen.x + step.lead, None);
        for (n, ch) in glyphs.chars().enumerate() {
            let last = n + 1 == glyphs.len;
            let width = advance(frame, item.id, ch, cell) + if last { step.trail } else { 0.0 };
            if visible && at - self.pen.shift < area.width {
                let sides = if step.boxed { edges(step.side == 0.0 && n == 0 && item.opening, last && step.ends) } else { Edges::Both };
                if let Some(shown) = self.chrome.glyphless.get(item.index, ch) {
                    let trail = if step.boxed { width - px::signed(i64::from(shown.width)) } else { 0.0 };
                    let at = self.chrome.glyphless.paint(frame, (item.index, item.id), shown, (ox + at, top),
                                                        (item.ascent, item.height), crate::glyphless::Cell::Text { trail });
                    if step.boxed { set_glyph_box_edges(frame, at, sides); }
                } else {
                    frame.add_char(ch, (ox + at, top, frame.slot_row(top)), (width, item.height, item.ascent), item.id, sides);
                }
            }
            first.get_or_insert(width);
            at += width;
        }
        first.unwrap_or(cell) + step.lead
    }

    fn leading_side(&self, frame: &mut FrameGlyphBuilder<'_>, item: &Character<'_>, x: f32, y: f32) {
        if item.step.lead > 0.0 {
            let background = color(self.chrome.snapshot.faces[item.index].background);
            frame.add_stretch((x, y, frame.slot_row(y)), (item.step.lead, item.height), background, item.id, StretchLook { edges: Edges::Left, ..StretchLook::default() });
        }
    }

    fn composed(&self, frame: &mut FrameGlyphBuilder<'_>, resolver: &mut FontResolver, item: &Character<'_>, end: usize, advance: f32) {
        let x = self.chrome.area.x - self.pen.shift + self.pen.x;
        let y = self.chrome.area.y + self.pen.y;
        self.leading_side(frame, item, x, y);
        let cluster = &self.chrome.snapshot.text.utf8[item.byte..end];
        publish_selected_glyph(frame, resolver, item.id, cluster);
        let step = &item.step;
        let sides = if step.boxed { edges(step.side == 0.0 && item.opening, step.ends) } else { Edges::Both };
        frame.add_composed_char((cluster, item.ch), (x + step.lead, y, frame.slot_row(y)), (advance + step.trail, item.height, item.ascent), item.id, sides);
    }
}

/// The slot in the face's background, then its image, native surface or
/// failed-image outline, and any relief around the slice.
fn paint_image(frame: &mut FrameGlyphBuilder<'_>, image: &InlineImage, slot: Rect, face: &Face, id: FaceId) {
    frame.add_stretch((slot.x, slot.y, frame.slot_row(slot.y)), (slot.width, slot.height), color(face.background), id, StretchLook::default());
    let (sx, sy, sw, sh) = image.source;
    let (left, top) = (slot.x + px::signed(image.body_x), slot.y + px::signed(image.body_y));
    let (width, height) = (px::signed(sw), px::signed(sh));
    if image.image != 0 {
        let full_width = px::signed(image.full.0.max(1));
        let full_height = px::signed(image.full.1.max(1));
        let source = ImageSourceRect::new(px::signed(sx) / full_width, px::signed(sy) / full_height, width / full_width, height / full_height)
            .unwrap_or(ImageSourceRect::FULL);
        frame.add_image((ImageId::new(image.image), source), (left, top, frame.slot_row(top)), (width, height), slot, id);
    } else if image.surface != 0 {
        frame.add_surface((SurfaceId::new(image.surface), image.presentation), (left, top, frame.slot_row(top)), (width, height), id);
    } else {
        let ink = color(face.foreground);
        for (x, y, w, h) in [(left, top, width, 1.0), (left, top + height - 1.0, width, 1.0),
                             (left, top, 1.0, height), (left + width - 1.0, top, 1.0, height)] {
            frame.add_stretch((x, y, frame.slot_row(y)), (w, h), ink, id, StretchLook::default());
        }
    }
    let base = image.relief_background.unwrap_or_else(|| {
        let [red, green, blue] = face.background;
        u32::from_be_bytes([0, red, green, blue])
    });
    for (x, y, w, h, pixel) in relief_strips(image, slot.x, slot.y, base) {
        frame.add_stretch((x, y, frame.slot_row(y)), (w, h), Color::from_pixel(pixel), id, StretchLook::default());
    }
}
