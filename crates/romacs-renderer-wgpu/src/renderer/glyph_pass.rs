//! One glyph pass: a frame's glyphs drawn into a target in z-order, for the
//! root frame and for a child frame over its parent alike.
//!
//! The root frame's shell (`render_frame_glyphs_impl`) owns what a frame
//! does once (atlas metrics and generation, GPU timing, panes, the stored
//! stats); a child's (`render_child_content`) draws over the chrome
//! `render_child_frame` drew under it. Both collect and draw through the
//! same layers, so a child frame's content looks as the root frame's does.

use romacs_display_protocol::px;
use super::super::glyph_atlas::{AnyAtlasEntry, WgpuGlyphAtlas};
use super::super::vertex::RectInstance;
use super::frame_pass::{FrameParams, FramePassCtx};
use super::scissor::SurfaceScissor;
use super::layer_text::TextStreams;
use super::{GlyphRenderStats, PassPipelines, WgpuRenderer};
use super::super::vertex::Uniforms;
use romacs_display_protocol::DeviceScale;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::types::Rect;

/// How a glyph pass meets its target.
pub(super) struct GlyphPassOptions {
    /// What the target holds when the pass begins: kept, or cleared.
    pub(super) load: wgpu::LoadOp<wgpu::Color>,
    /// The device-pixel rect the pass may touch; the rest of the target stays.
    pub(super) scissor: Option<SurfaceScissor>,
}

/// A box with round corners a child frame's content is cut to, in the
/// target's logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RoundedClip {
    pub(crate) rect: Rect,
    pub(crate) radius: f32,
}

impl RoundedClip {
    /// UNIFORMS cut to this clip on a target SCALE device pixels per
    /// logical one.
    fn cut(self, uniforms: Uniforms, scale: f32) -> Uniforms {
        let Rect { x, y, width, height } = self.rect;
        uniforms.clipped([x, y, x + width, y + height].map(|edge| edge * scale), self.radius * scale)
    }
}

/// Where and how a child frame's content draws over its root's picture.
pub(super) struct ChildContent {
    /// The target's size in device pixels.
    pub(crate) surface: (u32, u32),
    /// Where the child's origin lands in the target, in logical pixels.
    pub(crate) offset: (f32, f32),
    /// The opacity every colour the content draws is scaled by.
    pub(crate) alpha: f32,
    /// The device-pixel rect the content may touch.
    pub(super) scissor: Option<SurfaceScissor>,
    /// The rounded box the content is cut to, if any.
    pub(crate) clip: Option<RoundedClip>,
}

mod uploads;
mod walk;
pub(super) use uploads::{KeptArena, LayerUploads, Upload, upload};
pub(super) use walk::{Tessellated, count_text};

/// The layers a glyph pass draws, its cursors apart.
#[derive(Default)]
pub(super) struct GlyphLayers {
    /// Window, stretch, character and image backgrounds of the text rows.
    backgrounds: Vec<RectInstance>,
    /// Fringe bitmaps, over the backgrounds and under the text.
    fringes: Vec<RectInstance>,
    /// Chrome rows' backgrounds, drawn before their text.
    pub(super) overlay_backgrounds: Vec<RectInstance>,
    /// Window borders, drawn with the front cursors.
    borders: Vec<RectInstance>,
    /// Box runs' fills and edges: the text rows', then the chrome rows'.
    pub(super) box_fills: [Vec<RectInstance>; 2],
    pub(super) box_edges: [Vec<RectInstance>; 2],
    /// The text rows' glyph quads, then the chrome rows'.
    pub(super) text: [TextStreams; 2],
    /// The text rows' underlines, overlines and strike-throughs, then the chrome rows'.
    pub(super) lines: [Vec<RectInstance>; 2],
    /// The frame's glyph counts, before any is drawn.
    stats: GlyphRenderStats,
}

impl GlyphLayers {
    /// The atlas entries its text samples, a run's first for each run.
    pub(super) fn entries(&self) -> impl Iterator<Item = AnyAtlasEntry> + '_ {
        self.text.iter().flat_map(TextStreams::entries)
    }
}

/// Begin a glyph pass on VIEW in ENCODER as OPTIONS say, with DRAW's
/// uniforms bound for every layer it draws.
pub(super) fn begin_glyph_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    options: &GlyphPassOptions,
    draw: &super::draw::DrawParameters,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    let mut pass = super::paint::color_pass(encoder, view, "Frame Glyphs Pass", options.load, timestamp_writes);
    // Group 0 belongs to this pass's destination. Layer painters inherit
    // it and must not replace it with a renderer-global projection.
    pass.set_bind_group(0, draw.binding(), &[]);
    if let Some(scissor) = options.scissor {
        scissor.apply(&mut pass);
    }
    pass
}

impl WgpuRenderer {
    /// Draw LAYERS into CTX's pass in z-order, the glyphs through ATLAS:
    ///   1. backgrounds of the text rows, fringes, box fills
    ///   2. filled-box cursor bodies, under the inverse-video text, then a
    ///      child's selection band (which, as before, covers such a body)
    ///   3. text rows' boxes, vectors, text and lines, then their media
    ///   4. chrome rows' backgrounds and pills, boxes, text, lines, images
    ///   5. front cursors (bar, hbar, hollow), their light, and borders
    ///
    /// Its rectangles are drawn from KEPT, uploaded before, when given.
    pub(super) fn draw_glyph_layers(
        &mut self,
        ctx: &mut FramePassCtx<'_, '_>,
        (layers, kept): (&GlyphLayers, Option<&LayerUploads>),
        atlas: &mut WgpuGlyphAtlas,
    ) -> GlyphRenderStats {
        let opacity = ctx.params.frame_glyphs.background_alpha;
        let fresh;
        let uploads = if let Some(kept) = kept { kept } else {
            fresh = LayerUploads::new(layers, opacity, (&self.device, &self.queue, &mut self.arenas.quad));
            &fresh
        };
        let mut stats = layers.stats.clone();
        let chrome = self.chrome_layers(ctx.params, layers.borders.clone());
        super::layer_backgrounds::draw_background_quads(ctx, uploads.backgrounds.as_ref(), opacity);
        if let Some(fringes) = &uploads.fringes {
            fringes.draw_quads(&mut ctx.pass, ctx.pipes.quad());
        }
        super::layer_backgrounds::draw_background_quads(ctx, uploads.box_fills[0].as_ref(), opacity);
        self.draw_pre_text_cursor_layers(ctx, &chrome.cursor_bg);
        self.draw_selection_band(ctx);
        self.draw_text_and_overlay_passes(ctx, (layers, uploads), atlas, &mut stats);
        self.draw_cursor_layer(ctx, &chrome);
        stats.cache_hits = atlas.cache_hits_this_frame;
        stats.cache_misses = atlas.cache_misses_this_frame;
        stats.glyph_texture_uploads = atlas.cache_misses_this_frame;
        atlas.count_font_identities();
        stats
    }

    /// Draw FRAME's content, a child frame's, onto VIEW over its root's
    /// picture, where and as CONTENT says.
    pub(super) fn render_child_content(
        &mut self,
        view: &wgpu::TextureView,
        frame: &FrameGlyphBuffer,
        atlas: &mut WgpuGlyphAtlas,
        cursor_visible: bool,
        content: &ChildContent,
    ) {
        let (width, height) = content.surface;
        let Ok(device_scale) = DeviceScale::new(self.scale_factor) else { return };
        let scissor = content.scissor;
        if self.may_reset_arenas() {
            self.arenas.glyph.begin_frame();
            self.arenas.coverage.begin_frame();
        }
        let logical = [px::of(width) / self.scale_factor, px::of(height) / self.scale_factor];
        let uniforms = Uniforms::new(logical, content.alpha);
        let uniforms = content.clip.map_or(uniforms, |clip| clip.cut(uniforms, self.scale_factor));
        let draw = self.draw_parameters.get(&self.device, uniforms);
        let params = FrameParams {
            frame_glyphs: frame,
            faces: &frame.faces,
            cursor_visible,
            cursor_inverse_video: self.active_cursor_inverse_video(frame, cursor_visible),
            device_scale,
            glyph_cull_bounds: scissor.map(|scissor| scissor.cull_bounds(device_scale)),
            offset: content.offset,
        };
        let layers = self.collect_glyph_layers(&params, atlas);
        let options = GlyphPassOptions { load: wgpu::LoadOp::Load, scissor };
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Frame Content Encoder") });
        let pass = begin_glyph_pass(&mut encoder, view, &options, &draw, None);
        let mut ctx = FramePassCtx { pass, params: &params, pipes: PassPipelines::new(&self.pipelines) };
        let stats = self.draw_glyph_layers(&mut ctx, (&layers, None), atlas);
        drop(ctx);
        stats.log_if_enabled();
        self.submit_commands([encoder.finish()]);
    }

    /// Render FRAME's glyphs onto VIEW, a target of the given device-pixel
    /// size, over what it holds, as a child frame's content: its origin at
    /// the given offset, within SCISSOR, cut to the frame's box with its
    /// corners round when the corner radius is positive, every colour
    /// scaled by the content alpha.
    pub fn render_frame_content(
        &mut self,
        view: &wgpu::TextureView,
        frame: &FrameGlyphBuffer,
        glyph_atlas: &mut WgpuGlyphAtlas,
        surface_width: u32,
        surface_height: u32,
        offset_x: f32,
        offset_y: f32,
        cursor_visible: bool,
        clip_corner_radius: f32,
        scissor: Option<(u32, u32, u32, u32)>,
        content_alpha: f32,
    ) {
        let scissor = match scissor {
            Some(rect) => match SurfaceScissor::intersect(rect, surface_width, surface_height) {
                Some(scissor) => Some(scissor),
                None => return,
            },
            None => None,
        };
        let content = ChildContent {
            surface: (surface_width, surface_height),
            offset: (offset_x, offset_y),
            alpha: content_alpha,
            scissor,
            clip: (clip_corner_radius > 0.0).then(|| RoundedClip {
                rect: Rect::new(offset_x, offset_y, frame.width, frame.height),
                radius: clip_corner_radius,
            }),
        };
        self.render_child_content(view, frame, glyph_atlas, cursor_visible, &content);
    }
}
