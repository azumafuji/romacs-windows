//! Exact faces, as the renderer materializes them.
//!
//! Layout names every font by its durable identity. Outline faces are read
//! as bytes ([`ExactFaceCache`], from [`sources`]) and their layered color
//! sources painted by [`color_glyph`]. File containers and pixel-format
//! normalization stay inside; legacy bitmap containers are refused.

pub mod color_glyph;
mod exact_face;
pub mod raster_sources;
mod sources;

pub use color_glyph::{
    ColorGlyphRaster, ColorGlyphRasterizer, ColorGlyphRequest, Tag,
};
pub use exact_face::{ExactFace, ExactFaceCache};
pub use raster_sources::{
    ColorGlyphSource, SfntFaceRasterSources, classify_sfnt_face, classify_table_directory,
};
pub use sources::{
    FontSourceError, LegacyBitmapFormat, OutlineSource, outline_source, read_outline_source,
    standalone_sfnt_from_tables,
};
