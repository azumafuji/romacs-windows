//! Glyph quads batched by atlas page, and a character's ink past its row's
//! text area.
//!
//! An opaque coverage quad paints the text over its face's background. That
//! is right inside the text area, but past it (in a fringe or a layer's
//! padding) the face's background must not show: there the quad is cut off
//! and drawn apart, its coverage blended over what is already there.

use std::ops::Range;

use romacs_display_protocol::types::Rect;

use super::super::glyph_atlas::{AnyAtlasEntry, WgpuGlyphAtlas};
use super::super::vertex::CoverageGlyphInstance;
use super::GlyphRenderStats;
use super::clip::clip_geometry;
use super::dynamic_buffer::FrameVertexArena;

/// Glyph quads in draw order, and the runs of them on one atlas page.
pub(super) struct PageRuns<T> {
    quads: Vec<T>,
    /// Each run's first atlas entry, and the end of the run in `quads`.
    runs: Vec<(AnyAtlasEntry, usize)>,
}

impl<T> Default for PageRuns<T> {
    fn default() -> Self {
        Self { quads: Vec::new(), runs: Vec::new() }
    }
}

impl<T> PageRuns<T> {
    /// Add QUAD, which samples ENTRY, after the others.
    pub(super) fn push(&mut self, entry: AnyAtlasEntry, quad: T) {
        self.quads.push(quad);
        let end = self.quads.len();
        match self.runs.last_mut() {
            Some((first, run_end)) if first.page_id_value() == entry.page_id_value() => *run_end = end,
            _ => self.runs.push((entry, end)),
        }
    }

    /// Its quads, in draw order.
    pub(super) fn quads(&self) -> &[T] {
        &self.quads
    }

    /// The atlas entry each run of its quads samples.
    pub(super) fn entries(&self) -> impl Iterator<Item = AnyAtlasEntry> + '_ {
        self.runs.iter().map(|&(entry, _)| entry)
    }

    /// Add OTHER's quads after these, on their own pages, each as MAP
    /// makes it of its place in OTHER and itself.
    pub(super) fn extend_mapped(&mut self, other: &Self, mut map: impl FnMut(usize, T) -> T)
    where
        T: Copy,
    {
        for (entry, quads) in other.runs() {
            for at in quads.start as usize..quads.end as usize {
                self.push(entry, map(at, other.quads[at]));
            }
        }
    }

    /// Each run's atlas entry and the range of its quads.
    fn runs(&self) -> impl Iterator<Item = (AnyAtlasEntry, Range<u32>)> + '_ {
        let index = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
        let starts = std::iter::once(0).chain(self.runs.iter().map(|&(_, end)| end));
        self.runs.iter().zip(starts).map(move |(&(entry, end), start)| (entry, index(start)..index(end)))
    }
}

/// Where page runs draw from: an arena of the vertex type their quads cast to.
pub(super) type RunArena<'a, V> = (&'a wgpu::Device, &'a wgpu::Queue, &'a mut FrameVertexArena<V>);

/// Draw RUNS through PIPELINE from ARENA, one DRAW per run of quads on one
/// atlas page (given the pass and the run's quads); the pass's bind group 0
/// is the caller's.
pub(super) fn draw_page_runs<T: bytemuck::Pod, V: bytemuck::Pod>(
    pass: &mut wgpu::RenderPass<'_>,
    pipeline: &wgpu::RenderPipeline,
    runs: &PageRuns<T>,
    (device, queue, arena): RunArena<'_, V>,
    (atlas, stats): (&WgpuGlyphAtlas, &mut GlyphRenderStats),
    draw: impl Fn(&mut wgpu::RenderPass<'_>, Range<u32>),
) {
    let Some(upload) = arena.upload(device, queue, bytemuck::cast_slice(&runs.quads)) else { return };
    stats.glyph_vertex_buffer_creations += 1;
    pass.set_pipeline(pipeline);
    pass.set_vertex_buffer(0, upload.buffer_slice());
    for (entry, quads) in runs.runs() {
        match atlas.atlas_bind_group(entry) {
            Ok(group) => {
                pass.set_bind_group(1, group, &[]);
                stats.glyph_bind_group_changes += 1;
                draw(pass, quads);
                stats.glyph_draw_calls += 1;
            }
            Err(err) => tracing::warn!(?err, "skipping stale glyph batch"),
        }
    }
}

/// QUAD cut to CLIP, its atlas rect cut in the same proportion; None when
/// nothing of it is inside.
pub(super) fn clip_coverage(quad: CoverageGlyphInstance, clip: Option<&Rect>) -> Option<CoverageGlyphInstance> {
    let Some(clip) = clip else { return Some(quad) };
    let [left, top, right, bottom] = quad.bounds;
    let (width, height) = (right - left, bottom - top);
    let (x, y, w, h) = clip_geometry(left, top, width, height, Some(clip))?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let [u0, v0, u1, v1] = quad.uv;
    let u_at = |px: f32| u0 + (u1 - u0) * ((px - left) / width);
    let v_at = |py: f32| v0 + (v1 - v0) * ((py - top) / height);
    let (x1, y1) = (x + w, y + h);
    Some(CoverageGlyphInstance { bounds: [x, y, x1, y1], uv: [u_at(x), v_at(y), u_at(x1), v_at(y1)], ..quad })
}

/// Push QUAD, which samples ENTRY, to OPAQUE under STRICT, the text area
/// its face paints, and whatever of it INK, the room its character inks
/// in, lets past STRICT on either side to OVERHANG.
pub(super) fn push_coverage(
    (entry, quad): (AnyAtlasEntry, CoverageGlyphInstance),
    (strict, ink): (Option<Rect>, Option<Rect>),
    opaque: &mut PageRuns<CoverageGlyphInstance>,
    overhang: &mut PageRuns<CoverageGlyphInstance>,
) {
    if let Some(clipped) = clip_coverage(quad, strict.as_ref()) {
        opaque.push(entry, clipped);
    }
    let (Some(strict), Some(ink)) = (strict, ink) else { return };
    if ink == strict {
        return;
    }
    let [left, _, right, _] = quad.bounds;
    let end = strict.x + strict.width;
    if left >= strict.x && right <= end {
        return;
    }
    let strips = [
        Rect::new(ink.x, strict.y, strict.x - ink.x, strict.height),
        Rect::new(end, strict.y, ink.x + ink.width - end, strict.height),
    ];
    for strip in strips.iter().filter(|strip| strip.width > 0.0) {
        if let Some(clipped) = clip_coverage(quad, Some(strip)) {
            overhang.push(entry, clipped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_display_protocol::types::Px;

    /// An overstrike, the clipped quad drawn again a pixel over, is cut to
    /// the clip again, its atlas rect cut with it.
    #[test]
    fn shifted_overstrike_is_reclipped_with_uv_interpolation() {
        let quad = CoverageGlyphInstance { bounds: [10.0, 5.0, 20.0, 15.0], uv: [0.0, 0.0, 1.0, 1.0], fg_color: [1.0; 4], bg_color: [0.0; 4] };
        let clip = Rect::new(12.0, 5.0, 6.0, 10.0);
        let base = clip_coverage(quad, Some(&clip)).expect("base clipped");
        assert_eq!(base.bounds.map(Px), [12.0, 5.0, 18.0, 15.0].map(Px));
        assert!((base.uv[0] - 0.2).abs() < 1e-6 && (base.uv[2] - 0.8).abs() < 1e-6);
        let [left, top, right, bottom] = base.bounds;
        let shifted = CoverageGlyphInstance { bounds: [left + 1.0, top, right + 1.0, bottom], ..base };
        let reclipped = clip_coverage(shifted, Some(&clip)).expect("overstrike clipped");
        assert!(reclipped.bounds[2] <= 18.0);
        assert!(reclipped.uv[2] < base.uv[2], "the cut ink samples less of the atlas");
    }

    /// A quad wholly outside its clip draws nothing.
    #[test]
    fn a_quad_outside_its_clip_is_dropped() {
        let quad = CoverageGlyphInstance { bounds: [0.0, 0.0, 4.0, 4.0], uv: [0.0, 0.0, 1.0, 1.0], fg_color: [1.0; 4], bg_color: [0.0; 4] };
        assert!(clip_coverage(quad, Some(&Rect::new(10.0, 0.0, 4.0, 4.0))).is_none());
    }
}
