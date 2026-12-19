//! Surfaces whose pixels another thread copies in: a browser page's.
//!
//! The writer owns the texture and copies each frame into it in place, on
//! the renderer's device and queue; the renderer composites it wherever a
//! `(surface :id ID)` asks. Queue order keeps a copy from tearing a frame
//! that samples the texture.

use super::WgpuRenderer;
use crate::shader_surface_cache::ShaderSurfaceCache;

/// A texture of DEVICE for an external surface WIDTH × HEIGHT in FORMAT,
/// copied into, sampled, and read back (diagnostics, tests). Sized by the page's viewport, at most the
/// device's largest texture edge.
#[must_use]
pub fn texture(device: &wgpu::Device, (width, height): (u32, u32), format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Romacs external surface"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

impl WgpuRenderer {
    /// Show TEXTURE (from [`texture`], on this renderer's device) as surface
    /// ID, replacing what ID showed. Its colour is premultiplied, as a
    /// browser composites, and unless a glyph asks another `:fit` its
    /// pixels draw 1:1 from the glyph's top-left: a page still painting at
    /// its last size shows cropped or short while it repaints, not stretched.
    ///
    /// # Errors
    /// The device refused the surface's bind group; ID keeps what it showed.
    pub fn install_external_surface(&mut self, id: u32, texture: wgpu::Texture) -> Result<(), String> {
        let size = (texture.width(), texture.height());
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let prepared = ShaderSurfaceCache::prepare_rendered(
            &self.device,
            self.caches.image.bind_group_layout(),
            self.caches.image.sampler(),
            texture,
            view,
            size,
            size,
        )?;
        self.caches.surface.install_prepared(id, prepared.premultiplied().fit(romacs_display_protocol::SurfaceFit::Native));
        Ok(())
    }

    /// Surface ID's texture was copied into again: what composited it is
    /// stale ([`Self::surface_revision`]).
    pub fn external_surface_written(&mut self, id: u32) {
        if self.caches.surface.get(id).is_some() {
            self.caches.surface.note_written(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use romacs_display_protocol::SurfaceId;
    use romacs_display_protocol::frame_glyphs::{FrameGlyph, FrameGlyphBuffer};
    use romacs_display_protocol::types::Rect;

    use crate::gpu_policy::test_gpu;

    /// A page's surface draws its texture 1:1 from the glyph's top-left,
    /// short of a larger glyph, clipped in the glyph's space and only then
    /// moved to the child frame's origin.
    #[test]
    fn a_page_surface_draws_one_to_one_clipped_then_offset() {
        let Ok(mut renderer) = test_gpu::renderer(64, 64) else {
            println!("skipped: no GPU");
            return;
        };
        let texture = super::texture(&renderer.device, (8, 8), wgpu::TextureFormat::Bgra8UnormSrgb);
        renderer.install_external_surface(7, texture).expect("installed");
        let mut frame = FrameGlyphBuffer::with_size(64.0, 64.0);
        let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        frame_b.add_surface((SurfaceId::new(7), romacs_display_protocol::SurfacePresentation::default()), (2.0, 3.0, frame_b.slot_row(3.0)), (20.0, 20.0), romacs_display_protocol::FaceId::new(0));
        frame.edit_glyphs(|glyph| if let FrameGlyph::Surface { clip_rect, .. } = glyph {
            *clip_rect = Some(Rect { x: 4.0, y: 0.0, width: 100.0, height: 100.0 });
        });
        let quads = super::super::layer_media::surface_quads(&mut renderer.caches.surface, &frame, (100.0, 200.0), 1.0);
        let [quad] = quads.vertices.as_slice() else { panic!("one quad, got {}", quads.vertices.len()) };
        assert_eq!(quads.keys.len(), 1);
        let (top_left, bottom_right) = (quad[0], quad[2]);
        assert_eq!((top_left.position, top_left.tex_coords), ([104.0, 203.0], [0.25, 0.0]));
        assert_eq!((bottom_right.position, bottom_right.tex_coords), ([110.0, 211.0], [1.0, 1.0]));
    }

    /// A glyph's `:fit contain` letterboxes a page whatever its native
    /// default, and its `:filter nearest` samples through a nearest group,
    /// made once and dropped with the view it samples.
    #[test]
    fn a_glyph_fit_and_filter_place_and_sample_the_surface() {
        use romacs_display_protocol::{SurfaceFilter, SurfaceFit, SurfacePresentation};
        let Ok(mut renderer) = test_gpu::renderer(64, 64) else {
            println!("skipped: no GPU");
            return;
        };
        let texture = super::texture(&renderer.device, (16, 8), wgpu::TextureFormat::Bgra8UnormSrgb);
        renderer.install_external_surface(7, texture).expect("installed");
        assert_eq!(renderer.surface_geometry(7), Some((SurfaceFit::Native, (16, 8))));
        let presentation = SurfacePresentation { fit: SurfaceFit::Contain, aspect: None, filter: SurfaceFilter::Nearest };
        let mut frame = FrameGlyphBuffer::with_size(64.0, 64.0);
        let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
        frame_b.add_surface((SurfaceId::new(7), presentation), (0.0, 0.0, frame_b.slot_row(0.0)), (20.0, 20.0), romacs_display_protocol::FaceId::new(0));
        let quads = super::super::layer_media::surface_quads(&mut renderer.caches.surface, &frame, (0.0, 0.0), 1.0);
        let [quad] = quads.vertices.as_slice() else { panic!("one quad, got {}", quads.vertices.len()) };
        assert_eq!(quads.keys, [(7, SurfaceFilter::Nearest)]);
        assert_eq!((quad[0].position, quad[0].tex_coords), ([0.0, 5.0], [0.0, 0.0]));
        assert_eq!((quad[2].position, quad[2].tex_coords), ([20.0, 15.0], [1.0, 1.0]));
        let distinct = |r: &super::WgpuRenderer| {
            let cached = r.caches.surface.get(7).expect("held");
            !std::ptr::eq(cached.bind_group_for(SurfaceFilter::Nearest), cached.bind_group_for(SurfaceFilter::Linear))
        };
        assert!(!distinct(&renderer), "linear until a glyph asks");
        let (layout, sampler) = (renderer.caches.image.bind_group_layout().clone(), renderer.caches.image.nearest_sampler().clone());
        renderer.caches.surface.ensure_nearest(7, &renderer.device, &layout, &sampler);
        assert!(distinct(&renderer));
    }

    /// An install, a write and a free each give the surface a new revision
    /// and name it written; a write to a surface the renderer lacks does
    /// neither.
    #[test]
    fn each_install_write_and_free_of_a_surface_is_a_new_revision() {
        let Ok(mut renderer) = test_gpu::renderer(64, 64) else {
            println!("skipped: no GPU");
            return;
        };
        let texture = super::texture(&renderer.device, (8, 8), wgpu::TextureFormat::Bgra8UnormSrgb);
        renderer.install_external_surface(7, texture).expect("installed");
        let installed = renderer.surface_revision(7).expect("a revision");
        assert_eq!(renderer.take_written_surfaces(), [7].into());
        renderer.external_surface_written(7);
        let painted = renderer.surface_revision(7).expect("a revision");
        assert!(painted > installed);
        assert_eq!(renderer.take_written_surfaces(), [7].into());
        renderer.external_surface_written(8);
        assert!(renderer.surface_revision(8).is_none() && renderer.take_written_surfaces().is_empty());
        renderer.free_surface(7);
        assert!(renderer.surface_revision(7).is_none());
        assert_eq!(renderer.take_written_surfaces(), [7].into());
    }
}
