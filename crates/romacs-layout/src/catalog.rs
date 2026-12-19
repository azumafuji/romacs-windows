//! The font catalog a frame was laid out under, stamped on every frame.
//!
//! The renderer keeps what it read from font files while frames carry one
//! catalog generation, and reads them again when one carries another; so
//! every frame a layout publishes is stamped here, with the catalog its
//! fonts were resolved under.

use romacs_display_protocol::font::FontCatalogGeneration;
use romacs_display_protocol::{DisplayFrameId, FrameGlyphBuffer, px, ParentFrameRect, PresentationId, PresentedFramePlacement};
use romacs_font::FontResolver;

use super::{Backend, Store};

impl Store {
    /// Adopt the catalog Fontconfig lists now: under another one, the faces
    /// realised and the lines laid out go with what the resolver read.
    pub(super) fn adopt_catalog(&mut self) {
        let Backend::Fonts(resolver) = &mut self.backend else { return };
        let catalog = FontResolver::catalog_generation();
        if catalog != self.catalog {
            resolver.forget_catalog();
            self.retired = resolver.retired();
            self.faces.clear();
            self.cache.clear();
            self.catalog = catalog;
        }
    }
}

/// Top-level frame ID, WIDTH by HEIGHT, stamped as PRESENTATION under CATALOG.
pub(super) fn new_frame(id: u64, width: u32, height: u32, presentation: u64, catalog: FontCatalogGeneration) -> Result<FrameGlyphBuffer, String> {
    if width == 0 || height == 0 { return Err("invalid frame extent or presentation".into()); }
    let mut frame = FrameGlyphBuffer::with_size(px::of(width), px::of(height));
    stamp(&mut frame, id, presentation, catalog)?;
    Ok(frame)
}

/// FRAME as top-level frame ID's presentation PRESENTATION, its fonts
/// resolved under CATALOG.
pub(super) fn stamp(frame: &mut FrameGlyphBuffer, id: u64, presentation: u64, catalog: FontCatalogGeneration) -> Result<(), String> {
    if id == 0 || presentation == 0 { return Err("invalid frame id, extent or presentation".into()); }
    frame.presentation_id = PresentationId::new(presentation);
    frame.font_catalog_generation = catalog;
    frame.frame_placement = PresentedFramePlacement::new(
        DisplayFrameId::new(id), frame.presentation_id, None,
        ParentFrameRect::new(0.0, 0.0, frame.width, frame.height).map_err(|e| e.to_string())?, 0,
    );
    Ok(())
}
