//! Upload one target's geometry once, then issue its draws in paint order.

use super::SceneSources;
use super::batch::{Batch, Cmd, Pipe};
use super::color;
use super::draw::{Color, Source};
use super::pipelines::Pipelines;
use super::targets::{TargetPool, TargetTexture};
use crate::vertex::Uniforms;
use romacs_display_protocol::px;
use rustc_hash::FxHashMap;
use wgpu::util::DeviceExt;

pub(super) struct Uploaded {
    cmds: Vec<Cmd>,
    rects: Option<wgpu::Buffer>,
    fills: Option<wgpu::Buffer>,
    fill_indices: Option<wgpu::Buffer>,
    samples: FxHashMap<Source, wgpu::BindGroup>,
}

pub(super) fn upload(
    device: &wgpu::Device,
    pipelines: &Pipelines,
    pool: &TargetPool,
    sources: &dyn SceneSources,
    batch: Batch,
) -> Uploaded {
    let buffer = |label, contents: &[u8], usage| {
        (!contents.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        })
    };
    let vertex = wgpu::BufferUsages::VERTEX;
    let rects = buffer("scene rects", bytemuck::cast_slice(&batch.rects), vertex);
    let fills = buffer("scene fills", bytemuck::cast_slice(&batch.fills), vertex);
    let fill_indices = buffer(
        "scene fill indices",
        bytemuck::cast_slice(&batch.fill_indices),
        wgpu::BufferUsages::INDEX,
    );
    Uploaded {
        samples: sample_bind_groups(device, pipelines, pool, sources, &batch),
        cmds: batch.cmds,
        rects,
        fills,
        fill_indices,
    }
}

impl Uploaded {
    pub fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &Pipelines,
        texture: &TargetTexture,
        clear: Color,
        timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let uniforms = Uniforms::new(texture.size.map(px::of), 1.0);
        queue.write_buffer(&texture.uniforms, 0, bytemuck::bytes_of(&uniforms));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene target"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &texture.msaa_view,
                resolve_target: Some(&texture.view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(color::clear_color(clear)),
                    store: wgpu::StoreOp::Discard,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: timestamps,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &texture.uniform_bind_group, &[]);
        self.draw(&mut pass, pipelines);
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, pipelines: &Pipelines) {
        for cmd in &self.cmds {
            let [x, y, w, h] = cmd.scissor;
            pass.set_scissor_rect(x, y, w, h);
            match cmd.pipe {
                Pipe::Rect => {
                    let Some(rects) = &self.rects else { continue };
                    pass.set_pipeline(&pipelines.rect);
                    pass.set_vertex_buffer(0, rects.slice(..));
                    pass.draw(cmd.range.clone(), 0..1);
                }
                Pipe::Sample(source) => {
                    let (Some(rects), Some(group)) = (&self.rects, self.samples.get(&source)) else {
                        continue;
                    };
                    pass.set_pipeline(&pipelines.sample);
                    pass.set_bind_group(1, group, &[]);
                    pass.set_vertex_buffer(0, rects.slice(..));
                    pass.draw(cmd.range.clone(), 0..1);
                }
                Pipe::Fill => {
                    let (Some(fills), Some(indices)) = (&self.fills, &self.fill_indices) else {
                        continue;
                    };
                    pass.set_pipeline(&pipelines.fill);
                    pass.set_vertex_buffer(0, fills.slice(..));
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(cmd.range.clone(), 0, 0..1);
                }
            }
        }
    }
}

fn sample_bind_groups(
    device: &wgpu::Device,
    pipelines: &Pipelines,
    pool: &TargetPool,
    sources: &dyn SceneSources,
    batch: &Batch,
) -> FxHashMap<Source, wgpu::BindGroup> {
    let mut groups = FxHashMap::default();
    for cmd in &batch.cmds {
        let Pipe::Sample(source) = cmd.pipe else {
            continue;
        };
        if groups.contains_key(&source) {
            continue;
        }
        let view = match source {
            Source::Target(id) => pool.get(id).map(|t| &t.view),
            other => sources.view(other),
        };
        if let Some(view) = view {
            groups.insert(source, pipelines.texture_bind_group(device, view));
        }
    }
    groups
}
