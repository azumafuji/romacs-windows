//! Child frame rendering methods for `WgpuRenderer`.

use super::super::glyph_atlas::WgpuGlyphAtlas;
use super::WgpuRenderer;
use super::geometry::{Light, add_light, add_rect, add_rounded_rect};
use super::glyph_pass::{ChildContent, RoundedClip, upload};
use super::layer_media::textured_quad_vertices;
use super::paint::color_pass;
use super::scissor::SurfaceScissor;
use crate::vertex::{RectVertex, RoundedRectVertex};
use romacs_display_protocol::RootSurfaceRect;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::px;
use romacs_display_protocol::types::{Color, Rect};

/// A child picture whose opacity and required composition resources were checked.
/// Consumed by rendering; the borrowed leases stay live until that draw finishes.
///
/// The prepared payload cannot acquire a new resource requirement after checking:
/// ```compile_fail
/// use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
/// use romacs_renderer_wgpu::{renderer::PreparedChildFrame, SnapshotSize};
/// let mut child = FrameGlyphBuffer::with_size(96.0, 64.0);
/// let prepared = PreparedChildFrame::new(
///     &child, 1.0, SnapshotSize::new(96, 64).unwrap(), None,
/// ).unwrap();
/// child.background_alpha = 0.5;
/// drop(prepared);
/// ```
/// A draw consumes its preparation:
/// ```compile_fail
/// use romacs_renderer_wgpu::renderer::PreparedChildFrame;
/// fn consume(prepared: PreparedChildFrame<'_>) {
///     drop(prepared);
///     drop(prepared);
/// }
/// ```
pub struct PreparedChildFrame<'a> {
    child: &'a FrameGlyphBuffer,
    size: super::SnapshotSize,
    composition: ChildComposition<'a>,
}

enum ChildComposition<'a> {
    Direct,
    Picture {
        picture: &'a super::SnapshotLease,
        alpha: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChildPreparationError {
    #[error("child picture composition requires a scratch lease")]
    MissingPicture,
    #[error("child scratch dimensions do not match the render target")]
    WrongSize,
}

fn child_alpha(alpha: f32) -> f32 {
    if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

fn needs_picture(child: &FrameGlyphBuffer, alpha: f32) -> bool {
    !super::is_opaque(child.background_alpha) || !super::is_opaque(alpha)
}

impl<'a> PreparedChildFrame<'a> {
    /// Validate pre-admitted resources without allocating or drawing anything.
    /// Opacity and frame payload travel with the proof, so the draw cannot
    /// independently replace them with inputs requiring unreserved resources.
    ///
    /// # Errors
    /// Translucent children require a scratch picture matching the target size.
    pub fn new(
        child: &'a FrameGlyphBuffer,
        alpha: f32,
        size: super::SnapshotSize,
        picture: Option<&'a super::SnapshotLease>,
    ) -> Result<Self, ChildPreparationError> {
        let alpha = child_alpha(alpha);
        let composition = if needs_picture(child, alpha) {
            let picture = picture.ok_or(ChildPreparationError::MissingPicture)?;
            if picture.size() != size {
                return Err(ChildPreparationError::WrongSize);
            }
            ChildComposition::Picture { picture, alpha }
        } else {
            ChildComposition::Direct
        };
        Ok(Self {
            child,
            size,
            composition,
        })
    }
}

impl WgpuRenderer {
    /// Whether a child frame cut to CLIP (root logical pixels) draws any
    /// pixel of a target of SIZE: whether its scissor is not empty.
    pub fn child_clip_shows(&self, clip: RootSurfaceRect, size: super::SnapshotSize) -> bool {
        child_scissor(clip, self.scale_factor, size.width(), size.height()).is_some()
    }
}

fn child_scissor(
    clip: RootSurfaceRect,
    scale_factor: f32,
    surface_width: u32,
    surface_height: u32,
) -> Option<SurfaceScissor> {
    let left = px::extent((clip.x() * scale_factor).floor());
    let top = px::extent((clip.y() * scale_factor).floor());
    let right = px::extent(((clip.x() + clip.width()) * scale_factor).ceil());
    let bottom = px::extent(((clip.y() + clip.height()) * scale_factor).ceil());
    SurfaceScissor::intersect(
        (left, top, right.saturating_sub(left), bottom.saturating_sub(top)),
        surface_width,
        surface_height,
    )
}

struct Shadow {
    layers: u32,
    offset: f32,
    opacity: f32,
}

/// The child draws at full opacity into its own picture or directly into
/// the root. The completed picture alone receives the lifecycle opacity.
struct ChildChrome<'a> {
    child: &'a FrameGlyphBuffer,
    offset: (f32, f32),
    radius: f32,
    shadow: Option<Shadow>,
}

enum Layer {
    Solid(Vec<RectVertex>),
    Fill(Vec<RoundedRectVertex>),
    Outline(Vec<RoundedRectVertex>),
}

impl ChildChrome<'_> {
    fn lighting(&self) -> Option<Layer> {
        let layer = &self.child.layer;
        let (x, y) = self.offset;
        let (width, height) = (self.child.width, self.child.height);
        let mut light = Vec::new();
        if let Some([reach, drop, opacity]) = layer.shadow {
            let shade = Color::new(0.0, 0.0, 0.0, opacity);
            add_light(
                &mut light,
                (x, y + drop, width, height),
                self.radius,
                &shade,
                Light::Shadow(reach),
            );
        }
        if let Some(glow) = layer.glow {
            let [reach, opacity] = layer.glow_light;
            let glow = Color::new(glow.r, glow.g, glow.b, opacity);
            add_light(
                &mut light,
                (x, y, width, height),
                self.radius,
                &glow,
                Light::Glow(reach),
            );
        }
        (!light.is_empty()).then_some(Layer::Outline(light))
    }

    fn drop_shadow(&self) -> Layer {
        let mut vertices = Vec::new();
        if let Some(shadow) = &self.shadow {
            let (x, y) = self.offset;
            let (width, height) = (self.child.width, self.child.height);
            for layer in (1..=shadow.layers).rev() {
                let off = px::of(layer) * shadow.offset;
                let opacity = shadow.opacity * (1.0 - px::of(layer - 1) / px::of(shadow.layers));
                let shade = Color::new(0.0, 0.0, 0.0, opacity);
                add_rect(&mut vertices, x + off, y + height, width, off, &shade);
                add_rect(&mut vertices, x + width, y + off, off, height, &shade);
                add_rect(&mut vertices, x + width, y + height, off, off, &shade);
            }
        }
        Layer::Solid(vertices)
    }

    fn rounded(&self, thickness: f32, color: &Color) -> Vec<RoundedRectVertex> {
        let mut vertices = Vec::with_capacity(6);
        let (x, y) = self.offset;
        add_rounded_rect(
            &mut vertices,
            x,
            y,
            self.child.width,
            self.child.height,
            thickness,
            self.radius,
            color,
        );
        vertices
    }

    fn background(&self) -> Layer {
        let color = Color {
            a: self.child.background_alpha,
            ..self.child.background
        };
        if self.radius > 0.0 {
            Layer::Fill(self.rounded(0.0, &color))
        } else {
            let mut vertices = Vec::with_capacity(6);
            let (x, y) = self.offset;
            add_rect(&mut vertices, x, y, self.child.width, self.child.height, &color);
            Layer::Solid(vertices)
        }
    }

    fn border(&self) -> Option<Layer> {
        let width = rim_width(self.child, self.radius)?;
        let color = if let Some(outline) = self.child.layer.outline {
            Color::new(outline.r, outline.g, outline.b, 1.0)
        } else if self.child.border_width > 0.0 {
            self.child.border_color
        } else {
            Color::new(0.5, 0.5, 0.5, 0.3).srgb_to_linear()
        };
        Some(Layer::Outline(self.rounded(width, &color)))
    }
}

impl WgpuRenderer {
    /// Render a child frame as a floating overlay on top of the parent frame.
    ///
    /// Draws shadow, background fill, and rounded border, then delegates all
    /// glyph rendering (text, cursors, images, etc.) to the glyph pass the
    /// root frame draws through (`render_child_content`).
    /// Uses `LoadOp::Load` to composite on top of whatever was rendered before.
    ///
    /// `alpha` scales the frame's whole picture — background, border, shadow
    /// and glyphs alike — toward transparent: the frame's own opacity.
    /// Non-opaque pictures are isolated before composition, so overlapping
    /// background fills never multiply opacity twice.
    ///
    /// # Errors
    /// Returns the budget refusal if the scratch picture cannot be reserved.
    ///
    /// # Panics
    /// The render target must have nonzero width and height.
    pub fn render_child_frame(
        &mut self,
        view: &wgpu::TextureView,
        child: &FrameGlyphBuffer,
        offset_x: f32,
        offset_y: f32,
        clip_in_root: RootSurfaceRect,
        glyph_atlas: &mut WgpuGlyphAtlas,
        surface_width: u32,
        surface_height: u32,
        cursor_visible: bool,
        corner_radius: f32,
        shadow_enabled: bool,
        shadow_layers: u32,
        shadow_offset: f32,
        shadow_opacity: f32,
        alpha: f32,
    ) -> Result<(), super::BudgetExceeded> {
        let size = super::SnapshotSize::new(surface_width, surface_height)
            .expect("child target dimensions are nonzero");
        let alpha = child_alpha(alpha);
        let picture = if needs_picture(child, alpha) {
            Some(self.acquire_snapshot(size)?)
        } else {
            None
        };
        self.render_child_frame_prepared(
            view,
            PreparedChildFrame {
                child,
                size,
                composition: match picture.as_ref() {
                    Some(picture) => ChildComposition::Picture { picture, alpha },
                    None => ChildComposition::Direct,
                },
            },
            offset_x,
            offset_y,
            clip_in_root,
            glyph_atlas,
            cursor_visible,
            corner_radius,
            shadow_enabled,
            shadow_layers,
            shadow_offset,
            shadow_opacity,
        );
        Ok(())
    }

    /// Draw using a mandatory composition lease reserved before acquisition
    /// and presentation sampling. All children in one pass may reuse it.
    pub fn render_child_frame_prepared(
        &mut self,
        view: &wgpu::TextureView,
        prepared: PreparedChildFrame<'_>,
        offset_x: f32,
        offset_y: f32,
        clip_in_root: RootSurfaceRect,
        glyph_atlas: &mut WgpuGlyphAtlas,
        cursor_visible: bool,
        corner_radius: f32,
        shadow_enabled: bool,
        shadow_layers: u32,
        shadow_offset: f32,
        shadow_opacity: f32,
    ) {
        let PreparedChildFrame {
            child,
            size,
            composition,
        } = prepared;
        let target = match composition {
            ChildComposition::Picture { picture, .. } => {
                self.clear_child_picture(picture.view());
                picture.view()
            }
            ChildComposition::Direct => view,
        };
        let surface = (size.width(), size.height());
        let offset = (offset_x, offset_y);
        let chrome = ChildChrome {
            child,
            offset,
            radius: corner_radius.max(child.layer.radius),
            shadow: shadow_enabled.then_some(Shadow {
                layers: shadow_layers,
                offset: shadow_offset,
                opacity: shadow_opacity,
            }),
        };
        let logical = [
            px::of(size.width()) / self.scale_factor,
            px::of(size.height()) / self.scale_factor,
        ];
        if let Some(scissor) = child_scissor(clip_in_root, self.scale_factor, size.width(), size.height()) {
            self.child_chrome(target, logical, &chrome, scissor);
            let content = ChildContent {
                surface,
                offset,
                alpha: 1.0,
                scissor: Some(scissor),
                clip: (chrome.radius > 0.0).then(|| content_clip(child, offset, chrome.radius)),
            };
            self.render_child_content(target, child, glyph_atlas, cursor_visible, &content);
        }
        // Overlays go into the picture, so they fade with its text.
        self.render_child_motion_overlays(target, surface, child, offset, clip_in_root);
        if let ChildComposition::Picture { picture, alpha } = composition {
            self.composite_child(view, picture.bind_group(), logical, alpha);
        }
    }

    fn clear_child_picture(&self, view: &wgpu::TextureView) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Child Picture Clear"),
            });
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        drop(color_pass(&mut encoder, view, "Child Picture Clear", clear, None));
        self.submit_commands([encoder.finish()]);
    }

    fn composite_child(
        &mut self,
        view: &wgpu::TextureView,
        picture: &wgpu::BindGroup,
        logical: [f32; 2],
        alpha: f32,
    ) {
        let draw = self.parameters(logical);
        let mut vertices = textured_quad_vertices(0.0, 0.0, logical[0], logical[1], 0.0, 1.0);
        for vertex in &mut vertices {
            vertex.color[3] = alpha;
        }
        let Some(upload) = self.arenas.glyph.upload(&self.device, &self.queue, &vertices) else {
            return;
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Child Frame Crossfade Quad Encoder"),
            });
        {
            let mut pass = color_pass(
                &mut encoder,
                view,
                "Child Frame Crossfade Quad Pass",
                wgpu::LoadOp::Load,
                None,
            );
            pass.set_pipeline(&self.pipelines.composition);
            pass.set_bind_group(0, draw.binding(), &[]);
            pass.set_bind_group(1, picture, &[]);
            pass.set_vertex_buffer(0, upload.buffer_slice());
            pass.draw(0..6, 0..1);
        }
        self.submit_commands([encoder.finish()]);
    }

    fn child_chrome(
        &mut self,
        view: &wgpu::TextureView,
        logical: [f32; 2],
        chrome: &ChildChrome<'_>,
        scissor: SurfaceScissor,
    ) {
        let child = chrome.child;
        tracing::debug!(
            "render_child_frame: size={:.0}x{:.0} offset=({:.1},{:.1}) border={:.1} glyphs={}",
            child.width,
            child.height,
            chrome.offset.0,
            chrome.offset.1,
            child.border_width,
            child.len(),
        );
        let draw = self.parameters(logical);
        // Lighting extends beyond the child's rectangle. Only the surface clips it.
        if let Some(light) = chrome.lighting() {
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Child Frame Light Encoder"),
                });
            self.child_layer(&mut encoder, view, "Child Frame Light Pass", &draw, None, &light);
            self.submit_commands([encoder.finish()]);
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Child Frame Chrome Encoder"),
            });
        let mut paint =
            |label, layer| self.child_layer(&mut encoder, view, label, &draw, Some(scissor), &layer);
        paint("Child Frame Chrome Pass", chrome.drop_shadow());
        paint("Child Frame BG Pass", chrome.background());
        if let Some(border) = chrome.border() {
            paint("Child Frame Border Pass", border);
        }
        self.submit_commands([encoder.finish()]);
    }

    fn child_layer(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        label: &'static str,
        draw: &super::draw::DrawParameters,
        scissor: Option<SurfaceScissor>,
        layer: &Layer,
    ) {
        let mut pass = color_pass(encoder, view, label, wgpu::LoadOp::Load, None);
        if let Some(clip) = scissor {
            clip.apply(&mut pass);
        }
        let (pipeline, vertices) = match layer {
            Layer::Solid(v) => (
                &self.pipelines.rect,
                upload(&self.device, &self.queue, &mut self.arenas.rect, v),
            ),
            Layer::Fill(v) => (
                &self.pipelines.rounded_fill,
                upload(&self.device, &self.queue, &mut self.arenas.rounded, v),
            ),
            Layer::Outline(v) => (
                &self.pipelines.rounded_rect,
                upload(&self.device, &self.queue, &mut self.arenas.rounded, v),
            ),
        };
        if let Some(vertices) = vertices {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, draw.binding(), &[]);
            pass.set_vertex_buffer(0, vertices.upload.buffer_slice());
            pass.draw(0..vertices.count, 0..1);
        }
    }
}

/// Where CHILD's content draws when its corners are RADIUS round and its
/// origin lands at OFFSET: inside its rim, clear of its corners.
fn content_clip(child: &FrameGlyphBuffer, (x, y): (f32, f32), radius: f32) -> RoundedClip {
    let rim = rim_width(child, radius).unwrap_or(0.0);
    let rect = Rect::new(
        x + rim,
        y + rim,
        child.width - 2.0 * rim,
        child.height - 2.0 * rim,
    );
    RoundedClip {
        rect,
        radius: radius - rim,
    }
}

/// How wide the rim CHILD, its corners RADIUS round, draws at its edge:
/// its border, a hairline outline, or a rounded layer's hairline unless it
/// glows (a glowing layer is lit, not outlined); none else.
fn rim_width(child: &FrameGlyphBuffer, radius: f32) -> Option<f32> {
    let (bw, outline) = (child.border_width, child.layer.outline.is_some());
    let drawn = bw > 0.0 || outline || (radius > 0.0 && child.layer.glow.is_none());
    drawn.then_some(if bw > 0.0 && !outline { bw } else { 1.0 })
}

#[cfg(test)]
mod tests;
