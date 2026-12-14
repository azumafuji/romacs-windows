//! Painting around the rows of a window once layout has placed them.
//! Both layout passes supply their own geometry and realised faces.

use crate::fringe::{self, RowMarks};
use crate::{CursorRect, Glyphless, Metrics, add_cursor, advance, box_step, color, edges, face_at,
            glyph_of, pane_headers, px, set_glyph_box_edges, settle_row};
use romacs_display_protocol::frame_glyphs::{GlyphRowRole, StretchLook};
use romacs_display_protocol::{BoxVerticalEdges as Edges, Color, DisplayWindowId, FaceId, FrameGlyph,
                              FrameGlyphBuilder, Rect};
use romacs_layout_input::{Decor, FaceHandle, Row, Stretch, StretchWidth, TextSlice, WindowSnapshot, stretch_advance};

pub(crate) struct Chrome<'a> {
    pub snapshot: &'a WindowSnapshot,
    pub window: DisplayWindowId,
    pub area: Rect,
    pub face_base: u32,
    pub metrics: &'a [Metrics],
    pub glyphless: &'a Glyphless,
}

impl Chrome<'_> {
    /// Fringes and line numbers precede the cursor. The header and mode
    /// line then span the window including its margins and fringes.
    pub(crate) fn paint(&self, frame: &mut FrameGlyphBuilder<'_>, rows: &[Row], marks: &[RowMarks], reached_end: bool,
                        (cursor, rect): (Option<(bool, Color)>, Option<CursorRect>), (top, header): (f32, f32)) -> Result<(), String> {
        let (ox, oy, body_height) = (self.area.x, self.area.y, self.area.height);
        let snapshot = self.snapshot;
        fringe::paint(frame, snapshot, rows, marks, &fringe::Area {
            ox, oy, body_height, line: self.metrics[0].1, text_len: snapshot.text.utf8.len(), reached_end, face_base: self.face_base,
        })?;
        self.line_numbers(frame, rows);
        add_cursor(frame, snapshot, (ox, oy, body_height), cursor, rect);
        let (left, right) = snapshot.chrome.insets();
        let width = px::of(left + snapshot.width + right);
        let left = px::of(left);
        let stretches = &snapshot.band_stretches;
        // Each band's faces are the next table after the previous one.
        let mut base = self.face_base;
        if let Some(text) = &snapshot.header_line {
            let bounds = Rect::new(ox - left, top, width, header);
            base = self.band(frame, (text, snapshot.header_line_face), bounds, (&stretches.header_line, left), GlyphRowRole::HeaderLine, base)?;
        }
        if let Some(text) = &snapshot.mode_line {
            let bounds = Rect::new(ox - left, oy + body_height, width, px::of(snapshot.height) - header - body_height);
            self.band(frame, (text, snapshot.mode_line_face), bounds, (&stretches.mode_line, left), GlyphRowRole::ModeLine, base)?;
        }
        Ok(())
    }

    /// The line number's width, label and current-line status at BYTE.
    pub(crate) fn gutter(&self, byte: usize) -> (f32, Option<&str>, bool) {
        let numbers = self.snapshot.line_numbers.as_ref();
        let cell = numbers.map_or(0.0, |n| self.metrics[n.face.0 as usize].2);
        crate::window::gutter(numbers, cell, byte)
    }

    /// A continuation row keeps its line number's face and width, in blanks.
    fn line_numbers(&self, frame: &mut FrameGlyphBuilder<'_>, rows: &[Row]) {
        let Some(numbers) = &self.snapshot.line_numbers else { return };
        frame.set_draw_context(self.window, GlyphRowRole::LineNumber, Some(self.area));
        for row in rows.iter().filter(|r| r.y < self.area.height && r.y + r.height > 0.0) {
            let (gutter, label, current) = self.gutter(row.start);
            let index = if current { numbers.current.0 } else { numbers.face.0 };
            let id = FaceId::new(self.face_base + index);
            let (ascent, height, cell, _) = self.metrics[index as usize];
            let blanks = if label.is_none() { px::cells(gutter / cell) } else { 0 };
            let mut at = 0.0;
            for ch in label.unwrap_or_default().chars().chain(std::iter::repeat_n(' ', blanks)) {
                if at >= self.area.width { break; }
                let width = advance(frame, id, ch, cell);
                glyph_of(frame, ch, self.area.x + at, self.area.y + row.y, width, (ascent, height), id);
                at += width;
            }
        }
    }

    /// Publish copies of the window's faces on this band's background.
    fn copy_faces(&self, frame: &mut FrameGlyphBuilder<'_>, previous: u32, background: Color) -> Result<u32, String> {
        let len = u32::try_from(self.snapshot.faces.len()).map_err(|e| e.to_string())?;
        let base = previous.checked_add(len).ok_or("too many faces")?;
        base.checked_add(len).ok_or("too many faces")?;
        for index in 0..len {
            let source = FaceId::new(self.face_base + index);
            let target = FaceId::new(base + index);
            let Some(mut copied) = frame.faces.get(&source).cloned() else { continue };
            copied.id = target;
            copied.background = background;
            frame.faces.insert(target, copied);
            if let Some(chars) = frame.char_fonts.get(&source).cloned() {
                frame.char_fonts.insert(target, chars);
            }
        }
        Ok(base)
    }

    /// The band's face fills its rest (`display_mode_line`). A boxed run
    /// continues into the fill if the band itself is boxed.
    fn band(&self, frame: &mut FrameGlyphBuilder<'_>, (text, face): (&TextSlice, FaceHandle), bounds: Rect,
            (stretches, text_left): (&[Stretch], f32), role: GlyphRowRole, previous: u32) -> Result<u32, String> {
        let default = &self.snapshot.faces[face.0 as usize];
        let background = color(default.background);
        frame.add_background(bounds.x, bounds.y, bounds.width, bounds.height, background);
        frame.set_draw_context(self.window, role, Some(bounds));
        let base = self.copy_faces(frame, previous, background)?;
        let fill_boxed = default.decor.boxed.is_some();
        let first = frame.rows.len();
        let row = frame.slot_row(bounds.y);
        let (mut x, mut box_open, mut boxed_top) = (0.0, false, false);
        let mut open_glyph = None;
        let mut stretches = stretches.iter().peekable();
        for (byte, ch) in text.utf8.char_indices() {
            let handle = face_at(text, byte, face.0);
            let id = FaceId::new(base + handle);
            let index = handle as usize;
            while stretches.peek().is_some_and(|s| s.byte < byte) { stretches.next(); }
            let stretch = stretches.next_if(|s| s.byte == byte);
            let step = box_step(&self.snapshot.faces, text, (face.0, index), (byte, ch), stretch.is_none(), box_open, fill_boxed);
            let opening = !box_open;
            box_open = step.open;
            let at = (bounds.x + x, bounds.y, row);
            if let Some(stretch) = stretch {
                let advance = band_advance(stretch.width, x, text_left);
                if x < bounds.width && advance > 0.0 && self.snapshot.faces[index].decor != Decor::default() {
                    let sides = if step.boxed { edges(opening, step.ends) } else { Edges::Both };
                    frame.add_stretch(at, (advance.min(bounds.width - x), bounds.height), background, id, StretchLook { edges: sides, ..StretchLook::default() });
                    boxed_top |= step.boxed && step.top > 0.0;
                    open_glyph = step.open.then_some(frame.rows.len() - 1);
                }
                x += advance;
            } else {
                let width = advance(frame, id, ch, self.metrics[index].2);
                if x < bounds.width {
                    let cell = self.character(frame, (index, id), (ch, width), at, background, &step);
                    if step.boxed { set_glyph_box_edges(frame, cell, edges(step.side == 0.0 && opening, step.ends)); }
                    boxed_top |= step.top > 0.0;
                    open_glyph = step.open.then_some(cell);
                }
                x += width + step.lead + step.trail;
            }
        }
        if x < bounds.width && default.decor != Decor::default() {
            let edges = if fill_boxed && box_open { Edges::Right } else { Edges::Both };
            frame.add_stretch((bounds.x + x, bounds.y, row), (bounds.width - x, bounds.height), background,
                              FaceId::new(base + face.0), StretchLook { edges, ..StretchLook::default() });
        } else if let Some(at) = open_glyph { close_box(frame, at, bounds); }
        if boxed_top { settle_row(frame, first, (bounds.y, bounds.height), true, &[], (self.metrics, base), (&mut None, 0.0)); }
        pane_headers::column_header_rule(frame, self.snapshot, role, bounds);
        Ok(base)
    }

    /// A box's left side is a spacer. Its right side belongs to the
    /// character's cell, the background for a glyphless character.
    fn character(&self, frame: &mut FrameGlyphBuilder<'_>, (index, id): (usize, FaceId), (ch, width): (char, f32),
                 (x, y, row): (f32, f32, u32), background: Color, step: &crate::BoxStep) -> usize {
        let (ascent, height, ..) = self.metrics[index];
        if step.lead > 0.0 {
            frame.add_stretch((x, y, row), (step.lead, height), background, id, StretchLook { edges: Edges::Left, ..StretchLook::default() });
        }
        if let Some(shown) = self.glyphless.get(index, ch) {
            self.glyphless.paint(frame, (index, id), shown, (x + step.lead, y), (ascent, height), crate::glyphless::Cell::Text { trail: step.trail })
        } else {
            frame.add_char(ch, (x + step.lead, y, row), (width + step.trail, height, ascent), id, Edges::Both);
            frame.rows.len() - 1
        }
    }
}

/// A band's :align-to is measured from the left edge of the text area.
fn band_advance(width: StretchWidth, x: f32, text_left: f32) -> f32 {
    let width = match width {
        StretchWidth::AlignTo(target) => StretchWidth::AlignTo(target.saturating_add(px::truncate(text_left))),
        StretchWidth::Width { .. } => width,
    };
    px::narrow(stretch_advance(width, f64::from(x), f64::from(x), None))
}

/// Close a box run cut off at the band's edge, clipping its final cell
/// so the right edge shows (pgtkterm.c).
fn close_box(frame: &mut FrameGlyphBuilder<'_>, at: usize, bounds: Rect) {
    let closed = match frame.rows.get(at).and_then(|glyph| glyph.box_vertical_edges()) {
        Some(Edges::Left | Edges::Both) => Edges::Both,
        _ => Edges::Right,
    };
    set_glyph_box_edges(frame, at, closed);
    frame.rows.update(at..at + 1, |_, glyph| if let FrameGlyph::Char { x, width, .. } | FrameGlyph::Stretch { x, width, .. } = glyph {
        *width = width.min(bounds.x + bounds.width - *x).max(0.0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_display_protocol::{FrameGlyphBuffer, Px};
    use romacs_layout_input::LineNumbers;

    #[test]
    fn continuation_blanks_keep_the_current_face_and_stop_at_the_window_edge() {
        let mut snapshot = crate::metrics_snapshot(&crate::test_fonts::face("monospace", 16.0));
        snapshot.faces.push(snapshot.faces[0].clone());
        snapshot.line_numbers = Some(LineNumbers {
            columns: 3, face: FaceHandle(0), current: FaceHandle(1), labels: vec![(0, " 8 ".into(), true)],
        });
        let chrome = Chrome {
            snapshot: &snapshot, window: DisplayWindowId::new(1), area: Rect::new(2.0, 3.0, 21.0, 20.0), face_base: 4,
            metrics: &[(8.0, 10.0, 10.0, 10.0), (8.0, 10.0, 5.0, 5.0)], glyphless: &Glyphless::default(),
        };
        let rows = [Row { start: 0, y: 0.0, height: 10.0 }, Row { start: 1, y: 10.0, height: 10.0 }];
        let mut frame = FrameGlyphBuffer::with_size(32.0, 32.0);
        chrome.line_numbers(&mut FrameGlyphBuilder::new(&mut frame), &rows);
        let chars: Vec<_> = frame.glyphs().filter_map(|glyph| match glyph {
            FrameGlyph::Char { char, face_id, x, y, .. } => Some((char, face_id, Px(x), Px(y))),
            _ => None,
        }).collect();
        assert_eq!(chars.len(), 8);
        assert!(chars.iter().all(|c| c.1 == FaceId::new(5)));
        assert_eq!(chars.iter().map(|c| c.0).collect::<String>(), " 8      ");
        assert_eq!(chars[7], (' ', FaceId::new(5), Px(22.0), Px(13.0)));
    }

    #[test]
    fn band_alignment_keeps_integer_precision_and_saturates_at_the_limit() {
        let width = |target, x| Px(band_advance(StretchWidth::AlignTo(target), x, 2.0));
        assert_eq!(width(16_777_217, 16_777_216.0), Px(3.0));
        assert_eq!(width(i64::MAX, 0.0), Px(px::signed(i64::MAX)));
    }
}
