use super::*;
use romacs_display_protocol::frame_glyphs::{
    CursorStyle, FrameGlyphBuffer,
};
use crate::render_thread::cursor::CursorTarget;
use romacs_display_protocol::types::Color;
use romacs_display_protocol::{Px, PresentationId};

#[test]
fn deferred_gui_native_ready_requires_realized_frame() {
    let mut windows = GuiFrameWindowManager::new();
    windows.await_ready(42, 1);
    assert!(matches!(windows.take_answers()[..], [(1, Err(_))]));
    windows.prepare_primary(43, 320, 200, "deferred".into());
    windows.await_ready(43, 2);
    assert!(windows.take_answers().is_empty(), "answered once the window is made");
    // The pass made no native window for it: its waiter hears so.
    windows.settle_ready();
    assert!(matches!(windows.take_answers()[..], [(2, Err(_))]));
    assert!(windows.ready.is_empty());
}

#[test]
fn a_later_ready_request_answers_the_one_it_supersedes() {
    let mut windows = GuiFrameWindowManager::new();
    windows.prepare_primary(43, 320, 200, "deferred".into());
    windows.await_ready(43, 1);
    windows.await_ready(43, 2);
    assert!(matches!(windows.take_answers()[..], [(1, Err(_))]));
    windows.reject_ready(42, "another frame's");
    assert!(windows.take_answers().is_empty(), "only its own frame's rejection answers it");
    windows.reject_ready(43, "cancelled");
    assert!(matches!(windows.take_answers()[..], [(2, Err(_))]));
}

#[test]
fn deferred_gui_pending_ready_is_cancelled_on_connection_shutdown() {
    let mut windows = GuiFrameWindowManager::new();
    windows.prepare_primary(43, 320, 200, "deferred".into());
    windows.await_ready(43, 1);
    windows.destroy_all();
    assert!(matches!(windows.take_answers()[..], [(1, Err(_))]), "its waiter hears of it at once");
    assert!(windows.windows.is_empty());
}

#[test]
fn a_primary_prepared_under_an_adopted_id_is_the_primary() {
    let mut windows = GuiFrameWindowManager::new();
    windows.adopt_primary_frame_id(43);
    windows.prepare_primary(43, 320, 200, "again".into());
    let primary = windows.primary_window().expect("the prepared window is the primary");
    assert_eq!(primary.render.emacs_frame_id, 43);
    assert_eq!(primary.lifecycle.pending_title(), Some("again"));
}

// =======================================================================
// Helper: create a FrameGlyphBuffer with specified identity fields
// =======================================================================

#[test]
fn gui_text_input_policy_enables_native_ime_on_window_creation() {
    let policy = NativeTextInputPolicy::for_gui_frame();

    assert!(policy.ime_allowed_on_create);
    assert_eq!(
        policy.initial_cursor_area,
        ImeCursorArea {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    );
}


#[test]
fn child_focus_opacity_invalidates_retained_scene_without_new_payload() {
    let mut render = GuiFrameRenderState::new_without_device(0x42);
    let root = make_frame(0x42, 0);
    render.set_current_frame(Some(root));
    let mut child = FrameGlyphBuffer::with_size(96.0, 64.0);
    crate::render_thread::place_frame(
        &mut child,
        romacs_display_protocol::DisplayFrameId::new(0x43),
        romacs_display_protocol::DisplayFrameId::new(0x42),
        0.0,
        0.0,
        1,
        0.0,
        Color::BLACK,
        1.0,
    );
    let mut controls = crate::thread_comm::FrameOpacityState::default();
    controls.accept(0x42, [-1.0; 2], 0.2);
    controls.accept(0x43, [0.8, 0.4], 0.2);
    controls.set_redirects(vec![(0x42, Some(0x43))]);
    assert!(render.compositor.child_frames.update_frame(child));
    controls.focus(0x42, true);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.compositor.child_frames.frames[&0x43].applied_frame_alpha.to_bits(), 0.8_f32.to_bits());
    let cached_active_generation = render.compositor.current_scene_generation;
    controls.focus(0x42, false);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.compositor.child_frames.frames[&0x43].applied_frame_alpha.to_bits(), 0.4_f32.to_bits());
    assert_ne!(
        render.compositor.current_scene_generation,
        cached_active_generation
    );
    let inactive_generation = render.compositor.current_scene_generation;
    // The first full repaint and the following compositor-only repaint call
    // the same selector, without replacing the evaluator payload. Neither can
    // validate a retained texture carrying the old active generation.
    controls.focus(0x42, false);
    render.apply_frame_opacity(&controls);
    controls.focus(0x42, false);
    render.apply_frame_opacity(&controls);
    assert_eq!(
        render.compositor.current_scene_generation,
        inactive_generation
    );
    assert_ne!(
        render.compositor.current_scene_generation,
        cached_active_generation
    );
    controls.focus(0x42, true);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.compositor.child_frames.frames[&0x43].applied_frame_alpha.to_bits(), 0.8_f32.to_bits());
    assert_ne!(
        render.compositor.current_scene_generation,
        inactive_generation
    );
    controls.accept(0x43, [-1.0; 2], 0.2);
    let last = render.compositor.current_scene_generation;
    controls.focus(0x42, false);
    render.apply_frame_opacity(&controls);
    controls.focus(0x42, true);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.compositor.child_frames.frames[&0x43].applied_frame_alpha.to_bits(), 0.8_f32.to_bits());
    assert_eq!(render.compositor.current_scene_generation, last);
}

#[test]
fn gnu_frame_alpha_focus_and_nil_retains_last_native_opacity() {
    let mut render = GuiFrameRenderState::new_without_device(0x42);
    let mut controls = crate::thread_comm::FrameOpacityState::default();
    controls.accept(0x42, [0.8, 0.4], 0.2);
    controls.focus(0x42, true);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.applied_frame_alpha.to_bits(), 0.8_f32.to_bits());
    controls.focus(0x42, false);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.applied_frame_alpha.to_bits(), 0.4_f32.to_bits());
    controls.accept(0x42, [-1.0; 2], 0.2);
    controls.focus(0x42, true);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.applied_frame_alpha.to_bits(), 0.4_f32.to_bits());
    controls.accept(0x42, [1.0; 2], 0.2);
    controls.focus(0x42, false);
    render.apply_frame_opacity(&controls);
    assert_eq!(render.applied_frame_alpha.to_bits(), 1.0_f32.to_bits());
}

fn make_frame(frame_id: u64, parent_id: u64) -> FrameGlyphBuffer {
    let mut buf = FrameGlyphBuffer::with_size(800.0, 600.0);
    crate::render_thread::place_frame(
        &mut buf,
        romacs_display_protocol::types::DisplayFrameId::new(frame_id),
        romacs_display_protocol::types::DisplayFrameId::new(parent_id),
        0.0,
        0.0,
        0,
        0.0,
        Color::BLACK,
        1.0,
    );
    buf
}



#[test]
fn root_present_mapping_refreshes_on_surface_and_presentation_edges() {
    let mut render = GuiFrameRenderState::new_without_device(0x42);
    let initial_surface =
        SurfaceState::from_device_size(1162, 1194, DeviceScale::new(1.75).unwrap()).unwrap();
    render.set_surface_state(initial_surface);
    assert!(render.present_mapping().is_none());

    let mut stale = FrameGlyphBuffer::with_size(664.0, 682.0);
    stale.presentation_id = PresentationId::new(5);
    render.set_current_frame(Some(stale));
    let initial = render.present_mapping().unwrap();
    assert_eq!(initial.presentation(), PresentationId::new(5));
    assert_eq!(Px(initial.surface_logical_size().width()), Px(664.0));

    let maximized =
        SurfaceState::from_device_size(3456, 2125, DeviceScale::new(1.75).unwrap()).unwrap();
    render.set_surface_state(maximized);
    let stale_on_maximized = render.present_mapping().unwrap();
    assert_eq!(stale_on_maximized.presentation(), PresentationId::new(5));
    assert!((stale_on_maximized.surface_logical_size().width() - 1974.8572).abs() < 0.001);
    assert_eq!(Px(stale_on_maximized.visible_content_rect().unwrap().width()), Px(664.0));

    let mut fresh = FrameGlyphBuffer::with_size(1974.8572, 1214.2858);
    fresh.presentation_id = PresentationId::new(6);
    render.set_current_frame(Some(fresh));
    let fresh_on_maximized = render.present_mapping().unwrap();
    assert_eq!(fresh_on_maximized.presentation(), PresentationId::new(6));
    assert!((fresh_on_maximized.visible_content_rect().unwrap().width() - 1974.8572).abs() < 0.001);
}

#[test]
fn suspended_surface_cannot_retain_a_drawable_present_mapping() {
    let mut render = GuiFrameRenderState::new_without_device(0x42);
    let mut frame = FrameGlyphBuffer::with_size(800.0, 600.0);
    frame.presentation_id = PresentationId::new(7);
    render.set_current_frame(Some(frame));
    render.set_surface_state(
        SurfaceState::from_device_size(800, 600, DeviceScale::new(1.0).unwrap()).unwrap(),
    );
    assert!(render.present_mapping().is_some());

    render.set_surface_state(
        SurfaceState::from_device_size(0, 600, DeviceScale::new(1.0).unwrap()).unwrap(),
    );
    assert!(render.present_mapping().is_none());
}

#[test]
fn zero_size_observation_stays_suspended_after_scale_refresh() {
    let mut window = GuiFrameWindowState::pending(42, 800, 600, String::new());
    window.render.set_current_frame(Some(FrameGlyphBuffer::with_size(800.0, 600.0)));
    assert!(matches!(
        window.observe_surface_size(800, 600),
        SurfaceState::Drawable(_)
    ));
    assert_eq!(window.observe_surface_size(0, 600), SurfaceState::Suspended);
    assert_eq!(window.lifecycle.native_size(), (0, 600));
    window.set_scale_factor(2.0);
    assert!(window.render.present_mapping().is_none());
    assert!(matches!(
        window.observe_surface_size(800, 600),
        SurfaceState::Drawable(_)
    ));
    assert!(window.render.present_mapping().is_some());
}

fn set_parent_offset(frame: &mut FrameGlyphBuffer, x: f32, y: f32) {
    let placement = frame.frame_placement;
    frame.frame_placement = romacs_display_protocol::PresentedFramePlacement::new(
        placement.frame(),
        placement.presentation(),
        placement.parent(),
        romacs_display_protocol::ParentFrameRect::new(x, y, frame.width, frame.height).unwrap(),
        placement.z_order(),
    );
}

fn make_test_device() -> Option<wgpu::Device> {
    romacs_renderer_wgpu::gpu_policy::test_gpu::device(&wgpu::DeviceDescriptor {
        label: Some("frame windows test device"),
        ..Default::default()
    })
    .map(|(device, _queue)| device)
}

#[test]
fn secondary_frame_cursor_target_uses_top_level_frame_identity() {
    let mut frame = make_frame(0x42, 0);
    frame.window_cursors.push(romacs_display_protocol::frame_glyphs::WindowCursor {
        window_id: romacs_display_protocol::types::DisplayWindowId::new(7),
        x: 10.0,
        y: 20.0,
        width: 8.0,
        height: 16.0,
        style: CursorStyle::Bar(2.0),
        color: Color::WHITE,
        cursor_fg: Color::BLACK,
        active: true,
        char_cell: None,
    });

    let target = GuiFrameWindowManager::cursor_target_for_frame(0x42, &frame).expect("cursor");

    assert_eq!(target.frame_id, 0x42);
    assert_eq!(target.window_id, 7);
    assert_eq!(Px(target.x), Px(10.0));
}

#[test]
fn dirty_render_state_without_current_frame_is_not_presentable() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);

    render.mark_dirty();

    assert!(render.compositor.dirty);
    assert!(
        !render.has_presentable_dirty_content(),
        "redraw scheduling must wait until a glyph frame exists"
    );
}

#[test]
fn dirty_render_state_with_current_frame_is_presentable() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);

    render.set_current_frame(Some(make_frame(0x42, 0)));
    render.mark_dirty();

    assert!(render.has_presentable_dirty_content());
}

#[test]
fn beginning_presentable_render_consumes_dirty_content() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);

    render.set_current_frame(Some(make_frame(0x42, 0)));
    render.mark_dirty();

    render.begin_presentable_render();

    assert!(!render.compositor.dirty);
    assert!(!render.has_presentable_dirty_content());

    render.mark_dirty();

    assert!(render.has_presentable_dirty_content());
}

#[test]
fn frame_render_state_remove_child_frame_marks_dirty_when_removed() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);
    render.set_current_frame(Some(make_frame(0x42, 0)));
    let mut child = make_frame(0x99, 0x42);
    set_parent_offset(&mut child, 10.0, 20.0);
    render.compositor.child_frames.update_frame(child);

    assert!(render.remove_child_frame(0x99));

    assert!(render.compositor.child_frames.frames.is_empty());
    assert!(render.compositor.dirty);
}

#[test]
fn child_presentation_reads_the_child_frame_beside_the_root() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);
    let mut root = make_frame(0x42, 0);
    root.presentation_id = romacs_display_protocol::PresentationId::new(7);
    render.set_current_frame(Some(root));
    let mut child = make_frame(0x99, 0x42);
    child.presentation_id = romacs_display_protocol::PresentationId::new(8);
    render.compositor.child_frames.update_frame(child);

    assert_eq!(render.child_presentation(0x99), Some(8));
}

#[test]
fn frame_render_state_remove_child_frame_ignores_late_stale_update() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);
    render.set_current_frame(Some(make_frame(0x42, 0)));
    let mut child = make_frame(0x99, 0x42);
    set_parent_offset(&mut child, 10.0, 20.0);

    render.update_child_frame(child.clone());
    assert!(render.compositor.child_frames.frames.contains_key(&0x99));

    assert!(render.remove_child_frame(0x99));
    assert!(render.compositor.child_frames.frames.is_empty());

    render.update_child_frame(child);

    assert!(
        render.compositor.child_frames.frames.is_empty(),
        "a child frame buffer queued before explicit removal must not re-add the hidden overlay"
    );
}

#[test]
fn frame_render_state_show_child_frame_allows_fresh_update_after_removal() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);
    render.set_current_frame(Some(make_frame(0x42, 0)));
    let mut child = make_frame(0x99, 0x42);
    set_parent_offset(&mut child, 10.0, 20.0);

    render.update_child_frame(child.clone());
    assert!(render.remove_child_frame(0x99));
    render.show_child_frame(0x99);
    render.update_child_frame(child);

    assert!(
        render.compositor.child_frames.frames.contains_key(&0x99),
        "a fresh child frame update after explicit visibility restore must be accepted"
    );
}

#[test]
fn frame_render_state_ignores_identical_child_frame_update() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);
    render.set_current_frame(Some(make_frame(0x42, 0)));
    let mut child = make_frame(0x99, 0x42);
    set_parent_offset(&mut child, 10.0, 20.0);

    assert!(render.update_child_frame(child.clone()));
    render.set_dirty(false);

    assert!(
        !render.update_child_frame(child),
        "an identical child frame packet should not dirty the compositor"
    );
    assert!(!render.compositor.dirty);
}

#[test]
fn frame_render_state_remove_child_cursor_clears_preedit() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);
    render.cursor.set_target(CursorTarget::new(7, (1.0, 2.0, 3.0, 4.0), 0x99));
    render.set_ime_preedit("preedit".to_string(), Some((7, 7)));

    assert!(render.remove_child_frame(0x99));

    assert!(render.cursor.target_cloned().is_none());
    assert!(render.input_method.preedit().is_none());
    assert!(render.compositor.dirty);
}

#[test]
fn frame_render_state_preedit_update_replaces_composition_and_preserves_cursor() {
    let Some(device) = make_test_device() else {
        return;
    };
    let mut render = GuiFrameRenderState::new(
        0x42,
        &device,
        1.0);

    render.set_ime_preedit("ni".to_string(), Some((2, 2)));
    render.set_ime_preedit("你".to_string(), Some((3, 3)));

    let preedit = render
        .input_method
        .preedit()
        .expect("a non-empty preedit update must be active");
    assert_eq!(preedit.text, "你");
    assert_eq!(preedit.cursor_range, Some((3, 3)));

    render.set_ime_preedit(String::new(), None);
    assert!(
        render.input_method.preedit().is_none(),
        "winit defines an empty preedit update as clearing the composition"
    );
}

// =======================================================================
// GuiFrameWindowManager::new() — initial state
// =======================================================================

#[test]
fn new_manager_is_empty() {
    let mgr = GuiFrameWindowManager::new();
    assert!(mgr.windows.is_empty());
    assert!(mgr.winit_to_emacs.is_empty());
    assert!(mgr.ready.is_empty());
}

#[test]
fn new_manager_count_is_zero() {
    let mgr = GuiFrameWindowManager::new();
    assert_eq!(mgr.count(), 0);
}

#[test]
fn clear_primary_mapping_removes_adopted_primary_identity() {
    let mut mgr = GuiFrameWindowManager::new();
    mgr.adopt_primary_frame_id(0x1000);
    mgr.clear_primary_mapping();

    assert_eq!(mgr.primary_frame_id(), None);
    assert_eq!(mgr.primary_event_frame_id(), 0);
    assert_eq!(mgr.primary_winit_id, None);
    assert!(mgr.winit_to_emacs.is_empty());
}

// =======================================================================
// get() / get_mut() — lookup by emacs frame_id (empty manager)
// =======================================================================

#[test]
fn get_returns_none_for_empty_manager() {
    let mgr = GuiFrameWindowManager::new();
    assert!(mgr.get(1).is_none());
    assert!(mgr.get(0).is_none());
    assert!(mgr.get(u64::MAX).is_none());
}

#[test]
fn get_mut_returns_none_for_empty_manager() {
    let mut mgr = GuiFrameWindowManager::new();
    assert!(mgr.get_mut(1).is_none());
}

// =======================================================================
// emacs_frame_for_winit() — reverse lookup (empty manager)
// =======================================================================

// Note: We cannot construct winit::window::WindowId in tests
// (it's opaque), so we can only test the empty-map case indirectly
// by verifying the map is empty.

#[test]
fn winit_to_emacs_map_is_empty_initially() {
    let mgr = GuiFrameWindowManager::new();
    assert!(mgr.winit_to_emacs.is_empty());
}

// =======================================================================
// count() — empty manager
// =======================================================================

#[test]
fn count_on_empty_manager() {
    let mgr = GuiFrameWindowManager::new();
    assert_eq!(mgr.count(), 0);
}

// =======================================================================
// WindowState struct fields (verify field existence/types)
// =======================================================================

// Note: WindowState cannot be constructed in tests because it requires
// Arc<dyn Window>, wgpu::Surface, and wgpu::SurfaceConfiguration.
// The following test just verifies the struct's field count and layout
// by testing that the manager maps are properly typed.

#[test]
fn windows_map_key_is_frame_key() {
    let mgr = GuiFrameWindowManager::new();
    assert!(!mgr.windows.contains_key(&FrameKey::Pending));
    assert!(!mgr.windows.contains_key(&FrameKey::Adopted(0x1000)));
}

#[test]
fn readiness_belongs_to_the_requested_root() {
    let mut windows = GuiFrameWindowManager::new();
    for frame in [7, 9] {
        windows.prepare_window(frame, 320, 200, "root".into());
        windows.await_ready(frame, frame + 10);
    }
    assert!(windows.take_answers().is_empty());
    windows.reject_ready(7, "closed");
    assert!(matches!(windows.take_answers()[..], [(17, Err(_))]));
    assert!(windows.retire(7));
    assert_eq!(windows.primary_event_frame_id(), 9);
    windows.destroy_all();
    assert!(matches!(windows.take_answers()[..], [(19, Err(_))]));
}
