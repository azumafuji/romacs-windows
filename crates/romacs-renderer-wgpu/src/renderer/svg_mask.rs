//! The Romacs mark as a GPU mask: its outline (`romacs_logo::status_icon_path`)
//! rasterized once per device size into a small white mask that any colour
//! tints, the glitch drawing that splits and shifts it, and the pass that
//! draws it over a target.  The busy mark (`busy_logo.rs`) and the text
//! animations' mark (motion.rs) both draw through here: one mask cache, one
//! pipeline.

use romacs_display_protocol::px;
use super::WgpuRenderer;
use super::layer_media::textured_quad_vertices;
use super::scissor::SurfaceScissor;
use crate::vertex::{GlyphVertex, RectVertex, RoundedRectVertex};
use kurbo::Shape as _;
use romacs_display_protocol::{Color, ImageBackgroundPolicy, ImageColorContext, Rect};
use std::sync::OnceLock;

/// Masks kept, each one device size, least recently used dropped first.
pub(super) const MASK_SLOTS: usize = 8;
/// The largest mask edge rasterized, in device pixels.
pub(super) const MAX_TEXTURE_EDGE: u16 = 256;

pub(super) struct Outline {
    path: &'static str,
    bounds: kurbo::Rect,
}

pub(super) fn outline() -> Option<&'static Outline> {
    static OUTLINE: OnceLock<Option<Outline>> = OnceLock::new();
    OUTLINE
        .get_or_init(|| {
            let path = romacs_logo::status_icon_path()?;
            let bounds = kurbo::BezPath::from_svg(path).ok()?.bounding_box();
            (bounds.width() > 0.0 && bounds.height() > 0.0).then_some(Outline { path, bounds })
        })
        .as_ref()
}

impl Outline {
    /// Its width over its height.
    pub(super) fn aspect(&self) -> f32 {
        px::narrow(self.bounds.width() / self.bounds.height())
    }

    /// Its device extent HEIGHT pixels tall.
    pub(super) fn extent_for(&self, height: f32) -> (u32, u32) {
        let height = height.round().max(1.0);
        let width = (height * self.aspect()).round();
        (px::extent(width.max(1.0)), px::extent(height))
    }

    fn svg(&self, (width, height): (u32, u32)) -> String {
        let b = self.bounds;
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{} {} {} {}" preserveAspectRatio="none"><path fill="white" d="{}"/></svg>"#,
            b.x0,
            b.y0,
            b.width(),
            b.height(),
            self.path,
        )
    }
}

/// One mask of one device extent. Every theme tints the same mask.
pub(super) struct MarkMask {
    size: (u32, u32),
    binding: wgpu::BindGroup,
}

/// INK mixed with OTHER, a glitch's split channel.
fn tint(ink: Color, other: Color) -> [f32; 4] {
    let mix = |accent: f32, split: f32| 0.55 * accent + 0.45 * split;
    [mix(ink.r, other.r), mix(ink.g, other.g), mix(ink.b, other.b), 0.78]
}

/// The rows TOP to END of the mask over MARK, moved SHIFT across, in INK.
pub(super) fn tile(mark: Rect, top: f32, end: f32, shift: f32, ink: [f32; 4]) -> [GlyphVertex; 6] {
    textured_quad_vertices(mark.x + shift, mark.y + top, mark.width, end - top, top / mark.height, end / mark.height)
        .map(|mut vertex| {
            vertex.color = ink;
            vertex
        })
}

/// The mark over MARK in INK, whole, or during a GLITCH burst split into
/// chromatic copies with two scanline bands shifted, from its seed.
pub(super) fn mark_vertices(mark: Rect, ink: Color, glitch: Option<u64>) -> Vec<GlyphVertex> {
    let accent = [ink.r, ink.g, ink.b, ink.a];
    let Some(seed) = glitch else {
        return tile(mark, 0.0, mark.height, 0.0, accent).into();
    };
    let random = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let offset = if random & (1 << 61) == 0 { 1.0 } else { 2.0 };
    let mut vertices = Vec::with_capacity(9 * 6);
    vertices.extend(tile(mark, 0.0, mark.height, -offset, tint(ink, Color::rgb(1.0, 0.0, 0.0))));
    vertices.extend(tile(mark, 0.0, mark.height, offset, tint(ink, Color::rgb(0.0, 1.0, 1.0))));
    let section = (mark.height / 2.0).floor();
    let mut row = 0.0;
    for band in 0u8..2 {
        let bits = (random >> (band * 13)).to_le_bytes()[0];
        let top = f32::from(band) * section + 1.0 + f32::from(bits & 3);
        let end = (top + 1.0 + f32::from((bits >> 3) & 1)).min(mark.height);
        if top <= row || top >= end {
            continue;
        }
        let shift = (3.0 + f32::from((bits >> 5) & 1)) * if bits & 16 == 0 { -1.0 } else { 1.0 };
        vertices.extend(tile(mark, row, top, 0.0, accent));
        vertices.extend(tile(mark, top, end, shift, accent));
        row = end;
    }
    if row < mark.height {
        vertices.extend(tile(mark, row, mark.height, 0.0, accent));
    }
    vertices
}

/// What one mask pass draws, in device pixels: rounded fills (no border),
/// then plain rects, then the mask's quads.  The fills' shader puts out
/// premultiplied colour, so they blend premultiplied (`rounded_fill`):
/// their alpha applies once.
#[derive(Default)]
pub(super) struct MaskLayers {
    pub(super) rounded: Vec<RoundedRectVertex>,
    pub(super) rects: Vec<RectVertex>,
    pub(super) mark: Vec<GlyphVertex>,
}

impl WgpuRenderer {
    /// The mask SIZE device pixels in extent, from the cache or rasterized
    /// now; None past `MAX_TEXTURE_EDGE` or where the outline fails.
    pub(super) fn mark_mask(&mut self, size: (u32, u32)) -> Option<wgpu::BindGroup> {
        if size.0.max(size.1) > u32::from(MAX_TEXTURE_EDGE) || size.0 == 0 || size.1 == 0 {
            return None;
        }
        let masks = &mut self.caches.mark_masks;
        if let Some(index) = masks.iter().position(|mask| mask.size == size) {
            let mask = masks.remove(index)?;
            let binding = mask.binding.clone();
            masks.push_front(mask);
            return Some(binding);
        }
        let colors = ImageColorContext::default().with_background_policy(ImageBackgroundPolicy::Transparent);
        let pixels = romacs_imaging::svg::decode(
            outline()?.svg(size).as_bytes(),
            romacs_display_protocol::ImageSizeSpec::default(),
            romacs_display_protocol::ImageRotation::None,
            romacs_display_protocol::ImageRealization::default(),
            colors,
            crate::svg::SvgResourceContext::Isolated,
        )?;
        let binding = self.upload_mark_mask(size, &pixels.rgba);
        let masks = &mut self.caches.mark_masks;
        if masks.len() == MASK_SLOTS {
            masks.pop_back();
        }
        masks.push_front(MarkMask { size, binding: binding.clone() });
        Some(binding)
    }

    fn upload_mark_mask(&self, (width, height): (u32, u32), pixels: &[u8]) -> wgpu::BindGroup {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Mark mask"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            texture.size(),
        );
        self.create_texture_bind_group(&texture.create_view(&wgpu::TextureViewDescriptor::default()))
    }

    /// Draw LAYERS over VIEW, SCREEN device pixels, at ALPHA, cut to
    /// SCISSOR when given, the mark's quads sampling MASK.
    pub(super) fn draw_mask_layers(
        &mut self,
        view: &wgpu::TextureView,
        (screen, alpha): ([f32; 2], f32),
        layers: &MaskLayers,
        mask: Option<&wgpu::BindGroup>,
        scissor: Option<SurfaceScissor>,
    ) {
        let draw = self.parameters_with_alpha(screen, alpha);
        let quads = mask.and_then(|mask| Some((self.arenas.image.upload(&self.device, &self.queue, &layers.mark)?, mask)));
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Mark Mask Encoder") });
        {
            let mut pass = super::paint::color_pass(&mut encoder, view, "Mark Mask Pass", wgpu::LoadOp::Load, None);
            if let Some(s) = scissor {
                s.apply(&mut pass);
            }
            pass.set_bind_group(0, draw.binding(), &[]);
            if let Some(upload) = self.arenas.rounded.upload(&self.device, &self.queue, &layers.rounded) {
                pass.set_pipeline(&self.pipelines.rounded_fill);
                pass.set_vertex_buffer(0, upload.buffer_slice());
                pass.draw(0..crate::vertex::draw_count(&layers.rounded), 0..1);
            }
            let rect = wgpu::RenderPipeline::clone(&self.pipelines.rect);
            self.draw_rect_vertex_layer(&mut pass, &rect, &layers.rects);
            if let Some((upload, mask)) = quads {
                pass.set_pipeline(&self.pipelines.image);
                pass.set_bind_group(1, mask, &[]);
                pass.set_vertex_buffer(0, upload.buffer_slice());
                pass.draw(0..crate::vertex::draw_count(&layers.mark), 0..1);
            }
        }
        self.submit_commands(Some(encoder.finish()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_masks_are_shared_bounded_and_outside_the_image_cache() {
        let mut renderer = crate::gpu_policy::test_gpu::renderer(96, 64).expect("GPU required");
        let extent = |height: f32| outline().unwrap().extent_for(height);
        let usage = renderer.caches.image.texture_bytes();
        let first = renderer.mark_mask(extent(24.0)).unwrap();
        assert_eq!(renderer.mark_mask(extent(24.0)).unwrap(), first);
        let second = renderer.mark_mask(extent(30.0)).unwrap();
        assert_ne!(first, second);
        assert_eq!(renderer.mark_mask(extent(30.0)).unwrap(), second);
        assert_eq!(renderer.mark_mask(extent(24.0)).unwrap(), first);
        for k in (0u16..).take(MASK_SLOTS) {
            renderer.mark_mask(extent(40.0 + f32::from(k))).unwrap();
        }
        assert_eq!(renderer.caches.mark_masks.len(), MASK_SLOTS);
        assert_ne!(renderer.mark_mask(extent(30.0)).unwrap(), second, "the least recent went");
        assert_eq!(renderer.caches.image.texture_bytes(), usage);
        assert!(renderer.mark_mask((u32::from(MAX_TEXTURE_EDGE) + 1, 10)).is_none());
    }
}
