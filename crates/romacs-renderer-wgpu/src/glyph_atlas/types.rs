//! Atlas primitives: one material enum, and the handles that name a glyph
//! on one of its pages.
//!
//! These types enforce invariants at construction time so the renderer
//! cannot accidentally use zero-size rectangles or stale atlas coordinates.

use romacs_display_protocol::px;
use std::fmt;
use std::num::NonZeroU32;

// ---------------------------------------------------------------------------
// Material
// ---------------------------------------------------------------------------

/// The pixel format of an atlas page; each has its own pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GlyphMaterialKind {
    AlphaMask,
    SubpixelMask,
    ColorRgba,
}

impl GlyphMaterialKind {
    pub const ALL: [Self; 3] = [Self::AlphaMask, Self::SubpixelMask, Self::ColorRgba];

    #[must_use]
    pub fn texture_format(self) -> wgpu::TextureFormat {
        match self {
            Self::AlphaMask => wgpu::TextureFormat::R8Unorm,
            Self::SubpixelMask => wgpu::TextureFormat::Rgba8Unorm,
            Self::ColorRgba => wgpu::TextureFormat::Rgba8UnormSrgb,
        }
    }

    #[must_use]
    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::AlphaMask => 1,
            Self::SubpixelMask | Self::ColorRgba => 4,
        }
    }

    /// This material's slot in per-material arrays.
    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    pub(crate) fn page_label(self) -> &'static str {
        match self {
            Self::AlphaMask => "Atlas Alpha Page",
            Self::SubpixelMask => "Atlas Subpixel Page",
            Self::ColorRgba => "Atlas Color Page",
        }
    }
}

// ---------------------------------------------------------------------------
// Page ID
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageId(NonZeroU32);

impl PageId {
    #[must_use]
    pub fn new(raw: NonZeroU32) -> Self {
        Self(raw)
    }

    #[must_use]
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

// ---------------------------------------------------------------------------
// Coordinate newtypes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PixelSize {
    width: NonZeroU32,
    height: NonZeroU32,
}

impl PixelSize {
    #[must_use]
    pub fn new(width: u32, height: u32) -> Option<Self> {
        Some(Self {
            width: NonZeroU32::new(width)?,
            height: NonZeroU32::new(height)?,
        })
    }

    #[must_use]
    pub fn width(self) -> u32 {
        self.width.get()
    }

    #[must_use]
    pub fn height(self) -> u32 {
        self.height.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasAllocationRect {
    x: u32,
    y: u32,
    width: NonZeroU32,
    height: NonZeroU32,
}

impl AtlasAllocationRect {
    #[must_use]
    pub fn new(x: u32, y: u32, width: NonZeroU32, height: NonZeroU32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub fn x(self) -> u32 {
        self.x
    }
    #[must_use]
    pub fn y(self) -> u32 {
        self.y
    }
    #[must_use]
    pub fn width(self) -> u32 {
        self.width.get()
    }
    #[must_use]
    pub fn height(self) -> u32 {
        self.height.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasContentRect {
    x: u32,
    y: u32,
    width: NonZeroU32,
    height: NonZeroU32,
}

impl AtlasContentRect {
    #[must_use]
    pub fn new(x: u32, y: u32, width: NonZeroU32, height: NonZeroU32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub fn x(self) -> u32 {
        self.x
    }
    #[must_use]
    pub fn y(self) -> u32 {
        self.y
    }
    #[must_use]
    pub fn width(self) -> u32 {
        self.width.get()
    }
    #[must_use]
    pub fn height(self) -> u32 {
        self.height.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UvRect {
    min: [f32; 2],
    max: [f32; 2],
}

impl UvRect {
    #[must_use]
    pub fn new(min: [f32; 2], max: [f32; 2]) -> Self {
        Self { min, max }
    }

    #[must_use]
    pub fn min(self) -> [f32; 2] {
        self.min
    }
    #[must_use]
    pub fn max(self) -> [f32; 2] {
        self.max
    }

    pub(crate) fn from_content_rect(content: AtlasContentRect, page_size: u32) -> Self {
        let ps = px::of(page_size);
        Self {
            min: [px::of(content.x) / ps, px::of(content.y) / ps],
            max: [
                px::of(content.x + content.width()) / ps,
                px::of(content.y + content.height()) / ps,
            ],
        }
    }
}

// ---------------------------------------------------------------------------
// Glyph metrics
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphMetrics {
    pub bearing_x: f32,
    pub bearing_y: f32,
    pub advance_width: f32,
}

// ---------------------------------------------------------------------------
// Atlas entry (copyable handle from atlas lookup)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtlasEntry {
    page: PageId,
    generation: u32,
    rect: AtlasContentRect,
    uv: UvRect,
    metrics: GlyphMetrics,
}

impl AtlasEntry {
    #[must_use]
    pub fn new(
        page: PageId,
        generation: u32,
        rect: AtlasContentRect,
        uv: UvRect,
        metrics: GlyphMetrics,
    ) -> Self {
        Self {
            page,
            generation,
            rect,
            uv,
            metrics,
        }
    }

    #[must_use]
    pub fn page(self) -> PageId {
        self.page
    }
    #[must_use]
    pub fn generation(self) -> u32 {
        self.generation
    }
    pub(crate) fn matches_generation(self, generation: u32) -> bool {
        self.generation == generation
    }
    #[must_use]
    pub fn rect(self) -> AtlasContentRect {
        self.rect
    }
    #[must_use]
    pub fn uv(self) -> UvRect {
        self.uv
    }
    #[must_use]
    pub fn metrics(self) -> GlyphMetrics {
        self.metrics
    }
}

/// An atlas entry, tagged by the material of the page it lives on.
#[derive(Debug, Clone, Copy)]
pub enum AnyAtlasEntry {
    Alpha(AtlasEntry),
    Subpixel(AtlasEntry),
    Color(AtlasEntry),
}

impl AnyAtlasEntry {
    pub(crate) fn new(material: GlyphMaterialKind, entry: AtlasEntry) -> Self {
        match material {
            GlyphMaterialKind::AlphaMask => Self::Alpha(entry),
            GlyphMaterialKind::SubpixelMask => Self::Subpixel(entry),
            GlyphMaterialKind::ColorRgba => Self::Color(entry),
        }
    }

    pub(crate) fn material_kind(self) -> GlyphMaterialKind {
        match self {
            Self::Alpha(_) => GlyphMaterialKind::AlphaMask,
            Self::Subpixel(_) => GlyphMaterialKind::SubpixelMask,
            Self::Color(_) => GlyphMaterialKind::ColorRgba,
        }
    }

    #[must_use]
    pub fn entry(self) -> AtlasEntry {
        match self {
            Self::Alpha(entry) | Self::Subpixel(entry) | Self::Color(entry) => entry,
        }
    }

    #[must_use]
    pub fn advance_width(self) -> f32 {
        self.metrics().advance_width
    }

    /// The draw-batch key of this entry's page.
    pub(crate) fn page_id_value(self) -> (GlyphMaterialKind, u32) {
        (self.material_kind(), self.entry().page().get())
    }

    #[must_use]
    pub fn rect(self) -> AtlasContentRect {
        self.entry().rect()
    }

    #[must_use]
    pub fn uv(self) -> UvRect {
        self.entry().uv()
    }

    #[must_use]
    pub fn metrics(self) -> GlyphMetrics {
        self.entry().metrics()
    }
}

// ---------------------------------------------------------------------------
// Rasterized glyph pixels
// ---------------------------------------------------------------------------

/// One glyph's pixels in its material's page format.
#[derive(Debug)]
pub(crate) struct RasterizedGlyphPixels {
    pub material: GlyphMaterialKind,
    pub size: PixelSize,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GlyphAtlasError {
    Whitespace,
    InvalidCharCode(u32),
    RasterizeFailed,
    ZeroSize,
    GlyphTooLarge,
    PageBudgetExhausted {
        material: GlyphMaterialKind,
    },
    AllPagesPinned {
        material: GlyphMaterialKind,
    },
    PixelDataLength {
        material: GlyphMaterialKind,
        expected: usize,
        actual: usize,
    },
    StaleAtlasEntry {
        material: GlyphMaterialKind,
        page: u32,
    },
}

impl fmt::Display for GlyphAtlasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Whitespace => write!(f, "glyph is whitespace"),
            Self::InvalidCharCode(code) => write!(f, "invalid char code: {code}"),
            Self::RasterizeFailed => write!(f, "glyph rasterization failed"),
            Self::ZeroSize => write!(f, "glyph has zero size"),
            Self::GlyphTooLarge => write!(f, "glyph is larger than atlas page"),
            Self::PageBudgetExhausted { material } => {
                write!(f, "atlas page budget exhausted for {material:?}")
            }
            Self::AllPagesPinned { material } => {
                write!(f, "all atlas pages pinned for {material:?}")
            }
            Self::PixelDataLength {
                material,
                expected,
                actual,
            } => write!(
                f,
                "pixel buffer length mismatch for {material:?}: expected {expected}, got {actual}"
            ),
            Self::StaleAtlasEntry { material, page } => {
                write!(f, "stale atlas entry for {material:?} page {page}")
            }
        }
    }
}

impl std::error::Error for GlyphAtlasError {}

impl RasterizedGlyphPixels {
    pub fn validated(self) -> Result<Self, GlyphAtlasError> {
        let expected = (self.size.width() * self.size.height() * self.material.bytes_per_pixel()) as usize;
        if self.bytes.len() != expected {
            return Err(GlyphAtlasError::PixelDataLength {
                material: self.material,
                expected,
                actual: self.bytes.len(),
            });
        }
        Ok(self)
    }
}

// ---------------------------------------------------------------------------
// Subpixel / raster mode enums
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubpixelRequest {
    Disabled,
    Enabled,
}

// ---------------------------------------------------------------------------
// Atlas config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlyphAtlasConfig {
    pub page_size: u32,
    pub padding: u32,
    pub max_pages_per_material: usize,
}

impl GlyphAtlasConfig {
    pub(crate) const DEFAULT_PAGE_SIZE: u32 = 2048;
    pub(crate) const DEFAULT_PADDING: u32 = 1;
    pub(crate) const DEFAULT_MAX_PAGES: usize = 8;

    pub(crate) fn max_content_size(self) -> u32 {
        self.page_size.saturating_sub(2 * self.padding)
    }

    pub(crate) fn can_fit(self, size: PixelSize) -> bool {
        let max_content = self.max_content_size();
        size.width() <= max_content && size.height() <= max_content
    }
}

impl Default for GlyphAtlasConfig {
    fn default() -> Self {
        Self {
            page_size: Self::DEFAULT_PAGE_SIZE,
            padding: Self::DEFAULT_PADDING,
            max_pages_per_material: Self::DEFAULT_MAX_PAGES,
        }
    }
}

// ---------------------------------------------------------------------------
// Glyph atlas handle (copyable metadata from cache lookup)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct GlyphAtlasHandle {
    pub entry: AnyAtlasEntry,
    pub advance_width: f32,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
