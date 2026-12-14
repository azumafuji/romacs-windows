//! The frame and model journeys draw onto the same size BGRA targets.

use romacs_display_protocol::{
    DeviceScale, FrameGlyphBuffer, GeometrySize, LogicalPixels, PresentMapping, PresentationExtent,
    SurfaceState, px,
};
use romacs_renderer_wgpu::WgpuRenderer;
use std::time::Duration;

pub const W: u32 = 96;
pub const H: u32 = 64;

pub fn blank_frame() -> FrameGlyphBuffer {
    FrameGlyphBuffer::with_size(px::of(W), px::of(H))
}

pub fn mapping_for(frame: &FrameGlyphBuffer, width: u32, height: u32) -> PresentMapping {
    mapping_for_scale(frame, width, height, 1.0)
}

pub fn mapping_for_scale(frame: &FrameGlyphBuffer, width: u32, height: u32, scale: f32) -> PresentMapping {
    let SurfaceState::Drawable(surface) =
        SurfaceState::from_device_size(width, height, DeviceScale::new(scale).unwrap()).unwrap()
    else {
        unreachable!("offscreen targets are drawable")
    };
    PresentMapping::top_left_clip(
        surface,
        PresentationExtent::new(
            frame.presentation_id,
            GeometrySize::<LogicalPixels>::from_px(frame.width, frame.height).unwrap(),
        ),
    )
}

pub fn render_target(
    r: &WgpuRenderer,
    label: &str,
    format: wgpu::TextureFormat,
    extra_usage: wgpu::TextureUsages,
) -> (wgpu::Texture, wgpu::TextureView) {
    let target = r.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | extra_usage,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    (target, view)
}

pub fn read_bgra(r: &WgpuRenderer, texture: &wgpu::Texture, timeout: Duration) -> Vec<u8> {
    assert_eq!((texture.width(), texture.height()), (W, H));
    romacs_renderer_wgpu::gpu_policy::test_gpu::read_texture(r.device(), r.queue(), texture, timeout)
}

/// One pixel as (r, g, b, a). The target is BGRA, so swizzle on read.
pub fn px(buf: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [buf[i + 2], buf[i + 1], buf[i], buf[i + 3]]
}
