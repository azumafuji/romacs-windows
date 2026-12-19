//! The root glyph pass, drawn whole every frame from its rows' instances,
//! each row's kept across frames: a frame tessellates only the rows it did
//! not draw before (`segments`, `key`), and a frame that repeats the last
//! one drawn tessellates nothing.
//!
//! A row is tessellated from an origin of its own: its top, less what puts
//! the origin on whole device pixels (`origin`). Its instances are kept
//! relative to that origin and moved to where the row is when the frame
//! is assembled (`assemble`), so a row that scrolled is drawn from the
//! instances it had where it was; an origin on whole device pixels keeps
//! its pixels the same there as here, at any scale.
//!
//! A kept row's text samples the glyph atlas: it is drawn again only while
//! every page it samples still holds what it did, and those pages are
//! pinned before any row of the frame is tessellated, so tessellation
//! cannot evict them. A row tessellated while the atlas refused a glyph a
//! slot (every page pinned) lacks it: it is drawn this frame but never
//! kept, and its frame never replayed. A change of scale, raster policy,
//! atlas or font catalog empties the cache.
//!
//! A frame's layers are uploaded once, when they are assembled; a frame
//! that repeats the last one draws them from where they are, so it uploads
//! none of its rows' rectangles (`glyph_pass::LayerUploads`).

use romacs_display_protocol::font::FontCatalogGeneration;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use rustc_hash::FxHashMap;

use super::super::glyph_atlas::{AnyAtlasEntry, WgpuGlyphAtlas};
use super::cursor_presentation::InverseVideoCell;
use super::frame_pass::FrameParams;
use super::glyph_pass::{GlyphLayers, KeptArena, LayerUploads, Tessellated};
use super::layer_text::subpixel_allowed;

mod assemble;
mod key;
mod segments;
#[cfg(test)]
mod tests;

/// The bytes kept rows may hold: as many as layout keeps of its own rows.
const BUDGET: usize = 32 << 20;
/// Frames a row is kept without being drawn.
const IDLE_FRAMES: u64 = 64;

/// The root glyph pass's rows of one frame window, kept across frames, and
/// the last frame drawn from them.
#[derive(Default)]
pub struct RowCache {
    rows: FxHashMap<u64, Row>,
    /// What every kept row was drawn under.
    under: Option<Under>,
    /// The frames assembled so far: a replay draws none, and ages no row.
    frame: u64,
    bytes: usize,
    /// The layers the last frame drew, their rectangles uploaded to KEPT,
    /// and what makes another frame the same.
    layers: GlyphLayers,
    uploads: LayerUploads,
    kept: KeptArena,
    shown: Option<Shown>,
}

/// What a row's instances depend on besides its key: the device scale,
/// the raster policy, the atlas pages and the font catalog.
#[derive(Clone, Copy, PartialEq)]
struct Under {
    scale: u32,
    subpixel: bool,
    pages: u64,
    catalog: FontCatalogGeneration,
}

impl Under {
    fn of(scale: f32, frame: &FrameGlyphBuffer, atlas: &WgpuGlyphAtlas) -> Self {
        Self {
            scale: scale.to_bits(),
            subpixel: subpixel_allowed(atlas, frame),
            pages: atlas.pages_epoch(),
            catalog: frame.font_catalog_generation,
        }
    }
}

/// One kept row: what it draws from its origin, and what that samples.
struct Row {
    layers: Tessellated,
    /// The top and bottom of all it draws, from its origin.
    ink: Option<(f32, f32)>,
    /// The atlas pages its text samples, one entry each.
    pages: Vec<AnyAtlasEntry>,
    bytes: usize,
    /// The frame that last drew it.
    used: u64,
    /// Whether it holds every glyph: none was refused an atlas slot.
    whole: bool,
}

impl Row {
    fn new(layers: Tessellated, used: u64, whole: bool) -> Self {
        let pages = distinct_pages(layers.entries());
        Self { ink: layers.y_extent(), bytes: layers.bytes(), pages, layers, used, whole }
    }

    /// Whether it draws nothing outside CLIP, rows from its origin.
    fn inside(&self, (top, bottom): (f32, f32)) -> bool {
        self.ink.is_none_or(|(t, b)| t >= top && b <= bottom)
    }

    /// Pin its pages in ATLAS and count it drawn in FRAME; false, and
    /// not drawn, when a page no longer holds its glyphs.
    fn keep(&mut self, atlas: &mut WgpuGlyphAtlas, frame: u64) -> bool {
        let live = self.pages.iter().all(|&entry| atlas.pin_live(entry));
        if live {
            self.used = frame;
        }
        live
    }
}

/// ENTRIES, one for each atlas page they name.
fn distinct_pages(entries: impl Iterator<Item = AnyAtlasEntry>) -> Vec<AnyAtlasEntry> {
    let mut pages: Vec<AnyAtlasEntry> = Vec::new();
    for entry in entries {
        if !pages.iter().any(|page| page.page_id_value() == entry.page_id_value()) {
            pages.push(entry);
        }
    }
    pages
}

/// What makes a frame draw as the last one did: one nonzero layout
/// identity (the layout's promise of the same glyphs and tables), the same
/// setting, the same character drawn inverse; and the pages it sampled.
struct Shown {
    setting: FrameGlyphBuffer,
    inverse: Option<InverseVideoCell>,
    pages: Vec<AnyAtlasEntry>,
}

/// What FRAME sets for its glyphs (`FrameGlyphBuffer::sets_glyphs_like`)
/// and its layout identity, without them.
fn setting_of(frame: &FrameGlyphBuffer) -> FrameGlyphBuffer {
    FrameGlyphBuffer {
        width: frame.width,
        height: frame.height,
        char_width: frame.char_width,
        char_height: frame.char_height,
        font_pixel_size: frame.font_pixel_size,
        background: frame.background,
        background_alpha: frame.background_alpha,
        panes: frame.panes.clone(),
        rounded_fills: frame.rounded_fills.clone(),
        fringe_bitmaps: frame.fringe_bitmaps.clone(),
        font_catalog_generation: frame.font_catalog_generation,
        layout_identity: frame.layout_identity,
        ..FrameGlyphBuffer::default()
    }
}

impl RowCache {
    /// Begin a frame drawn UNDER: the rows kept under anything else go.
    fn begin(&mut self, under: Under) {
        if self.under != Some(under) {
            self.rows.clear();
            (self.bytes, self.shown, self.under) = (0, None, Some(under));
        }
    }

    /// Whether PARAMS' frame draws as the last one did, its pages pinned in ATLAS.
    fn repeats(&self, params: &FrameParams<'_>, atlas: &mut WgpuGlyphAtlas) -> bool {
        let frame = params.frame_glyphs;
        self.shown.as_ref().is_some_and(|shown| {
            frame.layout_identity != 0
                && shown.setting.layout_identity == frame.layout_identity
                && shown.setting.sets_glyphs_like(frame)
                && shown.inverse == params.cursor_inverse_video
                && shown.pages.iter().all(|&entry| atlas.pin_live(entry))
        })
    }

    /// Keep LAYERS as what PARAMS' frame drew, to draw again for a frame
    /// that repeats it when they are WHOLE (no glyph refused a slot).
    fn show(&mut self, params: &FrameParams<'_>, layers: GlyphLayers, whole: bool) {
        let frame = params.frame_glyphs;
        self.shown = (whole && frame.layout_identity != 0).then(|| Shown {
            setting: setting_of(frame),
            inverse: params.cursor_inverse_video,
            pages: distinct_pages(layers.entries()),
        });
        self.layers = layers;
    }

    /// The row under KEY, when this frame has drawn or tessellated it.
    fn drawn(&self, key: u64) -> Option<&Row> {
        self.rows.get(&key).filter(|row| row.used == self.frame)
    }

    fn insert(&mut self, key: u64, row: Row) {
        self.bytes += row.bytes;
        if let Some(old) = self.rows.insert(key, row) {
            self.bytes -= old.bytes;
        }
    }

    /// Drop the rows not drawn for `IDLE_FRAMES`, then the least recently
    /// drawn until the rest fit in three quarters of `BUDGET`.
    fn evict(&mut self) {
        let frame = self.frame;
        self.rows.retain(|_, row| frame - row.used <= IDLE_FRAMES);
        self.bytes = self.rows.values().map(|row| row.bytes).sum();
        if self.bytes <= BUDGET {
            return;
        }
        let mut ages: Vec<(u64, u64)> = self.rows.iter().map(|(&key, row)| (row.used, key)).collect();
        ages.sort_unstable();
        for (_, key) in ages {
            if self.bytes <= BUDGET / 4 * 3 {
                break;
            }
            if let Some(row) = self.rows.remove(&key) {
                self.bytes -= row.bytes;
            }
        }
    }
}
