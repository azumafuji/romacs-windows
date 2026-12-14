//! Compile and validate the GPU pipeline for either shader-surface dialect.

use crate::shader_surface::{
    SURFACE_VERTEX, SurfaceContract, SurfaceShaderLanguage, SurfaceUniformInit, compose_surface_glsl,
    compose_surface_wgsl,
};

fn modules(
    device: &wgpu::Device,
    language: SurfaceShaderLanguage,
    composed_source: &str,
    label: &str,
) -> (wgpu::ShaderModule, wgpu::ShaderModule, &'static str) {
    match language {
        SurfaceShaderLanguage::Wgsl => {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(composed_source.into()),
            });
            (module.clone(), module, "romacs_fs_main")
        }
        SurfaceShaderLanguage::Glsl => {
            let vs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Surface Vertex (GLSL companion)"),
                source: wgpu::ShaderSource::Wgsl(SURFACE_VERTEX.into()),
            });
            let fs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Glsl {
                    shader: composed_source.into(),
                    stage: naga::ShaderStage::Fragment,
                    defines: Default::default(),
                },
            });
            (vs, fs, "main")
        }
    }
}

pub(super) fn compile(
    device: &wgpu::Device,
    uniform_layout: &wgpu::BindGroupLayout,
    target_format: wgpu::TextureFormat,
    language: SurfaceShaderLanguage,
    user_source: &str,
    uniforms: &[SurfaceUniformInit],
) -> Result<wgpu::RenderPipeline, String> {
    let names: Vec<(String, u8)> = uniforms.iter().map(|u| (u.name.clone(), u.components)).collect();
    let contract = SurfaceContract::default();
    let source = match language {
        SurfaceShaderLanguage::Wgsl => compose_surface_wgsl(user_source, &names, contract),
        SurfaceShaderLanguage::Glsl => compose_surface_glsl(user_source, &names, contract),
    };
    let label = "Shader Surface Pipeline";
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let (vs_module, fs_module, fs_entry) = modules(device, language, &source, label);
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(uniform_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &vs_module,
            entry_point: Some("romacs_vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &fs_module,
            entry_point: Some(fs_entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    if let Some(error) = pollster::block_on(error_scope.pop()) {
        return Err(format!("{label}: pipeline rejected: {error}"));
    }
    Ok(pipeline)
}
