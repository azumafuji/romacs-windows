//! The offscreen textures a frame composes *through*, and the accounting for
//! the ones the pool does not own.
//!
//! Owns: the native content lease, the single
//! place a refused GPU-budget lease is counted and logged, and the per-frame
//! census of this window's unpooled full-frame textures.
//!
//! Must not: draw, consume observations or publish presentation state. Optional
//! effects may degrade on budget pressure; required native/child composition
//! instead returns the typed retry without presenting incomplete pixels.

use crate::render_thread::frame_stats;
use crate::render_thread::frame_windows::GuiFrameRenderState;
use romacs_renderer_wgpu::{
    BudgetExceeded, GpuBudgetOwner, SnapshotLease, SnapshotSize, WgpuGlyphAtlas,
    WgpuRenderer,
};

/// Only the exact value 1.0 can bypass blending, including for a
/// background supplied by a scene rather than a native control.
fn opaque(alpha: f32) -> bool {
    alpha.to_bits() == 1.0_f32.to_bits()
}

/// Only provably opaque native output may bypass encoded-premultiplied
/// conversion. This same pure proof governs early obsolete-owner retirement.
fn native_content_required(render: &GuiFrameRenderState) -> bool {
    !opaque(render.applied_frame_alpha)
        || render
            .compositor
            .current_frame
            .as_ref()
            .is_some_and(|frame| !opaque(frame.background_alpha))
}

/// Native conversion and overlay insets require a charged content target;
/// allocation failure must not silently bypass their final boundary.
pub(super) fn native_content_target(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    surface: romacs_display_protocol::DrawableSurface,
) -> Result<Option<SnapshotLease>, super::surface::FrameRenderFailure> {
    if !native_content_required(render) {
        render.native_content_src = None;
        return Ok(None);
    }
    let size =
        SnapshotSize::new(surface.device_width().get(), surface.device_height().get()).unwrap();
    if !render
        .native_content_src
        .as_ref()
        .is_some_and(|lease| lease.size() == size)
    {
        render.native_content_src = None;
        render.native_content_src = Some(renderer.acquire_snapshot(size).map_err(|exceeded| {
            note_refused_full_frame_texture(&exceeded, "native content viewport");
            super::surface::FrameRenderFailure::WindowNotReady
        })?);
    }
    Ok(render.native_content_src.clone())
}

fn note_refused_full_frame_texture(exceeded: &BudgetExceeded, what: &'static str) {
    frame_stats::count(&frame_stats::FULL_FRAME_TEXTURE_REFUSALS);
    tracing::debug!(
        %exceeded,
        what,
        "GPU budget refused a full-frame texture; composing without it"
    );
}

/// Re-report every full-frame GPU texture this window owns that the
/// snapshot pool does not hand out.
///
/// Derived from live state once per frame rather than registered at
/// creation: a census that is re-stated every frame cannot drift, whereas
/// a charge/refund pair drifts the first time a release site is added
/// without a matching refund.
pub(super) fn report_unpooled_gpu_textures(
    renderer: &mut WgpuRenderer,
    render: &GuiFrameRenderState,
) {
    let owner = GpuBudgetOwner::FrameWindow(render.emacs_frame_id);
    let atlas_bytes = render
        .compositor
        .glyph_atlas
        .as_ref()
        .map_or(0, WgpuGlyphAtlas::resident_bytes);
    renderer.record_glyph_atlas_bytes(owner, atlas_bytes);
    let budget = renderer.gpu_budget();
    tracing::trace!(
        ?owner,
        pooled_bytes = budget.pooled_bytes(),
        unpooled_bytes = budget.unpooled_bytes(),
        limit_bytes = budget.limit_bytes().get(),
        "full-frame GPU texture accounting"
    );
}

/// Native and child targets are admitted before acquisition or any presentation
/// sampling. Keep this order in one production entry point.
pub(super) struct FrameTargets {
    pub(super) picture: Option<SnapshotLease>,
    pub(super) native: Option<SnapshotLease>,
}

pub(super) fn prepare_frame_targets(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    surface: romacs_display_protocol::DrawableSurface,
) -> Result<FrameTargets, super::surface::FrameRenderFailure> {
    let size =
        SnapshotSize::new(surface.device_width().get(), surface.device_height().get()).unwrap();
    // A dropped unpooled picture must stop charging admission in this retry,
    // not in a successful draw which that stale census could prevent.
    report_unpooled_gpu_textures(renderer, render);
    // Reclaim only ownership proven obsolete, before mandatory child admission.
    // No surface, motion sample or interactive projection is consumed.
    if !native_content_required(render)
        || render
            .native_content_src
            .as_ref()
            .is_some_and(|lease| lease.size() != size)
    {
        render.native_content_src = None;
    }
    let picture = prepare_child_targets(renderer, render, size)?;
    let native = native_content_target(renderer, render, surface)?;
    Ok(FrameTargets {
        picture,
        native,
    })
}

/// Required child pictures are not optional visual decoration. Reserve this
/// before surface acquisition and return the existing retry outcome on pressure.
pub(super) fn mandatory_child_target(
    renderer: &mut WgpuRenderer,
    required: bool,
    size: SnapshotSize,
) -> Result<Option<SnapshotLease>, super::surface::FrameRenderFailure> {
    if !required {
        return Ok(None);
    }
    renderer.acquire_snapshot(size).map(Some).map_err(|exceeded| {
        frame_stats::count(&frame_stats::FULL_FRAME_TEXTURE_REFUSALS);
        tracing::debug!(%exceeded, "mandatory child composition not ready; retrying without present");
        super::surface::FrameRenderFailure::WindowNotReady
    })
}

#[cfg(test)]
mod tests;

/// Preflight child composition before acquiring a surface or advancing any
/// presentation/projection state. The lease remains local until admitted.
pub(super) fn prepare_child_targets(
    renderer: &mut WgpuRenderer,
    render: &mut GuiFrameRenderState,
    size: SnapshotSize,
) -> Result<Option<SnapshotLease>, super::surface::FrameRenderFailure> {
    let sample = renderer.frame_sample();
    let needs_picture = render.compositor.child_frames.all_drawn(sample).any(|(entry, (alpha, _))| {
        !opaque(entry.frame.background_alpha) || alpha < 1.0
    });
    mandatory_child_target(renderer, needs_picture, size)
}
