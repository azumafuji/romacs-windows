//! The scene graph's GPU pass: draws a [`draw::DrawList`] into textures.
//!
//! Every target of the list renders in list order (the list's dependency
//! order, so a target group is complete before anything samples it) into a
//! 4× multisampled attachment, resolved once into the target's sRGB texture.
//! Within a target, items draw in paint order through three pipelines over the
//! renderer's existing vertex layouts:
//!
//! - rects: SDF terms on [`RoundedRectVertex`](crate::vertex::RoundedRectVertex)
//!   (shadow, glow, fill and stroke of one distance field);
//! - paths: lyon triangles on [`RectVertex`](crate::vertex::RectVertex), cached
//!   per node revision;
//! - samples of earlier targets, images and shader surfaces through the
//!   same rounded-rect distance.
//!
//! The output textures hold linear premultiplied colour; a compositor samples
//! them as premultiplied. Timestamps bracket every target's pass when the
//! device has timestamp queries.

mod batch;
mod color;
mod encode;
mod paths;
mod pipelines;
mod rects;
mod targets;
mod timing;

pub use romacs_scene::draw;
pub(crate) use timing::TargetTiming;

use crate::image_cache::ImageCache;
use crate::shader_surface_cache::ShaderSurfaceCache;
use batch::{Batch, Pipe, Scissor};
use draw::{Item, NodeId, Paint, Source, Target, TargetId};
use crate::vertex::draw_count;
use romacs_display_protocol::px;
use rustc_hash::FxHashSet;

/// Why the pass refused a draw list; nothing was drawn.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SceneError {
    #[error("scene draw list has no targets")]
    Empty,
    #[error("scene target {} has unusable size {size:?}", target.0)]
    TargetSize { target: TargetId, size: [u32; 2] },
    #[error("scene node {node} in target {} samples target {}, which is not earlier in the list", target.0, sampled.0)]
    SampleOrder {
        target: TargetId,
        node: NodeId,
        sampled: TargetId,
    },
    #[error("scene target {} appears twice", .0.0)]
    DuplicateTarget(TargetId),
}

/// An item the pass skipped, and why; the rest of the list still draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skipped {
    MissingSource(NodeId),
}

/// What one render did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneStats {
    pub draws: u32,
    pub vertices: u32,
    /// Path tessellations run (cache misses).
    pub tessellations: u64,
    pub skipped: Vec<Skipped>,
}

/// Textures a sample may name besides the list's own targets.
pub trait SceneSources {
    fn view(&self, source: Source) -> Option<&wgpu::TextureView>;
}

/// No external sources.
impl SceneSources for () {
    fn view(&self, _: Source) -> Option<&wgpu::TextureView> {
        None
    }
}

/// The renderer's image and shader-surface caches (a model's picture is a
/// shader surface too).
#[derive(Clone, Copy, Default)]
pub struct CacheSources<'a> {
    pub images: Option<&'a ImageCache>,
    pub surfaces: Option<&'a ShaderSurfaceCache>,
}

impl SceneSources for CacheSources<'_> {
    fn view(&self, source: Source) -> Option<&wgpu::TextureView> {
        match source {
            Source::Image(id) => Some(
                &self
                    .images?
                    .get(romacs_display_protocol::ImageId::new(id))?
                    .view,
            ),
            Source::Surface(id) => Some(&self.surfaces?.get(id)?.view),
            Source::Target(_) => None,
        }
    }
}

/// Draws one placement's lists. Target ids are scene node ids and a render
/// releases the targets its list does not name, so each placement keeps its
/// own pass.
pub struct ScenePass {
    pipelines: pipelines::Pipelines,
    paths: paths::PathCache,
    targets: targets::TargetPool,
    timer: Option<timing::SceneTimer>,
    max_dimension: u32,
}

impl ScenePass {
    /// `texture_layout` is the renderer's texture + sampler bind group
    /// layout (the glyph atlas's), shared by every sampled texture.
    #[must_use]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        Self {
            pipelines: pipelines::Pipelines::new(device, texture_layout),
            paths: paths::PathCache::default(),
            targets: targets::TargetPool::default(),
            timer: timing::SceneTimer::new(device, queue),
            max_dimension: device.limits().max_texture_dimension_2d,
        }
    }

    /// Record `list` at device `scale` into `encoder`. Targets missing from
    /// `list` are released.
    ///
    /// # Errors
    ///
    /// Rejects an empty list, invalid target sizes, duplicate targets or
    /// references to a target that has yet to render. Validation precedes
    /// all drawing and changes to the target pool.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        list: &draw::DrawList,
        scale: f32,
        sources: &dyn SceneSources,
    ) -> Result<SceneStats, SceneError> {
        let scale = f64::from(scale);
        let sizes = targets::validate(list, scale, self.max_dimension)?;
        let mut stats = SceneStats::default();
        let tessellations = self.paths.tessellations;
        let timer = self.timer.as_ref().filter(|t| t.begin(list.targets.len()));
        for (index, (target, size)) in list.targets.iter().zip(sizes).enumerate() {
            let batch = build(target, size, scale, sources, &mut self.paths, &mut stats);
            stats.draws = stats.draws.saturating_add(draw_count(&batch.cmds));
            stats.vertices = stats.vertices
                .saturating_add(draw_count(&batch.rects))
                .saturating_add(draw_count(&batch.fills));
            // All sampled targets precede this one, as validated above.
            let uploaded = encode::upload(device, &self.pipelines, &self.targets, sources, batch);
            let texture = self.targets.ensure(device, &self.pipelines.uniform_layout, target.id, size);
            uploaded.encode(
                queue, encoder, &self.pipelines, texture, target.clear,
                timer.and_then(|t| t.writes(index)),
            );
        }
        let live: FxHashSet<TargetId> = list.targets.iter().map(|t| t.id).collect();
        self.targets.retain(&live);
        self.paths.sweep();
        if let Some(timer) = timer {
            timer.resolve(encoder, list.targets.iter().map(|t| t.id).collect());
        }
        stats.tessellations = self.paths.tessellations - tessellations;
        Ok(stats)
    }

    /// Call once the encoder given to [`Self::render`] has been submitted.
    pub fn submitted(&self) {
        if let Some(timer) = &self.timer {
            timer.submitted();
        }
    }

    /// GPU time per target of the latest timed render, once it is readable
    /// (after the device has been polled past it).
    #[must_use]
    pub fn take_timings(&self) -> Option<Vec<TargetTiming>> {
        self.timer.as_ref()?.take()
    }

    #[must_use]
    pub fn view(&self, id: TargetId) -> Option<&wgpu::TextureView> {
        Some(&self.targets.get(id)?.view)
    }

    #[must_use]
    pub fn texture(&self, id: TargetId) -> Option<&wgpu::Texture> {
        Some(&self.targets.get(id)?.texture)
    }

    /// GPU bytes the pass holds in target textures.
    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        self.targets.resident_bytes()
    }
}

/// One target's geometry, in paint order.
fn build(
    target: &Target,
    size: [u32; 2],
    scale: f64,
    sources: &dyn SceneSources,
    paths: &mut paths::PathCache,
    stats: &mut SceneStats,
) -> Batch {
    let mut batch = Batch::default();
    for item in &target.items {
        if item.opacity <= 0.0 {
            continue;
        }
        let Some(scissor) = scissor(item, size, scale) else {
            continue;
        };
        let (transform, opacity) = (item.transform, item.opacity);
        match &item.paint {
            Paint::Rect(paint) => {
                let quads = rects::rect_quads(paint, transform, opacity, scale);
                batch.push_rects(Pipe::Rect, scissor, quads);
            }
            Paint::Path(paint) => {
                let mesh = paths.mesh(item.node, paint, transform, scale);
                let start = draw_count(&batch.fill_indices);
                paths::emit(
                    &mesh,
                    paint,
                    transform,
                    opacity,
                    scale,
                    &mut batch.fills,
                    &mut batch.fill_indices,
                );
                batch.push_fill(scissor, start);
            }
            Paint::Sample(paint) => {
                let present = matches!(paint.source, Source::Target(_))
                    || sources.view(paint.source).is_some();
                if !present {
                    stats.skipped.push(Skipped::MissingSource(item.node));
                    continue;
                }
                let straight = !matches!(paint.source, Source::Target(_));
                let quad = rects::sample_quad(
                    paint.rect,
                    paint.radius,
                    straight,
                    transform,
                    opacity,
                    scale,
                );
                batch.push_rects(Pipe::Sample(paint.source), scissor, quad);
            }
        }
    }
    batch
}

/// The item's clip in device pixels within the target; `None` when empty.
fn scissor(item: &Item, size: [u32; 2], scale: f64) -> Option<Scissor> {
    let full = kurbo::Rect::new(0.0, 0.0, f64::from(size[0]), f64::from(size[1]));
    let clip = match item.clip {
        Some(clip) => kurbo::Affine::scale(scale)
            .transform_rect_bbox(clip)
            .intersect(full),
        None => full,
    };
    let (x0, y0) = (clip.x0.floor().max(0.0), clip.y0.floor().max(0.0));
    let (x1, y1) = (clip.x1.ceil().min(full.x1), clip.y1.ceil().min(full.y1));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0].map(px::extent64))
}
