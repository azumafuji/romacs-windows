//! Native-content copying is a target-local draw, not an implicit fullscreen operation.
use super::super::layer_media::textured_quad_vertices;
use super::super::{RenderTarget, WgpuRenderer, draw::DrawParameters};

impl WgpuRenderer {
    /// Copy `SRC_BIND_GROUP`'s native content onto TARGET over BACKGROUND.
    pub(in crate::renderer) fn paint_blit(
        &mut self,
        target: RenderTarget<'_>,
        draw: &DrawParameters,
        src_bind_group: &wgpu::BindGroup,
        background: romacs_display_protocol::Color,
    ) {
        let dst_view = target.view;
        let size = target.surface.logical_size();
        let (w, h) = (size.width(), size.height());
        let clear = self.native_clear(background);
        let pipeline = &self.pipelines.native_copy;
        let vertices = textured_quad_vertices(0.0, 0.0, w, h, 0.0, 1.0);

        let upload = self.arenas.image.upload(&self.device, &self.queue, &vertices);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Blit Encoder"),
            });

        {
            let mut render_pass = super::color_pass(
                &mut encoder,
                dst_view,
                "Blit Pass",
                wgpu::LoadOp::Clear(clear),
                None,
            );
            if let Some(ref upload) = upload {
                render_pass.set_pipeline(pipeline);
                render_pass.set_bind_group(0, draw.binding(), &[]);
                render_pass.set_bind_group(1, src_bind_group, &[]);
                render_pass.set_vertex_buffer(0, upload.buffer_slice());
                render_pass.draw(0..6, 0..1);
            }
        }

        self.submit_commands(std::iter::once(encoder.finish()));
    }

    /// BG as the clear colour of a native sRGB target, which stores
    /// encoded-premultiplied RGB. Clears are supplied in linear space before
    /// attachment encoding, so perform the same encode -> multiply -> decode
    /// as `fs_native`.
    fn native_clear(&self, bg: romacs_display_protocol::Color) -> wgpu::Color {
        let straight = if self.surface_format.is_srgb() {
            bg.linear_to_srgb()
        } else {
            bg
        };
        let premultiplied =
            romacs_display_protocol::Color::new(straight.r * bg.a, straight.g * bg.a, straight.b * bg.a, bg.a);
        let clear = if self.surface_format.is_srgb() {
            premultiplied.srgb_to_linear()
        } else {
            premultiplied
        };
        wgpu::Color {
            r: f64::from(clear.r),
            g: f64::from(clear.g),
            b: f64::from(clear.b),
            a: f64::from(clear.a),
        }
    }
}
