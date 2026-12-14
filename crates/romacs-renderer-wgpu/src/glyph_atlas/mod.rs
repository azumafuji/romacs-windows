//! Glyph texture atlas for wgpu GPU rendering
//!
//! Caches rasterized glyphs on shared atlas texture pages.

pub mod allocator;
mod color_fonts;
mod composite;
mod exact;
mod exact_shaping;
mod fallback;
mod font_identity;
mod frame_fonts;
mod geometric;
mod itemize;
mod keys;
mod lookup;
pub mod pages;
mod outline;
mod variations;
mod procedural;
pub mod types;

use procedural::rasterize_missing_glyph_box;

pub use font_identity::glyph_font_identity;
pub use types::SubpixelRequest;
pub(crate) use types::{AnyAtlasEntry, GlyphAtlasHandle, GlyphMaterialKind};

use romacs_display_protocol::{Color, px};
use romacs_display_protocol::types::FaceId;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

use color_fonts::ColorFonts;
use romacs_display_protocol::face::Face;
use romacs_display_protocol::font::{
    CharFontTable, FontCatalogGeneration,
    ResolvedFontTable, ResolvedGlyph,
    ShapedClusterTable,
};
use crate::font_materializer::{ExactFace, ExactFaceCache};
use crate::font_materializer::{ColorGlyphRaster, ColorGlyphRasterizer, ColorGlyphRequest, Tag};
use fallback::FallbackFonts;
use exact::ExactGlyph;
use romacs_font::subpixel::{FontconfigSubpixelOrder, default_subpixel_order};
use swash::scale::ScaleContext;

/// Whether a face asking for REQUESTED weight, set in a font of ACTUAL
/// weight, needs a faux bold: it asks for semi-bold or more and the font is
/// lighter than semi-bold.
fn synthetic_bold(requested: u16, actual: u16) -> bool {
    requested >= 600 && actual < 600
}

/// Whether FACE asks for italic and the font it is set in, of SLANT, is
/// upright, so its outlines are skewed.
fn synthetic_italic(face: Option<&Face>, slant: romacs_display_protocol::font::FontSlantKind) -> bool {
    face.is_some_and(|face| face.attributes.contains(romacs_display_protocol::face::FaceAttributes::ITALIC))
        && slant == romacs_display_protocol::font::FontSlantKind::Normal
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
enum GlyphRenderMode {
    Alpha,
    Subpixel,
}

enum SingleCharGlyph {
    Resolved(ResolvedGlyph),
    MissingPrimaryAscii { advance_width: f32 },
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CachedGlyphKey {
    glyph: GlyphIdentity,
    mode: GlyphRenderMode,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct CachedComposedGlyphKey {
    glyph: ComposedGlyphIdentity,
    mode: GlyphRenderMode,
}

/// Result of rasterizing a glyph or text sequence.
pub(crate) struct RasterizeResult {
    /// Width in pixels
    pub width: u32,
    /// Height in pixels
    pub height: u32,
    /// Pixel data. Alpha masks use R8; color and subpixel glyphs use RGBA.
    pub pixel_data: Vec<u8>,
    /// Bearing X (offset from origin, physical pixels)
    pub bearing_x: f32,
    /// Bearing Y (offset from baseline, physical pixels)
    pub bearing_y: f32,
    /// The single valid interpretation of `pixel_data`.
    pub pixel_kind: GlyphPixelKind,
    /// Horizontal advance width (physical pixels)
    pub advance_width: f32,
}

/// Mutually exclusive pixel representations produced by glyph rasterization.
///
/// An enum makes invalid states such as “both color and subpixel”
/// unrepresentable at the layout/render boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GlyphPixelKind {
    AlphaMask,
    ColorRgba,
    SubpixelRgba,
}

impl GlyphPixelKind {
    /// The atlas material whose pages hold pixels of this kind.
    fn material(self) -> GlyphMaterialKind {
        match self {
            Self::AlphaMask => GlyphMaterialKind::AlphaMask,
            Self::ColorRgba => GlyphMaterialKind::ColorRgba,
            Self::SubpixelRgba => GlyphMaterialKind::SubpixelMask,
        }
    }
}

struct CachedGlyph {
    handle: GlyphAtlasHandle,
    last_accessed: u64,
}

fn normalize_subpixel_mask(
    mask: &[u8],
    pixel_count: usize,
    order: FontconfigSubpixelOrder,
) -> Vec<u8> {
    if mask.len() == pixel_count * 4 {
        let mut rgba = mask.to_vec();
        if matches!(
            order,
            FontconfigSubpixelOrder::Bgr | FontconfigSubpixelOrder::VBgr
        ) {
            for chunk in rgba.chunks_exact_mut(4) {
                chunk.swap(0, 2);
            }
        }
        return rgba;
    }

    if mask.len() == pixel_count * 3 {
        let mut rgba = Vec::with_capacity(pixel_count * 4);
        for chunk in mask.chunks_exact(3) {
            let (r, g, b) = if matches!(
                order,
                FontconfigSubpixelOrder::Bgr | FontconfigSubpixelOrder::VBgr
            ) {
                (chunk[2], chunk[1], chunk[0])
            } else {
                (chunk[0], chunk[1], chunk[2])
            };
            let alpha = r.max(g).max(b);
            rgba.extend_from_slice(&[r, g, b, alpha]);
        }
        return rgba;
    }

    tracing::warn!(
        "glyph_atlas: unexpected subpixel mask size: {} bytes for {} pixels",
        mask.len(),
        pixel_count
    );
    mask.to_vec()
}

use pages::GlyphAtlasPages;
use types::GlyphAtlasConfig;
pub(crate) use keys::{ComposedGlyphKey, GlyphKey};
use keys::{ComposedGlyphIdentity, GlyphIdentity, ResolvedGlyphStreamIdentity, resolved_glyph_stream_identity};

/// Fold a face foreground into a glyph identity.
///
/// Color rasters can resolve palette index 0xFFFF to the text foreground, so
/// they must not be shared across faces that differ only in colour.
fn mix_foreground(identity: u64, foreground: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    identity.hash(&mut hasher);
    foreground.hash(&mut hasher);
    hasher.finish()
}

/// Hash every channel of a face foreground.
fn hash_foreground(foreground: romacs_display_protocol::Color) -> u64 {
    let mut hasher = DefaultHasher::new();
    foreground.r.to_bits().hash(&mut hasher);
    foreground.g.to_bits().hash(&mut hasher);
    foreground.b.to_bits().hash(&mut hasher);
    foreground.a.to_bits().hash(&mut hasher);
    hasher.finish()
}

/// One rasterized glyph image, in the atlas's internal convention.
///
/// The Swash-backed sources and the layered-color rasterizer both produce
/// this, so placement handling and pixel-kind classification have exactly one
/// implementation downstream of rasterization.
struct RasterGlyphImage {
    /// Horizontal offset from the pen to the bitmap's left column.
    left: i32,
    /// Offset from the baseline to the bitmap's top row, positive upwards.
    top: i32,
    width: u32,
    height: u32,
    data: Vec<u8>,
    content: RasterContent,
}

/// Pixel interpretation of a [`RasterGlyphImage`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RasterContent {
    /// 8-bit coverage.
    Mask,
    /// Three-channel coverage, one byte per sub-pixel sample.
    SubpixelMask,
    /// Straight-alpha sRGB RGBA.
    Color,
}

impl RasterGlyphImage {
    fn from_color(raster: ColorGlyphRaster) -> Self {
        Self {
            left: raster.left,
            top: raster.top,
            width: raster.width,
            height: raster.height,
            data: raster.rgba,
            content: RasterContent::Color,
        }
    }
}

/// Wgpu-based glyph atlas for text rendering
pub struct WgpuGlyphAtlas {
    // FxHashMap, not std SipHash: these are looked up once per glyph every
    // frame (95%+ hit rate) with an internal, non-adversarial key -- the
    // per-glyph hash was ~a fifth of the SipHash cost in a Doom scroll profile.
    atlas_cache: FxHashMap<CachedGlyphKey, CachedGlyph>,
    atlas_composed_cache: FxHashMap<CachedComposedGlyphKey, CachedGlyph>,
    // Keys proven to be ordinary whitespace (no atlas entry by design).
    // Without this memo every space glyph re-ran the missing-primary-ascii
    // probe — two table lookups plus an exact-face charmap query — on
    // every draw (~thousands per frame). The verdict is
    // stable per key: for ASCII it depends only on the face's
    // default_resolved_font_id, which glyph_font_identity hashes into the
    // key. Cleared with the other caches (resolved-id reuse, metrics, DPI).
    whitespace_skip: FxHashSet<CachedGlyphKey>,
    atlas_pages: GlyphAtlasPages,
    atlas_config: GlyphAtlasConfig,
    /// Exact outline faces layout resolved, by durable identity.
    exact_faces: ExactFaceCache,
    /// The font resolver for text with no exact face to draw in, opened
    /// on the first such miss.
    fallback: FallbackFonts,
    scale_context: ScaleContext,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    default_font_size: f32,
    default_line_height: f32,
    scale_factor: f32,
    generation: u64,
    frame_number: u64,
    cached_char_width: Option<f32>,
    cached_font_ascent: Option<f32>,
    subpixel_order: FontconfigSubpixelOrder,
    pub(crate) cache_hits_this_frame: usize,
    pub(crate) cache_misses_this_frame: usize,
    pub(crate) page_evictions_this_frame: usize,
    /// The frame's faces' font identities, and the glyphs' hashed since
    /// the last `count_font_identities`.
    font_identities: font_identity::FontIdentities,
    /// Submission epoch whose passes hold the current page pins.
    pin_epoch: u64,
    /// Layout-resolved font table for the frames this atlas draws, installed
    /// per frame by the render pass. `Face::default_resolved_font_id` indexes
    /// into it; the exact-font text path reads the answer from here instead
    /// of re-running semantic selection.
    frame_fonts: ResolvedFontTable,
    /// Layout-resolved per-character fallback fonts (`face_id → repr char →
    /// font id`), installed alongside `frame_fonts`. Consulted before any
    /// render-side `match_font_for_char`.
    frame_char_fonts: CharFontTable,
    /// Layout-shaped composed clusters (`face_id → cluster text → resolved
    /// glyphs`). Consulted before re-shaping cluster text. Cleared per
    /// render pass like `frame_char_fonts` (face-id keyed).
    frame_shaped_clusters: ShapedClusterTable,
    /// Last layout catalog generation installed into this atlas.
    font_catalog_generation: Option<FontCatalogGeneration>,
    /// Rasterizes color glyphs from exact faces' layered color sources,
    /// caching opened faces.
    color_glyph_rasterizer: ColorGlyphRasterizer,
    /// Resolved fonts whose rasters can resolve the text foreground (palette
    /// index 0xFFFF).  Populated when a frame's fonts are installed, so every
    /// identity computed for a glyph — the atlas's own and the row-reuse
    /// keys the renderer builds — agrees on whether the foreground belongs in
    /// it.
    color_fonts: ColorFonts,
    /// Total GUI text lookups whose face had no layout-resolved font and no
    /// font-file bridge — i.e. the renderer had to make a semantic font
    /// decision on its own (design §10 "emergency fallback"). Must stay 0
    /// for normal GUI text.
    unresolved_face_text_total: u64,
    /// Face ids already warned about, so the fallback logs once per
    /// face instead of per glyph.
    unresolved_face_warned: HashSet<FaceId>,
    /// The face of a glyph asked for with none, the renderer's own text
    /// (the busy indicator, the FPS readout, the title bar): the default
    /// face of the last frame that had one. That text draws in a font
    /// layout resolved, and the render thread never selects one itself.
    default_face: Option<std::sync::Arc<Face>>,
}

impl WgpuGlyphAtlas {
    /// Create a new wgpu glyph atlas
    #[must_use]
    pub fn new(device: &wgpu::Device) -> Self {
        let bind_group_layout = crate::sampled_texture::layout(device, "Glyph Bind Group Layout");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Glyph Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let atlas_config = GlyphAtlasConfig::default();

        Self {
            atlas_cache: FxHashMap::default(),
            atlas_composed_cache: FxHashMap::default(),
            whitespace_skip: FxHashSet::default(),
            atlas_pages: GlyphAtlasPages::new(atlas_config),
            atlas_config,
            exact_faces: ExactFaceCache::new(),
            // System-font discovery can be expensive. Production drawing
            // binds a layout snapshot before touching this database, so keep
            // construction cheap and adopt shared native discovery at that
            // first typed frame boundary.
            fallback: FallbackFonts::default(),
            scale_context: ScaleContext::new(),
            bind_group_layout,
            sampler,
            default_font_size: 13.0,
            default_line_height: 17.0,
            scale_factor: 1.0,
            generation: 0,
            frame_number: 0,
            cached_char_width: None,
            cached_font_ascent: None,
            subpixel_order: default_subpixel_order(),
            frame_fonts: ResolvedFontTable::default(),
            frame_char_fonts: CharFontTable::default(),
            frame_shaped_clusters: ShapedClusterTable::default(),
            font_catalog_generation: None,
            color_glyph_rasterizer: ColorGlyphRasterizer::new(),
            color_fonts: ColorFonts::default(),
            unresolved_face_text_total: 0,
            default_face: None,
            unresolved_face_warned: HashSet::new(),
            cache_hits_this_frame: 0,
            cache_misses_this_frame: 0,
            page_evictions_this_frame: 0,
            font_identities: font_identity::FontIdentities::default(),
            pin_epoch: 0,
        }
    }

    /// Create a new wgpu glyph atlas with a specific scale factor for `HiDPI`
    #[must_use]
    pub fn new_with_scale(device: &wgpu::Device, scale_factor: f32) -> Self {
        let mut atlas = Self::new(device);
        atlas.scale_factor = scale_factor;
        atlas
    }

    /// Get the bind group layout for glyph textures
    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.bind_group_layout
    }

    /// FAST PATH for a single, non-composed character. Prefer layout's exact
    /// `(font, glyph, advance)` answer; older/unresolved frame producers fall
    /// back to deriving the glyph id from the exact font's cmap. Hand the
    /// result to [`Self::rasterize_resolved_cluster`], skipping the per-glyph
    /// shaping that `rasterize_unpublished_text` pays on every atlas miss. This
    /// mirrors what Zed/GPUI and the
    /// design's "Phase 3" glyph-level resolved fonts do — carry the glyph id to
    /// rasterization instead of re-shaping.
    ///
    /// Correctness: the font is chosen from the SAME sources the shaping path
    /// uses (`exact_font_for_text`) — the layout's per-char resolved font
    /// (`frame_char_fonts`, populated for CJK/emoji/symbol fallback) first,
    /// then the face's primary resolved font — so the concrete font matches.
    /// For non-ASCII, a cmap miss returns `None` so fallback shaping can find
    /// a covering fallback. ASCII is different: GNU `face_for_char` keeps it
    /// on the realized primary face without a coverage lookup, and xdisp draws
    /// an empty rectangle when that face lacks the glyph. Preserve that policy
    /// as [`SingleCharGlyph::MissingPrimaryAscii`] instead of silently changing
    /// fonts. Isolated single codepoints in the resolved font take no GSUB
    /// context substitution, so the cmap glyph id equals the shaped one.
    /// Composed clusters never reach here (they route through
    /// `frame_shaped_clusters`/`rasterize_resolved_cluster` already).
    fn try_fast_single_char_glyph(
        &mut self,
        c: char,
        face: Option<&Face>,
    ) -> Option<SingleCharGlyph> {
        let face = face?;
        let cluster_end = u32::try_from(c.len_utf8()).ok()?;
        if let Some(published) = self.resolved_glyph_for_char(c, face) {
            return Some(SingleCharGlyph::Resolved(ResolvedGlyph {
                resolved_font_id: published.resolved_font_id,
                glyph_id: published.glyph_id,
                x: 0.0,
                y: 0.0,
                x_advance: published.advance_px,
                cluster_start: 0,
                cluster_end,
            }));
        }
        let resolved_font = self.resolved_font_for_char(c, face)?;
        let resolved_font_id = resolved_font.id;
        let published_space_advance = resolved_font.space_advance_px;
        let published_glyph_advance = resolved_font.glyph_advance;
        // Use the exact face `exact_glyph_image` will rasterize, so the glyph
        // id is guaranteed to belong to it.
        let exact = self.exact_face_for(resolved_font_id)?;
        let swash = exact.swash();
        let glyph_id = swash.charmap().map(c);
        if glyph_id == 0 {
            if c.is_ascii() {
                let font_size = effective_font_size(Some(face.font_size), self.default_font_size);
                let advance_width =
                    if published_space_advance.is_finite() && published_space_advance > 0.0 {
                        published_space_advance
                    } else {
                        swash.glyph_metrics(&[]).scale(font_size).advance_width(0)
                    };
                return Some(SingleCharGlyph::MissingPrimaryAscii { advance_width });
            }
            return None;
        }
        // Logical-pixel advance (pre scale_factor, matching the ResolvedGlyph
        // contract). The main text path positions glyphs from the layout, but
        // the atlas advance feeds the ui-overlay width path (ui_overlays.rs), so
        // fill it from the font's own hmetrics rather than leaving it zero.
        let font_size = effective_font_size(Some(face.font_size), self.default_font_size);
        let x_advance = swash
            .glyph_metrics(&[])
            .scale(font_size)
            .advance_width(glyph_id);
        Some(SingleCharGlyph::Resolved(ResolvedGlyph {
            resolved_font_id,
            glyph_id: glyph_id.into(),
            x: 0.0,
            y: 0.0,
            x_advance: published_glyph_advance.resolve(x_advance),
            cluster_start: 0,
            cluster_end,
        }))
    }

    fn rasterize_missing_primary_ascii(&self, advance_width: f32, face: &Face) -> RasterizeResult {
        let line_height = match face.font_ascent + face.font_descent {
            height if height > 0 => px::signed(i64::from(height)),
            _ => self.default_line_height,
        };
        let ascent = if face.font_ascent > 0 {
            px::signed(i64::from(face.font_ascent))
        } else {
            line_height * 0.8
        };
        rasterize_missing_glyph_box(advance_width, line_height, ascent, self.scale_factor)
    }

    /// Rasterize a single glyph and return pixel data (convenience wrapper)
    fn rasterize_glyph(
        &mut self,
        c: char,
        face: Option<&Face>,
        enable_subpixel: bool,
        cell_box: Option<geometric::GeometricCellBox>,
    ) -> Option<RasterizeResult> {
        if let Some(glyph) = self.try_rasterize_geometric_char(c, face, cell_box) {
            return Some(glyph);
        }
        match self.try_fast_single_char_glyph(c, face) {
            Some(SingleCharGlyph::Resolved(glyph)) => {
                let font_size = effective_font_size(face.map(|f| f.font_size), self.default_font_size);
                return self.rasterize_resolved_cluster(&[glyph], face, font_size, enable_subpixel);
            }
            Some(SingleCharGlyph::MissingPrimaryAscii { advance_width }) => {
                return Some(self.rasterize_missing_primary_ascii(advance_width, face?));
            }
            None => {}
        }
        self.rasterize_unpublished_text(&c.to_string(), face, enable_subpixel)
    }

    /// The font identity and published glyph stream of TEXT's composed
    /// raster in FACE, from one shaped-table lookup. Any color glyph makes
    /// the whole cluster foreground-dependent (the rule single glyphs follow).
    fn composed_identity(&self, face: Option<&Face>, text: &str) -> (u64, Option<ResolvedGlyphStreamIdentity>) {
        let font_identity = self.font_identities.of(face);
        let Some((face, glyphs)) =
            face.and_then(|face| Some((face, self.frame_shaped_clusters.get(&face.id)?.get(text)?)))
        else {
            return (font_identity, None);
        };
        let identity = if glyphs.iter().any(|glyph| self.color_fonts.contains(glyph.resolved_font_id)) {
            mix_foreground(font_identity, hash_foreground(face.foreground))
        } else {
            font_identity
        };
        (identity, Some(resolved_glyph_stream_identity(glyphs)))
    }

    /// Rasterize `glyph_id` from the face's layered color source, when the
    /// face has one. Returns `None` for every other face, which keeps the
    /// Swash path free of table checks.
    fn color_glyph_image(
        &mut self,
        exact: &ExactFace,
        glyph: ExactGlyph,
        face: Option<&Face>,
        variations: &[(Tag, f32)],
    ) -> Option<RasterGlyphImage> {
        let glyph_id = glyph.glyph_id;
        let foreground = face.map_or([0, 0, 0, 255], |face| {
            let color = face.foreground;
            [color.r, color.g, color.b, color.a].map(Color::channel)
        });
        let request = ColorGlyphRequest {
            glyph_id,
            px_size: glyph.font_size * self.scale_factor,
            palette: 0,
            foreground,
            offset: (0.0, 0.0),
            variations,
        };
        let raster = self.color_glyph_rasterizer.rasterize(exact, &request)?;
        tracing::debug!(
            target: "font_boundary",
            glyph_id,
            source = ?raster.source,
            width = raster.width,
            height = raster.height,
            "painted a glyph from a layered color source"
        );
        Some(RasterGlyphImage::from_color(raster))
    }

    /// Clear the cache
    pub fn clear(&mut self) {
        tracing::debug!(
            target: "glyph_atlas_invalidate",
            single = self.atlas_cache.len(),
            composed = self.atlas_composed_cache.len(),
            "atlas clear(): all cached glyphs dropped"
        );
        self.atlas_cache.clear();
        self.atlas_composed_cache.clear();
        self.whitespace_skip.clear();
        self.atlas_pages.clear();
        self.cached_char_width = None;
        self.cached_font_ascent = None;
        self.color_glyph_rasterizer.clear();
        // A missing/replaced platform font can become available after the
        // render-side generation reset. Keep the faces that opened, but retry
        // the failed ones.
        self.exact_faces.retry_failed();
        self.retry_unclassified_fonts();
    }

    /// Rasterize a layout-shaped cluster from its exact (font, glyph id)
    /// pairs — no shaping, no font selection on the render thread. Positions
    /// and advances arrive in logical pixels and are scaled here.
    fn rasterize_resolved_cluster(
        &mut self,
        glyphs: &[ResolvedGlyph],
        face: Option<&Face>,
        font_size: f32,
        enable_subpixel: bool,
    ) -> Option<RasterizeResult> {
        let mut sub_glyphs = Vec::new();
        for glyph in glyphs {
            let font = self.frame_fonts.get(&glyph.resolved_font_id)?.clone();
            let exact = ExactGlyph {
                glyph_id: glyph.glyph_id.as_u16()?,
                font_size,
                enable_subpixel,
            };
            let image = self.exact_glyph_image(&font, exact, face)?;
            sub_glyphs.extend(self.placed_sub_glyph(image, glyph, 0.0, enable_subpixel));
        }
        RasterizeResult::composite(sub_glyphs)
    }

    /// Rasterize a composed cluster from the layout-published shaped table,
    /// if this (face, text) was shaped layout-side.
    fn rasterize_shaped_cluster_if_published(
        &mut self,
        text: &str,
        face: Option<&Face>,
        enable_subpixel: bool,
    ) -> Option<RasterizeResult> {
        let face = face?;
        let glyphs = self.frame_shaped_clusters.get(&face.id)?.get(text)?.clone();
        let font_size = effective_font_size(Some(face.font_size), self.default_font_size);
        self.rasterize_resolved_cluster(&glyphs, Some(face), font_size, enable_subpixel)
    }

    /// Update the scale factor and clear the cache so glyphs are
    /// re-rasterized at the new DPI.
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        if (self.scale_factor - scale_factor).abs() > 0.001 {
            self.scale_factor = scale_factor;
            self.atlas_cache.clear();
            self.atlas_composed_cache.clear();
            self.whitespace_skip.clear();
            self.atlas_pages.clear();
            tracing::info!(
                "Glyph atlas: scale factor -> {}, cache cleared",
                scale_factor
            );
        }
    }

    /// Get the number of cached glyphs
    pub fn len(&self) -> usize {
        self.atlas_cache.len() + self.atlas_composed_cache.len()
    }

    /// Check if the cache is empty
    pub fn is_empty(&self) -> bool {
        self.atlas_cache.is_empty() && self.atlas_composed_cache.is_empty()
    }

    /// Get the default font size
    pub fn default_font_size(&self) -> f32 {
        self.default_font_size
    }

    /// Get the default font's character width (logical pixels).
    /// Measured from the first rasterized `face_id=0` glyph.
    /// Falls back to `font_size * 0.6` until a glyph is rasterized.
    pub fn default_char_width(&self) -> f32 {
        self.cached_char_width
            .unwrap_or(self.default_font_size * 0.6)
    }

    /// Get the default font's ascent (logical pixels).
    /// Measured from the first rasterized `face_id=0` glyph.
    /// Falls back to `font_size * 0.8` until a glyph is rasterized.
    pub(crate) fn default_font_ascent(&self) -> f32 {
        self.cached_font_ascent
            .unwrap_or(self.default_font_size * 0.8)
    }

    /// Set font metrics
    pub(crate) fn set_metrics(&mut self, font_size: f32, line_height: f32) {
        if (self.default_font_size - font_size).abs() > 0.1
            || (self.default_line_height - line_height).abs() > 0.1
        {
            // A metrics change nukes EVERY cached glyph. That is correct when
            // the user changes font size; it is a silent performance disaster
            // when two render paths alternate slightly different metrics.
            // Log the transition so a periodic full re-rasterization is
            // attributable instead of invisible (a typing profile once showed
            // every glyph re-rasterized 48x at steady state with no log line
            // pointing here).
            tracing::debug!(
                target: "glyph_atlas_invalidate",
                old_size = self.default_font_size,
                new_size = font_size,
                old_line_height = self.default_line_height,
                new_line_height = line_height,
                "atlas cleared: default metrics changed"
            );
            self.default_font_size = font_size;
            self.default_line_height = line_height;
            // Clear cache when metrics change
            self.clear();
        }
    }

    /// Advance the frame generation counter.
    /// Call once per glyph pass before rendering.
    /// Also evicts stale composed glyphs (not accessed for 60+ frames).
    ///
    /// Page pins are released only when `pin_epoch` changes. Passes that
    /// share one queue submission share an epoch, so a later pass cannot
    /// evict and rewrite a page an earlier, still unsubmitted pass samples.
    pub(crate) fn advance_generation(&mut self, pin_epoch: u64) {
        self.generation = self.generation.wrapping_add(1);
        self.frame_number = self.frame_number.wrapping_add(1);
        self.cache_hits_this_frame = 0;
        self.cache_misses_this_frame = 0;
        self.page_evictions_this_frame = 0;
        if self.pin_epoch != pin_epoch {
            self.pin_epoch = pin_epoch;
            self.atlas_pages.begin_frame();
        }
        if self.atlas_composed_cache.len() > 1024 {
            let cutoff = self.generation.saturating_sub(60);
            self.atlas_composed_cache
                .retain(|_, v| v.last_accessed >= cutoff);
        }
    }

    pub(crate) fn subpixel_enabled(&self) -> bool {
        self.subpixel_order.allows_horizontal_subpixel()
    }

    fn render_mode(&self, enable_subpixel: bool) -> GlyphRenderMode {
        if enable_subpixel && self.subpixel_enabled() {
            GlyphRenderMode::Subpixel
        } else {
            GlyphRenderMode::Alpha
        }
    }

    fn render_mode_from_request(&self, request: SubpixelRequest) -> GlyphRenderMode {
        match request {
            SubpixelRequest::Enabled if self.subpixel_enabled() => GlyphRenderMode::Subpixel,
            _ => GlyphRenderMode::Alpha,
        }
    }

    /// Bytes every resident atlas page occupies on the GPU.
    ///
    /// This is the render thread's largest single per-window GPU consumer —
    /// up to 288 MiB against about 59 MiB for every full-frame texture
    /// combined — so a memory ceiling that could not see it would be
    /// measuring the wrong half.
    pub fn resident_bytes(&self) -> u64 {
        self.atlas_pages.resident_bytes()
    }
}

fn key_uses_default_font_metrics(key: &GlyphKey, default_font_size: f32) -> bool {
    if key.face_id != FaceId::new(0) {
        return false;
    }
    let font_size = f32::from_bits(key.font_size_bits);
    font_size == 0.0 || (font_size - default_font_size).abs() <= 0.1
}

/// Resolve the effective font size for shaping/rasterization.
///
/// A face `font_size` of `0.0` is the "unspecified" sentinel meaning "use the
/// frame default" — the same convention `key_uses_default_font_metrics`
/// encodes (a minibuffer/echo-area face, for instance, inherits the frame
/// default font and carries size 0). A zero, negative, or absent size has no
/// glyphs to scale to, so it resolves to the default here.
fn effective_font_size(face_size: Option<f32>, default_font_size: f32) -> f32 {
    match face_size {
        Some(size) if size.is_finite() && size > 0.0 => size,
        _ => default_font_size,
    }
}

#[cfg(test)]
mod tests;
