//! Inline media draw phases of `render_frame_glyphs` (z-order step 7):
//! images and shader surfaces.

use romacs_display_protocol::frame_glyphs::{FrameGlyph, FrameGlyphBuffer};
use romacs_display_protocol::surface_fit::{
    SurfaceFilter, SurfaceFit, SurfacePlacement, surface_clip, surface_place,
};

use crate::image_cache::ImageCache;
use crate::shader_surface_cache::{CachedShaderSurface, ShaderSurfaceCache};
use romacs_display_protocol::{ImageId, Rect};

use super::super::vertex::GlyphVertex;
use super::WgpuRenderer;
use super::frame_pass::FramePassCtx;

/// Keep the vertices contiguous for one arena upload. Binding keys stay in
/// presentation order, one for each six-vertex quad.
pub(super) struct MediaBatch<Key> {
    pub(super) keys: Vec<Key>,
    pub(super) vertices: Vec<[GlyphVertex; 6]>,
}

impl<Key: Copy> MediaBatch<Key> {
    fn new() -> Self {
        Self {
            keys: Vec::new(),
            vertices: Vec::new(),
        }
    }

    fn push(&mut self, key: Key, placement: SurfacePlacement, (dx, dy): (f32, f32)) {
        let mut rect = placement.rect;
        rect.x += dx;
        rect.y += dy;
        self.keys.push(key);
        self.vertices.push(textured_quad(rect, placement.uv));
    }

    fn draws(&self) -> impl Iterator<Item = (Key, std::ops::Range<u32>)> + '_ {
        self.keys
            .iter()
            .copied()
            .zip((0u32..).step_by(6).map(|start| start..start + 6))
    }
}

/// The quads of FRAME's surface glyphs that SURFACES holds, `offset` past
/// their places (a child frame's origin), each placed as its presentation
/// fits its texture (`surface_place`, which the hit test shares) and
/// clipped to its clip rect, at `scale` device pixels per logical one,
/// with the filter it samples through. Every visible glyph's surface is
/// noted referenced, and every one drawn stamped drawn; the root and
/// child-frame paths both gather here, so they cannot place a surface
/// differently.
pub(super) fn surface_quads(
    surfaces: &mut ShaderSurfaceCache,
    frame: &FrameGlyphBuffer,
    offset: (f32, f32),
    scale: f32,
) -> MediaBatch<(u32, SurfaceFilter)> {
    let mut quads = MediaBatch::new();
    for glyph in frame.rows.glyphs_where(|flags| flags.surfaces) {
        let FrameGlyph::Surface {
            surface_id,
            presentation,
            x,
            y,
            width,
            height,
            clip_rect,
            ..
        } = &*glyph
        else {
            continue;
        };
        let id = surface_id.get();
        let geometry = surfaces.get(id).map(CachedShaderSurface::geometry);
        // A surface not held yet is placed as a stretched one, to tell
        // whether it would show.
        let (fit, texture) = geometry.unwrap_or((SurfaceFit::Fill, (1, 1)));
        let placed = surface_place(*presentation, fit, (*x, *y, *width, *height), texture, scale);
        let Some(placement) = placed.and_then(|p| surface_clip(p, clip_rect.as_ref())) else {
            continue;
        };
        surfaces.note_referenced(id);
        if geometry.is_none() {
            tracing::warn!("shader surface {id} not found in cache");
            continue;
        }
        surfaces.mark_drawn(id);
        quads.push((id, presentation.filter), placement, offset);
    }
    quads
}

/// Untinted (white) textured quad spanning the full u range and the given
/// (possibly clip-trimmed) v range.
pub(super) fn textured_quad_vertices(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    tex_v_min: f32,
    tex_v_max: f32,
) -> [GlyphVertex; 6] {
    textured_quad(Rect::new(x, y, width, height), (0.0, tex_v_min, 1.0, tex_v_max))
}

fn textured_quad(rect: Rect, (u0, v0, u1, v1): (f32, f32, f32, f32)) -> [GlyphVertex; 6] {
    GlyphVertex::quad(
        [rect.x, rect.y, rect.right(), rect.bottom()],
        [u0, v0, u1, v1],
        [1.0; 4],
    )
}

/// Trim the two ends of an image span. Compute each UV cut against the
/// original length, preserving the image's fractional-pixel sampling.
fn trim_axis(start: f32, length: f32, lower: f32, upper: f32) -> Option<(f32, f32, f32, f32)> {
    let (mut origin, mut visible) = (start, length);
    let (mut first, mut last) = (0.0, 1.0);
    if origin < lower {
        let cut = lower - origin;
        if cut >= visible {
            return None;
        }
        origin = lower;
        visible -= cut;
        if length > 0.0 {
            first += cut / length;
        }
    }
    if origin + visible > upper {
        let cut = origin + visible - upper;
        if cut >= visible {
            return None;
        }
        visible -= cut;
        if length > 0.0 {
            last -= cut / length;
        }
    }
    Some((origin, visible, first, last))
}

fn image_placement(rect: Rect, clip: Option<Rect>) -> Option<SurfacePlacement> {
    let Some(clip) = clip else {
        return Some(SurfacePlacement {
            rect,
            uv: (0.0, 0.0, 1.0, 1.0),
        });
    };
    let (x, width, u0, u1) = trim_axis(rect.x, rect.width, clip.x, clip.right())?;
    let (y, height, v0, v1) = trim_axis(rect.y, rect.height, clip.y, clip.bottom())?;
    Some(SurfacePlacement {
        rect: Rect::new(x, y, width, height),
        uv: (u0, v0, u1, v1),
    })
}

fn image_quads(
    images: &ImageCache,
    frame: &FrameGlyphBuffer,
    offset: (f32, f32),
    chrome: bool,
) -> MediaBatch<ImageId> {
    let mut quads = MediaBatch::new();
    for glyph in frame.rows.glyphs_where(|flags| flags.images) {
        let FrameGlyph::Image {
            row_role,
            image_id,
            source_rect,
            x,
            y,
            width,
            height,
            clip_rect,
            ..
        } = &*glyph
        else {
            continue;
        };
        if row_role.is_chrome() != chrome {
            continue;
        }
        let Some(mut placed) = image_placement(Rect::new(*x, *y, *width, *height), *clip_rect) else {
            continue;
        };
        if placed.rect.width <= 0.0 || placed.rect.height <= 0.0 || images.get(*image_id).is_none() {
            continue;
        }
        let (u0, v0, u1, v1) = placed.uv;
        let (left, top) = source_rect.map_uv(u0, v0);
        let (right, bottom) = source_rect.map_uv(u1, v1);
        if bottom <= top {
            continue;
        }
        placed.uv = (left, top, right, bottom);
        tracing::debug!(
            "Rendering image {image_id} at ({x}, {y}) size {width}x{height} (clipped to {})",
            placed.rect.height
        );
        quads.push(*image_id, placed, offset);
    }
    quads
}

impl WgpuRenderer {
    /// The buffer's inline media over its text and under chrome (a
    /// floating pane header's pill shows over a browser or a document):
    /// its images, then its shader surfaces.
    pub(super) fn draw_buffer_media(&mut self, ctx: &mut FramePassCtx<'_, '_>) {
        // A frame without images is not looked through.
        if ctx.params.frame_glyphs.has_images() {
            self.draw_inline_images(ctx, false);
        }
        self.draw_inline_surfaces(ctx);
    }

    /// Draw inline images on top of text: chrome rows' (CHROME) over
    /// chrome backgrounds, or the others'.
    pub(super) fn draw_inline_images(&mut self, ctx: &mut FramePassCtx<'_, '_>, chrome: bool) {
        let quads = image_quads(
            &self.caches.image,
            ctx.params.frame_glyphs,
            ctx.params.offset,
            chrome,
        );
        let upload = self
            .arenas
            .image
            .upload(&self.device, &self.queue, quads.vertices.as_flattened());

        // Pipeline + uniforms are set even with zero images: the surface
        // phase that follows inherits this pipeline state.
        let render_pass = &mut ctx.pass;
        render_pass.set_pipeline(ctx.pipes.image());
        let Some(upload) = upload else {
            return;
        };
        render_pass.set_vertex_buffer(0, upload.buffer_slice());
        for (id, range) in quads.draws() {
            if let Some(cached) = self.caches.image.get(id) {
                render_pass.set_bind_group(1, &cached.bind_group, &[]);
                render_pass.draw(range, 0..1);
            }
        }
    }

    /// Draw inline shader surfaces (image pipeline, alpha blended; a
    /// premultiplied surface through the composition pipeline). Also
    /// stamps each composited surface as recently drawn so its animation
    /// demand and iTime clock stay live only while visible.
    ///
    /// `iMouse` is not touched here. Deciding which surface the pointer is over
    /// is a hit test against the presentation; the compositor resolves it and
    /// calls `surface_mouse_hover`.
    pub(super) fn draw_inline_surfaces(&mut self, ctx: &mut FramePassCtx<'_, '_>) {
        self.caches.surface.note_composite();
        let quads = surface_quads(
            &mut self.caches.surface,
            ctx.params.frame_glyphs,
            ctx.params.offset,
            self.scale_factor,
        );
        let image = &self.caches.image;
        for &(id, filter) in &quads.keys {
            self.caches.surface.charges.touch(id);
            if filter == SurfaceFilter::Nearest {
                self.caches.surface.ensure_nearest(
                    id,
                    &self.device,
                    image.bind_group_layout(),
                    image.nearest_sampler(),
                );
            }
        }

        let Some(upload) = self
            .arenas
            .image
            .upload(&self.device, &self.queue, quads.vertices.as_flattened())
        else {
            return;
        };

        let render_pass = &mut ctx.pass;
        render_pass.set_vertex_buffer(0, upload.buffer_slice());
        for ((id, filter), range) in quads.draws() {
            if let Some(cached) = self.caches.surface.get(id) {
                render_pass.set_pipeline(if cached.premultiplied {
                    ctx.pipes.composition()
                } else {
                    ctx.pipes.image()
                });
                render_pass.set_bind_group(1, cached.bind_group_for(filter), &[]);
                render_pass.draw(range, 0..1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_both_ends_remaps_the_original_image_span() {
        let image = Rect::new(0.25, 4.5, 16.0, 8.0);
        let clip = Rect::new(2.25, 5.5, 10.0, 6.0);
        let placed = image_placement(image, Some(clip));
        assert_eq!(
            placed,
            Some(SurfacePlacement { rect: clip, uv: (0.125, 0.125, 0.75, 0.875) })
        );
        let edge = Rect::new(image.right(), 4.5, 1.0, 1.0);
        assert_eq!(image_placement(image, Some(edge)), None);
    }

    #[test]
    fn media_batches_keep_offsets_and_bindings_in_draw_order() {
        let placement = SurfacePlacement {
            rect: Rect::new(1.0, 3.0, 5.0, 7.0),
            uv: (0.25, 0.0, 0.75, 0.5),
        };
        let mut batch = MediaBatch::new();
        batch.push(7, placement, (8.0, -2.0));
        batch.push(2, placement, (0.0, 0.0));
        assert_eq!(batch.draws().collect::<Vec<_>>(), [(7, 0..6), (2, 6..12)]);
        assert_eq!(
            batch.vertices[0][0],
            GlyphVertex { position: [9.0, 1.0], tex_coords: [0.25, 0.0], color: [1.0; 4] }
        );
        assert_eq!(
            batch.vertices[1][2],
            GlyphVertex { position: [6.0, 10.0], tex_coords: [0.75, 0.5], color: [1.0; 4] }
        );
    }
}
