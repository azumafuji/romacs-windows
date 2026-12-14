//! UI overlay rendering methods for `WgpuRenderer`.

use super::super::glyph_atlas::{
    AnyAtlasEntry, GlyphAtlasHandle, GlyphMaterialKind, SubpixelRequest, WgpuGlyphAtlas,
};
use super::super::vertex::{GlyphVertex, RectVertex};
use super::WgpuRenderer;
use romacs_display_protocol::types::{Color, FaceId};

/// One shaped span in a `BadgeLine`. When `slot` is set, the span reserves at
/// least `slot`'s width and vertical bounds and right-aligns `text` inside it.
pub(super) struct BadgePiece<'a> {
    pub text: &'a str,
    pub ink: Color,
    pub slot: Option<&'a str>,
}

/// One line in the existing overlay glyph atlas. Positions and bounds are
/// in device pixels relative to the line's left edge and baseline.
pub(super) struct BadgeLine {
    glyphs: Vec<(GlyphAtlasHandle, f32, [f32; 4])>,
    pub width: f32,
    top: f32,
    bottom: f32,
}

impl BadgeLine {
    pub(super) fn height(&self) -> f32 {
        self.bottom - self.top
    }

    pub(super) fn center_from_baseline(&self) -> f32 {
        (self.top + self.bottom) / 2.0
    }
}

#[derive(Clone, Copy)]
struct RunExtent {
    left_overhang: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

impl RunExtent {
    fn of(handle: GlyphAtlasHandle) -> Self {
        let (metrics, rect) = (handle.entry.metrics(), handle.entry.rect());
        Self {
            left_overhang: (-metrics.bearing_x).max(0.0),
            right: handle.advance_width.max(metrics.bearing_x + rect.width() as f32),
            top: -metrics.bearing_y,
            bottom: rect.height() as f32 - metrics.bearing_y,
        }
    }

    fn width(self) -> f32 {
        self.left_overhang + self.right
    }
}

/// The face text asked for with none draws in, with the face id and size
/// bits its glyph keys carry.
fn default_face_key(atlas: &WgpuGlyphAtlas) -> (Option<std::sync::Arc<romacs_display_protocol::Face>>, FaceId, u32) {
    let face = atlas.default_face();
    let (face_id, font_size_bits) =
        face.as_deref().map_or((FaceId::new(0), 0.0_f32.to_bits()), |face| (face.id, face.font_size.to_bits()));
    (face, face_id, font_size_bits)
}

impl WgpuRenderer {
    fn shape_badge_run(
        &self,
        atlas: &mut WgpuGlyphAtlas,
        face: &romacs_display_protocol::Face,
        text: &str,
    ) -> Option<GlyphAtlasHandle> {
        // The composed atlas retains the shaped runs and pins the
        // pages on a cache hit, even across a long still interval.
        atlas.get_or_create_composed_atlas(
            &self.device, &self.queue, text, face.id, face.font_size.to_bits(),
            Some(face), SubpixelRequest::Disabled,
        )
    }

    pub(super) fn shape_badge_line(
        &self,
        atlas: &mut WgpuGlyphAtlas,
        face: &romacs_display_protocol::Face,
        pieces: &[BadgePiece<'_>],
        gap: f32,
    ) -> Option<BadgeLine> {
        if pieces.is_empty() {
            return None;
        }
        let mut line = BadgeLine {
            glyphs: Vec::with_capacity(pieces.len()),
            width: 0.0,
            top: f32::INFINITY,
            bottom: f32::NEG_INFINITY,
        };
        for (index, piece) in pieces.iter().enumerate() {
            if index > 0 {
                line.width += gap;
            }
            let handle = self.shape_badge_run(atlas, face, piece.text)?;
            let actual = RunExtent::of(handle);
            let (slot_w, origin, top, bottom) = match piece.slot {
                Some(template) => {
                    let template = RunExtent::of(self.shape_badge_run(atlas, face, template)?);
                    let slot_w = template.width().max(actual.width()).ceil();
                    let origin = (line.width + slot_w - actual.right).max(line.width + actual.left_overhang);
                    (slot_w, origin, actual.top.min(template.top), actual.bottom.max(template.bottom))
                }
                None => (actual.width(), line.width + actual.left_overhang, actual.top, actual.bottom),
            };
            line.top = line.top.min(top);
            line.bottom = line.bottom.max(bottom);
            line.glyphs.push((handle, origin, [piece.ink.r, piece.ink.g, piece.ink.b, 1.0]));
            line.width += slot_w;
        }
        Some(line)
    }

    pub(super) fn draw_badge_line(
        &mut self,
        view: &wgpu::TextureView,
        atlas: &WgpuGlyphAtlas,
        line: BadgeLine,
        origin: [f32; 2],
        screen: [f32; 2],
    ) {
        let scale = self.scale_factor;
        let y = origin[1] / scale - atlas.default_font_ascent();
        let mut glyphs = line.glyphs.into_iter()
            .map(|(handle, x, color)| (handle, (origin[0] + x) / scale, y, color))
            .collect::<Vec<_>>();
        let draw = self.parameters(screen.map(|edge| edge / scale));
        self.render_overlay_glyphs(view, &mut glyphs, atlas, &draw);
    }

    fn render_overlay_glyphs(
        &mut self,
        view: &wgpu::TextureView,
        glyphs: &mut [(GlyphAtlasHandle, f32, f32, [f32; 4])],
        glyph_atlas: &WgpuGlyphAtlas,
        draw: &super::draw::DrawParameters,
    ) {
        self.render_overlay_glyphs_scaled(view, glyphs, glyph_atlas, self.scale_factor, draw);
    }

    /// Render a batch of overlay glyphs in a single render pass.
    ///
    /// Each entry is (`GlyphKey`, x, y, color). Glyphs are sorted by key
    /// so identical characters share a single `bind_group` switch, and all
    /// rendering happens in one encoder submit instead of one per glyph.
    pub(super) fn render_overlay_glyphs_scaled(
        &mut self,
        view: &wgpu::TextureView,
        glyphs: &mut [(GlyphAtlasHandle, f32, f32, [f32; 4])],
        glyph_atlas: &WgpuGlyphAtlas,
        sf: f32,
        draw: &super::draw::DrawParameters,
    ) {
        if glyphs.is_empty() {
            return;
        }

        let mut vertices: Vec<GlyphVertex> = Vec::with_capacity(glyphs.len() * 6);
        let mut page_ids: Vec<(GlyphMaterialKind, u32)> =
            Vec::with_capacity(glyphs.len());

        let font_ascent = glyph_atlas.default_font_ascent();

        for (handle, x, y, color) in glyphs.iter() {
            let entry = handle.entry;
            let metrics = entry.metrics();
            let uv = entry.uv();
            let content_rect = entry.rect();
            let tex_u_min = uv.min()[0];
            let tex_u_max = uv.max()[0];
            let tex_v_min = uv.min()[1];
            let tex_v_max = uv.max()[1];
            let glyph_x = *x + metrics.bearing_x / sf;
            let glyph_y = *y + font_ascent - metrics.bearing_y / sf;
            let glyph_w = content_rect.width() as f32 / sf;
            let glyph_h = content_rect.height() as f32 / sf;

            vertices.extend_from_slice(&[
                GlyphVertex {
                    position: [glyph_x, glyph_y],
                    tex_coords: [tex_u_min, tex_v_min],
                    color: *color,
                },
                GlyphVertex {
                    position: [glyph_x + glyph_w, glyph_y],
                    tex_coords: [tex_u_max, tex_v_min],
                    color: *color,
                },
                GlyphVertex {
                    position: [glyph_x + glyph_w, glyph_y + glyph_h],
                    tex_coords: [tex_u_max, tex_v_max],
                    color: *color,
                },
                GlyphVertex {
                    position: [glyph_x, glyph_y],
                    tex_coords: [tex_u_min, tex_v_min],
                    color: *color,
                },
                GlyphVertex {
                    position: [glyph_x + glyph_w, glyph_y + glyph_h],
                    tex_coords: [tex_u_max, tex_v_max],
                    color: *color,
                },
                GlyphVertex {
                    position: [glyph_x, glyph_y + glyph_h],
                    tex_coords: [tex_u_min, tex_v_max],
                    color: *color,
                },
            ]);
            page_ids.push(entry.page_id_value());
        }

        let Some(buffer) = self
            .arenas
            .glyph
            .upload(&self.device, &self.queue, &vertices)
        else {
            return;
        };

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Overlay Glyph Encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Overlay Glyph Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipelines.glyph);
            pass.set_bind_group(0, draw.binding(), &[]);
            pass.set_vertex_buffer(0, buffer.buffer_slice());

            let mut vert_idx = 0u32;
            let mut i = 0;
            while i < glyphs.len() {
                let (handle, _, _, _) = &glyphs[i];
                let entry = handle.entry;
                let page_id = entry.page_id_value();
                let batch_start = vert_idx;
                vert_idx += 6;
                i += 1;
                while i < glyphs.len() && page_ids[i] == page_id {
                    vert_idx += 6;
                    i += 1;
                }
                let bg = match glyph_atlas.atlas_bind_group(entry) {
                    Ok(bg) => bg,
                    Err(err) => {
                        tracing::warn!(?err, "skipping stale overlay glyph batch");
                        continue;
                    }
                };
                if matches!(entry, AnyAtlasEntry::Color(_)) {
                    pass.set_pipeline(&self.pipelines.opaque_image);
                } else {
                    pass.set_pipeline(&self.pipelines.glyph);
                }
                pass.set_bind_group(1, bg, &[]);
                pass.draw(batch_start..vert_idx, 0..1);
            }
        }
        self.submit_commands(Some(encoder.finish()));
    }

    /// Render IME preedit text at the cursor position with underline.
    pub fn render_ime_preedit(
        &mut self,
        view: &wgpu::TextureView,
        preedit_text: &str,
        cursor_x: f32,
        cursor_y: f32,
        cursor_height: f32,
        glyph_atlas: &mut WgpuGlyphAtlas,
        surface_width: u32,
        surface_height: u32,
    ) {
        if preedit_text.is_empty() {
            return;
        }

        let logical_w = surface_width as f32 / self.scale_factor;
        let logical_h = surface_height as f32 / self.scale_factor;
        let draw = self.parameters([logical_w, logical_h]);

        // A preedit update is one replaceable Unicode text run.  Shape it as
        // a whole, just like ordinary frame text: advancing once per Rust
        // `char` is incorrect for fallback CJK fonts, combining marks,
        // ligatures, emoji sequences, and bidirectional scripts.  It draws in
        // the frame's default face, in the font layout resolved for it.
        let (face, face_id, font_size_bits) = default_face_key(glyph_atlas);
        let shaped_preedit = glyph_atlas.get_or_create_composed_atlas(
            &self.device,
            &self.queue,
            preedit_text,
            face_id,
            font_size_bits,
            face.as_deref(),
            SubpixelRequest::Disabled,
        );
        let preedit_width = shaped_preedit.map_or_else(
            || preedit_text.chars().count() as f32 * glyph_atlas.default_char_width(),
            |handle| handle.advance_width / self.scale_factor,
        );

        // Background and underline rects
        let bg_color = Color::new(0.15, 0.15, 0.2, 0.95).srgb_to_linear();
        let underline_color = Color::new(0.4, 0.6, 1.0, 1.0).srgb_to_linear();

        let px = cursor_x;
        let py = cursor_y;
        let pw = preedit_width + 4.0;
        let ph = cursor_height;

        let mut rect_vertices: Vec<RectVertex> = Vec::new();
        // Background
        self.add_rect(&mut rect_vertices, px, py, pw, ph, &bg_color);
        // Underline (2px at bottom)
        self.add_rect(
            &mut rect_vertices,
            px,
            py + ph - 2.0,
            pw,
            2.0,
            &underline_color,
        );

        if let Some(rect_buffer) =
            self.arenas
                .rect
                .upload(&self.device, &self.queue, &rect_vertices)
        {
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("IME Preedit Rect Encoder"),
                });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("IME Preedit Rect Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.pipelines.rect);
                pass.set_bind_group(0, draw.binding(), &[]);
                pass.set_vertex_buffer(0, rect_buffer.buffer_slice());
                pass.draw(0..rect_vertices.len() as u32, 0..1);
            }
            self.submit_commands(Some(encoder.finish()));
        }

        // Text glyphs
        let text_color = {
            let c = Color::new(1.0, 1.0, 1.0, 1.0).srgb_to_linear();
            [c.r, c.g, c.b, c.a]
        };
        let mut overlay_glyphs: Vec<(GlyphAtlasHandle, f32, f32, [f32; 4])> =
            shaped_preedit.map(|handle| (handle, px + 2.0, py, text_color)).into_iter().collect();
        self.render_overlay_glyphs(view, &mut overlay_glyphs, glyph_atlas, &draw);
    }
}
