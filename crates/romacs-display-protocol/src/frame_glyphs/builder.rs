//! [`FrameGlyphBuilder`]: how glyphs are added to a [`FrameGlyphBuffer`].

use std::ops::{Deref, DerefMut};

use super::{DisplaySlotId, FrameGlyph, FrameGlyphBuffer, FringeSide, GlyphRowRole, RuleStyle, TreeConnector};
use crate::face::BoxVerticalEdges;
use crate::image::ImageSourceRect;
use crate::types::{Color, DisplayWindowId, FaceId, ImageId, Px, Rect, SurfaceId};

/// Where a glyph goes: its left edge X, its top Y, and the grid row of its
/// slot, [`FrameGlyphBuffer::slot_row`] of the top it has unraised.
pub type GlyphAt = (f32, f32, u32);

/// What a stretch draws besides its fill: the box edges it owns, a reply
/// tree's connector and a `:rule` line.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StretchLook {
    pub edges: BoxVerticalEdges,
    pub tree: Option<Box<TreeConnector>>,
    pub rule: Option<RuleStyle>,
}

/// A frame being drawn into, and the window, row role and clip every glyph
/// added through it takes ([`Self::set_draw_context`]). The frame stays
/// plain data: what it reads and keeps goes straight through (`Deref`);
/// only adding glyphs is done here, each glyph described whole.
#[derive(Debug)]
pub struct FrameGlyphBuilder<'a> {
    frame: &'a mut FrameGlyphBuffer,
    window_id: DisplayWindowId,
    row_role: GlyphRowRole,
    clip_rect: Option<Rect>,
}

impl Deref for FrameGlyphBuilder<'_> {
    type Target = FrameGlyphBuffer;

    fn deref(&self) -> &FrameGlyphBuffer {
        self.frame
    }
}

impl DerefMut for FrameGlyphBuilder<'_> {
    fn deref_mut(&mut self) -> &mut FrameGlyphBuffer {
        self.frame
    }
}

impl<'a> FrameGlyphBuilder<'a> {
    /// Draw into FRAME, in window 0's text rows, unclipped, until
    /// [`Self::set_draw_context`] says otherwise.
    pub fn new(frame: &'a mut FrameGlyphBuffer) -> Self {
        Self { frame, window_id: DisplayWindowId::new(0), row_role: GlyphRowRole::Text, clip_rect: None }
    }

    /// The window, row role and clip of the glyphs added from now on.
    pub fn set_draw_context(&mut self, window_id: DisplayWindowId, row_role: GlyphRowRole, clip_rect: Option<Rect>) {
        self.window_id = window_id;
        self.row_role = row_role;
        self.clip_rect = clip_rect;
    }

    /// The slot of a glyph at X on grid row ROW of the current window.
    fn slot(&self, x: f32, row: u32) -> DisplaySlotId {
        let col = u16::try_from(Px(x).cells_rounded(Px(self.frame.char_width)).get()).unwrap_or(u16::MAX);
        DisplaySlotId { window_id: self.window_id, row, col }
    }

    /// Add a background rectangle, which belongs to no window.
    pub fn add_background(&mut self, x: f32, y: f32, width: f32, height: f32, color: Color) {
        self.frame.rows.push(FrameGlyph::Background { bounds: Rect::new(x, y, width, height), color });
    }

    /// Add CH at AT in face `face_id` owning box EDGES, WIDTH wide, HEIGHT
    /// tall with its baseline ASCENT below its top.
    pub fn add_char(&mut self, ch: char, at: GlyphAt, metrics: (f32, f32, f32), face_id: FaceId, edges: BoxVerticalEdges) {
        self.push_char((ch, None), at, metrics, face_id, edges);
    }

    /// [`Self::add_char`] for TEXT, a composed (multi-codepoint) character
    /// drawn through BASE's font: an emoji ZWJ sequence, a base and its
    /// combining marks.
    pub fn add_composed_char(&mut self, (text, base): (&str, char), at: GlyphAt, metrics: (f32, f32, f32), face_id: FaceId, edges: BoxVerticalEdges) {
        self.push_char((base, Some(text.into())), at, metrics, face_id, edges);
    }

    fn push_char(&mut self, (ch, composed): (char, Option<Box<str>>), (x, y, row): GlyphAt, (width, height, ascent): (f32, f32, f32), face_id: FaceId, box_vertical_edges: BoxVerticalEdges) {
        let glyph = FrameGlyph::Char {
            window_id: self.window_id,
            row_role: self.row_role,
            clip_rect: self.clip_rect,
            ink_clip: None,
            slot_id: self.slot(x, row),
            char: ch,
            composed,
            x,
            y,
            baseline: y + ascent,
            width,
            height,
            ascent,
            face_id,
            box_vertical_edges,
            byte: None,
        };
        self.frame.rows.push(glyph);
    }

    /// Name BYTE, a buffer character's from its row's start, as what
    /// the characters from glyph FROM on show: the glyphs layout just
    /// made of it.
    pub fn set_char_bytes(&mut self, from: usize, byte: Option<u32>) {
        self.frame.rows.update(from..usize::MAX, |_, glyph| if let FrameGlyph::Char { byte: at, .. } = glyph {
            *at = byte;
        });
    }

    /// Add PLACED, a frozen row placed for this frame.
    pub fn place_row(&mut self, placed: crate::display_rows::PlacedRow) {
        self.frame.rows.place(placed);
    }

    /// Add a stretch (whitespace) at AT, WIDTH by HEIGHT, filled with BG,
    /// in face `face_id`, drawing what LOOK adds.
    pub fn add_stretch(&mut self, at: GlyphAt, (width, height): (f32, f32), bg: Color, face_id: FaceId, look: StretchLook) {
        let (x, y, row) = at;
        let glyph = FrameGlyph::Stretch {
            window_id: self.window_id,
            row_role: self.row_role,
            clip_rect: self.clip_rect,
            slot_id: self.slot(x, row),
            x,
            y,
            width,
            height,
            bg,
            face_id,
            box_vertical_edges: look.edges,
            tree: look.tree,
            rule: look.rule,
        };
        self.frame.rows.push(glyph);
    }

    /// Add IMAGE's SOURCE part drawn at AT, WIDTH by HEIGHT, in its SLOT
    /// (the cell it takes, margins included), on face `face_id`'s background.
    pub fn add_image(&mut self, (image, source): (ImageId, ImageSourceRect), at: GlyphAt, (width, height): (f32, f32), slot: Rect, face_id: FaceId) {
        let (x, y, row) = at;
        let glyph = FrameGlyph::Image {
            window_id: self.window_id,
            row_role: self.row_role,
            clip_rect: self.clip_rect,
            slot_id: Some(self.slot(x, row)),
            image_id: image,
            source_rect: source,
            slot_rect: slot,
            box_rect: Rect::new(x, y, width, height),
            x,
            y,
            width,
            height,
            face_id,
            box_vertical_edges: BoxVerticalEdges::Both,
        };
        self.frame.rows.push(glyph);
    }

    /// Add shader surface SURFACE, fit as PRESENTATION says, at AT, WIDTH by
    /// HEIGHT, in face `face_id`.
    pub fn add_surface(&mut self, (surface, presentation): (SurfaceId, crate::SurfacePresentation), at: GlyphAt, (width, height): (f32, f32), face_id: FaceId) {
        let (x, y, row) = at;
        let glyph = FrameGlyph::Surface {
            window_id: self.window_id,
            row_role: self.row_role,
            clip_rect: self.clip_rect,
            slot_id: Some(self.slot(x, row)),
            surface_id: surface,
            presentation,
            x,
            y,
            width,
            height,
            face_id,
            box_vertical_edges: BoxVerticalEdges::Both,
        };
        self.frame.rows.push(glyph);
    }

    /// Add a fringe bitmap whose bits are registered
    /// ([`FrameGlyphBuffer::register_fringe_bitmap`]).
    pub fn push_fringe_bitmap(&mut self, (x, y, width, height): (f32, f32, f32, f32), bitmap_index: u16, face_id: FaceId, side: FringeSide) {
        self.frame.rows.push(FrameGlyph::FringeBitmap {
            window_id: self.window_id,
            row_role: self.row_role,
            clip_rect: self.clip_rect,
            x,
            y,
            width,
            height,
            bitmap_index,
            face_id,
            side,
        });
    }

    /// Add a window border rectangle.
    pub fn add_border(&mut self, x: f32, y: f32, width: f32, height: f32, color: Color) {
        self.frame.rows.push(FrameGlyph::Border {
            window_id: self.window_id,
            row_role: self.row_role,
            clip_rect: self.clip_rect,
            x,
            y,
            width,
            height,
            color,
        });
    }
}
