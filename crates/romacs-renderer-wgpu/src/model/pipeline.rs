//! The model shader's GPU objects (`model.wgsl`): its bind group layout,
//! the colour and pick bind groups over one model's buffers, and the three
//! pipelines that draw it. The opaque pass draws visible meshes writing
//! depth; the ghost pass then blends ghosted meshes over them without
//! writing depth; the pick pass writes mesh and face ids of pickable meshes.

use super::gpu::{DEPTH_FORMAT, MODEL_TEXTURE_FORMAT, PICK_IDS_FORMAT, SAMPLES};

/// The buffers one model's bind groups read, in `model.wgsl`'s bindings.
pub(super) struct ModelBuffers<'a> {
    pub positions: &'a wgpu::Buffer,
    pub indices: &'a wgpu::Buffer,
    pub faces: &'a wgpu::Buffer,
    pub marks: &'a wgpu::Buffer,
    pub display: &'a wgpu::Buffer,
}

/// The pipelines and bind groups that draw one model.
pub(super) struct ModelPipelines {
    pub opaque: wgpu::RenderPipeline,
    pub ghost: wgpu::RenderPipeline,
    pub pick: wgpu::RenderPipeline,
    pub bind_group: wgpu::BindGroup,
    pub pick_bind_group: wgpu::BindGroup,
}

/// One pipeline's entry points, target and depth and blend behaviour.
struct PassSpec {
    label: &'static str,
    vertex: &'static str,
    fragment: &'static str,
    format: wgpu::TextureFormat,
    samples: u32,
    blend: Option<wgpu::BlendState>,
    depth_write: bool,
    compare: wgpu::CompareFunction,
}

const UNIFORM: wgpu::BindingType = wgpu::BindingType::Buffer {
    ty: wgpu::BufferBindingType::Uniform,
    has_dynamic_offset: false,
    min_binding_size: None,
};

const STORAGE: wgpu::BindingType = wgpu::BindingType::Buffer {
    ty: wgpu::BufferBindingType::Storage { read_only: true },
    has_dynamic_offset: false,
    min_binding_size: None,
};

impl ModelPipelines {
    /// Build the bind groups over `buffers` (with `camera` and
    /// `pick_camera` as binding 0) and the three pipelines.
    pub(super) fn new(
        device: &wgpu::Device,
        buffers: &ModelBuffers<'_>,
        camera: &wgpu::Buffer,
        pick_camera: &wgpu::Buffer,
    ) -> Self {
        let layout = bind_group_layout(device);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("model shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("model.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("model pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let build = |spec: PassSpec| pipeline(device, &pipeline_layout, &shader, &spec);
        Self {
            opaque: build(opaque_spec()),
            ghost: build(ghost_spec()),
            pick: build(pick_spec()),
            bind_group: bind_group(device, &layout, "model bind group", camera, buffers),
            pick_bind_group: bind_group(device, &layout, "model pick bind group", pick_camera, buffers),
        }
    }
}

fn opaque_spec() -> PassSpec {
    PassSpec {
        label: "model pipeline",
        vertex: "vs_main",
        fragment: "fs_main",
        format: MODEL_TEXTURE_FORMAT,
        samples: SAMPLES,
        blend: None,
        depth_write: true,
        compare: wgpu::CompareFunction::Less,
    }
}

/// Ghosts blend over the solid picture and test against its depth without
/// writing their own, so every ghost layer shows what lies behind it.
fn ghost_spec() -> PassSpec {
    PassSpec {
        label: "model ghost pipeline",
        vertex: "vs_ghost",
        fragment: "fs_ghost",
        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
        depth_write: false,
        compare: wgpu::CompareFunction::LessEqual,
        ..opaque_spec()
    }
}

fn pick_spec() -> PassSpec {
    PassSpec {
        label: "model pick pipeline",
        vertex: "vs_pick",
        fragment: "fs_pick",
        format: PICK_IDS_FORMAT,
        samples: 1,
        ..opaque_spec()
    }
}

fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty,
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("model bind group layout"),
        entries: &[
            entry(0, UNIFORM),
            entry(1, STORAGE),
            entry(2, STORAGE),
            entry(3, STORAGE),
            entry(4, STORAGE),
            entry(5, UNIFORM),
        ],
    })
}

fn bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    label: &str,
    camera: &wgpu::Buffer,
    buffers: &ModelBuffers<'_>,
) -> wgpu::BindGroup {
    let resources = [
        camera,
        buffers.positions,
        buffers.indices,
        buffers.faces,
        buffers.marks,
        buffers.display,
    ];
    let entries: Vec<wgpu::BindGroupEntry<'_>> = (0u32..)
        .zip(resources)
        .map(|(binding, buffer)| wgpu::BindGroupEntry {
            binding,
            resource: buffer.as_entire_binding(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    spec: &PassSpec,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(spec.label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(spec.vertex),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(spec.fragment),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: spec.format,
                blend: spec.blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(spec.depth_write),
            depth_compare: Some(spec.compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: spec.samples,
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}
