//! What a glyph pass draws of a run of its frame's glyphs (a row, or the
//! whole frame): a survey of what only whole rows tell (background bands,
//! box runs), then a walk emitting every layer glyph by glyph into buckets
//! kept in draw order.

use romacs_display_protocol::frame_glyphs::FrameGlyph;

use super::super::super::glyph_atlas::{AnyAtlasEntry, WgpuGlyphAtlas};
use super::super::super::vertex::RectInstance;
use super::super::frame_pass::{BoxSpan, BoxSpanAccumulator, FrameParams};
use super::super::layer_backgrounds::{BackgroundBuckets, RowBgBands, RowBgBandsBuilder};
use super::super::layer_text::{
    CoveragePaint, PassLines, SeenGlyphKeys, TextStreams, TextTessellator, extend_moved_rects, subpixel_allowed,
};
use super::super::{GlyphRenderStats, WgpuRenderer};
use super::GlyphLayers;

/// Every layer some of a frame's glyphs draw, kept apart by kind, each in
/// glyph order: the text rows' lines, text and boxes apart from the chrome
/// rows'.
#[derive(Default)]
pub(in crate::renderer) struct Tessellated {
    backgrounds: BackgroundBuckets,
    borders: Vec<RectInstance>,
    lines: [PassLines; 2],
    text: [TextStreams; 2],
    /// Box runs' fills (where an image leaves its slot bare) and edges.
    box_fills: [Vec<RectInstance>; 2],
    box_edges: [Vec<RectInstance>; 2],
}

impl Tessellated {
    /// Add OTHER's layers after these, each after its own kind, moved DY
    /// down; its characters' coverage painted as PAINT gives the paint of
    /// each by its place among them, when it gives one.
    pub(in crate::renderer) fn extend_moved(&mut self, other: &Self, dy: f32, paint: Option<&dyn Fn(u32) -> Option<CoveragePaint>>) {
        self.backgrounds.extend_moved(&other.backgrounds, dy);
        extend_moved_rects(&mut self.borders, &other.borders, dy);
        for pass in 0..2 {
            self.lines[pass].extend_moved(&other.lines[pass], dy);
            self.text[pass].extend_moved(&other.text[pass], dy, paint);
            extend_moved_rects(&mut self.box_fills[pass], &other.box_fills[pass], dy);
            extend_moved_rects(&mut self.box_edges[pass], &other.box_edges[pass], dy);
        }
    }

    /// Every rect it holds.
    fn rects(&self) -> impl Iterator<Item = &RectInstance> {
        let passes = (0..2).flat_map(|pass| {
            self.lines[pass].rects().chain(&self.box_fills[pass]).chain(&self.box_edges[pass])
        });
        self.backgrounds.rects().chain(&self.borders).chain(passes)
    }

    /// The top and bottom of everything it draws; None when it draws nothing.
    pub(in crate::renderer) fn y_extent(&self) -> Option<(f32, f32)> {
        let rects = self.rects().map(|rect| (rect.bounds[1], rect.bounds[3]));
        rects.chain(self.text.iter().flat_map(TextStreams::y_extents))
            .reduce(|(top, bottom), (t, b)| (top.min(t), bottom.max(b)))
    }

    /// The atlas entries its text samples, a run's first for each run.
    pub(in crate::renderer) fn entries(&self) -> impl Iterator<Item = AnyAtlasEntry> + '_ {
        self.text.iter().flat_map(TextStreams::entries)
    }

    /// The bytes it holds.
    pub(in crate::renderer) fn bytes(&self) -> usize {
        let rects = self.rects().count() * size_of::<RectInstance>();
        rects + self.text.iter().map(TextStreams::bytes).sum::<usize>()
    }

    /// The layers a pass draws, with STATS.
    pub(in crate::renderer) fn finish(self, stats: GlyphRenderStats) -> GlyphLayers {
        let [backgrounds, fringes, overlay_backgrounds] = self.backgrounds.finish();
        GlyphLayers {
            backgrounds,
            fringes,
            overlay_backgrounds,
            borders: self.borders,
            box_fills: self.box_fills,
            box_edges: self.box_edges,
            text: self.text,
            lines: self.lines.map(PassLines::finish),
            stats,
        }
    }
}

impl WgpuRenderer {
    /// Tessellate GLYPHS, some of PARAMS' frame's in its order, their text
    /// through ATLAS, its keys counted in SEEN when the stats count them.
    pub(in crate::renderer) fn tessellate<'g>(
        &self,
        params: &FrameParams<'_>,
        glyphs: impl Iterator<Item = &'g FrameGlyph> + Clone,
        atlas: &mut WgpuGlyphAtlas,
        seen: Option<&mut SeenGlyphKeys>,
    ) -> Tessellated {
        let (bands, spans) = survey(params, glyphs.clone());
        let mut out = Tessellated::default();
        Self::push_box_spans((&mut out.box_fills, &mut out.box_edges), params, &spans);
        let enable_subpixel = subpixel_allowed(atlas, params.frame_glyphs);
        let mut text = TextTessellator { renderer: self, atlas, params, enable_subpixel, seen, glyph_face_cache: None };
        for (index, glyph) in glyphs.enumerate() {
            Self::push_glyph(&mut out, params, &bands, glyph);
            text.tessellate_glyph(&mut out.text, index, glyph);
        }
        out
    }

    /// Add GLYPH's background, border and lines, as BANDS make its row, to OUT.
    pub(in crate::renderer) fn push_glyph(out: &mut Tessellated, params: &FrameParams<'_>, bands: &RowBgBands, glyph: &FrameGlyph) {
        Self::push_background(&mut out.backgrounds, params, bands, glyph);
        Self::push_border(&mut out.borders, glyph, params.offset);
        if let Some(role) = glyph.row_role() {
            Self::push_lines(&mut out.lines[usize::from(role.is_chrome())], params, glyph);
        }
    }

    /// Every layer PARAMS' frame draws, tessellated whole, its text through ATLAS.
    pub(in crate::renderer) fn collect_glyph_layers(&mut self, params: &FrameParams<'_>, atlas: &mut WgpuGlyphAtlas) -> GlyphLayers {
        let glyphs = params.frame_glyphs.glyph_list();
        let mut stats = GlyphRenderStats::new();
        count_text(glyphs.iter(), &mut stats);
        crate::cost::add(crate::cost::GLYPHS_WALKED, glyphs.len());
        let mut seen = super::super::stats::stats_enabled().then(SeenGlyphKeys::default);
        let tessellated = self.tessellate(params, glyphs.iter(), atlas, seen.as_mut());
        (stats.unique_single_glyph_keys, stats.unique_composed_glyph_keys) = seen.map_or((0, 0), |seen| seen.counts());
        tessellated.finish(stats)
    }
}

/// Count GLYPHS' characters and text rows into STATS.
pub(in crate::renderer) fn count_text<'g>(glyphs: impl Iterator<Item = &'g FrameGlyph>, stats: &mut GlyphRenderStats) {
    stats.total_frame_glyphs = 0;
    // Each pass's last text row, its window's and row's, and its row count.
    let mut rows: [(Option<(i64, u32)>, usize); 2] = Default::default();
    for glyph in glyphs {
        stats.total_frame_glyphs += 1;
        if let FrameGlyph::Char { window_id, slot_id, row_role, composed, .. } = glyph {
            stats.text_glyphs += 1;
            stats.composed_glyphs += usize::from(composed.is_some());
            let (last, count) = &mut rows[usize::from(row_role.is_chrome())];
            let row = Some((window_id.get(), slot_id.row));
            if row != *last {
                (*last, *count) = (row, *count + 1);
            }
        }
    }
    stats.rows_tessellated = rows[0].1 + rows[1].1;
}

/// What GLYPHS of PARAMS' frame tell only whole: their rows' background
/// bands and their box runs.
fn survey<'g>(params: &FrameParams<'_>, glyphs: impl Iterator<Item = &'g FrameGlyph>) -> (RowBgBands, Vec<BoxSpan>) {
    let (frame, faces) = (params.frame_glyphs, params.faces);
    let mut bands = RowBgBandsBuilder::default();
    let mut boxes = BoxSpanAccumulator::default();
    for glyph in glyphs {
        bands.note(frame, faces, glyph);
        boxes.push_glyph(glyph, faces);
    }
    (bands.finish(), boxes.finish())
}
