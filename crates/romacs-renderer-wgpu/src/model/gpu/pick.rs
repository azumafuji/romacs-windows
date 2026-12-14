//! Single-texel identity pass, asynchronous readback and f64 hit reconstruction.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use romacs_display_protocol::px;

use super::{
    CameraUniform, DEPTH_FORMAT, ModelGpu, PICK_IDS_FORMAT, PICK_STAGING_BYTES, PickPoll,
    PickRequest, RawPick, scoped, target,
};

pub(super) struct PickTargets {
    request: Option<PickRequest>,
    ids: wgpu::Texture,
    ids_view: wgpu::TextureView,
    depth: wgpu::TextureView,
    staging: wgpu::Buffer,
    /// 0 idle, 1 mapping, 2 mapped, 3 map failed.
    state: Arc<AtomicU8>,
}

const PICK_IDLE: u8 = 0;
const PICK_MAPPING: u8 = 1;
const PICK_MAPPED: u8 = 2;
const PICK_MAP_FAILED: u8 = 3;

impl PickRequest {
    /// Clamp once in integer space. Both the f32 raster pass and f64 ray
    /// reconstruction use these same texel coordinates and target dimensions.
    fn sample(&self) -> [u32; 4] {
        let (width, height) = (self.size_px.0.max(1), self.size_px.1.max(1));
        [
            self.texel.0.min(width - 1),
            self.texel.1.min(height - 1),
            width,
            height,
        ]
    }

    fn camera(&self) -> CameraUniform {
        let [x, y, w, h] = self.sample().map(px::of);
        // The texel centre in NDC (y up), magnified so one texel covers the
        // whole 1x1 target and its centre lands on the target's sample.
        CameraUniform {
            pick: [(x + 0.5) / w * 2.0 - 1.0, 1.0 - (y + 0.5) / h * 2.0, w, h],
            ..CameraUniform::new(&self.view, self.logical)
        }
    }
}

impl PickTargets {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let one = (1, 1);
        let ids = target(
            device,
            "model pick ids",
            one,
            PICK_IDS_FORMAT,
            1,
            wgpu::TextureUsages::COPY_SRC,
        );
        let depth = target(
            device,
            "model pick depth",
            one,
            DEPTH_FORMAT,
            1,
            wgpu::TextureUsages::empty(),
        );
        Self {
            request: None,
            ids_view: ids.create_view(&wgpu::TextureViewDescriptor::default()),
            ids,
            depth: depth.create_view(&wgpu::TextureViewDescriptor::default()),
            staging: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("model pick staging"),
                size: PICK_STAGING_BYTES,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            state: Arc::new(AtomicU8::new(PICK_IDLE)),
        }
    }

    fn copy_to_staging(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.ids,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
    }

    fn map(&mut self, request: PickRequest) {
        self.request = Some(request);
        let state = self.state.clone();
        state.store(PICK_MAPPING, Ordering::Release);
        self.staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let next = if result.is_ok() {
                    PICK_MAPPED
                } else {
                    PICK_MAP_FAILED
                };
                state.store(next, Ordering::Release);
            });
    }

    fn read(&self, triangles: &[[[f64; 3]; 3]]) -> Result<RawPick, String> {
        let mapped = self
            .staging
            .slice(..)
            .get_mapped_range()
            .map_err(|_| "model pick readback unavailable")?;
        let ids: [u32; 2] = bytemuck::pod_read_unaligned(&mapped[0..8]);
        let Some(face) = ids[1].checked_sub(1) else {
            return Ok(RawPick { hit: None });
        };
        let weights = self
            .request
            .as_ref()
            .zip(triangles.get(face as usize))
            .and_then(|(request, triangle)| pick_weights(*triangle, request))
            .ok_or("model pick intersection unavailable")?;
        Ok(RawPick {
            hit: Some((face, weights)),
        })
    }
}

impl ModelGpu {
    /// Start a pick of `request`'s texel. One pick at a time: the staging
    /// buffer is reused only after its mapping has returned.
    pub(crate) fn pick_start(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        request: &PickRequest,
    ) -> Result<(), String> {
        if self.pick.state.load(Ordering::Acquire) != PICK_IDLE {
            return Err("model pick already in flight".to_owned());
        }
        let uniform = request.camera();
        scoped(device, "model pick rejected", || {
            queue.write_buffer(&self.pick_camera, 0, bytemuck::bytes_of(&uniform));
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("model pick"),
            });
            self.encode_pick(&mut encoder);
            self.pick.copy_to_staging(&mut encoder);
            queue.submit(Some(encoder.finish()));
        })?;
        self.pick.map(*request);
        Ok(())
    }

    fn encode_pick(&self, encoder: &mut wgpu::CommandEncoder) {
        let attachment = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("model pick pass"),
            color_attachments: &[attachment(&self.pick.ids_view)],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.pick.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipelines.pick);
        pass.set_bind_group(0, &self.pipelines.pick_bind_group, &[]);
        pass.draw(0..self.vertex_count, 0..1);
    }

    /// Advance the outstanding pick without blocking.
    pub(crate) fn pick_poll(&mut self, device: &wgpu::Device) -> PickPoll {
        if self.pick.state.load(Ordering::Acquire) == PICK_MAPPING {
            let _ = device.poll(wgpu::PollType::Poll);
        }
        let result = match self.pick.state.load(Ordering::Acquire) {
            PICK_MAPPING => return PickPoll::Pending,
            PICK_MAPPED => {
                let raw = self.pick.read(&self.pick_triangles);
                self.pick.staging.unmap();
                raw
            }
            PICK_MAP_FAILED => Err("model pick readback failed".to_owned()),
            _ => return PickPoll::Idle,
        };
        self.pick.request = None;
        self.pick.state.store(PICK_IDLE, Ordering::Release);
        match result {
            Ok(raw) => PickPoll::Done(raw),
            Err(error) => PickPoll::Failed(error),
        }
    }
}

/// Intersect the orthographic texel-centre ray with the GPU-selected face.
/// GPU depth/tie/coverage decides identity; original f64 geometry decides
/// coordinates. Solving in camera XY is the ray/triangle intersection for
/// this orthographic camera, without an artificial ray-origin distance.
pub(super) fn pick_weights(triangle: [[f64; 3]; 3], request: &PickRequest) -> Option<[f64; 3]> {
    let vertices = triangle.map(|point| request.view.camera_point(point));
    let [x, y, w, h] = request.sample().map(f64::from);
    let (logical_width, logical_height) = (
        f64::from(request.logical.0.max(1)),
        f64::from(request.logical.1.max(1)),
    );
    let scale = request.view.zoom * 0.8;
    let sx = scale * (logical_height / logical_width).min(1.0);
    let sy = scale * (logical_width / logical_height).min(1.0);
    let sample = [
        ((x + 0.5) / w * 2.0 - 1.0) / sx,
        (1.0 - (y + 0.5) / h * 2.0) / sy,
    ];
    let edge1 = [
        vertices[1][0] - vertices[0][0],
        vertices[1][1] - vertices[0][1],
    ];
    let edge2 = [
        vertices[2][0] - vertices[0][0],
        vertices[2][1] - vertices[0][1],
    ];
    let delta = [sample[0] - vertices[0][0], sample[1] - vertices[0][1]];
    let det = edge1[0] * edge2[1] - edge1[1] * edge2[0];
    let b1 = (delta[0] * edge2[1] - delta[1] * edge2[0]) / det;
    let b2 = (edge1[0] * delta[1] - edge1[1] * delta[0]) / det;
    let weights = [1.0 - b1 - b2, b1, b2];
    if !weights
        .iter()
        .all(|v| v.is_finite() && *v >= -1e-5 && *v <= 1.0 + 1e-5)
    {
        return None;
    }
    // A GPU-covered boundary may lie just outside the f64 triangle because
    // rasterisation uses f32 geometry. Snap only that rounding fringe; keep
    // public point-target weights nonnegative and summing to one.
    let weights = weights.map(|v| v.clamp(0.0, 1.0));
    let sum: f64 = weights.iter().sum();
    Some(weights.map(|v| v / sum))
}
