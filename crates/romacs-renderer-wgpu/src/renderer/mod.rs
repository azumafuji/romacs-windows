//! wgpu GPU-accelerated scene renderer.

use std::sync::Arc;
mod deferred_resource;
use super::image_cache::ImageCache;
mod geometry;

/// The media budget unless `ROMACS_MEDIA_BUDGET_MB` sets one: 256 MiB.
const DEFAULT_MEDIA_LIMIT: usize = 256 * 1024 * 1024;

mod box_tessellation;
mod child_frames;
pub use child_frames::{ChildPreparationError, PreparedChildFrame};
mod glyph_pass;
mod text_geometry;
mod cursor_look;
pub use cursor_look::cursor_light_outset;
mod cursor_presentation;
mod draw;
mod documents;
mod dynamic_buffer;
pub mod external_surfaces;
mod frame_submission;
mod paint;
mod panes;
mod target;
pub use target::{NativeContentPlacement, RenderTarget};
mod frame_pass;
mod glyphs;
mod gpu_budget;
pub(crate) use gpu_budget::GpuBudget;
pub use gpu_budget::{BudgetExceeded, GpuBudgetOwner, UnpooledTexture};
mod layer_backgrounds;
mod layer_chrome;
mod busy_logo;
pub use busy_logo::BusyPlateCache;
mod layer_media;
mod layer_text;
mod media;
mod models;
mod clip;
mod overhang;
mod pipelines;
mod resources;
mod rows;
pub use rows::RowCache;
mod scene_placements;
mod scissor;
mod snapshot_pool;
pub(crate) use snapshot_pool::{SnapshotPool, SnapshotResources};
pub use snapshot_pool::{SnapshotLease, SnapshotSize, texture_bytes};
mod motion;
mod rule;
mod stats;
mod svg_mask;
mod tree_connector;
mod ui_overlays;
pub(crate) use resources::*;
pub use stats::*;

/// GPU-accelerated renderer using wgpu.
pub struct WgpuRenderer {
    pub(crate) device: Arc<wgpu::Device>,
    pub(crate) queue: Arc<wgpu::Queue>,
    pub(super) surface_format: wgpu::TextureFormat,
    /// Render pipelines
    pub(super) pipelines: Arc<Pipelines>,
    draw_parameters: draw::DrawParameterCache,
    submissions: frame_submission::FrameSubmissions,
    /// Texture/media caches
    pub(super) caches: RenderCaches,
    /// Uploaded native models and their GPU budget (model/store.rs).
    pub(super) models: models::ModelCache,
    /// Document surfaces and their page pictures (document/mod.rs).
    pub(super) documents: documents::DocumentCache,
    /// Scene placements drawn into surfaces (`scene_placements.rs`).
    pub(super) scene_placements: scene_placements::ScenePlacements,
    /// Bounded asynchronous timestamp queries for frame-content passes.
    pub(super) root_gpu_timer: crate::root_gpu_timing::RootGpuTimer,
    /// Pane chrome quads the root passes drew since the last take.
    pub(super) pane_quads: usize,
    /// Per-frame reusable vertex upload arenas
    pub(super) arenas: VertexArenas,
    pub(super) width: u32,
    pub(super) height: u32,
    /// Display scale factor (physical pixels / logical pixels)
    pub(super) scale_factor: f32,
    /// The bytes images and charged shader surfaces may hold before an
    /// over-budget surface charge evicts (`register_surface_bytes`).
    pub(super) media_limit: usize,
    /// The single owner of every pooled full-frame texture, and the one
    /// ceiling every full-frame texture the render thread owns is measured
    /// against (`snapshot_pool.rs`, `gpu_budget.rs`).
    pub(super) snapshots: SnapshotPool,

    /// How cursors are drawn (`romacs-cursor-look-*`).
    pub cursor_look: romacs_display_protocol::CursorLookConfig,
    /// Whether the frame has the focus, which lights its cursor; the
    /// compositor sets it before each frame.
    pub cursor_focused: bool,
    pub glyph_stats: GlyphRenderStats,
    /// Absolute time this frame's animation samples target (the frame tick's
    /// target presentation time). Set by the runtime before each render so
    /// time-driven effects sample one consistent instant instead of reading
    /// the wall clock mid-draw.
    /// The one time sample every effect in this frame dates itself to.
    ///
    /// Set once per frame from the scheduler's tick, so two effects drawn in
    /// the same frame cannot disagree about what time it is.
    pub(super) frame_sample: romacs_display_protocol::frame_time::FrameSample,
}

/// Only fully opaque frames can use the coverage pipelines that bake in
/// the background. Every translucent value requires compositing.
fn is_opaque(alpha: f32) -> bool {
    alpha.eq(&1.0)
}

impl WgpuRenderer {
    /// An offscreen renderer WIDTH by HEIGHT on DEVICE and QUEUE: no surface,
    /// scale 1. Tests take theirs from `gpu_policy::test_gpu::renderer`.
    #[must_use]
    pub fn offscreen(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>, width: u32, height: u32) -> Self {
        Self::create_renderer_internal(
            device,
            queue,
            None,
            width,
            height,
            1.0,
        )
    }

    /// Create a new `WgpuRenderer` using an existing device and queue.
    ///
    /// This is useful when you need to share the wgpu device with other components,
    /// such as when surfaces are created with a specific device.
    ///
    /// The `surface_format` parameter specifies the texture format for render pipelines.
    /// This must match the format of the surface being rendered to.
    #[must_use]
    pub fn with_device(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        width: u32,
        height: u32,
        surface_format: wgpu::TextureFormat,
        scale_factor: f32,
    ) -> Self {
        Self::create_renderer_internal(
            device,
            queue,
            Some(surface_format),
            width,
            height,
            scale_factor,
        )
    }

    /// Internal helper that creates the renderer with the given device/queue.
    ///
    /// This handles pipeline and buffer creation, and is used by both `offscreen`
    /// and `with_device`.
    ///
    /// The `surface_format` parameter specifies the texture format for render pipelines.
    /// If None, defaults to `Bgra8UnormSrgb`.
    fn create_renderer_internal(
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
        surface_format: Option<wgpu::TextureFormat>,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Self {
        // Create bind group layout
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Uniform Bind Group Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let target_format = surface_format.unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb);
        let image_cache = ImageCache::new(&device);
        let shader_surface_cache = crate::shader_surface_cache::ShaderSurfaceCache::new(&device);
        let kit = pipelines::PipelineKit::new(&device, target_format, &bind_group_layout, image_cache.bind_group_layout());

        // Adapter read: the render epoch, minted once at construction.
        let render_start_time = romacs_display_protocol::frame_time::observe_platform_now();
        let root_gpu_timer = crate::root_gpu_timing::RootGpuTimer::new(&device);
        Self {
            device,
            queue,
            surface_format: target_format,
            pipelines: Arc::new(kit.pipelines()),
            draw_parameters: draw::DrawParameterCache::new(bind_group_layout),
            submissions: frame_submission::FrameSubmissions::default(),
            caches: RenderCaches { image: image_cache, surface: shader_surface_cache, mark_masks: std::collections::VecDeque::default() },
            root_gpu_timer,
            pane_quads: 0,
            arenas: VertexArenas::new(),
            models: models::ModelCache::new(),
            documents: documents::DocumentCache::default(),
            scene_placements: scene_placements::ScenePlacements::default(),
            media_limit: DEFAULT_MEDIA_LIMIT,
            snapshots: SnapshotPool::new(GpuBudget::new()),
            width,
            height,
            scale_factor,
            cursor_look: romacs_display_protocol::CursorLookConfig::default(),
            cursor_focused: true,
            glyph_stats: GlyphRenderStats::new(),
            frame_sample: romacs_display_protocol::frame_time::FrameSample::new(
                render_start_time,
                std::time::Duration::from_millis(16),
            ),
        }
    }

    /// Resize the render target.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.width = width;
        self.height = height;
    }

    /// Update the display scale factor (for multi-monitor DPI changes)
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        // Threshold above float noise but well below any real DPI step
        // (1.0 → 1.25 → 2.0 …); avoids needless texture recreation.
        let changed = (scale_factor - self.scale_factor).abs() > 0.001;
        self.scale_factor = scale_factor;
        if !changed {
            return;
        }
        // A monitor/DPI change: existing shader surfaces froze their physical
        // size at create, so resample them to the new scale to stay crisp,
        // then re-charge each surface whose byte cost changed
        // (image cache owns the composite layout/sampler these surfaces use).
        let rescaled = self.caches.surface.rescale(
            &self.device,
            self.caches.image.bind_group_layout(),
            self.caches.image.sampler(),
            self.surface_format,
            scale_factor,
        );
        for (id, width_px, height_px) in rescaled {
            let recreatable = self.caches.surface.charges.is_recreatable(id);
            self.register_surface_bytes(id, width_px, height_px, recreatable);
        }
    }

    /// Set the absolute time this frame's animation samples target
    /// (the frame tick's target presentation time).
    /// The time sample this frame's effects must date themselves to.
    #[must_use]
    pub fn frame_sample(&self) -> romacs_display_protocol::frame_time::FrameSample {
        self.frame_sample
    }

    pub fn set_frame_sample(&mut self, sample: romacs_display_protocol::frame_time::FrameSample) {
        self.frame_sample = sample;
    }

    /// Get the wgpu device.
    pub fn device(&self) -> &Arc<wgpu::Device> {
        &self.device
    }

    /// Get the wgpu queue.
    pub fn queue(&self) -> &Arc<wgpu::Queue> {
        &self.queue
    }

    /// Get the current width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Get the current height.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Get the current display scale factor.
    /// The pane chrome quads drawn since the last call (VM2-PANE-CHROME).
    pub fn take_pane_quads(&mut self) -> usize {
        std::mem::take(&mut self.pane_quads)
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Get the surface format
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_format
    }

    fn parameters(&self, size: [f32; 2]) -> draw::DrawParameters {
        self.parameters_with_alpha(size, 1.0)
    }

    /// Draw parameters carrying a global content-alpha multiplier.
    ///
    /// A translucent child frame scales every color it draws -- background,
    /// border, shadow and glyphs alike -- by one value, and carrying that in
    /// the shared uniform snapshot is what keeps the multiply out of every
    /// vertex builder.
    fn parameters_with_alpha(&self, size: [f32; 2], alpha: f32) -> draw::DrawParameters {
        self.draw_parameters.get(&self.device, crate::vertex::Uniforms::new(size, alpha))
    }

    /// Lease a full-frame texture from the snapshot pool.
    ///
    /// This is the only way to allocate one. A raw `create_texture` helper
    /// beside it would be a hole in the accounting, which is what
    /// `create_offscreen_texture` used to be.
    ///
    /// # Errors
    /// Returns the budget refusal if the pool cannot reserve the texture.
    pub fn acquire_snapshot(
        &mut self,
        size: SnapshotSize,
    ) -> Result<SnapshotLease, BudgetExceeded> {
        let device = &self.device;
        let layout = self.caches.image.bind_group_layout();
        let sampler = self.caches.image.sampler();
        let format = self.surface_format;
        self.snapshots.acquire(size, format, || {
            SnapshotResources::create(device, layout, sampler, size, format)
        })
    }

    /// What every full-frame GPU texture the render thread owns costs, and
    /// the ceiling it is measured against.
    pub fn gpu_budget(&self) -> &GpuBudget {
        self.snapshots.budget()
    }

    /// Report what every resident glyph-atlas page of one frame window costs.
    ///
    /// The atlas reports bytes because it is a page count, not one
    /// allocation — see [`UnpooledTexture::GlyphAtlas`].
    pub fn record_glyph_atlas_bytes(&mut self, owner: GpuBudgetOwner, bytes: u64) {
        self.snapshots
            .budget_mut()
            .record_glyph_atlas_bytes(owner, bytes);
    }

    /// Retire every census entry for a frame window that no longer exists.
    pub fn forget_gpu_budget_frame_window(&mut self, frame_window: u64) {
        self.snapshots
            .budget_mut()
            .forget_frame_window(frame_window);
    }

    /// Create a bind group for a texture view (usable with `image_pipeline`)
    pub fn create_texture_bind_group(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Offscreen Bind Group"),
            layout: self.caches.image.bind_group_layout(),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(self.caches.image.sampler()),
                },
            ],
        })
    }

    // ── Scroll Effect Implementations ─────────────────────────────────────
}
