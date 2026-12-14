//! How a GPU blends an overlay's fills, read back from a real target.

use super::*;

/// The texture SIZE pixels wide, of the renderer's colour format, cleared
/// to black, as an attachment.
fn black_target(renderer: &WgpuRenderer, size: (u32, u32)) -> wgpu::Texture {
    let texture = renderer.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("motion test target"),
        size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = renderer.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("motion test clear"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
        })],
        ..wgpu::RenderPassDescriptor::default()
    });
    renderer.queue.submit(Some(encoder.finish()));
    texture
}

/// The BGRA bytes of TEXTURE's pixel at (X, Y), its rows 256 bytes long.
fn pixel(renderer: &WgpuRenderer, texture: &wgpu::Texture, (x, y): (u32, u32)) -> [u8; 4] {
    assert_eq!(texture.width() * 4, 256, "one aligned row");
    let bytes = crate::gpu_policy::test_gpu::read_texture(
        renderer.device(), renderer.queue(), texture, std::time::Duration::from_secs(10),
    );
    let at = (y * 256 + x * 4) as usize;
    [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
}

/// A flash's wash applies its opacity once: white at 0.30 over black is
/// linear 0.30, sRGB 149, not 0.09 (sRGB 84) as a straight-alpha blend of
/// the shader's premultiplied colour gave.
#[test]
fn a_flash_blends_its_opacity_once() {
    let mut renderer = crate::gpu_policy::test_gpu::renderer(64, 16).expect("GPU required");
    let target = black_target(&renderer, (64, 16));
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let flash = TextAnimationKind::Flash { epoch: 1, colour: [255; 3], duration_ms: 240 };
    let wash = MotionOverlay { kind: flash, rect: Rect::new(0.0, 0.0, 64.0, 16.0), clip: None, row_height: 16.0, moved: 0.0, still: false };
    renderer.render_motion_overlays(&view, (64, 16), &[wash], ((0.0, 0.0), None, 1.0));
    let [b, g, r, _] = pixel(&renderer, &target, (32, 8));
    let expected = 149;
    for channel in [r, g, b] {
        assert!(channel.abs_diff(expected) <= 6, "a single 0.30 wash of white: {r} {g} {b}, expected about {expected}");
    }
}

/// A floating pill's fill applies its edge's coverage once: white half
/// covering a pixel over black is linear 0.50, sRGB 188, not 0.25 (sRGB
/// 137) as a straight-alpha blend of the shader's premultiplied fill gave;
/// its halo, a black shadow, leaves black as it is.
#[test]
fn an_opaque_pills_edge_blends_its_coverage_once() {
    let mut renderer = crate::gpu_policy::test_gpu::renderer(64, 16).expect("GPU required");
    let target = black_target(&renderer, (64, 16));
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let pill = romacs_display_protocol::RoundedFill { bounds: Rect::new(10.5, 2.0, 40.0, 12.0), radius: 0.0, color: Color::WHITE, border: None, opaque: true };
    let opaque = crate::WgpuRenderer::add_rounded_fills(&mut vec![], &[pill], (0.0, 0.0));
    let draw = renderer.parameters_with_alpha([64.0, 16.0], 1.0);
    let mut encoder = renderer.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("opaque pill test"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view, resolve_target: None, depth_slice: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            ..wgpu::RenderPassDescriptor::default()
        });
        let pipelines = (&*renderer.pipelines.rounded_fill, &*renderer.pipelines.rounded_rect);
        opaque.draw(&mut pass, pipelines, Some(draw.binding()), (&*renderer.device, &*renderer.queue, &mut renderer.arenas.rounded));
    }
    renderer.queue.submit(Some(encoder.finish()));
    let [b, g, r, _] = pixel(&renderer, &target, (10, 8));
    for channel in [r, g, b] {
        assert!(channel.abs_diff(188) <= 6, "half a pixel of white once: {r} {g} {b}, expected about 188");
    }
    assert_eq!(pixel(&renderer, &target, (30, 8))[..3], [255; 3], "inside: white");
    assert_eq!(pixel(&renderer, &target, (5, 8))[..3], [0; 3], "outside: black");
}
