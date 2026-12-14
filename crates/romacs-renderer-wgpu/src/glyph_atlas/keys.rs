//! Stable cache keys for single glyphs and shaped clusters.

use super::geometric;
use romacs_display_protocol::font::ResolvedGlyph;
use romacs_display_protocol::types::FaceId;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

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
        ComposedGlyphIdentity {
            text,
            font_size_bits,
            font_identity,
            glyph_stream_identity,
        }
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
