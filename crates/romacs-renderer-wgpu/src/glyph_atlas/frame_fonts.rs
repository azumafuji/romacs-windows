//! Per-frame font bindings and the lifetime of layout's catalog.

use super::fallback::FallbackFonts;
use super::{
    ResolvedGlyphStreamIdentity, WgpuGlyphAtlas, hash_foreground, resolved_glyph_stream_identity,
};
use crate::font_materializer::ExactFaceCache;
use romacs_display_protocol::FrameFaceMap;
use romacs_display_protocol::face::Face;
use romacs_display_protocol::font::{
    CharFontTable, FontCatalogGeneration, FrameFontBindings, ResolvedFont, ResolvedFontId,
    ResolvedFontTable, ShapedClusterTable,
};
use romacs_font::subpixel::default_subpixel_order;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

impl WgpuGlyphAtlas {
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
        let fresh: Vec<&ResolvedFont> = fonts
            .filter(|font| self.frame_fonts.get(&font.id) != Some(*font))
            .collect();
        if fresh
            .iter()
            .any(|font| self.frame_fonts.contains_key(&font.id))
        {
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

    pub(super) fn face_resolved_font(&self, face: &Face) -> Option<&ResolvedFont> {
        face.default_resolved_font_id
            .and_then(|id| self.frame_fonts.get(&id))
    }

    pub(super) fn resolved_font_for_char(&self, c: char, face: &Face) -> Option<&ResolvedFont> {
        let id = self
            .frame_char_fonts
            .get(&face.id)
            .and_then(|by_char| by_char.get(&c))
            .map(|glyph| glyph.resolved_font_id)
            .or(face.default_resolved_font_id)?;
        self.frame_fonts.get(&id)
    }

    pub(super) fn resolved_glyph_for_char(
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
        let Some(face) = face else {
            return hasher.finish();
        };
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
        let font = glyph
            .map(|glyph| glyph.resolved_font_id)
            .or(face.default_resolved_font_id);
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
}
