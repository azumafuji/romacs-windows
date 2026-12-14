//! One text pass's characters tessellated through the glyph atlas into
//! quads, batched by pipeline and atlas page in glyph order.

use romacs_display_protocol::px;
use rustc_hash::FxHashSet;

use romacs_display_protocol::frame_glyphs::{FrameGlyph, MaterializedFaceData};
use romacs_display_protocol::present_trace::{self, Stage};
use romacs_display_protocol::types::{FaceId, Rect};

use super::super::super::glyph_atlas::{
    AnyAtlasEntry, ComposedGlyphKey, GlyphAtlasHandle, GlyphKey, SubpixelRequest, WgpuGlyphAtlas,
};
use super::super::super::vertex::{CoverageGlyphInstance, GlyphVertex};
use super::super::WgpuRenderer;
use super::super::clip::{FacePaint, clip_geometry, moved};
use super::super::frame_pass::FrameParams;
use super::super::glyphs::{coverage_background_color, coverage_foreground_color};
use super::super::overhang::{PageRuns, clip_coverage, push_coverage};
use super::super::text_geometry::snap_glyph_origin;

/// One pass's glyph quad streams, split by pipeline and batched by atlas
/// page.
#[derive(Default)]
pub(in crate::renderer) struct TextStreams {
    pub(super) mask: PageRuns<CoverageGlyphInstance>,
    pub(super) subpixel: PageRuns<CoverageGlyphInstance>,
    pub(super) color: PageRuns<[GlyphVertex; 6]>,
    /// Coverage past the text area, blended over what is there.
    pub(super) overhang: PageRuns<CoverageGlyphInstance>,
    pub(super) ink: Option<Vec<Option<Rect>>>,
    /// Which of the pass's characters, by its place among them, drew each
    /// coverage quad: the mask's, the subpixel's, then the overhang's.
    pub(super) owners: [Vec<u32>; 3],
}

/// What a quad of one character is painted in: its foreground and its
/// background, as a coverage instance carries them.
pub(in crate::renderer) type CoveragePaint = ([f32; 4], [f32; 4]);

impl TextStreams {
    /// Note that the character at INDEX drew every coverage quad not yet owned.
    fn own(&mut self, index: usize) {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        let lens = [self.mask.quads().len(), self.subpixel.quads().len(), self.overhang.quads().len()];
        for (owners, len) in self.owners.iter_mut().zip(lens) {
            owners.resize(len, index);
        }
    }

    /// Add OTHER's quads after these, moved DY down, each coverage quad
    /// painted as PAINT gives its owner's paint, else as it was.
    pub(in crate::renderer) fn extend_moved(&mut self, other: &Self, dy: f32, paint: Option<&dyn Fn(u32) -> Option<CoveragePaint>>) {
        let streams = [(&mut self.mask, &other.mask), (&mut self.subpixel, &other.subpixel), (&mut self.overhang, &other.overhang)];
        for ((to, from), owners) in streams.into_iter().zip(&other.owners) {
            to.extend_mapped(from, |at, quad| {
                let quad = CoverageGlyphInstance { bounds: moved_bounds(quad.bounds, dy), ..quad };
                match paint.zip(owners.get(at)).and_then(|(paint, &owner)| paint(owner)) {
                    Some((fg_color, bg_color)) => CoverageGlyphInstance { fg_color, bg_color, ..quad },
                    None => quad,
                }
            });
        }
        self.color.extend_mapped(&other.color, |_, vertices| vertices.map(|v| GlyphVertex { position: [v.position[0], v.position[1] + dy], ..v }));
    }

    /// The top and bottom of every quad it holds.
    pub(in crate::renderer) fn y_extents(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        let coverage = [&self.mask, &self.subpixel, &self.overhang].into_iter().flat_map(PageRuns::quads);
        coverage.map(|quad| (quad.bounds[1], quad.bounds[3]))
            .chain(self.color.quads().iter().map(|v| (v[0].position[1], v[2].position[1])))
    }

    /// The atlas entries its quads sample, a run's first for each run.
    pub(in crate::renderer) fn entries(&self) -> impl Iterator<Item = AnyAtlasEntry> + '_ {
        let coverage = [&self.mask, &self.subpixel, &self.overhang].into_iter().flat_map(PageRuns::entries);
        coverage.chain(self.color.entries())
    }

    /// The bytes its quads hold.
    pub(in crate::renderer) fn bytes(&self) -> usize {
        let coverage = self.mask.quads().len() + self.subpixel.quads().len() + self.overhang.quads().len();
        coverage * (size_of::<CoverageGlyphInstance>() + size_of::<u32>()) + size_of_val(self.color.quads())
    }
}

/// BOUNDS `[left, top, right, bottom]` moved DY down.
pub(in crate::renderer) fn moved_bounds([left, top, right, bottom]: [f32; 4], dy: f32) -> [f32; 4] {
    [left, top + dy, right, bottom + dy]
}

/// The distinct glyph keys a frame looks up, kept only for the render
/// stats (`ROMACS_RENDER_STATS`): hashing every key costs every frame.
#[derive(Default)]
pub(in crate::renderer) struct SeenGlyphKeys {
    single: FxHashSet<GlyphKey>,
    composed: FxHashSet<ComposedGlyphKey>,
}

impl SeenGlyphKeys {
    /// How many distinct single and composed keys were seen.
    pub(in crate::renderer) fn counts(&self) -> (usize, usize) {
        (self.single.len(), self.composed.len())
    }
}

/// What every atlas quad of one character shares: where its cell and
/// origin land, its clips, and the paint it is drawn in.
struct CharPaint<'g> {
    index: usize,
    glyph: &'g FrameGlyph,
    face_id: FaceId,
    font_size: f32,
    /// Its origin in whole device pixels.
    origin: (f32, f32),
    /// The text area its face paints.
    strict: Option<Rect>,
    /// The room its ink may take.
    ink_clip: Option<Rect>,
    fg: [f32; 4],
    bg: [f32; 4],
}

/// The per-glyph atlas tessellation of one text pass.
pub(in crate::renderer) struct TextTessellator<'r, 'p> {
    pub(in crate::renderer) renderer: &'r WgpuRenderer,
    pub(in crate::renderer) atlas: &'r mut WgpuGlyphAtlas,
    pub(in crate::renderer) params: &'r FrameParams<'p>,
    pub(in crate::renderer) enable_subpixel: bool,
    /// Where the looked-up keys are counted, when the stats count them.
    pub(in crate::renderer) seen: Option<&'r mut SeenGlyphKeys>,
    pub(in crate::renderer) glyph_face_cache: Option<(FaceId, MaterializedFaceData)>,
}

/// Whether FRAME's text may draw subpixel masks through ATLAS: only over
/// an opaque frame, whose background the mask blends against.
pub(in crate::renderer) fn subpixel_allowed(atlas: &WgpuGlyphAtlas, frame: &romacs_display_protocol::FrameGlyphBuffer) -> bool {
    atlas.subpixel_enabled() && super::super::is_opaque(frame.background_alpha)
}

impl TextTessellator<'_, '_> {
    /// Whether the ink at INK, glyph INDEX's, is not drawn: outside the
    /// pass's cull bounds, or, when only ink is asked for, recorded clipped
    /// to CLIP instead.
    #[inline]
    fn skip_ink<const INK_ONLY: bool>(&self, out: &mut TextStreams, index: usize, ink: Rect, clip: Option<Rect>) -> bool {
        if self.params.glyph_cull_bounds.is_some_and(|bounds| !bounds.intersects(&ink)) {
            return true;
        }
        if !INK_ONLY { return false; }
        let Some(inks) = out.ink.as_mut() else { return true };
        if let Some((x, y, w, h)) = clip_geometry(ink.x, ink.y, ink.width, ink.height, clip.as_ref()) {
            inks[index] = Some(inks[index].map_or(Rect::new(x, y, w, h), |old| {
                let (left, top) = (x.min(old.x), y.min(old.y));
                Rect::new(left, top, (x + w).max(old.right()) - left, (y + h).max(old.bottom()) - top)
            }));
        }
        true
    }

    /// Tessellate the characters of one pass, the chrome rows' or the
    /// text rows', into OUT, in glyph order.
    pub(in crate::renderer) fn tessellate<const INK_ONLY: bool>(&mut self, out: &mut TextStreams, want_overlay: bool) {
        let glyphs = self.params.frame_glyphs.glyph_list();
        for (index, glyph) in glyphs.iter().enumerate() {
            if let FrameGlyph::Char { row_role, .. } = glyph
                && row_role.is_chrome() == want_overlay
                && let Some(paint) = self.char_paint(index, glyph)
            {
                self.tessellate_char::<INK_ONLY>(out, &paint);
            }
        }
    }

    /// Tessellate GLYPH, glyph INDEX, when a character, into its pass's
    /// streams of OUT: the text rows', then the chrome rows'.
    pub(in crate::renderer) fn tessellate_glyph(&mut self, out: &mut [TextStreams; 2], index: usize, glyph: &FrameGlyph) {
        if let FrameGlyph::Char { row_role, .. } = glyph
            && let Some(paint) = self.char_paint(index, glyph)
        {
            let streams = &mut out[usize::from(row_role.is_chrome())];
            self.tessellate_char::<false>(streams, &paint);
            streams.own(index);
        }
    }

    /// The face-derived paint of GLYPH, character INDEX.
    fn char_paint<'g>(&mut self, index: usize, glyph: &'g FrameGlyph) -> Option<CharPaint<'g>> {
        let FrameGlyph::Char { x, y, baseline, width, height, face_id, clip_rect, .. } = glyph else {
            return None;
        };
        let face_id = FacePaint::new(*face_id, Rect::new(*x, *y, *width, *height), *clip_rect).face_id();
        // Glyphs arrive in face runs: a one-entry cache resolves each run once.
        let rf = match self.glyph_face_cache {
            Some((id, data)) if id == face_id => data,
            _ => self.glyph_face_cache.insert((face_id, self.params.frame_glyphs.resolved_face(face_id))).1,
        };
        let (offset, sf) = (self.params.offset, self.renderer.scale_factor);
        // Snap glyph origins, where they land in the target, to whole
        // physical pixels: the atlas key must be position-invariant or
        // scrolling re-rasterizes every glyph.
        let (x_int, y_int) = snap_glyph_origin((*x + offset.0) * sf, (*baseline + offset.1) * sf);
        // The character under a visible filled box cursor is drawn inverse.
        let (fg, bg) = match self.params.cursor_inverse_video {
            Some(inverse) if self.params.cursor_visible && inverse.covers(glyph) => {
                (inverse.paint.glyph_foreground, inverse.paint.body_background)
            }
            _ => (rf.fg, rf.bg),
        };
        Some(CharPaint {
            index,
            glyph,
            face_id,
            font_size: rf.font_size,
            origin: (px::signed(i64::from(x_int)), px::signed(i64::from(y_int))),
            strict: moved(*clip_rect, offset),
            ink_clip: moved(glyph.ink_clip(), offset),
            fg: coverage_foreground_color(fg, fg.a),
            bg: coverage_background_color(bg),
        })
    }

    /// Look PAINT's character up in the atlas, rasterizing it on a miss,
    /// and emit a quad for each atlas entry it draws.
    fn tessellate_char<const INK_ONLY: bool>(&mut self, out: &mut TextStreams, paint: &CharPaint<'_>) {
        let frame = self.params.frame_glyphs;
        let (frame_id, presentation) = (frame.frame_placement.frame().get(), frame.presentation_id);
        // Only painting records atlas spans, and only on a miss.
        let misses_before = self.atlas.cache_misses_this_frame;
        let atlas_start = (!INK_ONLY).then(|| present_trace::stamp(Stage::AtlasUploadStart, frame_id, presentation)).flatten();
        let handle = self.atlas_handle(paint);
        if self.atlas.cache_misses_this_frame != misses_before
            && let Some(start) = atlas_start
        {
            start.emit();
            present_trace::record(Stage::AtlasUploadEnd, frame_id, presentation);
        }
        if let Some(handle) = handle {
            self.emit_quad::<INK_ONLY>(out, paint, handle.entry);
        }
    }

    /// The atlas handle of PAINT's character: a composed run's, or a
    /// single character's.
    fn atlas_handle(&mut self, paint: &CharPaint<'_>) -> Option<GlyphAtlasHandle> {
        let FrameGlyph::Char { char, composed, y, baseline, width, height, .. } = paint.glyph else {
            return None;
        };
        let (renderer, params) = (self.renderer, self.params);
        let face = params.faces.get(&paint.face_id);
        let subpixel = if self.enable_subpixel { SubpixelRequest::Enabled } else { SubpixelRequest::Disabled };
        let font_size_bits = paint.font_size.to_bits();
        if let Some(text) = composed {
            if let Some(seen) = self.seen.as_deref_mut() {
                seen.composed.insert(ComposedGlyphKey {
                    text: text.clone(),
                    face_id: paint.face_id,
                    font_size_bits,
                    font_identity: self.atlas.glyph_font_identity_for_char(face, *char),
                    glyph_stream_identity: self.atlas.glyph_stream_identity_for_composed(face, text),
                });
            }
            return self.atlas.get_or_create_composed_atlas(
                &renderer.device, &renderer.queue, text, paint.face_id, font_size_bits, face, subpixel,
            );
        }
        let edges = paint.glyph.box_vertical_edges().unwrap_or_default();
        let cell = (*width, *height, *baseline - *y, renderer.scale_factor);
        let key = GlyphKey::for_cell(*char, paint.face_id, font_size_bits, (face, edges), cell);
        if let Some(seen) = self.seen.as_deref_mut() {
            seen.single.insert(key.clone());
        }
        self.atlas.get_or_create_atlas(&renderer.device, &renderer.queue, &key, face, subpixel)
    }

    /// Emit the quad of ENTRY, one atlas entry of PAINT's character, to the
    /// stream that draws its kind, cut to the character's clips.
    fn emit_quad<const INK_ONLY: bool>(&mut self, out: &mut TextStreams, paint: &CharPaint<'_>, entry: AnyAtlasEntry) {
        let (metrics, uv, content) = (entry.metrics(), entry.uv(), entry.rect());
        let sf = self.renderer.scale_factor;
        let (left, top) = ((paint.origin.0 + metrics.bearing_x) / sf, (paint.origin.1 - metrics.bearing_y) / sf);
        let ink = Rect::new(left, top, px::of(content.width()) / sf, px::of(content.height()) / sf);
        if self.skip_ink::<INK_ONLY>(out, paint.index, ink, paint.ink_clip) {
            return;
        }
        let quad = CoverageGlyphInstance {
            bounds: [ink.x, ink.y, ink.right(), ink.bottom()],
            uv: [uv.min()[0], uv.min()[1], uv.max()[0], uv.max()[1]],
            fg_color: paint.fg,
            bg_color: paint.bg,
        };
        let Some(quad) = clip_coverage(quad, paint.ink_clip.as_ref()) else { return };
        if matches!(entry, AnyAtlasEntry::Color(_)) {
            out.color.push(entry, GlyphVertex::quad(quad.bounds, quad.uv, [1.0; 4]));
            return;
        }
        let opaque = if matches!(entry, AnyAtlasEntry::Subpixel(_)) { &mut out.subpixel } else { &mut out.mask };
        push_coverage((entry, quad), (paint.strict, paint.ink_clip), opaque, &mut out.overhang);
    }
}
