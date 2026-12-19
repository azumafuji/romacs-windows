//! A row's glyphs frozen once, when its line's cache keeps them
//! (`DisplayRow`), and placed in each frame that shows the row
//! (`PlacedRow`): the frame takes the row with one count, never a copy of
//! its glyphs. What depends on where the row is shown is the placement's:
//! its origin, its clips, and the face ids its line's faces have in this
//! frame's table (`Ids`).

use std::sync::Arc;

use crate::faces::Fonts;
use crate::ink;
use crate::line::LineText;
use crate::wrap::{Fill, Ink, Op};
use romacs_display_protocol::display_rows::{DisplayRow, Look, PlacedRow, RowExtra, RowGlyph, RowInk, RowKind};
use romacs_display_protocol::frame_glyphs::{FrameGlyphBuilder, GlyphRowRole};
use romacs_display_protocol::image::ImageSourceRect;
use romacs_display_protocol::{BoxVerticalEdges, Color, DisplayWindowId, FaceId, ImageId, Rect, SurfaceId};

/// The face ids a window's table takes in its frame: BASE its first, LEN
/// its length.
#[derive(Clone, Copy)]
pub(crate) struct Ids {
    pub(crate) base: u32,
    pub(crate) len: u32,
}

impl Ids {
    /// The id of INK of the face at its slot's table index (SLOTS): the
    /// face's, or its digit or box-line face's, published above the
    /// table's band copies.
    fn of(self, (slot, ink): (u16, RowInk), slots: &[u32]) -> FaceId {
        let (index, derived) = (slots[usize::from(slot)], self.base + 3 * self.len);
        match ink {
            RowInk::Face => FaceId::new(self.base + index),
            RowInk::Digits => FaceId::new(derived + 2 * index),
            RowInk::Line => FaceId::new(derived + 2 * index + 1),
        }
    }

    /// Each ink's face id for a line whose slots are at the table indexes
    /// SLOTS, in palette order (`RowInk::at`).
    fn palette(self, slots: &[u32]) -> Arc<[FaceId]> {
        (0..slots.len()).filter_map(|slot| u16::try_from(slot).ok())
            .flat_map(|slot| RowInk::ALL.map(|ink| self.of((slot, ink), slots)))
            .collect()
    }
}

/// INK's slot and which of the slot's faces it is.
fn split(ink: Ink) -> (u16, RowInk) {
    match ink {
        Ink::Face(slot) => (slot, RowInk::Face),
        Ink::Digits(slot) => (slot, RowInk::Digits),
        Ink::Line(slot) => (slot, RowInk::Line),
    }
}

/// A frozen glyph of no extra but KIND's, inked INK inside EDGES of its box.
fn frozen(kind: RowKind, (x, y, dy): (f32, f32, f32), (width, height, ascent): (f32, f32, f32), (ink, edges): (Ink, BoxVerticalEdges)) -> RowGlyph {
    let (slot, ink) = split(ink);
    RowGlyph { x, y, dy, width, height, ascent, ch: 0, byte: RowGlyph::NO_BYTE, slot, kind, look: Look::new(edges, ink) }
}

/// OPS, a row of LINE's glyphs, frozen: each stretch's fill as LINE's
/// faces paint it.
pub(crate) fn freeze(ops: &[Op], line: &LineText) -> DisplayRow {
    let fill = |fill: Fill| match fill {
        Fill::Background(slot) => line.faces[slot as usize].background,
        Fill::Foreground(slot) => line.faces[slot as usize].foreground,
        Fill::Pixel(pixel) => Color::from_pixel(pixel),
    };
    let mut extras = Vec::new();
    let mut extra = |extra: RowExtra| { extras.push(extra); u32::try_from(extras.len() - 1).unwrap_or(u32::MAX) };
    let glyphs = ops.iter().map(|op| match op {
        Op::Char { ch, x, y, dy, width, height, ascent, ink, edges, byte } => RowGlyph {
            ch: u32::from(*ch), byte: byte.unwrap_or(RowGlyph::NO_BYTE),
            ..frozen(RowKind::Char, (*x, *y, *dy), (*width, *height, *ascent), (*ink, *edges))
        },
        Op::Composed { text, ch, x, dy, width, height, ascent, slot, edges, byte } => RowGlyph {
            ch: extra(RowExtra::Composed { text: text.clone(), base: *ch }), byte: byte.unwrap_or(RowGlyph::NO_BYTE),
            ..frozen(RowKind::Composed, (*x, 0.0, *dy), (*width, *height, *ascent), (Ink::Face(*slot), *edges))
        },
        Op::Stretch { x, y, dy, width, height, fill: colour, ink, edges, tree, rule } => RowGlyph {
            ch: extra(RowExtra::Stretch { bg: fill(*colour), tree: tree.clone(), rule: *rule }),
            ..frozen(RowKind::Stretch, (*x, *y, *dy), (*width, *height, 0.0), (*ink, *edges))
        },
        Op::Image { image, x, y, dy, width, height, source, slot, face } => {
            let source = ImageSourceRect::new(source[0], source[1], source[2], source[3]).unwrap_or(ImageSourceRect::FULL);
            RowGlyph { ch: extra(RowExtra::Image { image: ImageId::new(*image), source, slot: *slot }),
                ..frozen(RowKind::Image, (*x, *y, *dy), (*width, *height, 0.0), (Ink::Face(*face), BoxVerticalEdges::Both)) }
        }
        Op::Surface { surface, x, y, dy, width, height, face } => RowGlyph {
            ch: extra(RowExtra::Surface(SurfaceId::new(surface.0), surface.1)),
            ..frozen(RowKind::Surface, (*x, *y, *dy), (*width, *height, 0.0), (Ink::Face(*face), BoxVerticalEdges::Both))
        },
    }).collect();
    DisplayRow::new(glyphs, extras)
}

/// Where a window's text rows are placed: its window, its text area and
/// the room its ink may take beside it, and its faces' ids.
pub(crate) struct Window {
    pub(crate) id: DisplayWindowId,
    pub(crate) area: Rect,
    pub(crate) room: ink::Room,
    pub(crate) ids: Ids,
}

/// Place ROW, a line's row whose slots are at the table indexes SLOTS, in
/// FRAME with its origin at ORIGIN in WINDOW's text area, its ink cut on
/// the left when SCROLLED and on the right when TRUNCATED; its composed
/// sequences' glyphs published through FONTS.
pub(crate) fn place(frame: &mut FrameGlyphBuilder<'_>, (row, slots): (&Arc<DisplayRow>, &[u32]), (origin, scrolled, truncated): ((f32, f32), bool, bool),
                    window: &Window, fonts: &mut Fonts<'_>) {
    let palette = window.ids.palette(slots);
    // Only characters ink under it: a row of none has none.
    let mut chars = row.glyphs.iter().filter(|glyph| matches!(glyph.kind, RowKind::Char | RowKind::Composed)).peekable();
    let ink_clip = chars.peek().is_some()
        .then(|| ink::widened(window.area, window.room, (scrolled, truncated), chars.map(|glyph| (origin.0 + glyph.x, glyph.width))))
        .flatten();
    let placed = PlacedRow { origin, window: window.id, role: GlyphRowRole::Text, clip: Some(window.area), ink_clip,
        cell: (frame.char_width, frame.char_height), palette, row: Arc::clone(row) };
    if row.flags.composed && let Some(resolver) = fonts.resolver() {
        for glyph in placed.row.glyphs.iter().filter(|glyph| glyph.kind == RowKind::Composed) {
            if let Some(RowExtra::Composed { text, .. }) = placed.row.extra(glyph) {
                crate::publish_selected_glyph(frame, resolver, placed.face(glyph), text);
            }
        }
    }
    frame.place_row(placed);
}
