//! Real GPU regression through the runtime child-resize composition branch.

#[path = "native_boundary_test.rs"]
mod native_boundary;
#[path = "pane_size_boundary_test.rs"]
mod pane_size_boundary;
#[path = "frame_submission_test.rs"]
mod frame_submission;
#[path = "root_rows_reset_test.rs"]
mod root_rows_reset;
#[path = "window_switch_test.rs"]
mod window_switch;
#[path = "busy_logo_test.rs"]
mod busy_logo;
#[path = "motion_overlays_test.rs"]
mod motion_overlays;

use romacs_display_protocol::{DisplayFrameId, px};
use crate::thread_comm::FrameOpacityState;
use super::super::composition_targets::prepare_child_targets;

fn target(renderer: &WgpuRenderer) -> wgpu::Texture {
    renderer.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("runtime opacity regression target"),
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}
fn draw_root(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    view: &wgpu::TextureView,
    root: &FrameGlyphBuffer,
) {
    renderer.render_frame_glyphs(
        view,
        root,
        render.compositor.glyph_atlas.as_mut().unwrap(),
        mapping(root, W, H),
        false,
    );
}
fn pane_frame() -> FrameGlyphBuffer {
    let mut root = picture(42, 0, px::of(W));
    root.height = px::of(H);
    crate::render_thread::place_frame(
        &mut root,
        DisplayFrameId::new(42),
        DisplayFrameId::new(0),
        0.0,
        0.0,
        0,
        0.0,
        Color::BLACK,
        1.0,
    );
    root
}

/// The opaque blue sibling stays above the green child through opacity changes.
fn overlapping_children(render: &mut GuiFrameRenderState) -> (FrameGlyphBuffer, FrameGlyphBuffer) {
    let child = picture(43, 42, 64.0);
    assert!(render.compositor.child_frames.update_frame(child.clone()));
    // A topmost opaque sibling must remain in its original geometry and z-order.
    let mut sibling = picture(44, 42, 16.0);
    sibling.background = Color::BLUE;
    crate::render_thread::place_frame(
        &mut sibling,
        DisplayFrameId::new(44),
        DisplayFrameId::new(42),
        56.0,
        8.0,
        2,
        0.0,
        Color::BLACK,
        1.0,
    );
    assert!(render.compositor.child_frames.update_frame(sibling.clone()));
    (child, sibling)
}

fn draw_root_with_children(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    view: &wgpu::TextureView,
    root: &FrameGlyphBuffer,
) {
    let style = ChildFrameStyle {
        corner_radius: 0.0,
        shadow_enabled: false,
        shadow_layers: 0,
        shadow_offset: 0.0,
        shadow_opacity: 0.0,
    };
    draw_root(renderer, render, view, root);
    render_frame_content_overlays(renderer, (W, H), render, view, root, false, &style).unwrap();
}

fn check_highlight_under_pressure(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    controls: &mut FrameOpacityState,
    view: &wgpu::TextureView,
    root: &FrameGlyphBuffer,
    child: &FrameGlyphBuffer,
    sibling: &FrameGlyphBuffer,
) {
    let current_frame = render.compositor.current_frame.clone();
    let placement = render.compositor.child_frames.frames[&43].frame.frame_placement;
    let size = SnapshotSize::new(W, H).unwrap();
    let target = view.texture();
    // The same accepted policy and payload survive loss and regain of effective
    // highlight. Neither a replacement scene nor releasing pressure may help.
    for focused in [true, false, true] {
        controls.focus(42, focused);
        render.apply_frame_opacity(controls);
        let applied = render.compositor.child_frames.frames[&43].applied_frame_alpha;
        let expected: f32 = if focused { 1.0 } else { 0.5 };
        assert_eq!(applied.to_bits(), expected.to_bits());
        let before = pixels(renderer, target);
        let admission = prepare_child_targets(renderer, render, size);
        assert_eq!(render.compositor.current_frame, current_frame);
        assert_eq!(render.compositor.child_frames.frames[&43].frame, *child);
        assert_eq!(render.compositor.child_frames.frames[&44].frame, *sibling);
        assert_eq!(
            render.compositor.child_frames.frames[&43]
                .frame
                .frame_placement,
            placement
        );
        if !focused {
            assert!(matches!(
                admission,
                Err(super::super::surface::FrameRenderFailure::WindowNotReady)
            ));
            assert!(render.child_opacity_src.is_none());
            assert_eq!(pixels(renderer, target), before);
            continue;
        }
        let picture = admission
            .expect("currently opaque mixed-policy child needs no picture under held pressure");
        assert!(picture.is_none());
        draw_root_with_children(renderer, render, view, root);
        let data = pixels(renderer, target);
        assert_eq!(px(&data, 48, 40), [0, 255, 0, 255]);
        assert_eq!(
            px(&data, 60, 40),
            [0, 0, 255, 255],
            "topmost sibling remains on top"
        );
        assert_eq!(
            px(&data, 2, 60),
            [0; 4],
            "outside children remains untouched"
        );
    }
}

#[test]
fn mixed_policy_child_admission_tracks_applied_highlight_under_held_pressure() {
    if !in_gpu_budget_child(
        "render_thread::render_pass::scene::tests::mixed_policy_child_admission_tracks_applied_highlight_under_held_pressure",
    ) {
        return;
    }
    let mut renderer =
        romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for applied-alpha admission");
    let origin = observe_platform_now();
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = pane_frame();
    root.background_alpha = 0.0;
    render.set_current_frame(Some(root.clone()));
    let (child, sibling) = overlapping_children(&mut render);
    let mut controls = FrameOpacityState::default();
    controls.accept(42, [1.0; 2], 0.0);
    controls.accept(43, [1.0, 0.5], 0.0);
    controls.set_redirects(vec![(42, Some(43))]);
    controls.focus(42, true);
    render.apply_frame_opacity(&controls);
    let target = target(&renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let pressure = renderer
        .acquire_snapshot(SnapshotSize::new(512, 506).unwrap())
        .unwrap();
    let size = SnapshotSize::new(W, H).unwrap();
    renderer.set_frame_sample(FrameSample::new(
        origin.plus(Duration::from_millis(500)),
        Duration::ZERO,
    ));
    check_highlight_under_pressure(
        &mut renderer, &mut render, &mut controls, &view, &root, &child, &sibling,
    );
    // Nil carries no fractional policy, yet must retain the actually applied .5.
    controls.focus(42, false);
    controls.accept(43, [-1.0; 2], 0.0);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.compositor.child_frames.frames[&43].applied_frame_alpha.to_bits(), 0.5_f32.to_bits());
    assert!(matches!(
        prepare_child_targets(&mut renderer, &mut render, size),
        Err(super::super::surface::FrameRenderFailure::WindowNotReady)
    ));
    // Current fractional background remains mandatory with whole-frame alpha1.
    controls.accept(43, [1.0; 2], 0.0);
    render.apply_frame_opacity(&controls);
    render
        .compositor
        .child_frames
        .frames
        .get_mut(&43)
        .unwrap()
        .frame
        .background_alpha = 0.5;
    assert_eq!(render.compositor.child_frames.frames[&43].applied_frame_alpha.to_bits(), 1.0_f32.to_bits());
    assert!(matches!(
        prepare_child_targets(&mut renderer, &mut render, size),
        Err(super::super::surface::FrameRenderFailure::WindowNotReady)
    ));
    drop(pressure);
    let picture =
        prepare_child_targets(&mut renderer, &mut render, size)
            .unwrap();
    assert!(picture.is_some());
    render.child_opacity_src = picture;
    draw_root_with_children(&mut renderer, &mut render, &view, &root);
    let data = pixels(&renderer, &target);
    assert!((127..=129).contains(&px(&data, 48, 40)[3]));
    assert_eq!(px(&data, 60, 40), [0, 0, 255, 255]);
}

use super::*;

/// A layer shows its whole glow on the frame it arrives on: a later frame
/// draws the same pixels, and the first asks for no further frame.
#[test]
fn a_layer_shows_its_full_glow_on_its_first_frame_and_asks_for_no_more() {
    let mut renderer =
        romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for layer glow regression");
    let origin = observe_platform_now();
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = FrameGlyphBuffer::with_size(px::of(W), px::of(H));
    crate::render_thread::place_frame(
        &mut root,
        DisplayFrameId::new(42),
        DisplayFrameId::new(0),
        0.0,
        0.0,
        0,
        0.0,
        Color::BLACK,
        1.0,
    );
    render.set_current_frame(Some(root.clone()));
    let mut layer = picture(43, 42, 64.0);
    layer.layer.glow = Some(Color::from_pixel(0xd4_8a_20));
    layer.layer.glow_light = [6.0, 1.0];
    assert!(render.update_child_frame(layer));
    let target = target(&renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut frame_at = |millis: u64, render: &mut GuiFrameRenderState| {
        renderer.set_frame_sample(FrameSample::new(origin.plus(Duration::from_millis(millis)), Duration::ZERO));
        render.compositor.dirty = false;
        draw_root_with_children(&mut renderer, render, &view, &root);
        pixels(&renderer, &target)
    };
    let first = frame_at(0, &mut render);
    assert!(!render.compositor.dirty, "the first frame asks for no further frame");
    let glow = px(&first, 5, 30);
    assert_ne!(glow, [0, 0, 0, 255], "the glow shows beside the layer on its first frame");
    assert_eq!(frame_at(1000, &mut render), first, "a later frame draws the same glow");
}

use super::super::tests::in_gpu_budget_child;
use romacs_display_protocol::frame_time::{FrameSample, observe_platform_now};
use romacs_display_protocol::{
    Color, DeviceScale, DisplayWindowId, FaceId, FrameGlyphBuffer, GeometrySize, GlyphRowRole,
    LogicalPixels, PresentMapping, PresentationExtent, SurfaceState,
};
use romacs_renderer_wgpu::SnapshotSize;
use std::time::Duration;
const W: u32 = 96;
const H: u32 = 64;
fn mapping(frame: &FrameGlyphBuffer, w: u32, h: u32) -> PresentMapping {
    let SurfaceState::Drawable(surface) =
        SurfaceState::from_device_size(w, h, DeviceScale::new(1.0).unwrap()).unwrap()
    else {
        unreachable!()
    };
    PresentMapping::top_left_clip(
        surface,
        PresentationExtent::new(
            frame.presentation_id,
            GeometrySize::<LogicalPixels>::from_px(frame.width, frame.height).unwrap(),
        ),
    )
}
fn picture(id: u64, parent: u64, width: f32) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(width, 48.0);
    crate::render_thread::place_frame(
        &mut frame,
        DisplayFrameId::new(id),
        DisplayFrameId::new(parent),
        8.0,
        8.0,
        1,
        0.0,
        Color::BLACK,
        1.0,
    );
    frame.background = Color::GREEN;
    frame.set_face_with_font(
        FaceId::new(1),
        Color::WHITE,
        Some(Color::GREEN),
        "monospace",
        400,
        false,
        14.0,
        0,
        None,
        0,
        None,
        0,
        None,
    );
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_stretch((12.0, 12.0, frame_b.slot_row(12.0)), (16.0, 16.0), Color::GREEN, FaceId::new(1), romacs_display_protocol::frame_glyphs::StretchLook::default());
    frame
}
fn pixels(renderer: &WgpuRenderer, target: &wgpu::Texture) -> Vec<u8> {
    let padded = (W * 4).div_ceil(256) * 256;
    let buffer = renderer.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("runtime resize readback"),
        size: u64::from(padded * H),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = renderer
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(H),
            },
        },
        wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
    );
    renderer.queue().submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    renderer
        .device()
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(3)),
        })
        .unwrap();
    let data = slice.get_mapped_range().unwrap();
    let mut result = Vec::new();
    for row in 0..H {
        result.extend_from_slice(&data[(row * padded) as usize..(row * padded + W * 4) as usize]);
    }
    result
}
fn px(data: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [data[i + 2], data[i + 1], data[i], data[i + 3]]
}
#[test]
fn missing_child_scratch_returns_retry_without_drawing_and_recovers() {
    let mut renderer =
        romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for preparation regression");
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = pane_frame();
    root.background = Color::BLUE;
    render.set_current_frame(Some(root.clone()));
    let mut child = picture(43, 42, 40.0);
    child.background_alpha = 0.5;
    assert!(render.compositor.child_frames.update_frame(child));
    let texture = target(&renderer);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    draw_root(&mut renderer, &mut render, &view, &root);
    let before = pixels(&renderer, &texture);
    let style = crate::render_thread::state::CHILD_FRAME_STYLE;
    assert!(matches!(
        render_frame_content_overlays(
            &mut renderer,
            (W, H),
            &mut render,
            &view,
            &root,
            false,
            &style
        ),
        Err(super::super::surface::FrameRenderFailure::WindowNotReady)
    ));
    assert_eq!(pixels(&renderer, &texture), before);
    render.child_opacity_src =
        prepare_child_targets(
            &mut renderer,
            &mut render,
            SnapshotSize::new(W, H).unwrap(),
        )
        .unwrap();
    render_frame_content_overlays(
        &mut renderer,
        (W, H),
        &mut render,
        &view,
        &root,
        false,
        &style,
    )
    .unwrap();
    assert_ne!(pixels(&renderer, &texture), before);
}
