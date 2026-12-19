//! UI overlay rendering methods for `WgpuRenderer`.

use super::super::glyph_atlas::{AnyAtlasEntry, GlyphAtlasHandle, SubpixelRequest, WgpuGlyphAtlas};
use super::super::vertex::{GlyphVertex, RectVertex};
use super::WgpuRenderer;
use super::geometry::add_rect;
use super::paint::color_pass;
use romacs_display_protocol::px;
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
        self.top.midpoint(self.bottom)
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
            right: handle.advance_width.max(metrics.bearing_x + px::of(rect.width())),
            top: -metrics.bearing_y,
            bottom: px::of(rect.height()) - metrics.bearing_y,
        }
    }

    fn width(self) -> f32 {
        self.left_overhang + self.right
    }
}

/// The face text asked for with none draws in, with the face id and size
/// bits its glyph keys carry.
fn default_face_key(
    atlas: &WgpuGlyphAtlas,
) -> (Option<std::sync::Arc<romacs_display_protocol::Face>>, FaceId, u32) {
    let face = atlas.default_face();
    let (face_id, font_size_bits) = face
        .as_deref()
        .map_or((FaceId::new(0), 0.0_f32.to_bits()), |face| {
            (face.id, face.font_size.to_bits())
        });
    (face, face_id, font_size_bits)
}

struct OverlayGlyph {
    entry: AnyAtlasEntry,
    x: f32,
    y: f32,
    color: [f32; 4],
}

impl OverlayGlyph {
    fn vertices(&self, ascent: f32, scale: f32) -> [GlyphVertex; 6] {
        let (metrics, content, uv) = (self.entry.metrics(), self.entry.rect(), self.entry.uv());
        let left = self.x + metrics.bearing_x / scale;
        let top = self.y + ascent - metrics.bearing_y / scale;
        let right = left + px::of(content.width()) / scale;
        let bottom = top + px::of(content.height()) / scale;
        GlyphVertex::quad(
            [left, top, right, bottom],
            [uv.min()[0], uv.min()[1], uv.max()[0], uv.max()[1]],
            self.color,
        )
    }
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
            &self.device,
            &self.queue,
            text,
            face.id,
            face.font_size.to_bits(),
            Some(face),
            SubpixelRequest::Disabled,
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
                    (
                        slot_w,
                        origin,
                        actual.top.min(template.top),
                        actual.bottom.max(template.bottom),
                    )
                }
                None => (
                    actual.width(),
                    line.width + actual.left_overhang,
                    actual.top,
                    actual.bottom,
                ),
            };
            line.top = line.top.min(top);
            line.bottom = line.bottom.max(bottom);
            line.glyphs
                .push((handle, origin, [piece.ink.r, piece.ink.g, piece.ink.b, 1.0]));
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
        let glyphs: Vec<_> = line
            .glyphs
            .into_iter()
            .map(|(handle, x, color)| OverlayGlyph {
                entry: handle.entry,
                x: (origin[0] + x) / scale,
                y,
                color,
            })
            .collect();
        let draw = self.parameters(screen.map(|edge| edge / scale));
        self.render_overlay_glyphs(view, &glyphs, atlas, &draw);
    }

    /// Batch adjacent glyphs on the same atlas page without changing paint order.
    fn render_overlay_glyphs(
        &mut self,
        view: &wgpu::TextureView,
        glyphs: &[OverlayGlyph],
        atlas: &WgpuGlyphAtlas,
        draw: &super::draw::DrawParameters,
    ) {
        let ascent = atlas.default_font_ascent();
        let vertices: Vec<_> = glyphs
            .iter()
            .map(|glyph| glyph.vertices(ascent, self.scale_factor))
            .collect();
        let Some(buffer) = self
            .arenas
            .glyph
            .upload(&self.device, &self.queue, vertices.as_flattened())
        else {
            return;
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Overlay Glyph Encoder"),
            });
        {
            let mut pass = color_pass(&mut encoder, view, "Overlay Glyph Pass", wgpu::LoadOp::Load, None);
            pass.set_bind_group(0, draw.binding(), &[]);
            pass.set_vertex_buffer(0, buffer.buffer_slice());
            let mut end = 0;
            for batch in glyphs.chunk_by(|a, b| a.entry.page_id_value() == b.entry.page_id_value()) {
                let entry = batch[0].entry;
                let start = end;
                end += crate::vertex::draw_count(batch) * 6;
                let binding = match atlas.atlas_bind_group(entry) {
                    Ok(group) => group,
                    Err(err) => {
                        tracing::warn!(?err, "skipping stale overlay glyph batch");
                        continue;
                    }
                };
                pass.set_pipeline(if matches!(entry, AnyAtlasEntry::Color(_)) {
                    &self.pipelines.opaque_image
                } else {
                    &self.pipelines.glyph
                });
                pass.set_bind_group(1, binding, &[]);
                pass.draw(start..end, 0..1);
            }
        }
        self.submit_commands([encoder.finish()]);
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

        let logical_w = px::of(surface_width) / self.scale_factor;
        let logical_h = px::of(surface_height) / self.scale_factor;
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
            || px::count(preedit_text.chars().count()) * glyph_atlas.default_char_width(),
            |handle| handle.advance_width / self.scale_factor,
        );

        let bounds = romacs_display_protocol::Rect::new(cursor_x, cursor_y, preedit_width + 4.0, cursor_height);
        self.preedit_background(view, bounds, &draw);
        if let Some(handle) = shaped_preedit {
            let white = Color::WHITE.srgb_to_linear();
            let text = OverlayGlyph {
                entry: handle.entry,
                x: cursor_x + 2.0,
                y: cursor_y,
                color: [white.r, white.g, white.b, white.a],
            };
            self.render_overlay_glyphs(view, &[text], glyph_atlas, &draw);
        }
    }

    fn preedit_background(
        &mut self,
        view: &wgpu::TextureView,
        bounds: romacs_display_protocol::Rect,
        draw: &super::draw::DrawParameters,
    ) {
        let background = Color::new(0.15, 0.15, 0.2, 0.95).srgb_to_linear();
        let underline = Color::new(0.4, 0.6, 1.0, 1.0).srgb_to_linear();
        let mut vertices: Vec<RectVertex> = Vec::with_capacity(12);
        add_rect(
            &mut vertices,
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            &background,
        );
        add_rect(
            &mut vertices,
            bounds.x,
            bounds.bottom() - 2.0,
            bounds.width,
            2.0,
            &underline,
        );
        let Some(buffer) = self.arenas.rect.upload(&self.device, &self.queue, &vertices) else {
            return;
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("IME Preedit Rect Encoder"),
            });
        {
            let mut pass = color_pass(
                &mut encoder,
                view,
                "IME Preedit Rect Pass",
                wgpu::LoadOp::Load,
                None,
            );
            pass.set_pipeline(&self.pipelines.rect);
            pass.set_bind_group(0, draw.binding(), &[]);
            pass.set_vertex_buffer(0, buffer.buffer_slice());
            pass.draw(0..crate::vertex::draw_count(&vertices), 0..1);
        }
        self.submit_commands([encoder.finish()]);
    }
}
