//! The overlays that exist because of something that just happened: the
//! IME pre-edit box and the busy indicator.
//!
//! What makes an overlay transient: it is not part of the window's shape. It
//! appears over the picture in response to composition starting or the
//! evaluator turning busy, and it goes away on its own.

use crate::render_thread::child_frames::ChildFrameManager;
use crate::render_thread::cursor::CursorTarget;
use crate::render_thread::frame_windows::{GuiFrameRenderState, ImePreedit};
use romacs_display_protocol::FrameGlyphBuffer;
use romacs_renderer_wgpu::WgpuRenderer;

#[derive(Debug, PartialEq)]
pub(in crate::render_thread) struct GuiFrameImeOverlay<'a> {
    pub text: &'a str,
    pub x: f32,
    pub y: f32,
    pub height: f32,
}

fn frame_ime_preedit_overlay<'a>(
    preedit: Option<&'a ImePreedit>,
    target: Option<CursorTarget>,
    root_frame_id: u64,
    child_frames: &ChildFrameManager,
) -> Option<GuiFrameImeOverlay<'a>> {
    let preedit = preedit?;

    let target = target?;
    let (offset_x, offset_y) = if target.frame_id != root_frame_id {
        child_frames
            .frames
            .get(&target.frame_id)
            .map(|entry| (entry.abs_x, entry.abs_y))
            .unwrap_or((0.0, 0.0))
    } else {
        (0.0, 0.0)
    };

    Some(GuiFrameImeOverlay {
        text: &preedit.text,
        x: target.x + offset_x,
        y: target.y + offset_y,
        height: target.height,
    })
}

/// The IME pre-edit panel `draw_panels` draws for RENDER: its text and
/// where, at the cursor's target.
#[cfg(test)]
pub(in crate::render_thread) fn ime_preedit_overlay(render: &GuiFrameRenderState) -> Option<GuiFrameImeOverlay<'_>> {
    frame_ime_preedit_overlay(
        render.input_method.preedit(),
        render.cursor.target_cloned(),
        render.emacs_frame_id,
        &render.compositor.child_frames,
    )
}

/// Draw the IME pre-edit panel. Menus and tooltips use native surfaces.
pub(in crate::render_thread::render_pass) fn draw_panels(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    surface_view: &wgpu::TextureView,
    width: u32,
    height: u32,
) {
    let ime_preedit = frame_ime_preedit_overlay(
        render.input_method.preedit(),
        render.cursor.target_cloned(),
        render.emacs_frame_id,
        &render.compositor.child_frames,
    );
    let glyph_atlas = render.compositor.glyph_atlas.as_mut().unwrap();

    if let Some(preedit) = ime_preedit {
        renderer.render_ime_preedit(
            surface_view,
            preedit.text,
            preedit.x,
            preedit.y,
            preedit.height,
            glyph_atlas,
            width,
            height,
        );
    }
}

/// Sample the busy mark at the expected presentation time.
pub(in crate::render_thread::render_pass) fn draw_busy(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    surface_view: &wgpu::TextureView,
    frame: &FrameGlyphBuffer,
    size: (u32, u32),
) {
    let Some(start) = render.overlays.busy_since else { return };
    let age = renderer.frame_sample().since_at_presentation(start);
    let glitch = render.overlays.busy_motion
        .then(|| romacs_display_protocol::busy_logo::BusyLogoSample::at(age).glitch)
        .flatten();
    render.overlays.busy_glitched = glitch.is_some();
    for mark in &render.overlays.busy_marks {
        let elapsed = renderer.frame_sample().since_at_presentation(mark.since);
        let label = if mark.computing { "Evaluating" } else { "Waiting" };
        for area in frame.busy_logo_areas(mark.owner.as_slice()) {
            let caption = render.compositor.glyph_atlas.as_mut().map(|atlas| (label, elapsed, atlas));
            renderer.render_busy_logo(surface_view, (frame, area), size, glitch, caption, &mut render.overlays.busy_plate);
        }
    }
}
