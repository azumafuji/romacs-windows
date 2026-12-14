//! A surface shader owns its uniform storage and animation clock together.
//! Static pixel uploads and rendered textures have neither.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use bytemuck::Zeroable;
use romacs_display_protocol::frame_time::{EventTime, FrameSample};
use romacs_display_protocol::px;

use super::ShaderSurfaceCache;
use crate::shader_surface::{
    SURFACE_UNIFORM_BYTES, SURFACE_USER_UNIFORM_SLOTS, SurfaceUniformInit, SurfaceUniforms,
};

pub(super) struct Program {
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    /// Resolve the channel at draw time so a source created later is picked up.
    channel0: Option<u32>,
    uniform_slots: HashMap<String, usize>,
    custom: [[f32; 4]; SURFACE_USER_UNIFORM_SLOTS],
    clock: Clock,
}

#[derive(Default)]
struct Clock {
    elapsed: f32,
    frame_index: u32,
    animate: bool,
    /// Per-surface animation rate cap (`:fps`). `None` re-renders every frame
    /// (display refresh); `Some(n)` re-renders at most n times/sec.
    fps: Option<u32>,
    /// When this surface last actually re-rendered — the `:fps` cap is
    /// measured from here, and `iTime` advances by the time since it, so a
    /// capped cadence still plays at correct speed (just fewer frames).
    /// `None` until the first render.
    ///
    /// An `EventTime` taken from the frame sample, not a clock read: `iTime`
    /// is a visual phase, so it has to be right when the pixels appear.
    last_render: Option<EventTime>,
    /// Needs one render even if not animating (created / uniform changed).
    dirty: bool,
    /// Last time the composite phase drew this surface (plus grace).
    ///
    /// Deliberately a wall-clock `Instant`, unlike `last_render`: this answers
    /// a resource-lifetime question ("is this surface still live enough to
    /// keep animating?"), and it is read by scheduler queries that run outside
    /// any frame, where no frame sample exists.
    active_until: Option<Instant>,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "The shader clock uses f32 for both frame counts and frame-rate arithmetic"
)]
fn shader_frames(frames: u32) -> f32 {
    frames as f32
}

impl Clock {
    fn animating(&self, now: Instant) -> bool {
        self.animate && self.active_until.is_some_and(|until| now < until)
    }

    /// The delta for a pass that is due. Dirty surfaces bypass the cap
    /// even while animation is paused. Time advances only on a live shader.
    fn advance(&mut self, now: EventTime, live_now: Instant) -> Option<f32> {
        let animating = self.animating(live_now);
        if !self.dirty && !animating {
            return None;
        }
        let since = self
            .last_render
            .map_or(Duration::ZERO, |last| now.saturating_since(last));
        if !self.dirty
            && let Some(fps) = self.fps
            && self.last_render.is_some()
            && since < Duration::from_secs_f32(1.0 / shader_frames(fps.max(1)))
        {
            return None;
        }
        let delta = if animating {
            since.as_secs_f32().clamp(0.0, 0.1)
        } else {
            0.0
        };
        self.elapsed += delta;
        self.last_render = Some(now);
        self.frame_index = self.frame_index.wrapping_add(1);
        self.dirty = false;
        Some(delta)
    }
}

impl Program {
    pub(super) fn new(
        device: &wgpu::Device,
        pipeline: wgpu::RenderPipeline,
        channel0: Option<u32>,
        uniforms: &[SurfaceUniformInit],
        animate: bool,
        fps: Option<u32>,
    ) -> Self {
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Shader Surface Uniform Buffer"),
            size: SURFACE_UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut uniform_slots = HashMap::new();
        let mut custom = [[0.0f32; 4]; SURFACE_USER_UNIFORM_SLOTS];
        for (slot, init) in uniforms.iter().enumerate().take(SURFACE_USER_UNIFORM_SLOTS) {
            uniform_slots.insert(init.name.clone(), slot);
            custom[slot] = init.value;
        }

        Self {
            pipeline,
            uniform_buffer,
            channel0,
            uniform_slots,
            custom,
            clock: Clock {
                animate,
                fps,
                dirty: true,
                ..Clock::default()
            },
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.clock.dirty = true;
    }

    pub(super) fn activate_until(&mut self, until: Instant) {
        self.clock.active_until = Some(until);
    }

    pub(super) fn set_uniform(&mut self, name: &str, value: [f32; 4]) -> bool {
        let Some(&slot) = self.uniform_slots.get(name) else {
            return false;
        };
        self.custom[slot] = value;
        self.invalidate();
        true
    }

    fn write_uniforms(&self, queue: &wgpu::Queue, delta: f32, resolution: [f32; 4], mouse: [f32; 4]) {
        let mut values = SurfaceUniforms::zeroed();
        values.i_resolution = resolution;
        values.i_mouse = mouse;
        values.i_time = self.clock.elapsed;
        values.i_time_delta = delta;
        values.i_frame = shader_frames(self.clock.frame_index);
        values.custom = self.custom;
        queue.write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&values));
    }
}

impl ShaderSurfaceCache {
    fn clocks(&self) -> impl Iterator<Item = &Clock> {
        self.surfaces
            .values()
            .filter_map(|s| s.program.as_ref().map(|p| &p.clock))
    }

    /// Whether any animated surface was composited recently — the
    /// `DemandReason::ShaderSurface` signal.
    pub(crate) fn has_active_surfaces(&self) -> bool {
        // LIFETIME, NOT PHASE: called by the scheduler to decide whether to
        // ask for a frame at all, so there is no frame sample to date it to.
        let now = Instant::now();
        self.clocks().any(|c| c.dirty || c.animating(now))
    }

    /// The frame-rate cap the currently-animating surfaces collectively need.
    /// `None` means "run at the full display rate" — either an uncapped
    /// (`:fps`-less) animated surface is active, or none is (the caller gates
    /// submit/retract on [`Self::has_active_surfaces`]). `Some(n)` means every
    /// active animated surface is `:fps`-capped and the highest cap is `n`.
    /// Only sustained animation counts; a one-shot `dirty` surface gets its
    /// single frame via the redraw request regardless of cadence.
    pub(crate) fn active_animation_max_fps(&self) -> Option<u32> {
        // LIFETIME, NOT PHASE: same scheduler query, same reasoning as
        // `has_active_surfaces`.
        let now = Instant::now();
        let mut max_cap: Option<u32> = None;
        for clock in self.clocks().filter(|c| c.animating(now)) {
            let cap = clock.fps?;
            max_cap = Some(max_cap.map_or(cap, |m| m.max(cap)));
        }
        max_cap
    }

    /// Render every surface that needs a new frame (dirty, or animated and
    /// recently composited). One encoder for all passes, submitted before the
    /// main frame pass samples the textures. Returns how many passes ran.
    ///
    /// A missing `iChannel0` source samples the transparent-black fallback.
    ///
    /// Advance each clock and write its uniforms before encoding any passes.
    /// Then resolve `iChannel0` from the cache as each pass is encoded. A
    /// shader sampling a later pass sees that surface's previous frame.
    pub fn render_pending(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sample: FrameSample,
    ) -> usize {
        // Two clocks, two questions. `iTime`, `iTimeDelta` and the `:fps`
        // cadence are a visual phase, so they are dated to when this frame
        // reaches the screen...
        let now = sample.presentation_time();
        // ...while the composite grace window is a resource-lifetime question,
        // stamped by `mark_drawn` off the wall clock and compared against it
        // by the scheduler. Keeping them separate is why neither has to be
        // converted into the other's domain.
        let live_now = Instant::now();

        let mut pending = Vec::new();
        for (id, surface) in &mut self.surfaces {
            let Some(program) = &mut surface.program else {
                continue;
            };
            let Some(delta) = program.clock.advance(now, live_now) else {
                continue;
            };
            let resolution = [
                px::of(surface.width_px),
                px::of(surface.height_px),
                surface.scale,
                0.0,
            ];
            program.write_uniforms(queue, delta, resolution, surface.mouse);
            pending.push(*id);
        }
        if pending.is_empty() {
            return 0;
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Shader Surface Passes"),
        });
        for &id in &pending {
            self.encode(device, &mut encoder, id);
        }
        queue.submit(std::iter::once(encoder.finish()));
        pending.len()
    }

    fn bind_uniforms(&self, device: &wgpu::Device, program: &Program) -> wgpu::BindGroup {
        let channel_view = program
            .channel0
            .and_then(|id| self.surfaces.get(&id))
            .map_or(&self.fallback_channel_view, |source| &source.view);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shader Surface Uniform Bind Group"),
            layout: &self.uniform_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: program.uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(channel_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.channel_sampler),
                },
            ],
        })
    }

    fn encode(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, id: u32) {
        let Some(surface) = self.surfaces.get(&id) else {
            return;
        };
        let Some(program) = &surface.program else { return };
        let bind_group = self.bind_uniforms(device, program);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Shader Surface Pass"),
                multiview_mask: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&program.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        tracing::trace!("shader surface {id} rendered (t={:.3})", program.clock.elapsed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_display_protocol::frame_time::observe_platform_now;

    #[test]
    fn dirty_frames_bypass_the_rate_cap_and_paused_time_stays_frozen() {
        let start = observe_platform_now();
        let live = start.into_instant();
        let expiry = live + Duration::from_secs(1);
        let mut clock = Clock {
            animate: true,
            fps: Some(20),
            dirty: true,
            active_until: Some(expiry),
            ..Clock::default()
        };
        let at = |ms| start.plus(Duration::from_millis(ms));
        assert_eq!(clock.advance(start, live), Some(0.0));
        assert_eq!(clock.advance(at(10), live), None);
        clock.dirty = true;
        assert_eq!(clock.advance(at(10), live), Some(0.01));
        assert_eq!(clock.advance(at(40), live), None);
        assert_eq!(clock.advance(at(70), live), Some(0.06));
        assert_eq!(clock.advance(at(300), live), Some(0.1));
        assert_eq!(clock.advance(at(1100), expiry), None);
        let paused = clock.elapsed;
        clock.dirty = true;
        assert_eq!(clock.advance(at(1100), expiry), Some(0.0));
        assert!(clock.elapsed.eq(&paused));
        assert_eq!(clock.frame_index, 5);
    }
}
