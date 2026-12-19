//! The root pass's kept rows sample the glyph atlas: a device reset drops
//! them with it, and the next frame's root pass draws as a fresh renderer
//! draws it whole.
use super::*;
use crate::render_thread::frame_windows::{GuiFrameWindowManager, GuiFrameWindowState};
use romacs_display_protocol::frame_glyphs::{CursorStyle, GlyphRowRole, WindowCursor};

/// Rows of coloured cells with a box cursor, the second row's cells in
/// SECOND's order of colours (no font: this crate's tests have none).
#[expect(clippy::cast_precision_loss, reason = "a test surface's few pixels")]
fn text(second: &str) -> FrameGlyphBuffer {
    let mut frame = FrameGlyphBuffer::with_size(W as f32, H as f32);
    (frame.char_width, frame.char_height) = (7.0, 12.0);
    frame.background = Color::rgb(0.1, 0.12, 0.16);
    let background = frame.background;
    frame.set_face_with_font(FaceId::new(0), Color::rgb(0.9, 0.9, 0.85), Some(background), "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
    let mut frame_b = romacs_display_protocol::FrameGlyphBuilder::new(&mut frame);
    frame_b.set_draw_context(DisplayWindowId::new(1), GlyphRowRole::Text, None);
    frame_b.add_background(0.0, 0.0, W as f32, H as f32, background);
    for (row, line) in ["first", second, "third"].iter().enumerate() {
        for (col, ch) in line.chars().enumerate() {
            let shade = f32::from(u8::try_from(ch).unwrap() % 8) / 8.0;
            let (x, y) = (2.0 + 7.0 * f32::from(u8::try_from(col).unwrap()), 1.0 + 12.0 * f32::from(u8::try_from(row).unwrap()));
            frame_b.add_stretch((x, y, frame_b.slot_row(y)), (7.0, 12.0), Color::rgb(shade, 0.4, 1.0 - shade), FaceId::new(0), romacs_display_protocol::frame_glyphs::StretchLook::default());
        }
    }
    frame.window_cursors.push(WindowCursor {
        window_id: DisplayWindowId::new(1),
        x: 9.0,
        y: 1.0,
        width: 7.0,
        height: 12.0,
        style: CursorStyle::FilledBox,
        color: Color::rgb(1.0, 0.5, 0.0),
        cursor_fg: Color::rgb(0.05, 0.05, 0.05),
        active: true,
        char_cell: None,
    });
    frame
}

/// FRAME's root pass through RENDER onto a new target, read back.
fn root(renderer: &mut WgpuRenderer, render: &mut GuiFrameRenderState, frame: &FrameGlyphBuffer) -> Vec<u8> {
    let target = target(renderer);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    render_frame_root_glyphs(renderer, render, &view, frame, mapping(frame, W, H), true);
    pixels(renderer, &target)
}

#[test]
fn a_reset_drops_the_root_rows_and_the_next_frame_is_drawn_whole() {
    let mut a = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("real device A required");
    let mut render = GuiFrameRenderState::new(42, a.device(), 1.0);
    // A frame drawn, then one drawn mostly from its rows.
    root(&mut a, &mut render, &text("second"));
    root(&mut a, &mut render, &text("secXnd"));
    assert!(render.compositor.root_picture.is_some(), "the root pass kept its rows");
    let mut manager = GuiFrameWindowManager::new();
    let mut window = GuiFrameWindowState::pending(42, W, H, String::new());
    window.render = render;
    manager.set_primary_pending(window);
    drop(a);
    manager.clear_gpu_resident_state();
    let render = &mut manager.primary_window_mut().unwrap().render;
    assert!(render.compositor.root_picture.is_none(), "the rows went with their device");
    let mut b = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("real device B required");
    render.populate_glyph_atlas(b.device(), 1.0);
    let frame = text("secXnd");
    let after_reset = root(&mut b, render, &frame);
    drop(b);
    // A fresh renderer and window state drawing the same frame whole.
    let mut c = romacs_renderer_wgpu::gpu_policy::test_gpu::renderer(W, H).expect("real device C required");
    let mut fresh = GuiFrameRenderState::new(43, c.device(), 1.0);
    let target = target(&c);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    c.render_frame_glyphs(&view, &frame, fresh.compositor.glyph_atlas.as_mut().unwrap(), mapping(&frame, W, H), true);
    assert_eq!(after_reset, pixels(&c, &target), "the first frame after a reset is the whole pass's pixels");
}
