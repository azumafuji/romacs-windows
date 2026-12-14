use super::*;
use crate::render_thread::render_pass::chrome::transient_overlays::draw_busy;
use romacs_display_protocol::Rect;

fn capture(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    frame: &FrameGlyphBuffer,
    sample: FrameSample,
) -> Vec<u8> {
    renderer.set_frame_sample(sample);
    let target = target(renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    draw_busy(renderer, render, &view, frame, (W, H));
    pixels(renderer, &target)
}

fn ink(picture: &[u8]) -> Vec<(u32, u32)> {
    picture
        .chunks_exact(4)
        .zip(0_u32..)
        .filter(|(bgra, _)| bgra[0] > 0 && bgra[1] > 0 && bgra[2] == 0)
        .map(|(_, i)| (i % W, i / W))
        .collect()
}

#[test]
fn busy_logo_changes_only_during_a_burst_and_restores_the_still_pixels() {
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H)
        .expect("GPU required for the busy logo");
    let mut render = GuiFrameRenderState::new_without_device(42);
    render.overlays.busy_motion = true;
    let mut frame = FrameGlyphBuffer::with_size(px::of(W), px::of(H));
    frame.char_width = 8.0;
    frame.background = Color::BLACK;
    frame.busy_logo_foreground = Some(Color::rgb(0.0, 1.0, 1.0));
    frame.busy_logo_text_area = Some(Rect::new(4.0, 4.0, 68.0, 44.0));
    let start = observe_platform_now();
    render.overlays.busy_marks.push(romacs_display_protocol::busy_logo::BusyMark {
        owner: None, since: start, computing: true,
    });
    let at = |ms| FrameSample::new(start.plus(Duration::from_millis(ms)), Duration::ZERO);
    for scale in [1.0, 1.25, 1.0] {
        renderer.set_scale_factor(scale);
        let hidden = capture(&mut renderer, &mut render, &frame, at(0));
        assert!(hidden.iter().all(|&channel| channel == 0));
        render.overlays.busy_since = Some(start);
        let still = capture(&mut renderer, &mut render, &frame, at(0));
        let painted = ink(&still);
        assert!(painted.len() > 25, "the logo has theme-colored ink");
        assert!(still.chunks_exact(4).any(|pixel| pixel == [255, 255, 0, 255]));
        assert_eq!(capture(&mut renderer, &mut render, &frame, at(1599)), still);
        let burst = capture(&mut renderer, &mut render, &frame, at(1600));
        let later_burst = capture(&mut renderer, &mut render, &frame, at(1670));
        assert!(render.overlays.busy_glitched);
        assert_ne!(burst, still);
        assert_ne!(later_burst, burst);
        assert_eq!(capture(&mut renderer, &mut render, &frame, at(1750)), still);
        assert!(!render.overlays.busy_glitched);
        render.overlays.busy_motion = false;
        assert_eq!(capture(&mut renderer, &mut render, &frame, at(1600)), still);
        render.overlays.busy_motion = true;
        let right = painted.iter().map(|&(x, _)| x).max().unwrap() + 1;
        let bottom = painted.iter().map(|&(_, y)| y).max().unwrap() + 1;
        let inset = px::extent((8.0 * scale).round());
        assert_eq!((right, bottom), (px::extent(72.0 * scale) - inset, px::extent(48.0 * scale) - inset));
        render.overlays.busy_since = None;
        assert_eq!(capture(&mut renderer, &mut render, &frame, at(0)), hidden);
    }
}

#[test]
fn busy_logo_plate_covers_cut_cells_on_both_edges() {
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H)
        .expect("GPU required for the busy logo");
    let mut render = GuiFrameRenderState::new_without_device(42);
    let mut frame = FrameGlyphBuffer::with_size(px::of(W), px::of(H));
    frame.char_width = 8.0;
    frame.background = Color::BLACK;
    frame.busy_logo_foreground = Some(Color::rgb(0.0, 1.0, 1.0));
    frame.busy_logo_text_area = Some(Rect::new(4.0, 4.0, 68.0, 44.0));
    let start = observe_platform_now();
    render.overlays.busy_since = Some(start);
    render.overlays.busy_marks.push(romacs_display_protocol::busy_logo::BusyMark {
        owner: None, since: start, computing: true,
    });
    let sample = FrameSample::new(start, Duration::ZERO);
    let empty = capture(&mut renderer, &mut render, &frame, sample);
    frame.presentation_id = romacs_display_protocol::PresentationId::new(1);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.add_char('q', (32.0, 14.0, frame_b.slot_row(14.0)), (8.0, 14.0, 11.0), romacs_display_protocol::FaceId::new(0), romacs_display_protocol::BoxVerticalEdges::Both);
    frame_b.add_char('界', (24.0, 28.0, frame_b.slot_row(28.0)), (16.0, 14.0, 11.0), romacs_display_protocol::FaceId::new(0), romacs_display_protocol::BoxVerticalEdges::Both);
    frame_b.add_char('界', (60.0, 28.0, frame_b.slot_row(28.0)), (20.0, 14.0, 11.0), romacs_display_protocol::FaceId::new(0), romacs_display_protocol::BoxVerticalEdges::Both);
    let with_text = capture(&mut renderer, &mut render, &frame, sample);
    let alpha = |x, y| with_text[((y * W + x) * 4 + 3) as usize];
    assert_eq!((alpha(31, 20), alpha(32, 20)), (0, 255));
    assert_eq!((alpha(23, 36), alpha(24, 36)), (0, 255));
    assert_eq!((alpha(67, 20), alpha(68, 20)), (255, 0));
    assert_eq!((alpha(71, 36), alpha(72, 36)), (255, 0));
    assert_eq!(ink(&empty), ink(&with_text));
}
