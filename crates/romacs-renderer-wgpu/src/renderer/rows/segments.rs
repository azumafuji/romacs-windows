//! A frame's glyphs cut into rows. A row layout placed from its line's
//! cache is one (`Glyphs::Placed`): known by its id, it is read as glyphs
//! only when tessellated. Glyphs made one by one are cut into runs of one
//! window's characters, stretches and media whose cells overlap
//! vertically, the visual row that underline, band and box runs keep to
//! (an underline over glyphs of two heights, a CJK fallback taller than
//! its ASCII neighbours).
//!
//! Window backgrounds, borders and fringe bitmaps are drawn apart, every
//! frame: they span rows, or read where they are (a periodic fringe tiles
//! from its absolute row).

use romacs_display_protocol::display_rows::{FrameRow, FrameRows, PlacedRow};
use romacs_display_protocol::frame_glyphs::FrameGlyph;
use romacs_display_protocol::types::{DisplayWindowId, Rect};

/// A row's glyphs: a placed row's, or a run of the frame's own.
pub(super) enum Glyphs<'f> {
    Placed(&'f PlacedRow),
    Loose(Vec<&'f FrameGlyph>),
}

/// One row of a frame.
pub(super) struct Segment<'f> {
    pub(super) glyphs: Glyphs<'f>,
    pub(super) window: DisplayWindowId,
    /// The top and bottom of its glyphs' cells.
    pub(super) top: f32,
    pub(super) bottom: f32,
    /// The frame rows every clip of its glyphs lets through.
    pub(super) clip: (f32, f32),
}

impl Segment<'_> {
    /// Whether it may hold a glyph in BOUNDS of WINDOW.
    pub(super) fn meets(&self, window: DisplayWindowId, bounds: Rect) -> bool {
        self.window == window && self.top < bounds.y + bounds.height && bounds.y < self.bottom
    }

    /// WITH given its glyphs as the frame's, in order: a placed row's read
    /// for it.
    pub(super) fn with_glyphs<T>(&self, with: impl FnOnce(&[&FrameGlyph]) -> T) -> T {
        match &self.glyphs {
            Glyphs::Loose(glyphs) => with(glyphs),
            Glyphs::Placed(placed) => {
                let owned: Vec<FrameGlyph> = placed.glyphs().collect();
                crate::cost::add(crate::cost::GLYPHS_WALKED, owned.len());
                with(&owned.iter().collect::<Vec<_>>())
            }
        }
    }
}

/// Whether GLYPH is drawn apart from the rows, every frame.
pub(super) fn direct(glyph: &FrameGlyph) -> bool {
    matches!(glyph, FrameGlyph::Background { .. } | FrameGlyph::Border { .. } | FrameGlyph::FringeBitmap { .. })
}

/// A frame's rows, and the glyphs drawn apart from them.
pub(super) struct Rows<'f> {
    pub(super) segments: Vec<Segment<'f>>,
    pub(super) direct: Vec<&'f FrameGlyph>,
}

/// FRAME's rows: each placed row one, the rest of its glyphs, each read
/// (`cost::GLYPHS_WALKED`), cut into rows.
pub(super) fn rows(frame: &FrameRows) -> Rows<'_> {
    let mut out = Rows { segments: Vec::new(), direct: Vec::new() };
    for row in frame.rows() {
        match row {
            FrameRow::Placed(placed) => out.segments.extend(placed_segment(placed)),
            FrameRow::Loose { glyphs, .. } => {
                crate::cost::add(crate::cost::GLYPHS_WALKED, glyphs.len());
                for glyph in glyphs.iter() {
                    out.add(glyph);
                }
            }
        }
    }
    out
}

impl<'f> Rows<'f> {
    /// GLYPH, made one by one: on the run before it when they overlap.
    fn add(&mut self, glyph: &'f FrameGlyph) {
        let Some((window, cell)) = glyph.window_id().zip(cell(glyph)).filter(|_| !direct(glyph)) else {
            self.direct.push(glyph);
            return;
        };
        let (top, bottom, clip) = (cell.y, cell.y + cell.height, clip_rows(glyph));
        match self.segments.last_mut() {
            Some(row @ Segment { glyphs: Glyphs::Loose(_), .. }) if row.window == window && top < row.bottom && bottom >= row.top => {
                if let Glyphs::Loose(glyphs) = &mut row.glyphs { glyphs.push(glyph); }
                (row.top, row.bottom) = (row.top.min(top), row.bottom.max(bottom));
                row.clip = (row.clip.0.max(clip.0), row.clip.1.min(clip.1));
            }
            _ => self.segments.push(Segment { glyphs: Glyphs::Loose(vec![glyph]), window, top, bottom, clip }),
        }
    }
}

/// PLACED's row, where its glyphs reach and its clips let them; none
/// when it has no glyph.
fn placed_segment(placed: &PlacedRow) -> Option<Segment<'_>> {
    if placed.row.glyphs.is_empty() { return None; }
    let (origin, (top, bottom)) = (placed.origin.1, placed.row.extent);
    let (clip, ink) = (rows_of(placed.clip), rows_of(placed.ink_clip));
    let clip = (clip.0.max(ink.0), clip.1.min(ink.1));
    Some(Segment { glyphs: Glyphs::Placed(placed), window: placed.window, top: origin + top, bottom: origin + bottom, clip })
}

/// The frame rows CLIP lets through: all without one.
fn rows_of(clip: Option<Rect>) -> (f32, f32) {
    clip.map_or((f32::NEG_INFINITY, f32::INFINITY), |clip| (clip.y, clip.y + clip.height))
}

/// The rows of the frame GLYPH paints in: its box's, an image's, else its cell's.
fn cell(glyph: &FrameGlyph) -> Option<Rect> {
    glyph.box_rect()
}

/// The frame rows GLYPH's clips let it draw in.
fn clip_rows(glyph: &FrameGlyph) -> (f32, f32) {
    let ink = match glyph {
        FrameGlyph::Char { ink_clip, .. } => *ink_clip,
        _ => None,
    };
    let ((a, b), (c, d)) = (rows_of(glyph.clip_rect()), rows_of(ink));
    (a.max(c), b.min(d))
}

/// GLYPH with its clips open top and bottom: drawn so, a row holds all of
/// its ink, to be cut where the row crosses its clips' rows.
pub(super) fn opened(glyph: &FrameGlyph) -> FrameGlyph {
    /// Far past any frame, and exact in f32 when a row's origin is added.
    const OPEN: f32 = 1.0e7;
    let open = |clip: &mut Option<Rect>| {
        if let Some(clip) = clip {
            (clip.y, clip.height) = (-OPEN, 2.0 * OPEN);
        }
    };
    let mut glyph = glyph.clone();
    match &mut glyph {
        FrameGlyph::Char { clip_rect, ink_clip, .. } => {
            open(clip_rect);
            open(ink_clip);
        }
        FrameGlyph::Stretch { clip_rect, .. } | FrameGlyph::Image { clip_rect, .. } | FrameGlyph::Surface { clip_rect, .. } => {
            open(clip_rect);
        }
        FrameGlyph::FringeBitmap { .. } | FrameGlyph::Background { .. } | FrameGlyph::Border { .. } => {}
    }
    glyph
}
