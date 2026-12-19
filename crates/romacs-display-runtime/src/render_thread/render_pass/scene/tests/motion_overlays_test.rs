use super::*;
use romacs_display_protocol::Rect;
use romacs_display_protocol::text_animation::{MotionOverlay, TextAnimationKind};

/// A still rule overlay in COLOUR over RECT (its frame's pixels), rows 8 px tall.
fn rule(rect: Rect, colour: [u8; 3]) -> MotionOverlay {
    MotionOverlay { kind: TextAnimationKind::RuleSweep { epoch: 1, colour, accent: colour, looping: false },
                    rect, clip: None, row_height: 8.0, moved: 10.0, still: true }
}

/// The columns of row Y whose pixel is FILL.
fn columns(data: &[u8], y: u32, fill: [u8; 4]) -> Vec<u32> {
    (0..W).filter(|&x| px(data, x, y) == fill).collect()
}

/// The root's overlays are drawn over its glyphs, a child frame's over its
/// own at its origin and cut to its clip, each in its own pass.
#[test]
fn overlays_draw_over_the_root_and_a_child_frame_at_its_origin_and_clip() {
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for overlays");
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = FrameGlyphBuffer::with_size(96.0, 64.0);
    crate::render_thread::place_frame(&mut root, DisplayFrameId::new(42), DisplayFrameId::new(0), 0.0, 0.0, 0, 0.0, Color::BLACK, 1.0);
    root.motion_overlays.push(rule(Rect::new(0.0, 56.0, 40.0, 8.0), [255, 0, 0]));
    render.set_current_frame(Some(root.clone()));
    let mut child = picture(43, 42, 64.0);
    // Under the child's stretch (12..28 across), and one running past its right edge.
    child.motion_overlays.push(rule(Rect::new(12.0, 30.0, 16.0, 8.0), [0, 0, 255]));
    child.motion_overlays.push(rule(Rect::new(40.0, 40.0, 60.0, 8.0), [255, 0, 255]));
    assert!(render.update_child_frame(child));
    let style = ChildFrameStyle { corner_radius: 0.0, shadow_enabled: false, shadow_layers: 0, shadow_offset: 0.0, shadow_opacity: 0.0 };
    let target = target(&renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    draw_root(&mut renderer, &mut render, &view, &root);
    render_frame_content_overlays(&mut renderer, (W, H), &mut render, &view, &root, false, &style).unwrap();
    let data = pixels(&renderer, &target);
    assert_eq!(columns(&data, 60, [255, 0, 0, 255]), (0..40).collect::<Vec<_>>(), "the root's rule on its row's middle");
    // The child's green background shows its left edge; its rule starts
    // 12 px in, where its glyphs' x 12 lands.
    let left = (0..H).find_map(|y| columns(&data, y, [0, 255, 0, 255]).first().copied()).expect("the child's background");
    let blue: Vec<u32> = (0..H).flat_map(|y| columns(&data, y, [0, 0, 255, 255])).collect();
    assert_eq!(blue, (left + 12..left + 28).collect::<Vec<_>>(), "the child's overlay at the child's origin");
    let magenta: Vec<u32> = (0..H).flat_map(|y| columns(&data, y, [255, 0, 255, 255])).collect();
    assert_eq!(magenta.first().copied(), Some(left + 40), "both of the child's overlays drew");
    assert!(magenta.iter().all(|&x| x < left + 64), "cut to the child's clip: {magenta:?}");
}

/// A child frame faded in (a reveal, or its own opacity) fades its
/// overlays in step with its text: they are drawn into its picture before
/// it is composited, never over the faded picture at its opacity again.
#[test]
fn a_faded_childs_overlays_fade_with_it_once() {
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for overlays");
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = FrameGlyphBuffer::with_size(96.0, 64.0);
    crate::render_thread::place_frame(&mut root, DisplayFrameId::new(42), DisplayFrameId::new(0), 0.0, 0.0, 0, 0.0, Color::BLACK, 1.0);
    render.set_current_frame(Some(root.clone()));
    let mut child = picture(43, 42, 64.0);
    child.motion_overlays.push(rule(Rect::new(4.0, 30.0, 40.0, 8.0), [0, 0, 255]));
    assert!(render.update_child_frame(child));
    render.compositor.child_frames.frames.get_mut(&43).unwrap().applied_frame_alpha = 0.5;
    render.child_opacity_src = super::super::super::composition_targets::prepare_child_targets(
        &mut renderer, &mut render, romacs_renderer_wgpu::SnapshotSize::new(W, H).unwrap()).unwrap();
    let style = ChildFrameStyle { corner_radius: 0.0, shadow_enabled: false, shadow_layers: 0, shadow_offset: 0.0, shadow_opacity: 0.0 };
    let target = target(&renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    draw_root(&mut renderer, &mut render, &view, &root);
    render_frame_content_overlays(&mut renderer, (W, H), &mut render, &view, &root, false, &style).unwrap();
    let data = pixels(&renderer, &target);
    // The rule, past the child's stippled stretch: half blue over the black root.
    let rule = (0..H).map(|y| px(&data, 48, y)).find(|p| p[2] > 100).expect("the rule drew");
    assert!(rule[1] < 24, "no faded green under it shows through: {rule:?}");
    assert!(rule[2].abs_diff(188) <= 8, "blue at half strength, once: {rule:?}");
}

/// A dismissed child frame's ghost draws its last picture, overlays and
/// all, at its fading opacity, through the opacity picture; once its fade
/// ends nothing of it is drawn.
#[test]
fn a_dismissed_childs_ghost_fades_with_its_overlays_then_draws_nothing() {
    use romacs_display_protocol::frame_time::observe_platform_now;
    use std::time::Duration;
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for overlays");
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = FrameGlyphBuffer::with_size(96.0, 64.0);
    crate::render_thread::place_frame(&mut root, DisplayFrameId::new(42), DisplayFrameId::new(0), 0.0, 0.0, 0, 0.0, Color::BLACK, 1.0);
    render.set_current_frame(Some(root.clone()));
    let mut child = picture(43, 42, 64.0);
    child.motion_overlays.push(rule(Rect::new(4.0, 30.0, 40.0, 8.0), [0, 0, 255]));
    render.compositor.child_frames.set_motion(true);
    assert!(render.update_child_frame(child));
    let start = observe_platform_now();
    render.compositor.child_frames.advance_reveals(start);
    let dismissed = start.plus(Duration::from_millis(200));
    assert!(!render.compositor.child_frames.advance_reveals(dismissed), "shown whole");
    let draw_at = drawer(root);
    draw_at(&mut renderer, &mut render, dismissed);
    assert!(render.remove_child_frame(43));
    assert!(render.compositor.child_frames.advance_reveals(dismissed), "its ghost fades");
    let data = draw_at(&mut renderer, &mut render, dismissed.plus(Duration::from_millis(10)));
    assert!(render.child_opacity_src.is_some(), "a ghost composites through the opacity picture");
    let blue = (0..H).map(|y| px(&data, 48, y)[2]).max().unwrap_or(0);
    assert!(blue > 60 && blue < 245, "its overlay drew, faded: {blue}");
    let ended = dismissed.plus(Duration::from_millis(100));
    assert!(!render.compositor.child_frames.advance_reveals(ended));
    let data = draw_at(&mut renderer, &mut render, ended);
    assert!((0..H).all(|y| (0..W).all(|x| px(&data, x, y)[..3] == [0, 0, 0])), "nothing of it is left");
}

/// A pass drawing ROOT and its child frames at a given moment, presented
/// at once, through the opacity picture where one is needed; its pixels.
fn drawer(root: FrameGlyphBuffer) -> impl Fn(&mut WgpuRenderer, &mut GuiFrameRenderState, romacs_display_protocol::frame_time::EventTime) -> Vec<u8> {
    use romacs_display_protocol::frame_time::FrameSample;
    let style = ChildFrameStyle { corner_radius: 0.0, shadow_enabled: false, shadow_layers: 0, shadow_offset: 0.0, shadow_opacity: 0.0 };
    let size = romacs_renderer_wgpu::SnapshotSize::new(W, H).unwrap();
    move |renderer: &mut WgpuRenderer, render: &mut GuiFrameRenderState, at| {
        renderer.set_frame_sample(FrameSample::new(at, std::time::Duration::ZERO));
        render.child_opacity_src = super::super::super::composition_targets::prepare_child_targets(renderer, render, size).unwrap();
        let target = target(renderer);
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        draw_root(renderer, render, &view, &root);
        render_frame_content_overlays(renderer, (W, H), render, &view, &root, false, &style).unwrap();
        pixels(renderer, &target)
    }
}

/// S4: a dismissed child's ghost keeps the mark its text animation last
/// painted over it, frozen, its text still taken out under it, though the
/// animation stopped with the child: it fades with the card, never
/// dropping back to the glyph beneath.
#[test]
fn a_dismissed_childs_ghost_keeps_its_animations_frozen_mark() {
    use crate::render_thread::child_frames::ChildDraw;
    use romacs_display_protocol::FrameGlyph;
    use romacs_display_protocol::face::BoxVerticalEdges;
    use romacs_display_protocol::frame_time::{FrameSample, observe_platform_now};
    use romacs_display_protocol::text_animation::{MarkStyle, TextAnimation};
    use std::time::Duration;
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for overlays");
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = FrameGlyphBuffer::with_size(96.0, 64.0);
    crate::render_thread::place_frame(&mut root, DisplayFrameId::new(42), DisplayFrameId::new(0), 0.0, 0.0, 0, 0.0, Color::BLACK, 1.0);
    render.set_current_frame(Some(root.clone()));
    // The card: window 7's text "ab R cd" on a row at Y 16.
    let mut card = picture(43, 42, 64.0);
    card.char_width = 8.0;
    let mut card_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut card);
    card_b.set_draw_context(DisplayWindowId::new(7), GlyphRowRole::Text, None);
    for (c, ch) in (0u16..).zip("ab R cd".chars()) {
        card_b.add_char(ch, (f32::from(c) * 8.0, 16.0, 3), (8.0, 16.0, 12.0), FaceId::new(0), BoxVerticalEdges::Both);
        card_b.edit_last_glyph(|glyph| if let FrameGlyph::Char { byte, .. } = glyph { *byte = Some(u32::from(c)); });
    }
    let chars = |frame: &FrameGlyphBuffer| -> String {
        frame.glyph_list().iter().filter_map(|g| match g { FrameGlyph::Char { char, .. } => Some(*char), _ => None }).collect()
    };
    let mark = TextAnimationKind::Mark { style: MarkStyle::Spin, epoch: 1, colour: [255; 3], accent: [0; 3] };
    let badge = TextAnimation { window: 7, top: 0, cols: 2, rows: 1, anchor: Some(3), rise: Some((16.0, 16.0)), row_byte: Some(3),
                                fps: 30, moving: true, still: false, kind: mark };
    render.compositor.text_animations.replace(vec![(1, badge)]);
    render.compositor.text_animations.prepare_scenes(&root, true, None, &mut renderer);
    render.compositor.child_frames.set_motion(true);
    assert!(render.update_child_frame(card));
    let start = observe_platform_now();
    render.compositor.child_frames.advance_reveals(start);
    let dismissed = start.plus(Duration::from_millis(200));
    render.compositor.child_frames.advance_reveals(dismissed);
    let draw_at = drawer(root);
    draw_at(&mut renderer, &mut render, dismissed);
    let live = render.compositor.child_frames.frames[&43].last_drawn.as_ref().and_then(|drawn| drawn.frame.clone()).expect("its mark painted over a copy");
    assert_eq!(live.motion_overlays.len(), 1);
    // Hiding the badge stops its animation and dismisses its card.
    render.compositor.text_animations.replace(Vec::new());
    assert!(render.remove_child_frame(43));
    assert!(render.compositor.child_frames.advance_reveals(dismissed));
    let fading = dismissed.plus(Duration::from_millis(10));
    draw_at(&mut renderer, &mut render, fading);
    let sample = FrameSample::new(fading, Duration::ZERO);
    let (ghost, (alpha, _)) = render.compositor.child_frames.drawn(ChildDraw::Exiting(43), sample).expect("its ghost");
    assert!(alpha > 0.0 && alpha < 1.0, "fading: {alpha}");
    assert_eq!(ghost.frame.motion_overlays, live.motion_overlays, "its mark frozen as last drawn");
    assert!(!chars(&ghost.frame).contains('R'), "its text still taken out under the mark");
    assert_eq!(ghost.last_drawn.as_ref().map(|drawn| drawn.alpha), Some(alpha), "the ghost drew");
}

/// S5: a child whose clip lies in the root but off the target draws no
/// pixel, so it is not recorded as drawn and leaves no ghost; a pass that
/// fails part-way records nothing of the children it drew before.
#[test]
fn only_a_child_drawn_on_the_target_by_a_pass_that_succeeds_is_recorded() {
    use romacs_display_protocol::frame_time::observe_platform_now;
    use std::time::Duration;
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required for overlays");
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    // A root larger than the target it is drawn on.
    let mut root = FrameGlyphBuffer::with_size(400.0, 400.0);
    crate::render_thread::place_frame(&mut root, DisplayFrameId::new(42), DisplayFrameId::new(0), 0.0, 0.0, 0, 0.0, Color::BLACK, 1.0);
    render.set_current_frame(Some(root.clone()));
    let mut away = picture(43, 42, 64.0);
    crate::render_thread::place_frame(&mut away, DisplayFrameId::new(43), DisplayFrameId::new(42), 200.0, 200.0, 1, 0.0, Color::BLACK, 1.0);
    render.compositor.child_frames.set_motion(true);
    assert!(render.update_child_frame(away));
    let start = observe_platform_now();
    render.compositor.child_frames.advance_reveals(start);
    let shown = start.plus(Duration::from_millis(200));
    render.compositor.child_frames.advance_reveals(shown);
    assert!(render.compositor.child_frames.frames[&43].clip_in_root != romacs_display_protocol::PresentedClip::Empty);
    let draw_at = drawer(root.clone());
    draw_at(&mut renderer, &mut render, shown);
    assert!(render.compositor.child_frames.frames[&43].last_drawn.is_none(), "off the target: not drawn");
    assert!(render.remove_child_frame(43));
    assert!(!render.compositor.child_frames.fading(), "no ghost of a frame never on screen");
    // A pass that fails: the opaque child draws, the translucent one has no
    // opacity picture to composite through.
    let mut root = FrameGlyphBuffer::with_size(96.0, 64.0);
    crate::render_thread::place_frame(&mut root, DisplayFrameId::new(42), DisplayFrameId::new(0), 0.0, 0.0, 0, 0.0, Color::BLACK, 1.0);
    render.set_current_frame(Some(root.clone()));
    assert!(render.update_child_frame(picture(44, 42, 32.0)));
    let mut over = picture(45, 42, 32.0);
    crate::render_thread::place_frame(&mut over, DisplayFrameId::new(45), DisplayFrameId::new(42), 40.0, 8.0, 2, 0.0, Color::BLACK, 1.0);
    assert!(render.update_child_frame(over));
    render.compositor.child_frames.advance_reveals(shown);
    render.compositor.child_frames.advance_reveals(shown.plus(Duration::from_millis(200)));
    render.compositor.child_frames.frames.get_mut(&45).unwrap().applied_frame_alpha = 0.5;
    render.child_opacity_src = None;
    renderer.set_frame_sample(romacs_display_protocol::frame_time::FrameSample::new(shown, Duration::ZERO));
    let style = ChildFrameStyle { corner_radius: 0.0, shadow_enabled: false, shadow_layers: 0, shadow_offset: 0.0, shadow_opacity: 0.0 };
    let target = target(&renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    draw_root(&mut renderer, &mut render, &view, &root);
    assert!(render_frame_content_overlays(&mut renderer, (W, H), &mut render, &view, &root, false, &style).is_err());
    assert!(render.compositor.child_frames.frames[&44].last_drawn.is_none(), "the failed pass recorded nothing");
    draw_at(&mut renderer, &mut render, shown);
    assert!(render.compositor.child_frames.frames[&44].last_drawn.is_some(), "a pass that succeeds records it");
}
