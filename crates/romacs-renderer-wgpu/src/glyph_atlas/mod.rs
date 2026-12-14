//! Glyph texture atlas for wgpu GPU rendering
//!
//! Caches rasterized glyphs on shared atlas texture pages.

pub mod allocator;
mod color_fonts;
mod exact;
mod exact_shaping;
mod fallback;
mod font_identity;
mod geometric;
mod itemize;
pub mod pages;
mod outline;
mod variations;
mod procedural;
pub mod types;

use procedural::rasterize_missing_glyph_box;

pub use font_identity::glyph_font_identity;
pub use types::SubpixelRequest;
pub(crate) use types::{AnyAtlasEntry, GlyphAtlasError, GlyphAtlasHandle, GlyphMaterialKind};

use romacs_display_protocol::FrameFaceMap;
use romacs_display_protocol::types::FaceId;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::{HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

use color_fonts::ColorFonts;
use romacs_display_protocol::face::Face;
use romacs_display_protocol::font::{
    CharFontTable, FontCatalogGeneration,
    FrameFontBindings, ResolvedFont, ResolvedFontId, ResolvedFontTable, ResolvedGlyph,
    ShapedClusterTable,
};
use crate::font_materializer::{ExactFace, ExactFaceCache};
use crate::font_materializer::{ColorGlyphRaster, ColorGlyphRasterizer, ColorGlyphRequest, Tag};
use fallback::FallbackFonts;
use exact::ExactGlyph;
use romacs_font::subpixel::{FontconfigSubpixelOrder, default_subpixel_order};
use swash::scale::ScaleContext;

/// A per-glyph render *request*: everything the caller knows about one glyph to
/// draw, including which `face_id` asked for it (used downstream for the
/// default-font-metrics check and colour). This is NOT the atlas cache key --
/// the atlas keys on [`GlyphIdentity`] (via [`GlyphKey::identity`]), which
/// excludes `face_id`. See [`GlyphIdentity`] for why.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub(crate) struct GlyphKey {
    /// Character code
    pub charcode: u32,
    /// Face ID that requested this glyph. Carried for `key_uses_default_font_metrics`
    /// and colour resolution; deliberately NOT part of the atlas identity.
    pub face_id: FaceId,
    /// Font size in pixels (for text-scale-increase support)
    /// Using u32 bits of f32 for hashing
    pub font_size_bits: u32,
    /// Discrete physical cell box for procedural geometric sprites (`None` for ordinary text).
    pub cell_box: Option<geometric::GeometricCellBox>,
}

/// The atlas cache identity of a single glyph: exactly the inputs the rasterized
/// mask depends on -- character, font size, realized font, and cell box.
///
/// It deliberately EXCLUDES `face_id`. The mask is a coverage bitmap; the face's
/// colour and decorations (underline/box/strike) are applied later at draw time
/// (vertex colour / separate passes), never baked in. Frame `face_id`s are also
/// remapped per redisplay -- the same visual face gets a different id across
/// frames -- so keying on `face_id` re-rasterized the SAME glyph at the SAME font
/// every frame (~65% miss rate, ~800 re-rasterizations + GPU uploads per frame
/// during scroll). Keying on the stable `font_identity` collapses every face that
/// shares a font+size onto one cached mask, matching GNU (whose font glyph cache
/// is keyed by the font object + glyph code, not the Lisp face).
///
/// Deriving `Hash`/`Eq` here is the safety property: any new field added to the
/// mask identity must be added to this struct, and the compiler then forces
/// [`GlyphKey::identity`] to populate it -- there is no hand-written `Hash`/`Eq`
/// to silently fall out of sync.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub(crate) struct GlyphIdentity {
    pub charcode: u32,
    pub font_size_bits: u32,
    pub font_identity: u64,
    pub cell_box: Option<geometric::GeometricCellBox>,
}

impl GlyphKey {
    /// The atlas cache identity for this request (drops `face_id`).
    pub fn identity(&self, font_identity: u64) -> GlyphIdentity {
        // Exhaustive destructure (no `..`): adding a field to GlyphKey fails to
        // compile HERE until the author classifies it as identity (move it into
        // GlyphIdentity below) or request-only (bind it to `_`, like face_id).
        // This makes the mask-identity contract compiler-enforced in BOTH
        // directions -- a field added where callers construct (GlyphKey) cannot
        // be silently dropped from the cache key.
        let GlyphKey {
            charcode,
            face_id: _,
            font_size_bits,
            cell_box,
        } = self;
        GlyphIdentity {
            charcode: *charcode,
            font_size_bits: *font_size_bits,
            font_identity,
            cell_box: *cell_box,
        }
    }
}

/// A render *request* for a composed (multi-codepoint) glyph -- grapheme
/// clusters like emoji ZWJ sequences or combining diacritics. Like [`GlyphKey`]
/// this is not the cache key; the atlas keys on [`ComposedGlyphIdentity`] (via
/// [`ComposedGlyphKey::identity`]).
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub(crate) struct ComposedGlyphKey {
    /// The full text of the composed grapheme cluster
    pub text: Box<str>,
    /// Face ID that requested this glyph; not part of the atlas identity.
    pub face_id: FaceId,
    /// Font size in pixels (using u32 bits of f32 for hashing)
    pub font_size_bits: u32,
    /// Realized font identity; see [`GlyphIdentity::font_identity`].
    pub font_identity: u64,
    /// Exact layout-published font/glyph/position stream, when available.
    pub glyph_stream_identity: Option<ResolvedGlyphStreamIdentity>,
}

/// The atlas cache identity of a composed glyph. Excludes `face_id` for the same
/// reason as [`GlyphIdentity`]; derives `Hash`/`Eq` for the same safety property.
#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub(crate) struct ComposedGlyphIdentity {
    pub text: Box<str>,
    pub font_size_bits: u32,
    pub font_identity: u64,
    pub glyph_stream_identity: Option<ResolvedGlyphStreamIdentity>,
}

impl ComposedGlyphKey {
    /// The atlas cache identity for this request (drops `face_id`).
    pub fn identity(self) -> ComposedGlyphIdentity {
        // Exhaustive destructure -- see `GlyphKey::identity`: a new field on
        // ComposedGlyphKey must be classified (into the identity, or bound to `_`)
        // or this fails to compile.
        let ComposedGlyphKey {
            text,
            face_id: _,
            font_size_bits,
            font_identity,
            glyph_stream_identity,
        } = self;
        ComposedGlyphIdentity { text, font_size_bits, font_identity, glyph_stream_identity }
    }
}

/// Stable identity of one layout-published composed-glyph stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ResolvedGlyphStreamIdentity(u64);

pub(crate) fn resolved_glyph_stream_identity(
    glyphs: &[ResolvedGlyph],
) -> ResolvedGlyphStreamIdentity {
    let mut hasher = DefaultHasher::new();
    glyphs.len().hash(&mut hasher);
    for glyph in glyphs {
        glyph.resolved_font_id.hash(&mut hasher);
        glyph.glyph_id.hash(&mut hasher);
        glyph.x.to_bits().hash(&mut hasher);
        glyph.y.to_bits().hash(&mut hasher);
        glyph.x_advance.to_bits().hash(&mut hasher);
        glyph.cluster_start.hash(&mut hasher);
        glyph.cluster_end.hash(&mut hasher);
    }
    ResolvedGlyphStreamIdentity(hasher.finish())
}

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

struct CachedAtlasGlyph {
    entry: AnyAtlasEntry,
    advance_width: f32,
    last_accessed: u64,
}

struct CachedComposedGlyph {
    handle: GlyphAtlasHandle,
    last_accessed: u64,
}

/// One rasterized sub-glyph awaiting compositing.
struct SubGlyph {
    bearing_x: f32,
    bearing_y: f32,
    width: u32,
    height: u32,
    pixel_data: Vec<u8>,
    pixel_kind: GlyphPixelKind,
    advance_width: f32,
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

use pages::{AtlasPage, GlyphAtlasPages, PageAllocResult, PageGpu};
use types::*;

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
    atlas_cache: FxHashMap<CachedGlyphKey, CachedAtlasGlyph>,
    atlas_composed_cache: FxHashMap<CachedComposedGlyphKey, CachedComposedGlyph>,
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
    pub fn new(device: &wgpu::Device) -> Self {
        // Create bind group layout for glyph texture + sampler
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Glyph Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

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

    /// Create a new wgpu glyph atlas with a specific scale factor for HiDPI
    pub fn new_with_scale(device: &wgpu::Device, scale_factor: f32) -> Self {
        let mut atlas = Self::new(device);
        atlas.scale_factor = scale_factor;
        atlas
    }

    /// Get the bind group layout for glyph textures
    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.bind_group_layout
    }

    /// Convert a rendered glyph image into a sub-glyph payload
    /// (pixel data + color/subpixel classification).
    fn image_sub_glyph_payload(
        &self,
        image: &RasterGlyphImage,
        width: u32,
        height: u32,
        enable_subpixel: bool,
    ) -> (Vec<u8>, GlyphPixelKind) {
        match image.content {
            RasterContent::Mask => (image.data.clone(), GlyphPixelKind::AlphaMask),
            RasterContent::Color => (image.data.clone(), GlyphPixelKind::ColorRgba),
            RasterContent::SubpixelMask => {
                if self.render_mode(enable_subpixel) == GlyphRenderMode::Subpixel {
                    (
                        normalize_subpixel_mask(
                            &image.data,
                            (width as usize) * (height as usize),
                            self.subpixel_order,
                        ),
                        GlyphPixelKind::SubpixelRgba,
                    )
                } else {
                    let alpha: Vec<u8> = image
                        .data
                        .chunks(3)
                        .map(|chunk| {
                            ((chunk[0] as u16 + chunk[1] as u16 + chunk[2] as u16) / 3) as u8
                        })
                        .collect();
                    (alpha, GlyphPixelKind::AlphaMask)
                }
            }
        }
    }

    /// Composite rasterized sub-glyphs into one texture: the shared tail of
    /// `rasterize_fallback_text` and `rasterize_resolved_cluster`.
    fn composite_sub_glyphs(sub_glyphs: Vec<SubGlyph>) -> Option<RasterizeResult> {
        if sub_glyphs.is_empty() {
            return None;
        }

        // Single glyph: return directly (common case for single chars and
        // composed emoji that the font renders as a single glyph)
        if sub_glyphs.len() == 1 {
            if let Some(glyph) = sub_glyphs.into_iter().next() {
                return Some(RasterizeResult {
                    width: glyph.width,
                    height: glyph.height,
                    pixel_data: glyph.pixel_data,
                    bearing_x: glyph.bearing_x,
                    bearing_y: glyph.bearing_y,
                    pixel_kind: glyph.pixel_kind,
                    advance_width: glyph.advance_width,
                });
            } else {
                return None;
            }
        }

        // Multiple sub-glyphs: composite into a single RGBA texture.
        // Find bounding box of all sub-glyphs.
        let mut min_x = f32::MAX;
        let mut max_x = f32::MIN;
        let mut min_y = f32::MAX;
        let mut max_y = f32::MIN;
        let mut any_color = false;
        let mut any_subpixel = false;
        let mut total_advance: f32 = 0.0;

        for glyph in &sub_glyphs {
            min_x = min_x.min(glyph.bearing_x);
            max_x = max_x.max(glyph.bearing_x + glyph.width as f32);
            min_y = min_y.min(-glyph.bearing_y); // bearing_y is distance from baseline (positive = up)
            max_y = max_y.max(-glyph.bearing_y + glyph.height as f32);
            any_color |= glyph.pixel_kind == GlyphPixelKind::ColorRgba;
            any_subpixel |= glyph.pixel_kind == GlyphPixelKind::SubpixelRgba;
            total_advance += glyph.advance_width;
        }

        let total_w = (max_x - min_x).ceil() as u32;
        let total_h = (max_y - min_y).ceil() as u32;

        if total_w == 0 || total_h == 0 {
            return None;
        }

        // All sub-glyphs are plain alpha masks (e.g. an Arabic/Indic shaped
        // run, or a base char with combining marks): composite them into a
        // single-channel COVERAGE MASK so the draw path tints it by the face
        // foreground color, exactly like a single mask glyph. Baking them into
        // an RGBA buffer and flagging it "color" (the mixed-content path below)
        // would render them untinted-white — invisible on a light background.
        if !any_color && !any_subpixel {
            let mut mask = vec![0u8; (total_w * total_h) as usize];
            for glyph in &sub_glyphs {
                let ox = (glyph.bearing_x - min_x).round() as i32;
                let oy = (-glyph.bearing_y - min_y).round() as i32;
                for py in 0..glyph.height {
                    for px in 0..glyph.width {
                        let dx = ox + px as i32;
                        let dy = oy + py as i32;
                        if dx < 0 || dy < 0 || dx >= total_w as i32 || dy >= total_h as i32 {
                            continue;
                        }
                        let src_idx = (py * glyph.width + px) as usize;
                        if src_idx >= glyph.pixel_data.len() {
                            continue;
                        }
                        let sa = glyph.pixel_data[src_idx] as u32;
                        if sa == 0 {
                            continue;
                        }
                        let dst = (dy as u32 * total_w + dx as u32) as usize;
                        let da = mask[dst] as u32;
                        // Alpha-over of coverage (glyphs may overlap at joins).
                        mask[dst] = (sa + da * (255 - sa) / 255) as u8;
                    }
                }
            }
            return Some(RasterizeResult {
                width: total_w,
                height: total_h,
                pixel_data: mask,
                bearing_x: min_x,
                bearing_y: -min_y,
                pixel_kind: GlyphPixelKind::AlphaMask,
                advance_width: total_advance,
            });
        }

        // Composite all sub-glyphs into a single RGBA buffer
        let bpp = 4u32; // always RGBA for composited result
        let mut composite = vec![0u8; (total_w * total_h * bpp) as usize];

        for glyph in &sub_glyphs {
            let ox = (glyph.bearing_x - min_x).round() as i32;
            let oy = (-glyph.bearing_y - min_y).round() as i32;

            for py in 0..glyph.height {
                for px in 0..glyph.width {
                    let dx = ox + px as i32;
                    let dy = oy + py as i32;
                    if dx < 0 || dy < 0 || dx >= total_w as i32 || dy >= total_h as i32 {
                        continue;
                    }
                    let dst_idx = ((dy as u32 * total_w + dx as u32) * bpp) as usize;
                    if glyph.pixel_kind != GlyphPixelKind::AlphaMask {
                        // RGBA source
                        let src_idx = ((py * glyph.width + px) * 4) as usize;
                        if src_idx + 3 < glyph.pixel_data.len() {
                            let sa = glyph.pixel_data[src_idx + 3] as u32;
                            if sa > 0 {
                                // Alpha composite (premultiplied)
                                let da = composite[dst_idx + 3] as u32;
                                let inv_sa = 255 - sa;
                                composite[dst_idx] = ((glyph.pixel_data[src_idx] as u32 * sa
                                    + composite[dst_idx] as u32 * inv_sa)
                                    / 255)
                                    as u8;
                                composite[dst_idx + 1] =
                                    ((glyph.pixel_data[src_idx + 1] as u32 * sa
                                        + composite[dst_idx + 1] as u32 * inv_sa)
                                        / 255) as u8;
                                composite[dst_idx + 2] =
                                    ((glyph.pixel_data[src_idx + 2] as u32 * sa
                                        + composite[dst_idx + 2] as u32 * inv_sa)
                                        / 255) as u8;
                                composite[dst_idx + 3] = (sa + da * inv_sa / 255) as u8;
                            }
                        }
                    } else {
                        // Alpha mask source — treat as white text with alpha
                        let src_idx = (py * glyph.width + px) as usize;
                        if src_idx < glyph.pixel_data.len() {
                            let sa = glyph.pixel_data[src_idx] as u32;
                            if sa > 0 {
                                let da = composite[dst_idx + 3] as u32;
                                let inv_sa = 255 - sa;
                                composite[dst_idx] =
                                    ((255 * sa + composite[dst_idx] as u32 * inv_sa) / 255) as u8;
                                composite[dst_idx + 1] =
                                    ((255 * sa + composite[dst_idx + 1] as u32 * inv_sa) / 255)
                                        as u8;
                                composite[dst_idx + 2] =
                                    ((255 * sa + composite[dst_idx + 2] as u32 * inv_sa) / 255)
                                        as u8;
                                composite[dst_idx + 3] = (sa + da * inv_sa / 255) as u8;
                            }
                        }
                    }
                }
            }
        }

        // For composited result with mixed content, always use color (RGBA)
        Some(RasterizeResult {
            width: total_w,
            height: total_h,
            pixel_data: composite,
            bearing_x: min_x,
            bearing_y: -min_y,
            pixel_kind: if any_color || (sub_glyphs.len() > 1 && !any_subpixel) {
                GlyphPixelKind::ColorRgba
            } else {
                GlyphPixelKind::SubpixelRgba
            },
            advance_width: total_advance,
        })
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
        if let Some(published) = self.resolved_glyph_for_char(c, face) {
            return Some(SingleCharGlyph::Resolved(ResolvedGlyph {
                resolved_font_id: published.resolved_font_id,
                glyph_id: published.glyph_id,
                x: 0.0,
                y: 0.0,
                x_advance: published.advance_px,
                cluster_start: 0,
                cluster_end: c.len_utf8() as u32,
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
            cluster_end: c.len_utf8() as u32,
        }))
    }

    fn rasterize_missing_primary_ascii(&self, advance_width: f32, face: &Face) -> RasterizeResult {
        let line_height = match face.font_ascent + face.font_descent {
            height if height > 0 => height as f32,
            _ => self.default_line_height,
        };
        let ascent = if face.font_ascent > 0 {
            face.font_ascent as f32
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
        let foreground = face
            .map(|face| face.foreground)
            .map(|color| {
                [
                    (color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (color.a.clamp(0.0, 1.0) * 255.0).round() as u8,
                ]
            })
            .unwrap_or([0, 0, 0, 255]);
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

    /// Reset the per-character table at the start of a render pass.
    ///
    /// `frame_char_fonts` is keyed by frame face id, and face ids can be
    /// reused for DIFFERENT realized faces across frames, so entries must
    /// not outlive the render pass that installed them. `frame_fonts` is
    /// keyed by identity-stable ids and persists.
    pub(crate) fn begin_frame_fonts(&mut self) {
        self.frame_char_fonts.clear();
        self.frame_shaped_clusters.clear();
        self.font_identities.clear();
    }

    /// Install a frame's layout-resolved font tables before its text draws.
    ///
    /// Font ids are interned by the layout-side resolver and stable across
    /// frames, so entries are upserted (a re-sent id always carries the same
    /// identity; overwriting also heals a hypothetical resolver restart).
    /// Call [`Self::set_current_frame_fonts`] at frame draw boundaries; the
    /// face-id-keyed tables are only valid for the current frame.
    pub(crate) fn install_frame_fonts(
        &mut self,
        faces: &FrameFaceMap,
        fonts: &ResolvedFontTable,
        char_fonts: &CharFontTable,
        shaped_clusters: &ShapedClusterTable,
    ) {
        self.install_resolved_fonts(fonts.values());
        if let Some(face) = faces.get(&romacs_display_protocol::types::FaceId::of_default())
            && self.default_face.as_deref() != Some(face)
        {
            self.default_face = Some(std::sync::Arc::new(face.clone()));
        }
        for (face_id, by_char) in char_fonts {
            let entry = self.frame_char_fonts.entry(*face_id).or_default();
            for (ch, glyph) in by_char {
                entry.entry(*ch).or_insert(*glyph);
            }
        }
        for (face_id, by_text) in shaped_clusters {
            let entry = self.frame_shaped_clusters.entry(*face_id).or_default();
            for (text, glyphs) in by_text {
                entry.entry(text.clone()).or_insert_with(|| glyphs.clone());
            }
        }
    }

    /// Upsert one frame's resolved fonts, and classify which of them carry a
    /// color source this atlas paints itself.
    ///
    /// The classification opens each font's file once per font-database
    /// generation and feeds [`Self::color_fonts`], which decides whether a
    /// glyph's identity must fold in the text foreground (palette index
    /// `0xFFFF` resolves to it).  A font already installed unchanged keeps
    /// its record and classification: frames resend every font they use.
    fn install_resolved_fonts<'a>(&mut self, fonts: impl Iterator<Item = &'a ResolvedFont>) {
        let fresh: Vec<&ResolvedFont> =
            fonts.filter(|font| self.frame_fonts.get(&font.id) != Some(*font)).collect();
        if fresh.iter().any(|font| self.frame_fonts.contains_key(&font.id)) {
            // A restarted resolver may reuse an id for a different font.
            tracing::warn!(target: "font_boundary", "resolved font id reused; clearing renderer font caches");
            self.clear();
        }
        for font in fresh {
            self.frame_fonts.insert(font.id, font.clone());
            self.classify_font(font);
        }
    }

    /// The resolved font installed under ID.
    #[must_use]
    pub fn resolved_font(&self, id: ResolvedFontId) -> Option<&ResolvedFont> {
        self.frame_fonts.get(&id)
    }

    /// Replace face-id-keyed font bindings with the frame currently being
    /// drawn.
    ///
    /// `frame_fonts` itself is keyed by stable resolved-font ids and can
    /// accumulate safely within one catalog generation. `frame_char_fonts` and
    /// `frame_shaped_clusters` are keyed by frame-local face ids, so drawing a
    /// child frame must not inherit the parent's bindings for the same numeric
    /// face id.
    pub fn set_current_frame_fonts(&mut self, bindings: FrameFontBindings<'_>) {
        self.synchronize_font_catalog_generation(bindings.catalog_generation);
        self.begin_frame_fonts();
        self.install_frame_fonts(
            bindings.faces,
            bindings.fonts,
            bindings.char_fonts,
            bindings.shaped_clusters,
        );
    }

    fn synchronize_font_catalog_generation(&mut self, incoming: FontCatalogGeneration) {
        match self.font_catalog_generation.replace(incoming) {
            Some(previous) if previous == incoming => return,
            Some(previous) => {
                tracing::info!(
                    target: "font_catalog",
                    previous = previous.get(),
                    current = incoming.get(),
                    "rebuilding renderer font state for native catalog change"
                );
            }
            None => {
                tracing::debug!(
                    target: "font_catalog",
                    current = incoming.get(),
                    "binding renderer font state to its first frame catalog"
                );
            }
        }
        self.color_fonts.clear();
        self.clear();
        // Drop, never open, the fallback resolver: a miss reopens it.
        self.fallback = FallbackFonts::default();
        self.exact_faces = ExactFaceCache::new();
        self.frame_fonts.clear();
        self.frame_char_fonts.clear();
        self.frame_shaped_clusters.clear();
        self.unresolved_face_warned.clear();
        self.subpixel_order = default_subpixel_order();
    }

    /// The face text asked for with none draws in; see the field doc.
    pub(crate) fn default_face(&self) -> Option<std::sync::Arc<Face>> {
        self.default_face.clone()
    }

    /// Total emergency (unresolved-face) text lookups so far; see field doc.
    pub fn unresolved_face_text_total(&self) -> u64 {
        self.unresolved_face_text_total
    }

    fn face_resolved_font(&self, face: &Face) -> Option<&ResolvedFont> {
        face.default_resolved_font_id
            .and_then(|id| self.frame_fonts.get(&id))
    }

    fn resolved_font_for_char(&self, c: char, face: &Face) -> Option<&ResolvedFont> {
        let id = self
            .frame_char_fonts
            .get(&face.id)
            .and_then(|by_char| by_char.get(&c))
            .map(|glyph| glyph.resolved_font_id)
            .or(face.default_resolved_font_id)?;
        self.frame_fonts.get(&id)
    }

    fn resolved_glyph_for_char(
        &self,
        c: char,
        face: &Face,
    ) -> Option<romacs_display_protocol::font::ResolvedCharGlyph> {
        self.frame_char_fonts
            .get(&face.id)
            .and_then(|by_char| by_char.get(&c).copied())
    }

    /// Stable raster identity for a visible character. Layout's exact
    /// font/glyph answer participates directly, so row reuse and atlas lookup
    /// cannot hit a mask produced for an older fallback binding.
    pub(crate) fn glyph_font_identity_for_char(&self, face: Option<&Face>, c: char) -> u64 {
        self.font_identities.count();
        let mut hasher = DefaultHasher::new();
        self.font_identities.of(face).hash(&mut hasher);
        let Some(face) = face else { return hasher.finish() };
        let glyph = self.resolved_glyph_for_char(c, face);
        if let Some(glyph) = glyph {
            glyph.resolved_font_id.hash(&mut hasher);
            glyph.glyph_id.hash(&mut hasher);
        }
        // A color raster can resolve palette index 0xFFFF to the text
        // foreground and is drawn untinted, so faces that differ only in
        // colour must not share glyph identities.  Mask glyphs are excluded:
        // their colour is applied when the mask is drawn, so their identities
        // (and cache hit rates) stay colour-independent.  Only installed
        // fonts are classified, so the id alone answers.
        let font = glyph.map(|glyph| glyph.resolved_font_id).or(face.default_resolved_font_id);
        if font.is_some_and(|id| self.color_fonts.contains(id)) {
            hash_foreground(face.foreground).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Add the font identities hashed since the last call to the thread's
    /// count (`cost::FONT_IDENTITIES`): a glyph pass calls it as it ends.
    pub(crate) fn count_font_identities(&self) {
        crate::cost::add(crate::cost::FONT_IDENTITIES, self.font_identities.take());
    }

    pub(crate) fn glyph_stream_identity_for_composed(
        &self,
        face: Option<&Face>,
        text: &str,
    ) -> Option<ResolvedGlyphStreamIdentity> {
        let face = face?;
        self.frame_shaped_clusters
            .get(&face.id)?
            .get(text)
            .map(|glyphs| resolved_glyph_stream_identity(glyphs))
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
        let mut sub_glyphs: Vec<SubGlyph> = Vec::new();
        for glyph in glyphs {
            let font = self.frame_fonts.get(&glyph.resolved_font_id)?.clone();
            let exact = ExactGlyph {
                glyph_id: glyph.glyph_id.as_u16()?,
                font_size,
                enable_subpixel,
            };
            let image = self.exact_glyph_image(&font, exact, face)?;
            sub_glyphs.extend(self.placed_sub_glyph(&image, glyph, 0.0, enable_subpixel));
        }
        Self::composite_sub_glyphs(sub_glyphs)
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
    /// Measured from the first rasterized face_id=0 glyph.
    /// Falls back to `font_size * 0.6` until a glyph is rasterized.
    pub fn default_char_width(&self) -> f32 {
        self.cached_char_width
            .unwrap_or(self.default_font_size * 0.6)
    }

    /// Get the default font's ascent (logical pixels).
    /// Measured from the first rasterized face_id=0 glyph.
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

    fn rasterize_result_to_pixels(
        result: &RasterizeResult,
    ) -> Result<RasterizedGlyphPixels, GlyphAtlasError> {
        let size = PixelSize::new(result.width, result.height).ok_or(GlyphAtlasError::ZeroSize)?;
        RasterizedGlyphPixels {
            material: result.pixel_kind.material(),
            size,
            bytes: result.pixel_data.clone(),
        }
        .validated()
    }

    fn upload_to_atlas_page(
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        content_rect: AtlasContentRect,
        pixel_data: &[u8],
        glyph_w: u32,
        glyph_h: u32,
        bytes_per_pixel: u32,
    ) {
        crate::cost::add(crate::cost::BYTES_UPLOADED, pixel_data.len());
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: content_rect.x(),
                    y: content_rect.y(),
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            pixel_data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(glyph_w * bytes_per_pixel),
                rows_per_image: Some(glyph_h),
            },
            wgpu::Extent3d {
                width: glyph_w,
                height: glyph_h,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Forget every cached glyph on the MATERIAL page EVICTED.
    fn remove_page_entries(&mut self, material: GlyphMaterialKind, evicted: PageId) {
        let on_page = |entry: AnyAtlasEntry| {
            entry.material_kind() == material && entry.entry().page() == evicted
        };
        self.atlas_cache.retain(|_, v| !on_page(v.entry));
        self.atlas_composed_cache.retain(|_, v| !on_page(v.handle.entry));
    }

    fn allocate_page_slot(
        &mut self,
        material: GlyphMaterialKind,
        size: PixelSize,
        device: &wgpu::Device,
    ) -> Option<PageAllocResult> {
        let gpu = PageGpu { device, layout: &self.bind_group_layout, sampler: &self.sampler };
        self.atlas_pages.allocate(material, size, &gpu, self.frame_number)
    }

    /// A SIZE slot on a MATERIAL page, evicting the least recently used
    /// unpinned page of that material when every page is full.
    fn allocate_with_eviction(
        &mut self,
        material: GlyphMaterialKind,
        size: PixelSize,
        device: &wgpu::Device,
    ) -> Result<PageAllocResult, GlyphAtlasError> {
        if !self.atlas_config.can_fit(size) {
            return Err(GlyphAtlasError::GlyphTooLarge);
        }
        if let Some(allocation) = self.allocate_page_slot(material, size, device) {
            return Ok(allocation);
        }
        let victim = self
            .atlas_pages
            .lru_unpinned(material)
            .ok_or(GlyphAtlasError::AllPagesPinned { material })?;
        let (evicted_id, _) = self
            .atlas_pages
            .reset_page(material, victim, self.frame_number)
            .ok_or(GlyphAtlasError::PageBudgetExhausted { material })?;
        tracing::debug!(
            target: "glyph_atlas_invalidate",
            ?material,
            ?evicted_id,
            frame = self.frame_number,
            "atlas page evicted (working set exceeds page budget)"
        );
        self.remove_page_entries(material, evicted_id);
        self.page_evictions_this_frame += 1;
        self.allocate_page_slot(material, size, device)
            .ok_or(GlyphAtlasError::PageBudgetExhausted { material })
    }

    fn rasterize_result_to_atlas_entry(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        result: &RasterizeResult,
    ) -> Result<AnyAtlasEntry, GlyphAtlasError> {
        let RasterizedGlyphPixels { material, size, bytes } = Self::rasterize_result_to_pixels(result)?;
        let PageAllocResult { page_id, generation, allocation } =
            self.allocate_with_eviction(material, size, device)?;
        let page = self
            .atlas_pages
            .page(material, page_id)
            .ok_or(GlyphAtlasError::StaleAtlasEntry { material, page: page_id.get() })?;
        Self::upload_to_atlas_page(
            queue,
            &page.texture,
            allocation.content_rect,
            &bytes,
            size.width(),
            size.height(),
            material.bytes_per_pixel(),
        );
        let uv = UvRect::from_content_rect(allocation.content_rect, self.atlas_config.page_size);
        let metrics = GlyphMetrics {
            bearing_x: result.bearing_x,
            bearing_y: result.bearing_y,
            advance_width: result.advance_width,
        };
        let entry = AtlasEntry::new(page_id, generation, allocation.content_rect, uv, metrics);
        Ok(AnyAtlasEntry::new(material, entry))
    }

    /// The page ENTRY lives on, while it still holds ENTRY's generation.
    fn live_page(&self, entry: AnyAtlasEntry) -> Result<&AtlasPage, GlyphAtlasError> {
        let (material, glyph) = (entry.material_kind(), entry.entry());
        self.atlas_pages
            .page(material, glyph.page())
            .filter(|page| glyph.matches_generation(page.generation))
            .ok_or(GlyphAtlasError::StaleAtlasEntry { material, page: glyph.page().get() })
    }

    pub(crate) fn get_or_create_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &GlyphKey,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Option<GlyphAtlasHandle> {
        let default_face = if face.is_none() { self.default_face.clone() } else { None };
        match self.get_or_create_atlas_result(device, queue, key, face.or(default_face.as_deref()), subpixel) {
            Ok(handle) => Some(handle),
            Err(err) => {
                if !matches!(err, GlyphAtlasError::Whitespace) {
                    tracing::warn!(?err, charcode = key.charcode, "glyph atlas lookup failed");
                }
                None
            }
        }
    }

    fn get_or_create_atlas_result(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &GlyphKey,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Result<GlyphAtlasHandle, GlyphAtlasError> {
        let c =
            char::from_u32(key.charcode).ok_or(GlyphAtlasError::InvalidCharCode(key.charcode))?;
        let font_identity = self.glyph_font_identity_for_char(face, c);
        let cache_key = CachedGlyphKey {
            glyph: key.identity(font_identity),
            mode: self.render_mode_from_request(subpixel),
        };

        if let Some(cached) = self.atlas_cache.get_mut(&cache_key) {
            cached.last_accessed = self.generation;
            self.cache_hits_this_frame += 1;
            let handle = GlyphAtlasHandle {
                entry: cached.entry,
                advance_width: cached.advance_width,
            };
            self.atlas_pages.pin(handle.entry, self.frame_number)?;
            return Ok(handle);
        }

        let enable_subpixel = matches!(subpixel, SubpixelRequest::Enabled);
        // Keep the ordinary-whitespace fast rejection. U+0020 is exceptional
        // only when GNU's primary-ASCII policy leaves it missing: that case
        // draws the missing-glyph box directly. Normal spaces never shape or
        // allocate an atlas entry — so the verdict is memoized per key, or
        // every space in every frame re-runs the font probe.
        let whitespace_result = if c.is_whitespace() {
            if self.whitespace_skip.contains(&cache_key) {
                return Err(GlyphAtlasError::Whitespace);
            }
            match self.try_fast_single_char_glyph(c, face) {
                Some(SingleCharGlyph::MissingPrimaryAscii { advance_width }) => {
                    let face = face.ok_or(GlyphAtlasError::RasterizeFailed)?;
                    Some(self.rasterize_missing_primary_ascii(advance_width, face))
                }
                _ => {
                    // Memoize ASCII only: its primary-font result is
                    // stable across this realized face. Non-ASCII
                    // whitespace can still engage semantic fallback
                    // for legacy producers without an exact binding.
                    if c.is_ascii() {
                        self.whitespace_skip.insert(cache_key);
                    }
                    return Err(GlyphAtlasError::Whitespace);
                }
            }
        } else {
            None
        };
        tracing::debug!(
            target: "glyph_atlas_invalidate",
            charcode = key.charcode,
            ch = %c,
            font_size_bits = key.font_size_bits,
            font_identity,
            mode = ?cache_key.mode,
            cache_len = self.atlas_cache.len(),
            "single-glyph atlas MISS"
        );
        let result = match whitespace_result {
            Some(result) => result,
            None => self
                .rasterize_glyph(c, face, enable_subpixel, key.cell_box)
                .ok_or(GlyphAtlasError::RasterizeFailed)?,
        };

        if result.width == 0 || result.height == 0 {
            return Err(GlyphAtlasError::ZeroSize);
        }

        if self.cached_char_width.is_none()
            && key_uses_default_font_metrics(key, self.default_font_size)
        {
            self.cached_char_width = Some(result.advance_width / self.scale_factor);
            self.cached_font_ascent = Some(result.bearing_y / self.scale_factor);
        }

        let entry = self.rasterize_result_to_atlas_entry(device, queue, &result)?;

        let handle = GlyphAtlasHandle {
            entry,
            advance_width: result.advance_width,
        };

        self.atlas_cache.insert(
            cache_key,
            CachedAtlasGlyph {
                entry,
                advance_width: result.advance_width,
                last_accessed: self.generation,
            },
        );
        self.cache_misses_this_frame += 1;

        Ok(handle)
    }

    pub fn get_or_create_composed_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text: &str,
        face_id: FaceId,
        font_size_bits: u32,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Option<GlyphAtlasHandle> {
        let default_face = if face.is_none() { self.default_face.clone() } else { None };
        match self.get_or_create_composed_atlas_result(
            device,
            queue,
            text,
            face_id,
            font_size_bits,
            face.or(default_face.as_deref()),
            subpixel,
        ) {
            Ok(handle) => Some(handle),
            Err(err) => {
                tracing::warn!(?err, text, "composed glyph atlas lookup failed");
                None
            }
        }
    }

    fn get_or_create_composed_atlas_result(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        text: &str,
        face_id: FaceId,
        font_size_bits: u32,
        face: Option<&Face>,
        subpixel: SubpixelRequest,
    ) -> Result<GlyphAtlasHandle, GlyphAtlasError> {
        let (font_identity, glyph_stream_identity) = self.composed_identity(face, text);
        let key = ComposedGlyphKey { text: text.into(), face_id, font_size_bits, font_identity, glyph_stream_identity };
        let cache_key = CachedComposedGlyphKey { glyph: key.identity(), mode: self.render_mode_from_request(subpixel) };

        if let Some(cached) = self.atlas_composed_cache.get_mut(&cache_key) {
            cached.last_accessed = self.generation;
            self.cache_hits_this_frame += 1;
            let handle = cached.handle;
            self.atlas_pages.pin(handle.entry, self.frame_number)?;
            return Ok(handle);
        }

        let enable_subpixel = matches!(subpixel, SubpixelRequest::Enabled);
        tracing::debug!(
            target: "glyph_atlas_invalidate",
            text,
            ?face_id,
            font_size_bits,
            font_identity,
            mode = ?cache_key.mode,
            cache_len = self.atlas_composed_cache.len(),
            "composed atlas MISS"
        );
        // Prefer the layout-shaped exact glyphs; re-shape the cluster text
        // only when this (face, text) wasn't published (render-side
        // fallback, e.g. renderer-owned chrome text).
        let result = self
            .rasterize_shaped_cluster_if_published(text, face, enable_subpixel)
            .or_else(|| self.rasterize_unpublished_text(text, face, enable_subpixel))
            .ok_or(GlyphAtlasError::RasterizeFailed)?;
        if result.width == 0 || result.height == 0 {
            return Err(GlyphAtlasError::ZeroSize);
        }
        let entry = self.rasterize_result_to_atlas_entry(device, queue, &result)?;
        self.atlas_pages.pin(entry, self.frame_number)?;
        let handle = GlyphAtlasHandle {
            entry,
            advance_width: result.advance_width,
        };

        self.atlas_composed_cache.insert(
            cache_key,
            CachedComposedGlyph {
                handle,
                last_accessed: self.generation,
            },
        );
        self.cache_misses_this_frame += 1;

        Ok(handle)
    }

    pub(crate) fn atlas_bind_group(
        &self,
        entry: AnyAtlasEntry,
    ) -> Result<&wgpu::BindGroup, GlyphAtlasError> {
        self.live_page(entry).map(|page| &page.bind_group)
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
