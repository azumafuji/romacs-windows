//! The editor's own picture for one frame: the glyphs, the child frames
//! stacked over them, and the overlays that live in the editor's coordinate
//! space rather than the window's.
//!
//! Owns: the root glyph pass (including the pointer selection handed to it),
//! the child-frame stack in its render order, and the content overlays —
//! scroll indicators.
//!
//! Must not: draw window chrome (that is `chrome`), pick a target view, or
//! decide whether the frame happens. It draws onto the view it is handed and
//! reports continued animation the only way this pass may: by marking the
//! frame dirty, so the scheduler asks for another one.
//!
//! A child frame from a stale font-catalog generation is skipped rather than
//! drawn: its glyph indices name fonts the current atlas no longer has, and
//! drawing it would resolve them against the wrong table.

use crate::render_thread::frame_stats;
use romacs_display_protocol::call_count;
use crate::render_thread::frame_windows::GuiFrameRenderState;

#[cfg(test)]
#[path = "scene/tests/scene_test.rs"]
mod tests;
use crate::render_thread::child_frames::{ChildDraw, ChildFrameEntry};
use crate::render_thread::state::ChildFrameStyle;
use romacs_renderer_wgpu::WgpuRenderer;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_frame_root_glyphs(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    surface_view: &wgpu::TextureView,
    frame: &romacs_display_protocol::frame_glyphs::FrameGlyphBuffer,
    present_mapping: romacs_display_protocol::PresentMapping,
    cursor_visible: bool,
) {
    frame_stats::count(&frame_stats::ROOT_GLYPH_PASSES);
    if let Some(atlas) = render.compositor.glyph_atlas.as_mut() {
        atlas.set_current_frame_fonts(frame.font_bindings());
    }
    // The cursor's light is the renderer's before any root is painted: a
    // child frame drawn after the root reads it too.
    renderer.cursor_focused = render.cursor.focused();
    let atlas = render.compositor.glyph_atlas.as_mut().unwrap();
    let rows = render.compositor.root_picture.get_or_insert_with(romacs_renderer_wgpu::RowCache::default);
    let replays = call_count::of(romacs_renderer_wgpu::cost::ROOT_REPLAYS);
    renderer.render_frame_rows(surface_view, frame, atlas, rows, present_mapping, cursor_visible);
    if call_count::of(romacs_renderer_wgpu::cost::ROOT_REPLAYS) > replays {
        frame_stats::count(&frame_stats::RETAINED_ROOT_BLITS);
    }

    // The root pass draws the panes (VM2-PANE-CHROME).
    frame_stats::add(&frame_stats::CHROME_DIVIDER_QUADS, renderer.take_pane_quads() as u64);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_frame_content_overlays(
    renderer: &mut WgpuRenderer,
    content_size: (u32, u32),
    render: &mut GuiFrameRenderState,
    surface_view: &wgpu::TextureView,
    frame: &romacs_display_protocol::frame_glyphs::FrameGlyphBuffer,
    cursor_visible: bool,
    child_frame_style: &ChildFrameStyle,
) -> Result<(), super::surface::FrameRenderFailure> {
    let sample = renderer.frame_sample();
    let target = romacs_renderer_wgpu::SnapshotSize::new(content_size.0, content_size.1)
        .ok_or(super::surface::FrameRenderFailure::WindowNotReady)?;
    let (shown, unseen) = shown_children(render, frame, sample, |clip| renderer.child_clip_shows(clip, target));
    let mut drawn = Vec::with_capacity(shown.len());
    let result = (|| {
        renderer.render_motion_overlays(surface_view, content_size, &frame.motion_overlays, ((0.0, 0.0), None, 1.0));
        for (item, (alpha, dy, clip_in_root)) in shown {
            let Some((child_entry, _)) = render.compositor.child_frames.drawn(item, sample) else { continue };
            let child_id = item.id();
            // Its animations painted over a copy, never over the retained
            // frame; a ghost shows the picture it was last drawn with, with
            // no cursor.
            let ghost = matches!(item, ChildDraw::Exiting(_));
            let painted = (!ghost).then(|| render.compositor.text_animations.painted_child(&child_entry.frame)).flatten();
            let child_frame = painted.as_ref().unwrap_or(&child_entry.frame);
            let prepared = prepare_child(child_frame, alpha, target, render.child_opacity_src.as_ref(), child_id)?;
            if let Some(atlas) = render.compositor.glyph_atlas.as_mut() {
                atlas.set_current_frame_fonts(child_frame.font_bindings());
            }
            draw_child(
                renderer,
                surface_view,
                prepared,
                (child_entry, child_frame, (render.emacs_frame_id, child_id)),
                (dy, clip_in_root, alpha),
                render.compositor.glyph_atlas.as_mut().unwrap(),
                (cursor_visible && !ghost, child_frame_style),
            );
            drawn.push((item, painted));
        }
        Ok(())
    })();
    // Restore the root font bindings even when a later child fails preparation.
    if let Some(atlas) = render.compositor.glyph_atlas.as_mut() {
        atlas.set_current_frame_fonts(frame.font_bindings());
    }
    result?;
    // Only a pass that succeeded drew anything to fade or resume from.
    render.compositor.child_frames.note_pass(sample, drawn, &unseen);
    if render.compositor.child_frames.animating() {
        render.mark_dirty();
    }
    Ok(())
}

/// CHILD (frame ID) prepared at ALPHA for a target of SIZE, composited
/// through its opacity picture.
fn prepare_child<'a>(
    child: &'a romacs_display_protocol::frame_glyphs::FrameGlyphBuffer,
    alpha: f32,
    size: romacs_renderer_wgpu::SnapshotSize,
    opacity_src: Option<&'a romacs_renderer_wgpu::SnapshotLease>,
    id: u64,
) -> Result<romacs_renderer_wgpu::renderer::PreparedChildFrame<'a>, super::surface::FrameRenderFailure> {
    romacs_renderer_wgpu::renderer::PreparedChildFrame::new(child, alpha, size, opacity_src).map_err(|error| {
        tracing::error!(?error, child_id = id, "child preparation rejected; retrying without present");
        super::surface::FrameRenderFailure::WindowNotReady
    })
}

/// The child frames and ghosts drawn over FRAME at SAMPLE, back-most first,
/// each with its alpha, offset and clip (`shown_child`), and those not
/// drawn: none with no pixel on the target (`on_target` of its clip).  A
/// live one not drawn is out of view: its animations stop asking for frames.
#[allow(clippy::type_complexity)]
fn shown_children(
    render: &mut GuiFrameRenderState,
    frame: &romacs_display_protocol::frame_glyphs::FrameGlyphBuffer,
    sample: romacs_display_protocol::frame_time::FrameSample,
    on_target: impl Fn(romacs_display_protocol::RootSurfaceRect) -> bool,
) -> (Vec<(ChildDraw, (f32, f32, romacs_display_protocol::RootSurfaceRect))>, Vec<ChildDraw>) {
    let compositor = &mut render.compositor;
    let (mut shown, mut unseen) = (Vec::new(), Vec::new());
    for item in compositor.child_frames.drawing_order() {
        let Some((entry, look)) = compositor.child_frames.drawn(item, sample) else { continue };
        if let Some(drawn) = shown_child(entry, look, frame).filter(|&(_, _, clip)| on_target(clip)) {
            shown.push((item, drawn));
            continue;
        }
        if matches!(item, ChildDraw::Live(_)) {
            compositor.text_animations.hide_child(&entry.frame);
        }
        unseen.push(item);
    }
    (shown, unseen)
}

/// How ENTRY's frame, at opacity and offset LOOK, is drawn over FRAME: its
/// alpha, its offset and its clip in the root; None when it is not drawn at
/// all (from a stale font catalog generation, faded out, or clipped away).
fn shown_child(
    entry: &ChildFrameEntry,
    (alpha, dy): (f32, f32),
    frame: &romacs_display_protocol::frame_glyphs::FrameGlyphBuffer,
) -> Option<(f32, f32, romacs_display_protocol::RootSurfaceRect)> {
    if entry.frame.font_catalog_generation != frame.font_catalog_generation {
        tracing::debug!(
            child_generation = entry.frame.font_catalog_generation.get(),
            root_generation = frame.font_catalog_generation.get(),
            "skipping retained child frame from a stale font catalog generation"
        );
        return None;
    }
    // A revealing frame rises into place with its clip; a ghost sinks.
    let clip = (alpha > 0.0).then(|| entry.risen_clip(dy)).flatten()?;
    Some((alpha, dy, clip))
}

/// Draw PREPARED, ENTRY's frame (CHILD, frame ID of PARENT), its
/// animations' overlays inside it: risen DY, cut to CLIP, at ALPHA.
#[allow(clippy::too_many_arguments)]
fn draw_child(
    renderer: &mut WgpuRenderer,
    surface_view: &wgpu::TextureView,
    prepared: romacs_renderer_wgpu::renderer::PreparedChildFrame<'_>,
    (entry, child, (parent, id)): (&ChildFrameEntry, &romacs_display_protocol::frame_glyphs::FrameGlyphBuffer, (u64, u64)),
    (dy, clip, alpha): (f32, romacs_display_protocol::RootSurfaceRect, f32),
    atlas: &mut romacs_renderer_wgpu::WgpuGlyphAtlas,
    (cursor_visible, style): (bool, &ChildFrameStyle),
) {
    tracing::debug!(
        parent_frame_id = parent,
        frame_id = id,
        x = entry.abs_x,
        y = entry.abs_y,
        width = child.width,
        height = child.height,
        alpha,
        glyphs = child.len(),
        "child_frame_lifecycle: render_child_frame_start"
    );
    renderer.render_child_frame_prepared(
        surface_view,
        prepared,
        entry.abs_x,
        entry.abs_y + dy,
        clip,
        atlas,
        cursor_visible,
        style.corner_radius,
        style.shadow_enabled,
        style.shadow_layers,
        style.shadow_offset,
        style.shadow_opacity,
    );
    tracing::debug!(parent_frame_id = parent, frame_id = id, "child_frame_lifecycle: render_child_frame_done");
}
