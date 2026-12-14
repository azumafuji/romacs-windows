//! Child frame rendering methods for `WgpuRenderer`.

use super::super::glyph_atlas::WgpuGlyphAtlas;
use super::super::vertex::{GlyphVertex, RectVertex, RoundedRectVertex};
use super::WgpuRenderer;
use super::glyph_pass::RoundedClip;
use romacs_display_protocol::frame_glyphs::FrameGlyphBuffer;
use romacs_display_protocol::types::{Color, Rect};
use romacs_display_protocol::RootSurfaceRect;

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
    alpha: f32,
    size: super::SnapshotSize,
    composition: ChildComposition<'a>,
}

enum ChildComposition<'a> {
    Direct,
    Picture { picture: &'a super::SnapshotLease },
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

impl<'a> PreparedChildFrame<'a> {
    /// Validate pre-admitted resources without allocating or drawing anything.
    /// Opacity and frame payload travel with the proof, so the draw cannot
    /// independently replace them with inputs requiring unreserved resources.
    pub fn new(
        child: &'a FrameGlyphBuffer,
        alpha: f32,
        size: super::SnapshotSize,
        picture: Option<&'a super::SnapshotLease>,
    ) -> Result<Self, ChildPreparationError> {
        let alpha = child_alpha(alpha);
        let composition = if child.background_alpha != 1.0 || alpha != 1.0 {
            let picture = picture.ok_or(ChildPreparationError::MissingPicture)?;
            if picture.size() != size {
                return Err(ChildPreparationError::WrongSize);
            }
            ChildComposition::Picture { picture }
        } else {
            ChildComposition::Direct
        };
        Ok(Self {
            child,
            alpha,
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
) -> Option<(u32, u32, u32, u32)> {
    let left = (clip.x() * scale_factor).floor().max(0.0) as u32;
    let top = (clip.y() * scale_factor).floor().max(0.0) as u32;
    let right = ((clip.x() + clip.width()) * scale_factor)
        .ceil()
        .clamp(0.0, surface_width as f32) as u32;
    let bottom = ((clip.y() + clip.height()) * scale_factor)
        .ceil()
        .clamp(0.0, surface_height as f32) as u32;
    if right > left && bottom > top {
        Some((left, top, right - left, bottom - top))
    } else {
        None
    }
}

impl WgpuRenderer {
    /// Draw a child's composed picture as an alpha-blended quad: the
    /// image pipeline's blended variant composites `tex_color *
    /// vertex_color`, so the alpha rides on the vertex color and the
    /// draw-parameters snapshot stays the shared identity one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_child_crossfade_quad(
        &mut self,
        view: &wgpu::TextureView,
        snapshot_bind_group: &wgpu::BindGroup,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        surface_width: u32,
        surface_height: u32,
        alpha: f32,
        scissor: Option<(u32, u32, u32, u32)>,
    ) {
        let logical_w = surface_width as f32 / self.scale_factor;
        let logical_h = surface_height as f32 / self.scale_factor;
        let draw = self.parameters([logical_w, logical_h]);

        let (r, g, b, a) = (1.0_f32, 1.0_f32, 1.0_f32, alpha.clamp(0.0, 1.0));
        let color = [r, g, b, a];
        let mut vertices = Vec::with_capacity(6);
        let quad = |vertices: &mut Vec<GlyphVertex>, x0: f32, y0: f32, x1: f32, y1: f32| {
            for (position, tex_coords) in [
                ([x0, y0], [0.0, 0.0]),
                ([x1, y0], [1.0, 0.0]),
                ([x1, y1], [1.0, 1.0]),
                ([x0, y0], [0.0, 0.0]),
                ([x1, y1], [1.0, 1.0]),
                ([x0, y1], [0.0, 1.0]),
            ] {
                vertices.push(GlyphVertex {
                    position,
                    tex_coords,
                    color,
                });
            }
        };
        quad(&mut vertices, x, y, x + width, y + height);
        if let Some(upload) = self
            .arenas
            .glyph
            .upload(&self.device, &self.queue, &vertices)
        {
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Child Frame Crossfade Quad Encoder"),
                });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Child Frame Crossfade Quad Pass"),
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
                if let Some((sx, sy, sw, sh)) = scissor {
                    pass.set_scissor_rect(sx, sy, sw, sh);
                }
                pass.set_pipeline(&self.pipelines.composition);
                pass.set_bind_group(0, draw.binding(), &[]);
                pass.set_bind_group(1, snapshot_bind_group, &[]);
                pass.set_vertex_buffer(0, upload.buffer_slice());
                pass.draw(0..vertices.len() as u32, 0..1);
            }
            self.submit_commands(std::iter::once(encoder.finish()));
        }
    }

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
    #[allow(clippy::too_many_arguments)]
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
        let picture = if child.background_alpha != 1.0 || alpha != 1.0 {
            Some(self.acquire_snapshot(size)?)
        } else {
            None
        };
        self.render_child_frame_prepared(
            view,
            PreparedChildFrame {
                child,
                alpha,
                size,
                composition: match picture.as_ref() {
                    Some(picture) => ChildComposition::Picture { picture },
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
    #[allow(clippy::too_many_arguments)]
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
            alpha,
            size,
            composition,
        } = prepared;
        let surface_width = size.width();
        let surface_height = size.height();
        // Backgrounds replace one another inside the child's own picture;
        // text is source-over coverage. Apply lifecycle opacity only once,
        // to the completed premultiplied picture, not overlapping fills.
        let picture = match composition {
            ChildComposition::Picture { picture } => Some(picture),
            ChildComposition::Direct => None,
        };
        if let Some(picture) = picture {
            self.clear_child_picture(picture.view());
        }
        let target = picture.map_or(view, |picture| picture.view());
        self.render_child_frame_picture(
            target,
            child,
            offset_x,
            offset_y,
            clip_in_root,
            glyph_atlas,
            surface_width,
            surface_height,
            cursor_visible,
            corner_radius,
            shadow_enabled,
            shadow_layers,
            shadow_offset,
            shadow_opacity,
            if picture.is_some() { 1.0 } else { alpha },
        );
        // Its overlays go into the picture, so they fade with its text.
        self.render_child_motion_overlays(target, (surface_width, surface_height), child, (offset_x, offset_y), clip_in_root);
        if let Some(picture) = picture {
            self.draw_child_crossfade_quad(
                view,
                picture.bind_group(),
                0.0,
                0.0,
                surface_width as f32 / self.scale_factor,
                surface_height as f32 / self.scale_factor,
                surface_width,
                surface_height,
                alpha,
                None,
            );
        }
    }

    fn clear_child_picture(&self, view: &wgpu::TextureView) {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Child Picture Clear"),
            });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Child Picture Clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.submit_commands([encoder.finish()]);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_child_frame_picture(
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
    ) {
        let logical_w = surface_width as f32 / self.scale_factor;
        let logical_h = surface_height as f32 / self.scale_factor;
        let draw = self.parameters_with_alpha([logical_w, logical_h], alpha);

        let bw = child.border_width;
        let frame_w = child.width;
        let frame_h = child.height;
        let corner_radius = corner_radius.max(child.layer.radius);
        let bg_alpha = child.background_alpha * alpha;
        let Some(scissor) = child_scissor(
            clip_in_root,
            self.scale_factor,
            surface_width,
            surface_height,
        ) else {
            return;
        };

        tracing::debug!(
            "render_child_frame: size={:.0}x{:.0} offset=({:.1},{:.1}) border={:.1} glyphs={}",
            frame_w,
            frame_h,
            offset_x,
            offset_y,
            bw,
            child.len(),
        );

        // A layer's lighting falls outside its rect: a soft shadow below it
        // and its glow around it, clipped only by the surface.
        if child.layer.shadow.is_some() || child.layer.glow.is_some() {
            let mut light: Vec<RoundedRectVertex> = Vec::new();
            if let Some([reach, drop, opacity]) = child.layer.shadow {
                let shade = Color::new(0.0, 0.0, 0.0, opacity * alpha);
                self.add_rounded_rect_styled(&mut light, (offset_x, offset_y + drop, frame_w, frame_h),
                                             corner_radius, &shade, 11, reach);
            }
            if let Some(glow) = child.layer.glow {
                let [reach, opacity] = child.layer.glow_light;
                let glow = Color::new(glow.r, glow.g, glow.b, opacity * alpha);
                self.add_rounded_rect_styled(&mut light, (offset_x, offset_y, frame_w, frame_h),
                                             corner_radius, &glow, 12, reach);
            }
            if let Some(upload) = self.arenas.rounded.upload(&self.device, &self.queue, &light) {
                let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Child Frame Light Encoder"),
                });
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Child Frame Light Pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&self.pipelines.rounded_rect);
                    pass.set_bind_group(0, draw.binding(), &[]);
                    pass.set_vertex_buffer(0, upload.buffer_slice());
                    pass.draw(0..light.len() as u32, 0..1);
                }
                self.submit_commands(std::iter::once(encoder.finish()));
            }
        }

        // Child-frame-specific rendering: shadow + background + border.
        {
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Child Frame Chrome Encoder"),
                });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Child Frame Chrome Pass"),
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
                pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);

                if shadow_enabled && shadow_layers > 0 {
                    let mut shadow_verts: Vec<RectVertex> = Vec::new();
                    let total_w = frame_w;
                    let total_h = frame_h;
                    let sx = offset_x;
                    let sy = offset_y;
                    for layer in (1..=shadow_layers).rev() {
                        let off = layer as f32 * shadow_offset;
                        let layer_alpha = shadow_opacity
                            * (1.0 - (layer - 1) as f32 / shadow_layers as f32)
                            * alpha;
                        let c = Color::new(0.0, 0.0, 0.0, layer_alpha);
                        self.add_rect(&mut shadow_verts, sx + off, sy + total_h, total_w, off, &c);
                        self.add_rect(&mut shadow_verts, sx + total_w, sy + off, off, total_h, &c);
                        self.add_rect(&mut shadow_verts, sx + total_w, sy + total_h, off, off, &c);
                    }
                    if let Some(upload) =
                        self.arenas
                            .rect
                            .upload(&self.device, &self.queue, &shadow_verts)
                    {
                        pass.set_pipeline(&self.pipelines.rect);
                        pass.set_bind_group(0, draw.binding(), &[]);
                        pass.set_vertex_buffer(0, upload.buffer_slice());
                        pass.draw(0..shadow_verts.len() as u32, 0..1);
                    }
                }
            }

            {
                let bg = Color::new(
                    child.background.r,
                    child.background.g,
                    child.background.b,
                    bg_alpha,
                );
                if corner_radius > 0.0 {
                    let mut bg_verts: Vec<RoundedRectVertex> = Vec::new();
                    self.add_rounded_rect(
                        &mut bg_verts,
                        offset_x,
                        offset_y,
                        frame_w,
                        frame_h,
                        0.0,
                        corner_radius,
                        &bg,
                    );
                    if !bg_verts.is_empty() {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("Child Frame BG Pass"),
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
                        pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
                        if let Some(upload) =
                            self.arenas
                                .rounded
                                .upload(&self.device, &self.queue, &bg_verts)
                        {
                            pass.set_pipeline(&self.pipelines.rounded_fill);
                            pass.set_bind_group(0, draw.binding(), &[]);
                            pass.set_vertex_buffer(0, upload.buffer_slice());
                            pass.draw(0..bg_verts.len() as u32, 0..1);
                        }
                    }
                } else {
                    let mut bg_verts: Vec<RectVertex> = Vec::new();
                    self.add_rect(&mut bg_verts, offset_x, offset_y, frame_w, frame_h, &bg);
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Child Frame BG Pass"),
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
                    pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
                    if let Some(upload) =
                        self.arenas
                            .rect
                            .upload(&self.device, &self.queue, &bg_verts)
                    {
                        pass.set_pipeline(&self.pipelines.rect);
                        pass.set_bind_group(0, draw.binding(), &[]);
                        pass.set_vertex_buffer(0, upload.buffer_slice());
                        pass.draw(0..bg_verts.len() as u32, 0..1);
                    }
                }
            }

            if let Some(effective_bw) = rim_width(child, corner_radius) {
                let mut border_verts: Vec<RoundedRectVertex> = Vec::new();
                let bc = if let Some(outline) = child.layer.outline {
                    Color::new(outline.r, outline.g, outline.b, alpha)
                } else if bw > 0.0 {
                    child.border_color
                } else {
                    Color::new(0.5, 0.5, 0.5, 0.3).srgb_to_linear()
                };
                self.add_rounded_rect(
                    &mut border_verts,
                    offset_x,
                    offset_y,
                    frame_w,
                    frame_h,
                    effective_bw,
                    corner_radius,
                    &bc,
                );
                if !border_verts.is_empty() {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Child Frame Border Pass"),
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
                    pass.set_scissor_rect(scissor.0, scissor.1, scissor.2, scissor.3);
                    if let Some(upload) =
                        self.arenas
                            .rounded
                            .upload(&self.device, &self.queue, &border_verts)
                    {
                        pass.set_pipeline(&self.pipelines.rounded_rect);
                        pass.set_bind_group(0, draw.binding(), &[]);
                        pass.set_vertex_buffer(0, upload.buffer_slice());
                        pass.draw(0..border_verts.len() as u32, 0..1);
                    }
                }
            }

            self.submit_commands(std::iter::once(encoder.finish()));
        }

        let content = super::glyph_pass::ChildContent {
            surface: (surface_width, surface_height),
            offset: (offset_x, offset_y),
            alpha,
            scissor: Some(scissor),
            clip: (corner_radius > 0.0).then(|| content_clip(child, (offset_x, offset_y), corner_radius)),
        };
        self.render_child_content(view, child, glyph_atlas, cursor_visible, &content);
    }
}

/// Where CHILD's content draws when its corners are RADIUS round and its
/// origin lands at OFFSET: inside its rim, clear of its corners.
fn content_clip(child: &FrameGlyphBuffer, (x, y): (f32, f32), radius: f32) -> RoundedClip {
    let rim = rim_width(child, radius).unwrap_or(0.0);
    let rect = Rect::new(x + rim, y + rim, child.width - 2.0 * rim, child.height - 2.0 * rim);
    RoundedClip { rect, radius: radius - rim }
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
