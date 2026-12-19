//! The catalog a resolver's answers were read under.
//!
//! Fontconfig's catalog moves when its refresh reloads (a font installed,
//! removed or replaced) and when a font is registered. A path may then hold
//! other bytes, and a family other faces, so nothing read under the old
//! catalog may answer under the new one.

use romacs_display_protocol::font::FontCatalogGeneration;

use super::{FontResolver, catalog};

impl FontResolver {
    /// The catalog Fontconfig lists now, as frames carry it; the initial
    /// generation without Fontconfig.
    #[must_use]
    pub fn catalog_generation() -> FontCatalogGeneration {
        catalog::generation().map_or(FontCatalogGeneration::INITIAL, FontCatalogGeneration::from_raw)
    }

    /// Forget every answer, face, file, listing and font record read under
    /// an earlier catalog; fonts keep their ids.
    pub fn forget_catalog(&mut self) {
        self.clear_fonts();
        self.interner.invalidate_catalog_records();
        self.files.clear();
        self.lists.clear();
    }
}
