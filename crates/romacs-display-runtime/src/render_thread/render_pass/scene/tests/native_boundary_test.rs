//! Actual production admission and final native storage.
use super::super::super::composition_targets::{native_content_target, prepare_frame_targets};
use super::*;
use romacs_renderer_wgpu::renderer::{NativeContentPlacement, RenderTarget};

fn seed_native_owner(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    root: &FrameGlyphBuffer,
    view: &wgpu::TextureView,
) -> romacs_renderer_wgpu::SnapshotLease {
    let surface = mapping(root, W, H).surface();
    let retained = native_content_target(renderer, render, surface)
        .unwrap()
        .unwrap();
    draw_root_with_children(renderer, render, retained.view(), root);
    renderer.place_native_content(
        NativeContentPlacement::new(RenderTarget::new(view, surface), &retained).unwrap(),
        root.background,
        render.applied_frame_alpha,
    );
    let seeded = px(&pixels(renderer, view.texture()), 48, 40);
    assert!(
        seeded
            .iter()
            .zip([0_u8, 128, 0, 128])
            .all(|(a, b)| a.abs_diff(b) <= 1),
        "real fractional-root presentation seeds the retained native owner: {seeded:?}"
    );
    retained
}

fn require_retry(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    controls: &mut FrameOpacityState,
    surface: romacs_display_protocol::DrawableSurface,
    pressure: &romacs_renderer_wgpu::SnapshotLease,
) {
    // Both native root and child really need the one available slot: typed retry.
    controls.accept(43, [0.5; 2], 0.0);
    render.apply_frame_opacity(controls);
    eprintln!(
        "native owner control root={} child={} budget={:?} held={:?} native={:?}",
        render.applied_frame_alpha,
        render.compositor.child_frames.frames[&43].applied_frame_alpha,
        renderer.gpu_budget().pooled_bytes(),
        pressure.size(),
        render.native_content_src.as_ref().map(romacs_renderer_wgpu::SnapshotLease::id)
    );
    assert!(matches!(
        prepare_frame_targets(renderer, render, surface),
        Err(super::super::super::surface::FrameRenderFailure::WindowNotReady)
    ));
}

#[test]
fn obsolete_native_owner_retires_before_required_child_under_same_pressure() {
    if !in_gpu_budget_child(
        "render_thread::render_pass::scene::tests::native_boundary::obsolete_native_owner_retires_before_required_child_under_same_pressure",
    ) {
        return;
    }
    let mut renderer = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("GPU required");
    let mut render = GuiFrameRenderState::new(42, renderer.device(), 1.0);
    let mut root = pane_frame();
    root.background = Color::BLACK;
    root.background_alpha = 1.0;
    render.set_current_frame(Some(root.clone()));
    let (child, sibling) = overlapping_children(&mut render);
    let surface = mapping(&root, W, H).surface();
    let mut controls = crate::thread_comm::FrameOpacityState::default();
    controls.accept(42, [0.5; 2], 0.0);
    controls.accept(43, [1.0; 2], 0.0);
    controls.focus(42, true);
    render.apply_frame_opacity(&controls);
    let out = target(&renderer);
    let view = out.create_view(&wgpu::TextureViewDescriptor::default());
    let retained = seed_native_owner(&mut renderer, &mut render, &root, &view);
    let old_id = retained.id();
    drop(retained); // Only the real frame owner remains, not an external holder.
    let pressure = renderer
        .acquire_snapshot(SnapshotSize::new(512, 496).unwrap())
        .unwrap();
    let current = render.compositor.current_frame.clone();
    let generation = render.compositor.current_scene_generation;
    require_retry(&mut renderer, &mut render, &mut controls, surface, &pressure);
    assert_eq!(render.native_content_src.as_ref().unwrap().id(), old_id);
    controls.accept(42, [1.0; 2], 0.0);
    render.apply_frame_opacity(&controls);
    for _ in 0..2 {
        let before = pixels(&renderer, &out);
        let super::super::super::composition_targets::FrameTargets {
            picture,
            native,
        } = prepare_frame_targets(&mut renderer, &mut render, surface)
            .expect("obsolete native owner must retire BEFORE mandatory child reservation");
        assert!(native.is_none() && render.native_content_src.is_none());
        let picture = picture.expect("fractional child must never be omitted");
        assert_eq!(
            picture.id(),
            old_id,
            "reuse the returned owner slot under unchanged pressure"
        );
        assert_eq!(render.compositor.current_frame, current);
        assert_eq!(render.compositor.child_frames.frames[&43].frame, child);
        assert_eq!(render.compositor.child_frames.frames[&44].frame, sibling);
        assert_eq!(pixels(&renderer, &out), before, "preflight cannot draw");
        render.child_opacity_src = Some(picture);
        draw_root_with_children(&mut renderer, &mut render, &view, &root);
        let data = pixels(&renderer, &out);
        assert_eq!(px(&data, 60, 40), [0, 0, 255, 255], "sibling order");
        assert!(
            (186..=189).contains(&px(&data, 48, 40)[1]),
            "fractional required child actually drawn"
        );
        assert_eq!(px(&data, 2, 60), [0, 0, 0, 255]);
        render.child_opacity_src = None;
    }
    assert!(render.compositor.current_scene_generation >= generation);
    drop(pressure);
}
