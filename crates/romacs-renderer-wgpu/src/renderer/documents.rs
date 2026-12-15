//! The renderer's document surfaces, behind [`DocumentGpuHost`]: per surface
//! a render target installed in the shader-surface cache as a pipeline-less
//! surface (as models are), and the page pictures drawn into it.
//!
//! A draw clears the target to the background, draws each uploaded page as a
//! textured quad and then each tint as a translucent quad, in one pass. The
//! target is `Rgba8UnormSrgb` and opaque: pages are sRGB bytes sampled as
//! linear, tints are linearised and blended with straight alpha.

use std::collections::HashMap;

use crate::vertex::GlyphVertex;
use romacs_display_protocol::px;
use romacs_display_protocol::types::Color;

use super::WgpuRenderer;
use crate::document::{DocumentDraw, DocumentGpuHost, PageKey};
use crate::model::gpu::{clear_color, model_target_px, scoped};
use crate::shader_surface_cache::ShaderSurfaceCache;

/// The format of document targets and page pictures.
const DOCUMENT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Vertices of one quad (two triangles).
const QUAD: u32 = 6;

#[derive(Default)]
pub(crate) struct DocumentCache {
    /// Built on the first document draw, for [`DOCUMENT_FORMAT`].
    pipelines: Option<DocumentPipelines>,
    surfaces: HashMap<u32, DocumentSurface>,
}

struct DocumentSurface {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size_px: (u32, u32),
    pages: HashMap<PageKey, wgpu::BindGroup>,
}

struct DocumentPipelines {
    page: wgpu::RenderPipeline,
    tint: wgpu::RenderPipeline,
}

/// The vertices of one draw: the uploaded pages' quads (each with its page's
/// bind group), then the tints' quads.
struct Batch<'a> {
    vertices: Vec<GlyphVertex>,
    pages: Vec<&'a wgpu::BindGroup>,
    tints: u32,
}

/// Two triangles covering `rect` (device pixels x0 y0 x1 y1 in a target of
/// `size_px`) in clip space, with page UVs and `color`.
fn quad(rect: [f32; 4], size_px: (u32, u32), color: [f32; 4]) -> [GlyphVertex; 6] {
    let [x0, y0, x1, y1] = rect;
    let x = |v| v / px::of(size_px.0.max(1)) * 2.0 - 1.0;
    let y = |v| 1.0 - v / px::of(size_px.1.max(1)) * 2.0;
    GlyphVertex::quad([x(x0), y(y0), x(x1), y(y1)], [0.0, 0.0, 1.0, 1.0], color)
}

/// A straight-alpha sRGB tint as the linear colour the sRGB target blends.
fn linear_tint(srgb: [f32; 4]) -> [f32; 4] {
    let linear = Color { r: srgb[0], g: srgb[1], b: srgb[2], a: srgb[3] }.srgb_to_linear();
    [linear.r, linear.g, linear.b, linear.a]
}

/// `draw`'s quads in a target of `size_px`; a page not in `pages` is left out.
fn batch<'a>(
    draw: &DocumentDraw,
    pages: &'a HashMap<PageKey, wgpu::BindGroup>,
    size_px: (u32, u32),
) -> Result<Batch<'a>, String> {
    let mut out = Batch {
        vertices: Vec::new(),
        pages: Vec::new(),
        tints: u32::try_from(draw.tints.len()).map_err(|_| "too many document tints")?,
    };
    for placed in &draw.pages {
        if let Some(group) = pages.get(&placed.key) {
            out.vertices.extend(quad(placed.rect, size_px, [0.0; 4]));
            out.pages.push(group);
        }
    }
    for tint in &draw.tints {
        out.vertices
            .extend(quad(tint.rect, size_px, linear_tint(tint.color)));
    }
    Ok(out)
}

fn document_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry_point: &str,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("document pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[Some(GlyphVertex::desc())],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry_point),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: DOCUMENT_FORMAT,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl DocumentPipelines {
    /// The page pipeline samples a page bound as `page_layout` (the image
    /// cache's texture + sampler layout); the tint pipeline binds nothing
    /// and blends source-over, leaving the target's alpha opaque.
    fn new(device: &wgpu::Device, page_layout: &wgpu::BindGroupLayout) -> Result<Self, String> {
        scoped(device, "document pipelines rejected", || {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("document shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/document.wgsl").into()),
            });
            let layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("document pipeline layout"),
                    bind_group_layouts: groups,
                    immediate_size: 0,
                })
            };
            let page_layout = layout(&[Some(page_layout)]);
            let tint_layout = layout(&[]);
            Self {
                page: document_pipeline(device, &page_layout, &shader, "fs_page", None),
                tint: document_pipeline(
                    device,
                    &tint_layout,
                    &shader,
                    "fs_tint",
                    Some(wgpu::BlendState::ALPHA_BLENDING),
                ),
            }
        })
    }
}

/// A `width` x `height` texture of [`DOCUMENT_FORMAT`] with `usage`.
fn document_texture(
    device: &wgpu::Device,
    label: &str,
    (width, height): (u32, u32),
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DOCUMENT_FORMAT,
        usage,
        view_formats: &[],
    })
}

/// Why a `width` x `height` page with `len` bytes cannot be uploaded.
fn page_refusal(width: u32, height: u32, len: usize, max_edge: u32) -> Option<String> {
    if width == 0 || height == 0 || width > max_edge || height > max_edge {
        return Some(format!(
            "document page {width}x{height} outside 1..={max_edge}"
        ));
    }
    let expected = usize::try_from(u64::from(width) * u64::from(height) * 4).ok();
    (expected != Some(len))
        .then(|| format!("document page {width}x{height} has {len} bytes, not RGBA8"))
}

/// Draw `batch` into `view`, cleared to `background`, in one pass.
fn encode_draw(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &DocumentPipelines,
    view: &wgpu::TextureView,
    background: [f32; 3],
    batch: &Batch<'_>,
) -> Result<(), String> {
    let [r, g, b] = background;
    scoped(device, "document draw rejected", || {
        let buffer =
            (!batch.vertices.is_empty()).then(|| vertex_buffer(device, queue, &batch.vertices));
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("document draw"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("document pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear_color([r, g, b, 1.0])),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(buffer) = &buffer {
                draw_quads(&mut pass, pipelines, buffer, batch);
            }
        }
        queue.submit(Some(encoder.finish()));
    })
}

fn vertex_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    vertices: &[GlyphVertex],
) -> wgpu::Buffer {
    let bytes: &[u8] = bytemuck::cast_slice(vertices);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("document vertices"),
        size: bytes.len() as wgpu::BufferAddress,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, bytes);
    buffer
}

fn draw_quads(
    pass: &mut wgpu::RenderPass<'_>,
    pipelines: &DocumentPipelines,
    buffer: &wgpu::Buffer,
    batch: &Batch<'_>,
) {
    pass.set_vertex_buffer(0, buffer.slice(..));
    pass.set_pipeline(&pipelines.page);
    let mut first = 0;
    for group in &batch.pages {
        pass.set_bind_group(0, *group, &[]);
        pass.draw(first..first + QUAD, 0..1);
        first += QUAD;
    }
    if batch.tints > 0 {
        pass.set_pipeline(&pipelines.tint);
        pass.draw(first..first + QUAD * batch.tints, 0..1);
    }
}

impl WgpuRenderer {
    fn ensure_document_pipelines(&mut self) -> Result<(), String> {
        if self.documents.pipelines.is_none() {
            let built =
                DocumentPipelines::new(&self.device, self.caches.image.bind_group_layout())?;
            self.documents.pipelines = Some(built);
        }
        Ok(())
    }

    /// Surface `id`'s target at `size_px`: the current one when it has that
    /// size, else a new one.
    fn document_target_texture(
        &self,
        id: u32,
        size_px: (u32, u32),
    ) -> Result<wgpu::Texture, String> {
        if let Some(surface) = self.documents.surfaces.get(&id)
            && surface.size_px == size_px
        {
            return Ok(surface.texture.clone());
        }
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        scoped(&self.device, "document target rejected", || {
            document_texture(&self.device, "document target", size_px, usage)
        })
    }

    /// A page texture holding `rgba`, bound for sampling.
    fn document_page_group(
        &self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<wgpu::BindGroup, String> {
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        scoped(&self.device, "document page rejected", || {
            let texture = document_texture(&self.device, "document page", (width, height), usage);
            self.queue.write_texture(
                texture.as_image_copy(),
                rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
                texture.size(),
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("document page"),
                layout: self.caches.image.bind_group_layout(),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(self.caches.image.sampler()),
                    },
                ],
            })
        })
    }
}

impl DocumentGpuHost for WgpuRenderer {
    fn document_target(
        &mut self,
        id: u32,
        logical: (u32, u32),
        scale: f32,
    ) -> Result<(u32, u32), String> {
        let max_edge = self.device.limits().max_texture_dimension_2d;
        let size_px = model_target_px(logical.0, logical.1, scale, max_edge);
        let texture = self.document_target_texture(id, size_px)?;
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let kept = texture.clone();
        // Prepared before anything changes: a failure keeps the old target.
        let prepared = ShaderSurfaceCache::prepare_rendered(
            &self.device,
            self.caches.image.bind_group_layout(),
            self.caches.image.sampler(),
            texture,
            view.clone(),
            logical,
            size_px,
        )?;
        self.caches.surface.install_prepared(id, prepared);
        let pages = self.documents.surfaces.remove(&id).map(|old| old.pages);
        let surface = DocumentSurface {
            texture: kept,
            view,
            size_px,
            pages: pages.unwrap_or_default(),
        };
        self.documents.surfaces.insert(id, surface);
        Ok(size_px)
    }

    fn document_page_upload(
        &mut self,
        id: u32,
        key: PageKey,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        if !self.documents.surfaces.contains_key(&id) {
            return Err(format!("document surface {id} has no target"));
        }
        let max_edge = self.device.limits().max_texture_dimension_2d;
        if let Some(refusal) = page_refusal(width, height, rgba.len(), max_edge) {
            return Err(refusal);
        }
        let group = self.document_page_group(width, height, rgba)?;
        if let Some(surface) = self.documents.surfaces.get_mut(&id) {
            surface.pages.insert(key, group);
        }
        Ok(())
    }

    fn document_page_drop(&mut self, id: u32, key: PageKey) {
        if let Some(surface) = self.documents.surfaces.get_mut(&id) {
            surface.pages.remove(&key);
        }
    }

    fn document_draw(&mut self, id: u32, draw: &DocumentDraw) -> Result<(), String> {
        self.ensure_document_pipelines()?;
        let surface = self
            .documents
            .surfaces
            .get(&id)
            .ok_or_else(|| format!("document surface {id} has no target"))?;
        let pipelines = self
            .documents
            .pipelines
            .as_ref()
            .ok_or("document pipelines missing")?;
        let batch = batch(draw, &surface.pages, surface.size_px)?;
        encode_draw(
            &self.device,
            &self.queue,
            pipelines,
            &surface.view,
            draw.background,
            &batch,
        )?;
        self.caches.surface.note_written(id);
        Ok(())
    }

    fn document_free(&mut self, id: u32) {
        if self.documents.surfaces.remove(&id).is_some() {
            self.caches.surface.free(id);
        }
    }
}

#[cfg(test)]
mod tests;
