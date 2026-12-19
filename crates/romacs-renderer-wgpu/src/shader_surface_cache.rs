//! GPU cache for shader surfaces. Each entry owns a texture and the bind
//! group the inline-media composite phase samples; each animated or dirtied
//! surface gets one offscreen pass per frame with the user's compiled
//! pipeline, and `charges` holds what each costs the media budget.
//!
//! Battery policy: a surface re-renders only while it was composited
//! recently (`mark_drawn` stamps `active_until`); scrolled offscreen, its
//! demand lapses and `iTime` freezes until it is shown again.

use romacs_display_protocol::{SurfaceFit, px};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::shader_surface::{SurfaceShaderLanguage, SurfaceUniformInit, uniform_accessor_name};
use program::Program;

/// Largest allowed surface edge in physical pixels (matches
/// `ImageCache::MAX_TEXTURE_SIZE`).
pub(crate) const MAX_SURFACE_SIZE: u32 = 4096;

/// SCALE when it is a usable display scale (finite and positive), else 1.
fn usable_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

/// How long after its last composite a surface still counts as visible for
/// animation demand.
const ACTIVE_GRACE: Duration = Duration::from_millis(500);

pub struct CachedShaderSurface {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// Bind group for the inline-media composite phase (image pipeline
    /// layout: texture + sampler).
    pub composite_bind_group: wgpu::BindGroup,
    /// Only user shaders have a pipeline, uniform buffer and frame clock.
    program: Option<Program>,
    /// `iMouse` uniform: xy = last hover position in physical pixels
    /// (Shadertoy convention: origin bottom-left, y-up), updated by
    /// `set_mouse_uv` while the pointer is over the composited quad and
    /// persisting when it leaves. zw = click state (`set_mouse_press_uv` /
    /// `set_mouse_release`): the press position, positive while a button is
    /// held, negated after release, 0 until the first click ever.
    mouse: [f32; 4],
    /// Logical (scale-independent) size the surface was created with. Physical
    /// `width_px`/`height_px` are derived from it via `clamp_size`; kept so a
    /// DPI change can recompute the physical size EXACTLY as create would,
    /// with no accumulating round-trip drift across repeated rescales.
    width: u32,
    height: u32,
    width_px: u32,
    height_px: u32,
    scale: f32,
    /// The texture holds premultiplied colour (a scene placement's root);
    /// every other surface holds straight alpha.
    pub premultiplied: bool,
    /// How a glyph whose `:fit` is the default fits the texture
    /// (`present.rs`): native for another process's pictures, else fill.
    default_fit: SurfaceFit,
    /// `composite_bind_group` sampling nearest, made for the first glyph
    /// that asks (`:filter nearest`), gone with the view it samples.
    nearest_bind_group: Option<wgpu::BindGroup>,
}

impl CachedShaderSurface {
    fn new(
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        composite_bind_group: wgpu::BindGroup,
        (width, height): (u32, u32),
        (width_px, height_px): (u32, u32),
    ) -> Self {
        Self {
            texture,
            view,
            composite_bind_group,
            program: None,
            mouse: [0.0; 4],
            width,
            height,
            width_px,
            height_px,
            scale: 1.0,
            premultiplied: false,
            default_fit: SurfaceFit::Fill,
            nearest_bind_group: None,
        }
    }

    fn mouse_position(&self, u: f32, v: f32) -> [f32; 2] {
        [u * px::of(self.width_px), (1.0 - v) * px::of(self.height_px)]
    }

    fn invalidate(&mut self) {
        if let Some(program) = &mut self.program {
            program.invalidate();
        }
    }
}

/// A rendered-texture surface entry built by
/// [`ShaderSurfaceCache::prepare_rendered`] and not yet installed.
pub(crate) struct PreparedSurface(CachedShaderSurface);

impl PreparedSurface {
    /// The same entry, marked as holding premultiplied colour, so the
    /// composite paths blend it premultiplied.
    pub fn premultiplied(mut self) -> Self {
        self.0.premultiplied = true;
        self
    }
}

/// Each surface's content revision, stamped from a clock when its texture is
/// installed or written outside the glyph pass (a retained raster records
/// the revisions it composited), and the surfaces installed, written or
/// freed since the last `take_written`.
#[derive(Default)]
struct SurfaceRevisions {
    stamps: HashMap<u32, u64>,
    clock: u64,
    written: std::collections::HashSet<u32>,
}

impl SurfaceRevisions {
    fn note_written(&mut self, id: u32) {
        self.clock += 1;
        self.stamps.insert(id, self.clock);
        self.written.insert(id);
    }
}

pub struct ShaderSurfaceCache {
    surfaces: HashMap<u32, CachedShaderSurface>,
    uniform_bind_group_layout: wgpu::BindGroupLayout,
    /// Filtering sampler for `iChannel0`.
    channel_sampler: wgpu::Sampler,
    /// 1x1 texture bound when a channel is unbound or missing. Never written:
    /// wgpu zero-initializes textures, so it samples transparent black
    /// (Shadertoy's unbound-channel behavior).
    fallback_channel_view: wgpu::TextureView,
    /// Surface whose `iMouse.zw` is currently held positive by a button
    /// press; `set_mouse_release` negates it and clears this.
    pressed: Option<u32>,
    /// Surfaces composited since the last `take_drawn`, and whether a glyph
    /// composite ran at all (native model showing sets, design §6.2).
    drawn: std::collections::HashSet<u32>,
    composited: bool,
    /// Surfaces a glyph composite reached since `collect_referenced`, drawn
    /// or not: a glyph naming a surface the cache
    /// does not hold yet (a model still loading) is referenced but not
    /// drawn. A retained raster depends on these (design §6.2).
    referenced: std::collections::HashSet<u32>,
    /// Whether references are collected: only between a frame's
    /// `collect_referenced` and its `take_referenced`, so no reference
    /// history outlives the frame (SOL-REVIEW-3 SHOULD 1).
    collecting_referenced: bool,
    /// What was written to which surface, and when.
    revisions: SurfaceRevisions,
    pub(crate) charges: charges::SurfaceCharges,
}

impl ShaderSurfaceCache {
    /// The layout of a surface's bind group: its uniforms, a channel
    /// texture and the channel sampler.
    fn uniform_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let [channel, sampler] = crate::sampled_texture::bindings(1);
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shader Surface Uniforms"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                channel,
                sampler,
            ],
        })
    }

    #[must_use]
    pub fn new(device: &wgpu::Device) -> Self {
        let uniform_bind_group_layout = Self::uniform_layout(device);
        let channel_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Shader Surface Channel Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let (_, fallback_channel_view) =
            Self::make_texture(device, 1, 1, wgpu::TextureFormat::Rgba8UnormSrgb, false);
        Self {
            surfaces: HashMap::new(),
            uniform_bind_group_layout,
            channel_sampler,
            fallback_channel_view,
            pressed: None,
            drawn: std::collections::HashSet::new(),
            referenced: std::collections::HashSet::new(),
            collecting_referenced: false,
            composited: false,
            revisions: SurfaceRevisions::default(),
            charges: charges::SurfaceCharges::default(),
        }
    }

    #[must_use]
    pub fn get(&self, id: u32) -> Option<&CachedShaderSurface> {
        self.surfaces.get(&id)
    }

    /// Logical and physical size of surface `id` (tests).
    #[cfg(test)]
    pub(crate) fn sizes(&self, id: u32) -> Option<((u32, u32), (u32, u32))> {
        self.surfaces
            .get(&id)
            .map(|s| ((s.width, s.height), (s.width_px, s.height_px)))
    }

    /// How many surface references the collector holds (tests).
    #[cfg(test)]
    pub(crate) fn referenced_len(&self) -> usize {
        self.referenced.len()
    }

    /// Whether any shader surface exists at all.
    ///
    /// Every routing entry point here no-ops on an id it does not hold, so an
    /// empty cache means no pointer position can reach a uniform. Sessions
    /// without a single shader surface are the common case, and this lets the
    /// pointer path skip searching a frame's glyphs for one.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    fn clamp_size(width: u32, height: u32, scale: f32) -> (u32, u32) {
        let scale = usable_scale(scale);
        let edge = |v| px::extent((px::of(v) * scale).round()).clamp(1, MAX_SURFACE_SIZE);
        (edge(width), edge(height))
    }

    fn make_texture(
        device: &wgpu::Device,
        width_px: u32,
        height_px: u32,
        format: wgpu::TextureFormat,
        render_target: bool,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        if render_target {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Shader Surface"),
            size: wgpu::Extent3d {
                width: width_px,
                height: height_px,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    fn composite_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shader Surface Composite"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    /// Compile and install a WGSL or GLSL surface with the generated prelude.
    ///
    /// # Errors
    ///
    /// Device validation can reject a pipeline even after naga accepted its
    /// source. The error names the surface and leaves any existing entry intact.
    pub fn create_shader(
        &mut self,
        device: &wgpu::Device,
        composite_layout: &wgpu::BindGroupLayout,
        composite_sampler: &wgpu::Sampler,
        target_format: wgpu::TextureFormat,
        id: u32,
        language: SurfaceShaderLanguage,
        user_source: &str,
        uniforms: &[SurfaceUniformInit],
        width: u32,
        height: u32,
        scale: f32,
        animate: bool,
        fps: Option<u32>,
        channel0: Option<u32>,
    ) -> Result<(u32, u32), String> {
        let (width_px, height_px) = Self::clamp_size(width, height, scale);
        let pipeline = pipeline::compile(
            device, &self.uniform_bind_group_layout, target_format, language, user_source, uniforms,
        )
        .map_err(|err| format!("shader surface {id}: {err}"))?;

        let (texture, view) = Self::make_texture(device, width_px, height_px, target_format, true);
        let composite_bind_group = Self::composite_bind_group(device, composite_layout, composite_sampler, &view);

        // Sampling the texture a pass renders into is a wgpu validation error;
        // treat self-reference as unbound (transparent black).
        let channel0 = match channel0 {
            Some(channel) if channel == id => {
                tracing::warn!("shader surface {id}: :channel0 cannot reference itself; ignored");
                None
            }
            other => other,
        };

        let mut surface = CachedShaderSurface::new(
            texture, view, composite_bind_group, (width, height), (width_px, height_px),
        );
        surface.scale = usable_scale(scale);
        surface.program = Some(Program::new(device, pipeline, channel0, uniforms, animate, fps));
        self.surfaces.insert(id, surface);
        tracing::info!(
            "shader surface {id} created: {width_px}x{height_px}px animate={animate} channel0={channel0:?}"
        );
        Ok((width_px, height_px))
    }

    /// Create a static surface from raw RGBA8 pixels (stage 1: GPU texture
    /// from Lisp data, no shader).
    #[cfg(test)]
    pub(crate) fn create_pixels(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        composite_layout: &wgpu::BindGroupLayout,
        composite_sampler: &wgpu::Sampler,
        id: u32,
        data: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(u32, u32), String> {
        let width = width.clamp(1, MAX_SURFACE_SIZE);
        let height = height.clamp(1, MAX_SURFACE_SIZE);
        let expected = width as usize * height as usize * 4;
        if data.len() < expected {
            return Err(format!(
                "surface {id}: pixel data too short: {} bytes, need {expected}",
                data.len()
            ));
        }
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (texture, view) = Self::make_texture(device, width, height, format, false);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &data[..expected],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let composite_bind_group =
            Self::composite_bind_group(device, composite_layout, composite_sampler, &view);
        // Pixel data defines both the logical and the physical size.
        let size = (width, height);
        let surface = CachedShaderSurface::new(texture, view, composite_bind_group, size, size);
        self.surfaces.insert(id, surface);
        tracing::info!("pixel surface {id} created: {width}x{height}px");
        Ok((width, height))
    }

    /// Build the surface entry (its composite bind group) for a rendered
    /// texture without touching the cache. This is the fallible step, so a
    /// caller can stage it with other resources and commit all or nothing.
    pub(crate) fn prepare_rendered(
        device: &wgpu::Device,
        composite_layout: &wgpu::BindGroupLayout,
        composite_sampler: &wgpu::Sampler,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        (width, height): (u32, u32),
        (width_px, height_px): (u32, u32),
    ) -> Result<PreparedSurface, String> {
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let composite_bind_group =
            Self::composite_bind_group(device, composite_layout, composite_sampler, &view);
        let rejected = pollster::block_on(validation.pop());
        let exhausted = pollster::block_on(oom.pop());
        if let Some(error) = rejected.or(exhausted) {
            return Err(format!("composite bind group rejected: {error}"));
        }
        Ok(PreparedSurface(CachedShaderSurface::new(
            texture, view, composite_bind_group, (width, height), (width_px, height_px),
        )))
    }

    /// Install (or replace) surface `id` from [`Self::prepare_rendered`],
    /// the infallible step.
    pub(crate) fn install_prepared(&mut self, id: u32, prepared: PreparedSurface) {
        self.surfaces.insert(id, prepared.0);
        self.note_written(id);
    }

    /// Surface `id`'s texture was written outside the glyph pass (a page
    /// painted, a document drawn): a raster that composited it is stale.
    pub(crate) fn note_written(&mut self, id: u32) {
        self.revisions.note_written(id);
    }

    /// Surface `id`'s content revision; `None` for a surface never written.
    pub(crate) fn revision(&self, id: u32) -> Option<u64> {
        self.revisions.stamps.get(&id).copied()
    }

    /// The surfaces installed, written or freed since the last call.
    pub(crate) fn take_written(&mut self) -> std::collections::HashSet<u32> {
        std::mem::take(&mut self.revisions.written)
    }

    /// Resample every shader surface's render target to a new scale factor
    /// (DPI change / monitor move). Physical size is recomputed from the
    /// retained logical size EXACTLY as `create_shader` would at the new
    /// scale — no round-trip drift across repeated rescales — and `iTime`,
    /// uniforms, mouse, and animation state are preserved (the next
    /// `render_pending` rewrites `iResolution` from the updated fields, and
    /// re-renders because `dirty` is set). Pixel surfaces are content-defined
    /// and left untouched. Surface-to-surface `iChannel0` wiring self-heals:
    /// the internal channel lookup reads `surface.view`, which is replaced in
    /// place. Returns `(id, new_width_px, new_height_px)` for each surface
    /// whose physical size actually changed, so the caller can re-charge
    /// the new byte cost.
    pub fn rescale(
        &mut self,
        device: &wgpu::Device,
        composite_layout: &wgpu::BindGroupLayout,
        composite_sampler: &wgpu::Sampler,
        target_format: wgpu::TextureFormat,
        new_scale: f32,
    ) -> Vec<(u32, u32, u32)> {
        let new_scale = usable_scale(new_scale);
        let mut rescaled = Vec::new();
        for (id, surface) in &mut self.surfaces {
            if surface.program.is_none() {
                continue;
            }
            let (new_w, new_h) = Self::clamp_size(surface.width, surface.height, new_scale);
            surface.scale = new_scale;
            if new_w == surface.width_px && new_h == surface.height_px {
                continue;
            }
            let (texture, view) = Self::make_texture(device, new_w, new_h, target_format, true);
            let group = Self::composite_bind_group(device, composite_layout, composite_sampler, &view);
            surface.retarget(texture, view, group);
            surface.invalidate();
            rescaled.push((*id, new_w, new_h));
        }
        rescaled
    }

    /// Give shader surface `id` a new logical size, keeping its pipeline,
    /// uniforms and clock (a resize must not recompile the shader); it
    /// renders again on the next pass. The new physical size, or `None` for
    /// an unknown or pipeline-less surface.
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        composite_layout: &wgpu::BindGroupLayout,
        composite_sampler: &wgpu::Sampler,
        target_format: wgpu::TextureFormat,
        id: u32,
        width: u32,
        height: u32,
    ) -> Option<(u32, u32)> {
        let surface = self.surfaces.get_mut(&id).filter(|s| s.program.is_some())?;
        let (width_px, height_px) = Self::clamp_size(width, height, surface.scale);
        surface.width = width;
        surface.height = height;
        if (width_px, height_px) != (surface.width_px, surface.height_px) {
            let (texture, view) = Self::make_texture(device, width_px, height_px, target_format, true);
            let group = Self::composite_bind_group(device, composite_layout, composite_sampler, &view);
            surface.retarget(texture, view, group);
        }
        surface.invalidate();
        Some((width_px, height_px))
    }

    /// Update one named uniform; unknown names are ignored with a warning
    /// (the accessor set is fixed at create time).
    pub fn set_uniform(&mut self, id: u32, name: &str, value: [f32; 4]) {
        let Some(surface) = self.surfaces.get_mut(&id) else {
            tracing::warn!("set_uniform: no shader surface {id}");
            return;
        };
        if let Some(program) = &mut surface.program
            && program.set_uniform(name, value)
        {
            return;
        }
        tracing::warn!(
            "set_uniform: surface {id} has no uniform {name:?} (accessor {})",
            uniform_accessor_name(name)
        );
    }

    /// Route a hover position into `iMouse.xy`. `u`/`v` are the pointer's
    /// normalized position inside the composited quad (top-left origin, as
    /// drawn); they map to physical pixels in Shadertoy's bottom-left y-up
    /// convention. zw (click state) are left untouched. Sub-half-pixel moves
    /// neither rewrite nor dirty, so a static surface re-renders on real
    /// hover movement, not every frame the pointer rests on it.
    pub(crate) fn set_mouse_uv(&mut self, id: u32, u: f32, v: f32) {
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return;
        };
        if surface.program.is_none() {
            // Pixel-upload surfaces have no uniforms to route.
            return;
        }
        let [x, y] = surface.mouse_position(u, v);
        if (x - surface.mouse[0]).abs() <= 0.5 && (y - surface.mouse[1]).abs() <= 0.5 {
            return;
        }
        surface.mouse[0] = x;
        surface.mouse[1] = y;
        surface.invalidate();
    }

    /// Route a button press into `iMouse.zw` (Shadertoy click state). `u`/`v`
    /// map exactly like `set_mouse_uv` — normalized position inside the
    /// composited quad (top-left origin) to physical pixels, bottom-left y-up.
    /// zw stay positive while the button is held; `set_mouse_release` negates
    /// them. No dirty threshold: even a press at the previous position must
    /// re-render, because the sign flip is the signal.
    pub(crate) fn set_mouse_press_uv(&mut self, id: u32, u: f32, v: f32) {
        if self.pressed.is_some_and(|p| p != id) {
            // A new press landed on a different surface while another was
            // still held (multi-button corner) — release the old one so its
            // zw doesn't stay positive forever.
            self.set_mouse_release();
        }
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return;
        };
        if surface.program.is_none() {
            // Pixel-upload surfaces have no uniforms to route.
            return;
        }
        [surface.mouse[2], surface.mouse[3]] = surface.mouse_position(u, v);
        surface.invalidate();
        self.pressed = Some(id);
    }

    /// Surface ID's `iMouse`.
    pub(crate) fn mouse(&self, id: u32) -> Option<[f32; 4]> {
        self.surfaces.get(&id).map(|surface| surface.mouse)
    }

    /// End the click on whichever surface is pressed: negate `iMouse.zw`
    /// (Shadertoy "not pressed; last click was here"). No-op when nothing is
    /// pressed, so callers may invoke it on every button release.
    pub(crate) fn set_mouse_release(&mut self) {
        let Some(id) = self.pressed.take() else {
            return;
        };
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return;
        };
        surface.mouse[2] = -surface.mouse[2].abs();
        surface.mouse[3] = -surface.mouse[3].abs();
        surface.invalidate();
    }

    pub fn free(&mut self, id: u32) {
        if self.pressed == Some(id) {
            self.pressed = None;
        }
        if self.surfaces.remove(&id).is_some() {
            tracing::info!("shader surface {id} freed");
        }
        self.charges.uncharge(id);
        if self.revisions.stamps.remove(&id).is_some() {
            self.revisions.written.insert(id);
        }
    }

    /// Stamp a surface as composited this frame; animation demand and the
    /// iTime clock stay live for `ACTIVE_GRACE` past the last composite.
    pub(crate) fn mark_drawn(&mut self, id: u32) {
        self.composited = true;
        self.drawn.insert(id);
        if let Some(program) = self.surfaces.get_mut(&id).and_then(|s| s.program.as_mut()) {
            // LIFETIME, NOT PHASE: a real clock read, because the grace window
            // is compared against real clock reads in `has_active_surfaces`
            // and `active_animation_max_fps`, which the frame scheduler calls
            // outside a frame where no sample exists.
            program.activate_until(Instant::now() + ACTIVE_GRACE);
        }
    }

    /// A glyph composite pass reached a visible surface glyph for `id`,
    /// whether or not the cache holds a texture for it. Recorded only while
    /// a frame collects ([`Self::collect_referenced`]).
    pub(crate) fn note_referenced(&mut self, id: u32) {
        if self.collecting_referenced {
            self.referenced.insert(id);
        }
    }

    /// A frame starts: collect the references its passes make, until
    /// [`Self::take_referenced`].
    pub(crate) fn collect_referenced(&mut self) {
        self.referenced.clear();
        self.collecting_referenced = true;
    }

    /// The surfaces referenced since [`Self::collect_referenced`]; ends the
    /// collection.
    pub(crate) fn take_referenced(&mut self) -> std::collections::HashSet<u32> {
        self.collecting_referenced = false;
        std::mem::take(&mut self.referenced)
    }

    /// A glyph composite pass ran (even one drawing no surface).
    pub(crate) fn note_composite(&mut self) {
        self.composited = true;
    }

    /// The surfaces composited since the last call; `None` when no glyph
    /// composite ran.
    pub(crate) fn take_drawn(&mut self) -> Option<std::collections::HashSet<u32>> {
        let drawn = std::mem::take(&mut self.drawn);
        std::mem::replace(&mut self.composited, false).then_some(drawn)
    }

}

mod pipeline;
mod program;
pub(crate) mod charges;
mod present;

#[cfg(test)]
mod tests;
