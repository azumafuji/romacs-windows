//! Background collection and overlay-background draw phases of
//! `render_frame_glyphs` (z-order steps 1 and 5).

use rustc_hash::FxHashMap;

use romacs_display_protocol::FrameFaceMap;
use romacs_display_protocol::frame_glyphs::{FrameGlyph, FrameGlyphBuffer, MaterializedFaceData};
use romacs_display_protocol::types::{Color, DisplayWindowId, FaceId, Rect};

use super::super::vertex::{RectInstance, RoundedRectVertex};
use super::WgpuRenderer;
use super::dynamic_buffer::FrameVertexArena;
use super::frame_pass::{FrameParams, FramePassCtx};
use super::glyph_pass::Upload;

/// A floating pill's halo: how far it reaches past the pill's left and
/// right, top, and bottom edges and its corners, and its colour, a soft
/// neutral shadow that parts the pill from busy content passing behind it.
const PILL_HALO: (f32, f32, f32, f32) = (1.5, 0.5, 2.0, 1.5);
const PILL_HALO_COLOR: Color = Color::new(0.0, 0.0, 0.0, 0.22);

/// A floating header's pills (`RoundedFill::opaque`), drawn whole at full
/// alpha over a translucent frame (`alpha-background`), never scaled by
/// it: each one's halo and fill, which the shader fills premultiplied,
/// and its outline, which it strokes in straight alpha, each batch in the
/// pipeline that blends it as it is made.
#[derive(Default)]
pub(super) struct OpaquePills { fills: Vec<RoundedRectVertex>, outlines: Vec<RoundedRectVertex> }

impl OpaquePills {
    /// Draw them in PASS, in its bind group or BINDING: the fills in FILL,
    /// a premultiplied source-over pipeline, the outlines over them in
    /// OUTLINE, a straight-alpha one, uploaded through ARENA.
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, (fill, outline): (&wgpu::RenderPipeline, &wgpu::RenderPipeline), binding: Option<&wgpu::BindGroup>,
                       (device, queue, arena): (&wgpu::Device, &wgpu::Queue, &mut FrameVertexArena<RoundedRectVertex>)) {
        for (pipeline, vertices) in [(fill, &self.fills), (outline, &self.outlines)] {
            let Some(upload) = arena.upload(device, queue, vertices) else { continue };
            pass.set_pipeline(pipeline);
            if let Some(binding) = binding { pass.set_bind_group(0, binding, &[]); }
            pass.set_vertex_buffer(0, upload.buffer_slice());
            pass.draw(0..u32::try_from(vertices.len()).unwrap_or(u32::MAX), 0..1);
        }
    }
}

/// True when `face_id` draws a visible box (sharp or rounded), whose background
/// must stay tight to its border rather than flattening to the row's band.
fn face_is_boxed(faces: &FrameFaceMap, face_id: FaceId) -> bool {
    faces.get(&face_id).is_some_and(|face| {
        !matches!(face.box_type, romacs_display_protocol::face::BoxType::None)
            && (face.box_line_width.is_visible()
                || face.box_vertical_line_width.is_some_and(romacs_display_protocol::BoxLineWidth::is_visible))
    })
}

type BgKey = (i64, [u32; 4]);
type CharBandKey = (i64, u32, [u32; 4]);
type RowBandEntry = (u32, f32, f32, bool, u32);
/// Sorted stretch band `(top, bot, prefix_max_bot, order)` for O(log R) interval lookup.
type StretchBand = (f32, f32, f32, u32);

/// Vertical background bands `(top, bottom)` for non-chrome, non-boxed rows
/// whose glyphs share a background color across different font heights (e.g.
/// CJK fallback + ASCII on a selected row), keeping highlight bands flush.
#[derive(Default)]
pub(super) struct RowBgBands {
    chars: FxHashMap<CharBandKey, (f32, f32)>,
    stretches: FxHashMap<BgKey, Vec<StretchBand>>,
}

impl RowBgBands {
    fn color_key(bg: Color) -> [u32; 4] {
        [bg.r.to_bits(), bg.g.to_bits(), bg.b.to_bits(), bg.a.to_bits()]
    }

    #[cfg(test)]
    pub(super) fn collect(frame: &FrameGlyphBuffer, faces: &FrameFaceMap) -> Self {
        let mut bands = RowBgBandsBuilder::default();
        for glyph in &frame.glyph_list() {
            bands.note(frame, faces, glyph);
        }
        bands.finish()
    }

    pub(super) fn char_span(
        &self,
        window_id: DisplayWindowId,
        face_id: FaceId,
        faces: &FrameFaceMap,
        baseline: f32,
        bg: Color,
        y: f32,
        height: f32,
    ) -> (f32, f32) {
        if self.chars.is_empty() || face_is_boxed(faces, face_id) { return (y, height); }
        self.chars.get(&(window_id.get(), baseline.to_bits(), Self::color_key(bg)))
            .map_or((y, height), |&(top, bot)| (top, bot - top))
    }

    pub(super) fn stretch_span(
        &self,
        window_id: DisplayWindowId,
        face_id: FaceId,
        faces: &FrameFaceMap,
        bg: Color,
        y: f32,
        height: f32,
    ) -> (f32, f32) {
        if self.stretches.is_empty() || face_is_boxed(faces, face_id) { return (y, height); }
        let bottom = y + height;
        let Some(bands) = self.stretches.get(&(window_id.get(), Self::color_key(bg))) else { return (y, height) };
        let hi = bands.partition_point(|&(top, ..)| top <= y + 0.5);
        let lo = bands[..hi].partition_point(|&(_, _, max_bot, _)| max_bot + 0.5 < bottom);
        bands[lo..hi].iter()
            .filter(|&&(top, bot, _, _)| top <= y + 0.5 && bottom <= bot + 0.5 && bot - top > height)
            .min_by_key(|&&(_, _, _, order)| order)
            .map_or((y, height), |&(top, bot, _, _)| (top, bot - top))
    }
}

/// Apply one vertical span `[y, bottom]` to a row band `(top, bot, mixed, order)`.
#[inline]
fn extend_row_band((top, bot, mixed, _): &mut (f32, f32, bool, u32), y: f32, bottom: f32) {
    if (y - *top).abs() > 0.25 || (bottom - *bot).abs() > 0.25 { *mixed = true; }
    (*top, *bot) = (top.min(y), bot.max(bottom));
}

/// Sort BANDS by `(top, order)` and fill each entry's `prefix_max_bot`.
fn finish_stretch_bands(bands: &mut [StretchBand]) {
    bands.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.3.cmp(&b.3)));
    let mut max_bot = f32::NEG_INFINITY;
    for (_, bot, prefix, _) in bands.iter_mut() {
        max_bot = max_bot.max(*bot);
        *prefix = max_bot;
    }
}

/// Re-restore `(top, order)` order and `max_bot` prefix after widening `rows[orig_idx]`.
fn repair_row_order(rows: &mut [RowBandEntry], max_bot: &mut [f32], orig_idx: usize, grew_bot: bool) {
    let mut idx = orig_idx;
    while idx > 0 && rows[idx].1.total_cmp(&rows[idx - 1].1).then_with(|| rows[idx].4.cmp(&rows[idx - 1].4)).is_lt() {
        rows.swap(idx - 1, idx);
        idx -= 1;
    }
    if idx == orig_idx && !grew_bot { return; }
    let mut running = if idx == 0 { f32::NEG_INFINITY } else { max_bot[idx - 1] };
    for i in idx..rows.len() {
        running = running.max(rows[i].2);
        if i >= orig_idx && running <= max_bot[i] { break; }
        max_bot[i] = running;
    }
}

/// Apply STRETCHES to ROWS (grouped by `BgKey`) via O(log R) augmented interval search,
/// preserving original glyph encounter order when bands overlap.
fn apply_stretches(by_bg: &mut FxHashMap<BgKey, Vec<RowBandEntry>>, stretches: Vec<(BgKey, f32, f32)>) {
    let mut by_key: FxHashMap<BgKey, Vec<(f32, f32)>> = FxHashMap::default();
    for (key, y, bottom) in stretches {
        by_key.entry(key).or_default().push((y, bottom));
    }
    for (key, list) in by_key {
        let Some(rows) = by_bg.get_mut(&key) else { continue };
        rows.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.4.cmp(&b.4)));
        let mut max_bot: Vec<f32> = Vec::with_capacity(rows.len());
        let mut running = f32::NEG_INFINITY;
        for row in rows.iter() {
            running = running.max(row.2);
            max_bot.push(running);
        }
        for (y, bottom) in list {
            let hi = rows.partition_point(|r| r.1 < bottom);
            let lo = max_bot[..hi].partition_point(|&mb| mb <= y);
            let Some(idx) = (lo..hi).filter(|&i| rows[i].1 < bottom && y < rows[i].2).min_by_key(|&i| rows[i].4) else {
                continue;
            };
            let (_, top, bot, mixed, _) = &mut rows[idx];
            if (y - *top).abs() > 0.25 || (bottom - *bot).abs() > 0.25 {
                *mixed = true;
                let (shrank_top, grew_bot) = (y < *top, bottom > *bot);
                (*top, *bot) = (top.min(y), bot.max(bottom));
                if shrank_top {
                    repair_row_order(rows, &mut max_bot, idx, grew_bot);
                } else if grew_bot {
                    let new_bot = *bot;
                    for mb in &mut max_bot[idx..] {
                        if *mb >= new_bot { break; }
                        *mb = new_bot;
                    }
                }
            }
        }
    }
}

/// Builds [`RowBgBands`] in one walk over a frame's glyphs: characters
/// band their rows as they come, and stretches, which only widen a band
/// characters made, wait until every character is in.
#[derive(Default)]
pub(super) struct RowBgBandsBuilder {
    by_char: FxHashMap<CharBandKey, (f32, f32, bool, u32)>,
    /// 1-entry MRU cache so consecutive chars on the same baseline skip hashing.
    last_row: Option<(CharBandKey, f32, f32, bool, u32)>,
    /// Encounter order counter so overlapping bands keep glyph-encounter tie-breaking.
    next_order: u32,
    /// Each banded stretch's key, top and bottom, in glyph order.
    stretches: Vec<(BgKey, f32, f32)>,
    /// The last face looked up: its id and banded background color key, if any.
    face: Option<(FaceId, Option<[u32; 4]>)>,
}

impl RowBgBandsBuilder {
    /// Note GLYPH of FRAME, whose faces are FACES.
    pub(super) fn note(&mut self, frame: &FrameGlyphBuffer, faces: &FrameFaceMap, glyph: &FrameGlyph) {
        match glyph {
            FrameGlyph::Char { window_id, y, height, baseline, face_id, row_role, .. } if !row_role.is_chrome() => {
                let Some(bg) = self.banded_background(frame, faces, *face_id) else { return };
                let (key, bottom) = ((window_id.get(), baseline.to_bits(), bg), *y + *height);
                if let Some((last_key, top, bot, mixed, _)) = &mut self.last_row
                    && *last_key == key
                {
                    if (*y - *top).abs() > 0.25 || (bottom - *bot).abs() > 0.25 { *mixed = true; }
                    (*top, *bot) = (top.min(*y), bot.max(bottom));
                    return;
                }
                if let Some((prev_key, top, bot, mixed, order)) = self.last_row.take() {
                    self.by_char.insert(prev_key, (top, bot, mixed, order));
                }
                let mut entry = self.by_char.remove(&key).unwrap_or_else(|| {
                    let order = self.next_order;
                    self.next_order += 1;
                    (*y, bottom, false, order)
                });
                extend_row_band(&mut entry, *y, bottom);
                self.last_row = Some((key, entry.0, entry.1, entry.2, entry.3));
            }
            FrameGlyph::Stretch { window_id, y, height, face_id, row_role, .. } if !row_role.is_chrome() => {
                if let Some(bg) = self.banded_background(frame, faces, *face_id) {
                    self.stretches.push(((window_id.get(), bg), *y, *y + *height));
                }
            }
            _ => {}
        }
    }

    /// The background key the face's text rows band by, None for none: a boxed
    /// face's stays tight to its box, and a clear one draws nothing.
    fn banded_background(&mut self, frame: &FrameGlyphBuffer, faces: &FrameFaceMap, face_id: FaceId) -> Option<[u32; 4]> {
        match self.face {
            Some((id, bg)) if id == face_id => bg,
            _ => {
                let bg = Some(frame.resolved_face(face_id).bg)
                    .filter(|bg| bg.a > f32::EPSILON && !face_is_boxed(faces, face_id))
                    .map(RowBgBands::color_key);
                self.face.insert((face_id, bg)).1
            }
        }
    }

    /// The bands: where a row's characters mix heights, its band spans them all.
    pub(super) fn finish(mut self) -> RowBgBands {
        if let Some((key, top, bot, mixed, order)) = self.last_row.take() {
            self.by_char.insert(key, (top, bot, mixed, order));
        }
        let mut chars = FxHashMap::default();
        let mut stretches: FxHashMap<BgKey, Vec<StretchBand>> = FxHashMap::default();
        if self.stretches.is_empty() {
            for ((wid, base, bg), (top, bot, mixed, order)) in self.by_char {
                if mixed {
                    chars.insert((wid, base, bg), (top, bot));
                    stretches.entry((wid, bg)).or_default().push((top, bot, bot, order));
                }
            }
        } else {
            let mut by_bg: FxHashMap<BgKey, Vec<RowBandEntry>> = FxHashMap::default();
            for ((wid, base, bg), (top, bot, mixed, order)) in self.by_char {
                by_bg.entry((wid, bg)).or_default().push((base, top, bot, mixed, order));
            }
            apply_stretches(&mut by_bg, self.stretches);
            for ((wid, bg), rows) in by_bg {
                for (base, top, bot, mixed, order) in rows {
                    if mixed {
                        chars.insert((wid, base, bg), (top, bot));
                        stretches.entry((wid, bg)).or_default().push((top, bot, bot, order));
                    }
                }
            }
        }
        for bands in stretches.values_mut() {
            finish_stretch_bands(bands);
        }
        RowBgBands { chars, stretches }
    }
}

/// A frame's background layers, filled glyph by glyph and kept apart by
/// kind so they draw as they always have: window, stretch, character and
/// image backgrounds under the text rows, then the chrome rows' stretches
/// and characters.
#[derive(Default)]
pub(super) struct BackgroundBuckets {
    window: Vec<RectInstance>,
    stretch: Vec<RectInstance>,
    char: Vec<RectInstance>,
    image: Vec<RectInstance>,
    /// Fringe bitmaps, over the backgrounds and under the text.
    fringes: Vec<RectInstance>,
    chrome_stretch: Vec<RectInstance>,
    chrome_char: Vec<RectInstance>,
    /// The last face the text rows' and the chrome rows' backgrounds resolved.
    text_face: Option<(FaceId, MaterializedFaceData)>,
    chrome_face: Option<(FaceId, MaterializedFaceData)>,
}

impl BackgroundBuckets {
    /// Each kind's rects, in the order the kinds draw.
    fn kinds(&self) -> [&Vec<RectInstance>; 7] {
        [&self.window, &self.stretch, &self.char, &self.image, &self.fringes, &self.chrome_stretch, &self.chrome_char]
    }

    /// Add OTHER's backgrounds after these, each kind after its own, moved DY down.
    pub(super) fn extend_moved(&mut self, other: &Self, dy: f32) {
        let kinds = [&mut self.window, &mut self.stretch, &mut self.char, &mut self.image, &mut self.fringes,
                     &mut self.chrome_stretch, &mut self.chrome_char];
        for (to, from) in kinds.into_iter().zip(other.kinds()) {
            super::layer_text::extend_moved_rects(to, from, dy);
        }
    }

    /// Every rect it holds.
    pub(super) fn rects(&self) -> impl Iterator<Item = &RectInstance> {
        self.kinds().into_iter().flatten()
    }

    /// The text rows' backgrounds, the fringes, and the chrome rows'
    /// backgrounds, each in draw order.
    pub(super) fn finish(mut self) -> [Vec<RectInstance>; 3] {
        for kind in [&mut self.stretch, &mut self.char, &mut self.image] {
            self.window.append(kind);
        }
        self.chrome_stretch.append(&mut self.chrome_char);
        [self.window, self.fringes, self.chrome_stretch]
    }
}

/// The face resolved in FRAME, through the one-entry CACHE: glyphs
/// arrive in face runs, so each run resolves once.
fn cached_face(
    cache: &mut Option<(FaceId, MaterializedFaceData)>,
    frame: &FrameGlyphBuffer,
    face_id: FaceId,
) -> MaterializedFaceData {
    match *cache {
        Some((id, data)) if id == face_id => data,
        _ => cache.insert((face_id, frame.resolved_face(face_id))).1,
    }
}

impl WgpuRenderer {
    /// Add GLYPH's background, or its fringe bitmap, to OUT: a text row's
    /// as tall as BANDS make its row.
    pub(super) fn push_background(&self, out: &mut BackgroundBuckets, params: &FrameParams<'_>, bands: &RowBgBands, glyph: &FrameGlyph) {
        let (frame, faces, (dx, dy)) = (params.frame_glyphs, params.faces, params.offset);
        match glyph {
            FrameGlyph::Background { bounds, color } => {
                self.add_rect(&mut out.window, bounds.x + dx, bounds.y + dy, bounds.width, bounds.height, color);
            }
            FrameGlyph::Stretch { x, y, width, height, bg, face_id, row_role, clip_rect, .. } if row_role.is_chrome() => {
                let paint = super::clip::FacePaint::new(*face_id, Rect::new(*x, *y, *width, *height), *clip_rect);
                self.add_paint_rect(&mut out.chrome_stretch, bg, paint, dx, dy);
            }
            FrameGlyph::Stretch { window_id, x, y, width, height, bg, face_id, clip_rect, .. } => {
                let (by, bh) = bands.stretch_span(*window_id, *face_id, faces, *bg, *y, *height);
                let paint = super::clip::FacePaint::new(*face_id, Rect::new(*x, by, *width, bh), *clip_rect);
                self.add_paint_rect(&mut out.stretch, bg, paint, dx, dy);
            }
            FrameGlyph::Char { x, y, width, height, face_id, row_role, clip_rect, .. } if row_role.is_chrome() => {
                let paint = super::clip::FacePaint::new(*face_id, Rect::new(*x, *y, *width, *height), *clip_rect);
                let rf = cached_face(&mut out.chrome_face, frame, paint.face_id());
                self.add_paint_rect(&mut out.chrome_char, &rf.bg, paint, dx, dy);
            }
            FrameGlyph::Char { window_id, x, y, baseline, width, height, face_id, clip_rect, .. } => {
                let rf = cached_face(&mut out.text_face, frame, *face_id);
                let (by, bh) = bands.char_span(*window_id, *face_id, faces, *baseline, rf.bg, *y, *height);
                let paint = super::clip::FacePaint::new(*face_id, Rect::new(*x, by, *width, bh), *clip_rect);
                self.add_paint_rect(&mut out.char, &rf.bg, paint, dx, dy);
            }
            // The image texture covers only its margin-inset content rect,
            // so its face's background fills the whole box behind it, as
            // GNU paints it: a masked image (telega's reply icon) shows
            // that, not the window's background, through its slot.
            FrameGlyph::Image { face_id, row_role, clip_rect, box_rect, .. } if !row_role.is_chrome() => {
                let paint = super::clip::FacePaint::new(*face_id, *box_rect, *clip_rect);
                let rf = cached_face(&mut out.text_face, frame, paint.face_id());
                self.add_paint_rect(&mut out.image, &rf.bg, paint, dx, dy);
            }
            FrameGlyph::FringeBitmap { .. } => self.push_fringe(&mut out.fringes, frame, glyph, params.offset),
            _ => {}
        }
    }

    /// Add GLYPH's fringe bitmap, in its own fringe column, to OUT: drawn
    /// with the backgrounds so it sits below the text (magit's section
    /// fold arrows).
    fn push_fringe(&self, out: &mut Vec<RectInstance>, frame: &FrameGlyphBuffer, glyph: &FrameGlyph, (dx, dy): (f32, f32)) {
        let FrameGlyph::FringeBitmap { x, y, width, height, bitmap_index, face_id, .. } = glyph else { return };
        let Some(bitmap) = frame.fringe_bitmaps.get(bitmap_index) else { return };
        let face = frame.resolved_face(*face_id);
        self.render_fringe_bitmap(out, *x + dx, *y + dy, *width, *height, &face.fg, bitmap);
    }

    /// Draw rounded background VERTICES at OPACITY, as `draw_background_rects`.
    pub(super) fn draw_background_rounded_rects(&mut self, ctx: &mut FramePassCtx<'_, '_>, vertices: &[RoundedRectVertex], opacity: f32) {
        let mut vertices = vertices.to_vec();
        for vertex in &mut vertices {
            for channel in &mut vertex.color[..3] {
                *channel *= opacity;
            }
        }
        if let Some(upload) = self.arenas.rounded.upload(&self.device, &self.queue, &vertices) {
            ctx.pass.set_blend_constant(wgpu::Color { r: 0.0, g: 0.0, b: 0.0, a: opacity as f64 });
            ctx.pass.set_pipeline(if opacity == 1.0 { ctx.pipes.rounded_rect() } else { ctx.pipes.background_rounded_rect() });
            ctx.pass.set_vertex_buffer(0, upload.buffer_slice());
            ctx.pass.draw(0..u32::try_from(vertices.len()).unwrap_or(u32::MAX), 0..1);
        }
    }

    /// Draw the frame's selection band (`romacs-layer-selection`), under the
    /// text and over the row's own backgrounds, which share its colour.
    pub(super) fn draw_selection_band(&mut self, ctx: &mut FramePassCtx<'_, '_>) {
        let frame = ctx.params.frame_glyphs;
        let Some(band) = frame.layer.selection else { return };
        let (dx, dy) = ctx.params.offset;
        let mut vertices = Vec::new();
        self.add_rounded_rect(&mut vertices, band.x + dx, band.y + dy, band.width, band.height, 0.0, band.radius, &band.color);
        self.draw_background_rounded_rects(ctx, &vertices, frame.background_alpha);
    }

    /// FILL, a chrome row's rounded background, moved OFFSET: filled, and
    /// outlined 1 px over it where it has a border.
    pub(super) fn add_rounded_fill(&self, vertices: &mut Vec<RoundedRectVertex>, fill: &romacs_display_protocol::RoundedFill, (x, y): (f32, f32)) {
        let b = fill.bounds;
        self.add_rounded_rect(vertices, b.x + x, b.y + y, b.width, b.height, 0.0, fill.radius, &fill.color);
        if let Some(border) = fill.border {
            self.add_rounded_rect(vertices, b.x + x, b.y + y, b.width, b.height, 1.0, fill.radius, &border);
        }
    }

    /// FILLS, chrome rows' rounded backgrounds, moved OFFSET onto VERTICES,
    /// but for the opaque ones (a floating header's pills), which it gives
    /// back apart (`OpaquePills`), each on its halo.
    pub(super) fn add_rounded_fills(&self, vertices: &mut Vec<RoundedRectVertex>, fills: &[romacs_display_protocol::RoundedFill], (x, y): (f32, f32)) -> OpaquePills {
        let mut opaque = OpaquePills::default();
        for fill in fills {
            if !fill.opaque { self.add_rounded_fill(vertices, fill, (x, y)); continue; }
            let (b, (side, top, bottom, corner)) = (fill.bounds, PILL_HALO);
            self.add_rounded_rect(&mut opaque.fills, b.x + x - side, b.y + y - top, b.width + 2.0 * side, b.height + top + bottom,
                                  0.0, fill.radius + corner, &PILL_HALO_COLOR);
            self.add_rounded_rect(&mut opaque.fills, b.x + x, b.y + y, b.width, b.height, 0.0, fill.radius, &fill.color);
            if let Some(border) = fill.border { self.add_rounded_rect(&mut opaque.outlines, b.x + x, b.y + y, b.width, b.height, 1.0, fill.radius, &border); }
        }
        opaque
    }

    /// Draw the overlay background rects and rounded fills. Runs at the
    /// start of the overlay text pass so overlay text lands on top.
    pub(super) fn draw_overlay_background_layer(&mut self, ctx: &mut FramePassCtx<'_, '_>, box_fills: Option<&Upload>, overlay_rects: Option<&Upload>) {
        let (frame, offset) = (ctx.params.frame_glyphs, ctx.params.offset);
        let opacity = frame.background_alpha;
        draw_background_quads(ctx, overlay_rects, opacity);

        // Image textures leave their GNU margin/row-sized box slot uncovered.
        draw_background_quads(ctx, box_fills, opacity);

        // Chrome rows' rounded backgrounds (the pane headers' pills), the opaque apart.
        let mut overlay_box_fill: Vec<RoundedRectVertex> = Vec::new();
        let opaque_fill = self.add_rounded_fills(&mut overlay_box_fill, &frame.rounded_fills, offset);
        self.draw_background_rounded_rects(ctx, &overlay_box_fill, opacity);
        let pipelines = (ctx.pipes.rounded_fill(), ctx.pipes.rounded_rect());
        opaque_fill.draw(&mut ctx.pass, pipelines, None, (&*self.device, &*self.queue, &mut self.arenas.rounded));
    }
}

/// Draw background RECTS, uploaded coloured at OPACITY (`at_opacity`),
/// the frame's, into CTX's pass: replacing what is under them where it is
/// below one rather than blending over it.
#[expect(clippy::float_cmp, reason = "an opaque frame's opacity is exactly 1")]
pub(super) fn draw_background_quads(ctx: &mut FramePassCtx<'_, '_>, rects: Option<&Upload>, opacity: f32) {
    let Some(rects) = rects else { return };
    if opacity == 1.0 {
        rects.draw_quads(&mut ctx.pass, ctx.pipes.quad());
        return;
    }
    ctx.pass.set_blend_constant(wgpu::Color { r: 0.0, g: 0.0, b: 0.0, a: f64::from(opacity) });
    rects.draw_quads(&mut ctx.pass, ctx.pipes.background_quad());
}

/// Background RECTS as drawn at OPACITY: their colours scaled by it, which
/// the blend then replaces what is under them by.
#[expect(clippy::float_cmp, reason = "an opaque frame's opacity is exactly 1, as `draw_background_quads` reads it")]
pub(super) fn at_opacity(rects: &[RectInstance], opacity: f32) -> std::borrow::Cow<'_, [RectInstance]> {
    if opacity == 1.0 {
        return std::borrow::Cow::Borrowed(rects);
    }
    rects.iter().map(|rect| {
        let [r, g, b, a] = rect.color;
        RectInstance { color: [r * opacity, g * opacity, b * opacity, a], ..*rect }
    }).collect()
}

#[cfg(test)]
mod row_bg_band_tests {
    use super::*;
    use romacs_display_protocol::frame_glyphs::GlyphRowRole;

    #[test]
    fn mixed_height_row_flattens_shared_highlight_band_only() {
        let mut frame = FrameGlyphBuffer::new();
        let hl = Color::rgb(0.2, 0.15, 0.05);
        let match_bg = Color::rgb(0.5, 0.35, 0.1);
        frame.set_face_with_font(FaceId::new(1), Color::WHITE, Some(hl), "Iosevka", 400, false, 22.0, 0, None, 0, None, 0, None);
        frame.set_face_with_font(FaceId::new(2), Color::WHITE, Some(match_bg), "Iosevka", 400, false, 22.0, 0, None, 0, None, 0, None);
        let wid = DisplayWindowId::new(1);
        let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        frame_b.set_draw_context(wid, GlyphRowRole::Text, None);
        let edges = romacs_display_protocol::BoxVerticalEdges::Both;
        // Short ASCII char (25px) and tall CJK char (28px) on baseline 21.0 sharing hl bg, plus different match bg.
        frame_b.add_char('a', (0.0, 3.0, 0), (10.0, 25.0, 18.0), FaceId::new(1), edges);
        frame_b.add_char('田', (10.0, 0.0, 0), (20.0, 28.0, 21.0), FaceId::new(1), edges);
        frame_b.add_char('b', (30.0, 3.0, 0), (10.0, 25.0, 18.0), FaceId::new(2), edges);
        let bands = RowBgBands::collect(&frame, &frame.faces);
        assert_eq!(bands.char_span(wid, FaceId::new(1), &frame.faces, 21.0, hl, 3.0, 25.0), (0.0, 28.0));
        assert_eq!(bands.stretch_span(wid, FaceId::new(1), &frame.faces, hl, 3.0, 25.0), (0.0, 28.0));
        assert_eq!(bands.char_span(wid, FaceId::new(2), &frame.faces, 21.0, match_bg, 3.0, 25.0), (3.0, 25.0));

        // A highlighted tab stretch followed by a single taller CJK glyph flattens too,
        // while a square-boxed tab stretch stays tight to its box bounds.
        let mut tab_frame = FrameGlyphBuffer::new();
        tab_frame.set_face_with_font(FaceId::new(1), Color::WHITE, Some(hl), "Iosevka", 400, false, 22.0, 0, None, 0, None, 0, None);
        tab_frame.set_face_with_font(FaceId::new(3), Color::WHITE, Some(hl), "Iosevka", 400, false, 22.0, 0, None, 0, None, 0, None);
        let boxed = tab_frame.faces.get_mut(&FaceId::new(3)).expect("face 3");
        boxed.box_type = romacs_display_protocol::face::BoxType::Line;
        boxed.box_line_width = 1.into();
        let mut tab_frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut tab_frame);
        tab_frame_b.set_draw_context(wid, GlyphRowRole::Text, None);
        tab_frame_b.add_stretch((0.0, 3.0, tab_frame_b.slot_row(3.0)), (40.0, 25.0), hl, FaceId::new(1), romacs_display_protocol::frame_glyphs::StretchLook::default());
        tab_frame_b.add_stretch((40.0, 3.0, tab_frame_b.slot_row(3.0)), (40.0, 25.0), hl, FaceId::new(3), romacs_display_protocol::frame_glyphs::StretchLook::default());
        tab_frame_b.add_char('田', (80.0, 0.0, 0), (20.0, 28.0, 21.0), FaceId::new(1), edges);
        let tab_bands = RowBgBands::collect(&tab_frame, &tab_frame.faces);
        assert_eq!(tab_bands.stretch_span(wid, FaceId::new(1), &tab_frame.faces, hl, 3.0, 25.0), (0.0, 28.0));
        assert_eq!(tab_bands.stretch_span(wid, FaceId::new(3), &tab_frame.faces, hl, 3.0, 25.0), (3.0, 25.0));
        // Even if only a square-boxed stretch accompanies a taller char, it does not trigger mixing.
        let mut box_only = FrameGlyphBuffer::new();
        box_only.set_face_with_font(FaceId::new(1), Color::WHITE, Some(hl), "Iosevka", 400, false, 22.0, 0, None, 0, None, 0, None);
        box_only.set_face_with_font(FaceId::new(3), Color::WHITE, Some(hl), "Iosevka", 400, false, 22.0, 0, None, 0, None, 0, None);
        let boxed = box_only.faces.get_mut(&FaceId::new(3)).expect("face 3");
        boxed.box_type = romacs_display_protocol::face::BoxType::Line;
        boxed.box_line_width = 1.into();
        let mut box_only_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut box_only);
        box_only_b.set_draw_context(wid, GlyphRowRole::Text, None);
        box_only_b.add_stretch((0.0, 3.0, box_only_b.slot_row(3.0)), (40.0, 25.0), hl, FaceId::new(3), romacs_display_protocol::frame_glyphs::StretchLook::default());
        box_only_b.add_char('田', (40.0, 0.0, 0), (20.0, 28.0, 21.0), FaceId::new(1), edges);
        let box_bands = RowBgBands::collect(&box_only, &box_only.faces);
        assert_eq!(box_bands.stretch_span(wid, FaceId::new(3), &box_only.faces, hl, 3.0, 25.0), (3.0, 25.0));
    }

    #[test]
    fn background_buckets_join_in_the_order_the_layers_draw() {
        let tagged = |tag: f32| vec![RectInstance { bounds: [0.0; 4], color: [tag, 0.0, 0.0, 1.0] }];
        let buckets = BackgroundBuckets {
            window: tagged(0.0),
            stretch: tagged(1.0),
            char: tagged(2.0),
            image: tagged(3.0),
            fringes: tagged(4.0),
            chrome_stretch: tagged(5.0),
            chrome_char: tagged(6.0),
            ..BackgroundBuckets::default()
        };
        let tags = buckets.finish().map(|rects| rects.iter().map(|rect| rect.color[0]).collect::<Vec<_>>());
        assert_eq!(tags, [vec![0.0, 1.0, 2.0, 3.0], vec![4.0], vec![5.0, 6.0]]);
    }

    #[test]
    fn many_shared_background_rows_and_stretches_match_naive_reference() {
        let mut frame = FrameGlyphBuffer::new();
        let hl = Color::rgb(0.2, 0.15, 0.05);
        frame.set_face_with_font(FaceId::new(1), Color::WHITE, Some(hl), "Iosevka", 400, false, 16.0, 0, None, 0, None, 0, None);
        let wid = DisplayWindowId::new(1);
        let mut b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        b.set_draw_context(wid, GlyphRowRole::Text, None);
        let edges = romacs_display_protocol::BoxVerticalEdges::Both;
        for row in 0..200u16 {
            let top = f32::from(row) * 30.0;
            let row_u32 = u32::from(row);
            // Even rows mix a short ASCII glyph (top+3, h=25) and tall CJK (top, h=28) on baseline top+21.
            b.add_char('a', (0.0, top + 3.0, row_u32), (8.0, 25.0, 18.0), FaceId::new(1), edges);
            if row % 2 == 0 {
                b.add_char('田', (8.0, top, row_u32), (16.0, 28.0, 21.0), FaceId::new(1), edges);
            }
            if row % 3 == 0 {
                b.add_stretch((24.0, top + 3.0, row_u32), (20.0, 25.0), hl, FaceId::new(1), romacs_display_protocol::frame_glyphs::StretchLook::default());
            }
        }
        let bands = RowBgBands::collect(&frame, &frame.faces);
        for row in 0..200u16 {
            let top = f32::from(row) * 30.0;
            let expected = if row % 2 == 0 { (top, 28.0) } else { (top + 3.0, 25.0) };
            assert_eq!(bands.char_span(wid, FaceId::new(1), &frame.faces, top + 21.0, hl, top + 3.0, 25.0), expected, "char row {row}");
            assert_eq!(bands.stretch_span(wid, FaceId::new(1), &frame.faces, hl, top + 3.0, 25.0), expected, "stretch row {row}");
        }
    }

    #[test]
    fn mixed_size_equal_top_stretch_joins_first_encountered_band() {
        // Render "A\tAB": both 'A's in a tall face (h=28, baseline=22), tab and 'B' in a shorter
        // face (h=18, baseline=14), all sharing the same top (y=0) and highlight background.
        // The tab must join the first-encountered taller band so no gap appears beneath it.
        let mut frame = FrameGlyphBuffer::new();
        let hl = Color::rgb(0.2, 0.15, 0.05);
        frame.set_face_with_font(FaceId::new(1), Color::WHITE, Some(hl), "Iosevka", 400, false, 24.0, 0, None, 0, None, 0, None);
        frame.set_face_with_font(FaceId::new(2), Color::WHITE, Some(hl), "Iosevka", 400, false, 14.0, 0, None, 0, None, 0, None);
        let wid = DisplayWindowId::new(1);
        let mut b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        b.set_draw_context(wid, GlyphRowRole::Text, None);
        let edges = romacs_display_protocol::BoxVerticalEdges::Both;
        b.add_char('A', (0.0, 0.0, 0), (14.0, 28.0, 22.0), FaceId::new(1), edges);
        b.add_stretch((14.0, 0.0, 0), (24.0, 18.0), hl, FaceId::new(2), romacs_display_protocol::frame_glyphs::StretchLook::default());
        b.add_char('A', (38.0, 0.0, 0), (14.0, 28.0, 22.0), FaceId::new(1), edges);
        b.add_char('B', (52.0, 0.0, 0), (8.0, 18.0, 14.0), FaceId::new(2), edges);
        let bands = RowBgBands::collect(&frame, &frame.faces);
        assert_eq!(bands.stretch_span(wid, FaceId::new(2), &frame.faces, hl, 0.0, 18.0), (0.0, 28.0));
    }
}
