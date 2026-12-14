//! GPU side of the native model view: upload a [`ModelScene`], draw it into
//! a sampled colour texture whenever the store asks (design §4.5), and
//! answer 1x1 picks (§5.4).
//!
//! The scene is drawn into a 4x MSAA colour target with a `Depth32Float`
//! buffer and resolved into `Rgba8UnormSrgb`, the format every surface
//! texture uses, so the existing surface composite samples it unchanged.
//!
//! Failures that wgpu reports through error scopes (validation and
//! allocation) come back as `Err`. Device loss is reported by wgpu's
//! device-lost callback instead, not by these methods.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use romacs_display_protocol::model::{MODEL_MAX_MESHES, ModelMeshDisplay, ModelMeshMode};

use super::pipeline::{ModelBuffers, ModelPipelines};
use super::scene::{ModelScene, face_normal};

/// Format of the resolved texture the composite samples.
pub(crate) const MODEL_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Largest physical edge of a model texture (design §4.4).
pub(crate) const MAX_MODEL_EDGE_PX: u32 = 2048;
pub(super) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub(super) const PICK_IDS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Uint;
pub(super) const SAMPLES: u32 = 4;
/// One identity texel copy at a 256-byte aligned row.
const PICK_STAGING_BYTES: u64 = 256;

/// Storage buffers the model shader reads in its vertex stage
/// (`model.wgsl`'s group 0).
const STORAGE_BUFFERS: u32 = 4;

/// Why a device with LIMITS on an adapter with DOWNLEVEL cannot draw
/// models, None when it can: models pull their vertices from storage
/// buffers in the vertex shader, which OpenGL 3.3 lacks.
pub(crate) fn unsupported(limits: &wgpu::Limits, downlevel: wgpu::DownlevelFlags) -> Option<String> {
    let has = limits.max_storage_buffers_per_shader_stage;
    if has < STORAGE_BUFFERS {
        Some(format!("3D models (need {STORAGE_BUFFERS} storage buffers per shader stage, the GPU has {has})"))
    } else if !downlevel.contains(wgpu::DownlevelFlags::VERTEX_STORAGE) {
        Some("3D models (need storage buffers in the vertex shader, the GPU has none)".to_owned())
    } else {
        None
    }
}

/// canvas-3d's highlight colour (`render.py`).
const HIGHLIGHT: [f32; 3] = [1.0, 0.82, 0.2];

pub use romacs_display_protocol::model::ModelView;

/// Per-axis clip scale: zoom * 0.8, with the longer axis shrunk so the unit
/// sphere fits the shorter one. `width` and `height` are the *logical* size,
/// so a capped or rounded physical target frames the model as its glyph does.
pub(crate) fn clip_scale(view: &ModelView, width: u32, height: u32) -> [f32; 2] {
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let s = view.zoom * 0.8;
    if w >= h {
        [(s * h / w) as f32, s as f32]
    } else {
        [s as f32, (s * w / h) as f32]
    }
}

/// Physical target size for a `width` x `height` logical model at `scale`:
/// one common factor brings the longer edge within `max_edge`, so the
/// texture keeps the logical aspect ratio it is composited into.
pub(crate) fn model_target_px(width: u32, height: u32, scale: f32, max_edge: u32) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    let (w, h) = (f64::from(width.max(1)) * scale, f64::from(height.max(1)) * scale);
    let fit = (f64::from(max_edge.max(1)) / w.max(h)).min(1.0);
    let px = |v: f64| ((v * fit).round() as u32).clamp(1, max_edge.max(1));
    (px(w), px(h))
}

/// Highlight layers one draw paints at most (the uniform's layer array).
pub(crate) const MAX_GPU_LAYERS: usize = romacs_display_protocol::model::MODEL_MAX_HIGHLIGHT_LAYERS;
/// Faces per region-mark word: each face has a 4-bit layer number.
const MARKS_PER_WORD: usize = 8;
// `model.wgsl` sizes its layer array as 8 (`MAX_LAYERS`), and a 4-bit
// region mark holds a layer number + 1.
const _: () = assert!(MAX_GPU_LAYERS == 8 && MAX_GPU_LAYERS < 16);

/// Mesh display records in the shader's display uniform: one per mesh a
/// model may have (`model.wgsl`'s `MAX_MESHES`).
pub(crate) const DISPLAY_SLOTS: usize = MODEL_MAX_MESHES;
const DISPLAY_BYTES: u64 = (DISPLAY_SLOTS * std::mem::size_of::<MeshDisplayUniform>()) as u64;

/// GPU bytes of a model's geometry and fixed resources (design §4.4):
/// positions 16 B·V, indices 12 B·T, face records 16 B·T, region marks
/// ⌈T/8⌉·4 B (4 bits per face), the two camera uniforms, the mesh display
/// uniform, the 1x1 pick targets and staging.
pub(crate) fn geometry_bytes(vertices: u64, triangles: u64) -> u64 {
    16 * vertices
        + 12 * triangles
        + 16 * triangles
        + triangles.div_ceil(MARKS_PER_WORD as u64).max(1) * 4
        + 2 * std::mem::size_of::<CameraUniform>() as u64
        + DISPLAY_BYTES
        + (8 + 4)
        + PICK_STAGING_BYTES
}

/// GPU bytes of `width_px` x `height_px` render targets: resolved colour
/// 4 B, MSAA colour 16 B and MSAA depth 16 B per pixel.
pub(crate) fn target_bytes(width_px: u32, height_px: u32) -> u64 {
    let px = u64::from(width_px) * u64::from(height_px);
    px * (4 + 4 * u64::from(SAMPLES) + 4 * u64::from(SAMPLES))
}

/// What to paint, already resolved against the scene (design §2): a whole
/// mesh, a point disc on one mesh, and/or region faces (global numbers),
/// all in the highlight colour; then coloured `layers`, in order, a later
/// one winning where they overlap. At most [`MAX_GPU_LAYERS`] paints in
/// all (the store never combines the two forms).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuHighlight {
    pub mesh: Option<u16>,
    pub point: Option<GpuPoint>,
    pub faces: Option<Vec<u32>>,
    pub layers: Vec<GpuLayer>,
}

/// One coloured highlight layer resolved against the scene.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuLayer {
    /// sRGB components in 0..=1.
    pub color: [f32; 3],
    pub paint: GpuPaint,
}

/// What one layer paints.
#[derive(Debug, Clone, PartialEq)]
pub enum GpuPaint {
    Mesh(u16),
    Point(GpuPoint),
    /// Global face numbers.
    Faces(Vec<u32>),
}

impl GpuHighlight {
    /// Every paint in drawing order: the single-colour fields first (as
    /// layers in the highlight colour), then `layers`; at most
    /// [`MAX_GPU_LAYERS`].
    fn paints(&self) -> Vec<(&[f32; 3], PaintRef<'_>)> {
        let mut out = Vec::new();
        if let Some(mesh) = self.mesh {
            out.push((&HIGHLIGHT, PaintRef::Mesh(mesh)));
        }
        if let Some(point) = &self.point {
            out.push((&HIGHLIGHT, PaintRef::Point(point)));
        }
        if let Some(faces) = &self.faces {
            out.push((&HIGHLIGHT, PaintRef::Faces(faces)));
        }
        for layer in &self.layers {
            let paint = match &layer.paint {
                GpuPaint::Mesh(mesh) => PaintRef::Mesh(*mesh),
                GpuPaint::Point(point) => PaintRef::Point(point),
                GpuPaint::Faces(faces) => PaintRef::Faces(faces),
            };
            out.push((&layer.color, paint));
        }
        // Unreachable: the store sends either at most 3 single-colour
        // paints or at most MODEL_MAX_HIGHLIGHT_LAYERS layers, never both.
        debug_assert!(out.len() <= MAX_GPU_LAYERS, "too many highlight paints");
        out.truncate(MAX_GPU_LAYERS);
        out
    }
}

#[derive(Clone, Copy)]
enum PaintRef<'a> {
    Mesh(u16),
    Point(&'a GpuPoint),
    Faces(&'a [u32]),
}

/// A point target in the normalised frame the GPU draws.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuPoint {
    pub mesh: u16,
    pub centre: [f32; 3],
    pub radius: f32,
}

/// One draw request.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelDraw {
    pub view: ModelView,
    /// Logical size, for the camera fit.
    pub logical: (u32, u32),
    /// An Emacs (sRGB) colour, like a face colour.
    pub background: [f32; 4],
    pub highlight: GpuHighlight,
    /// Mesh `i`'s display is entry `i`; meshes past the end are drawn
    /// with [`ModelMeshDisplay::default`].
    pub display: Vec<ModelMeshDisplay>,
}

/// One pick request: the camera and size of the picture the user clicked,
/// and the clicked texel in it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PickRequest {
    pub view: ModelView,
    pub logical: (u32, u32),
    pub size_px: (u32, u32),
    pub texel: (u32, u32),
}

/// A finished pick, in GPU terms: the global face and the barycentric
/// weights (b0, b1, b2) of the covering fragment, or `None` for background.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawPick {
    pub hit: Option<(u32, [f64; 3])>,
}

/// State of the one outstanding pick.
#[derive(Debug, Clone, PartialEq)]
pub enum PickPoll {
    Idle,
    Pending,
    Done(RawPick),
    Failed(String),
}

/// One highlight layer as `model.wgsl`'s `Layer` reads it.
#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct LayerUniform {
    colour: [f32; 4],
    /// x: painted whole mesh + 1; y: point mesh + 1; z: 1 for region marks.
    paint: [f32; 4],
    /// Point centre (normalised frame) and radius.
    point: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CameraUniform {
    r0: [f32; 4],
    r1: [f32; 4],
    r2: [f32; 4],
    scale: [f32; 4],
    pick: [f32; 4],
    /// The camera target in the normalised frame (`focus` in the
    /// shader: `target` is a WGSL keyword); w unused.
    focus: [f32; 4],
    /// x: number of layers in use.
    count: [f32; 4],
    layers: [LayerUniform; MAX_GPU_LAYERS],
}

impl CameraUniform {
    fn new(view: &ModelView, logical: (u32, u32)) -> Self {
        let r = view.rotation();
        let row = |i: usize| [r[i][0] as f32, r[i][1] as f32, r[i][2] as f32, 0.0];
        let scale = clip_scale(view, logical.0, logical.1);
        Self {
            r0: row(0),
            r1: row(1),
            r2: row(2),
            scale: [scale[0], scale[1], 0.0, 0.0],
            pick: [0.0, 0.0, 1.0, 1.0],
            focus: narrow(view.target),
            count: [0.0; 4],
            layers: [LayerUniform::default(); MAX_GPU_LAYERS],
        }
    }
}

/// One mesh's display as `model.wgsl`'s `MeshDisplay` reads it.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct MeshDisplayUniform {
    colour: [f32; 4],
    /// x: mode (0 visible, 1 ghost, 2 hidden); y: 1 when pickable.
    flags: [u32; 4],
}

/// The display uniform's records for `display`, every slot filled.
fn display_records(display: &[ModelMeshDisplay]) -> Vec<MeshDisplayUniform> {
    (0..DISPLAY_SLOTS)
        .map(|i| {
            let d = display.get(i).copied().unwrap_or_default();
            let mode = match d.mode {
                ModelMeshMode::Visible => 0,
                ModelMeshMode::Ghost => 1,
                ModelMeshMode::Hidden => 2,
            };
            MeshDisplayUniform {
                colour: d.rgba,
                flags: [mode, u32::from(d.pickable), 0, 0],
            }
        })
        .collect()
}

/// A normalised-frame point as the shader's `vec4<f32>` (w 0).
#[expect(clippy::cast_possible_truncation, reason = "a target within MODEL_MAX_TARGET keeps its value as f32")]
fn narrow(point: [f64; 3]) -> [f32; 4] {
    [point[0] as f32, point[1] as f32, point[2] as f32, 0.0]
}

/// Colour, MSAA and depth targets at one physical size.
struct Targets {
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width_px: u32,
    height_px: u32,
}

struct PickTargets {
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

/// Render targets created by [`ModelGpu::stage_targets`] and not yet
/// committed.
pub(crate) struct StagedTargets(Targets);

impl StagedTargets {
    /// The resolved colour texture and its view (for the composite).
    pub fn texture(&self) -> (wgpu::Texture, wgpu::TextureView) {
        (self.0.texture.clone(), self.0.view.clone())
    }
}

/// One uploaded model with its render and pick targets.
pub(crate) struct ModelGpu {
    pipelines: ModelPipelines,
    camera: wgpu::Buffer,
    pick_camera: wgpu::Buffer,
    marks: wgpu::Buffer,
    marks_words: usize,
    /// Region layers currently in `marks`, as (layer number, global
    /// faces), so unchanged regions are not rewritten on every draw.
    marks_written: Option<Vec<(u32, Vec<u32>)>>,
    display: wgpu::Buffer,
    /// The mesh displays the display uniform holds, so an unchanged one is
    /// not rewritten on every draw.
    display_written: Option<Vec<ModelMeshDisplay>>,
    vertex_count: u32,
    /// Original f64 geometry in the normalised frame, in global face order.
    /// CPU-owned (72 bytes per triangle), not part of GPU byte accounting.
    pick_triangles: Vec<[[f64; 3]; 3]>,
    pick_request: Option<PickRequest>,
    targets: Targets,
    pick: PickTargets,
    /// Geometry and fixed-resource bytes ([`geometry_bytes`]).
    #[cfg(test)]
    pub geometry_bytes: u64,
}

fn target(
    device: &wgpu::Device,
    label: &str,
    (width, height): (u32, u32),
    format: wgpu::TextureFormat,
    samples: u32,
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
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
        view_formats: &[],
    })
}

/// Run `body` inside `OutOfMemory` and Validation error scopes; any captured
/// error becomes `Err("{what}: {error}")`. The scopes are pushed and popped
/// around `body` with no early return between them.
pub(crate) fn scoped<T>(device: &wgpu::Device, what: &str, body: impl FnOnce() -> T) -> Result<T, String> {
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let value = body();
    let rejected = pollster::block_on(validation.pop());
    let exhausted = pollster::block_on(oom.pop());
    match rejected.or(exhausted) {
        Some(error) => Err(format!("{what}: {error}")),
        None => Ok(value),
    }
}

fn check_target_size(device: &wgpu::Device, (w, h): (u32, u32)) -> Result<(), String> {
    let max_edge = device.limits().max_texture_dimension_2d;
    if w == 0 || h == 0 || w > max_edge || h > max_edge {
        return Err(format!("model target {w}x{h} outside 1..={max_edge}"));
    }
    Ok(())
}

impl Targets {
    fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let sampled = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC;
        let texture = target(
            device,
            "model colour",
            size,
            MODEL_TEXTURE_FORMAT,
            1,
            sampled,
        );
        let msaa = target(
            device,
            "model msaa",
            size,
            MODEL_TEXTURE_FORMAT,
            SAMPLES,
            wgpu::TextureUsages::empty(),
        );
        let depth = target(
            device,
            "model depth",
            size,
            DEPTH_FORMAT,
            SAMPLES,
            wgpu::TextureUsages::empty(),
        );
        Self {
            msaa: msaa.create_view(&Default::default()),
            depth: depth.create_view(&Default::default()),
            view: texture.create_view(&Default::default()),
            texture,
            width_px: size.0,
            height_px: size.1,
        }
    }
}

impl PickTargets {
    fn new(device: &wgpu::Device) -> Self {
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
            ids_view: ids.create_view(&Default::default()),
            ids,
            depth: depth.create_view(&Default::default()),
            staging: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("model pick staging"),
                size: PICK_STAGING_BYTES,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            state: Arc::new(AtomicU8::new(PICK_IDLE)),
        }
    }
}

/// A scene's geometry as the shader reads it, plus the f64 triangles
/// picks resolve against.
struct Flat {
    positions: Vec<[f32; 4]>,
    indices: Vec<u32>,
    faces: Vec<[f32; 4]>,
    /// Original f64 geometry in the normalised frame, in global face order.
    pick_triangles: Vec<[[f64; 3]; 3]>,
}

fn flatten(scene: &ModelScene) -> Result<Flat, String> {
    let mut flat = Flat {
        positions: Vec::new(),
        indices: Vec::new(),
        faces: Vec::new(),
        pick_triangles: Vec::new(),
    };
    for (mesh_index, mesh) in scene.meshes().iter().enumerate() {
        let base = u32::try_from(flat.positions.len()).map_err(|_| "model too large")?;
        flat.positions.extend(mesh.vertices.iter().map(|v| {
            let p = scene.normalise(*v);
            [p[0], p[1], p[2], 1.0]
        }));
        for tri in &mesh.triangles {
            flat.indices.extend(tri.iter().map(|i| base + i));
            flat.pick_triangles.push(tri.map(|i| {
                let v = mesh.vertices[i as usize];
                [0, 1, 2].map(|axis| (v[axis] - scene.centre()[axis]) / scene.radius())
            }));
            let n = face_normal(tri.map(|i| mesh.vertices[i as usize])).ok_or("degenerate triangle")?;
            flat.faces.push([n[0] as f32, n[1] as f32, n[2] as f32, mesh_index as f32]);
        }
    }
    Ok(flat)
}

fn check_buffer_limits(device: &wgpu::Device, flat: &Flat, marks_words: usize) -> Result<(), String> {
    let limits = device.limits();
    for (name, bytes) in [
        ("positions", flat.positions.len() * 16),
        ("indices", flat.indices.len() * 4),
        ("faces", flat.faces.len() * 16),
        ("marks", marks_words * 4),
    ] {
        if bytes as u64 > limits.max_storage_buffer_binding_size || bytes as u64 > limits.max_buffer_size {
            return Err(format!("model {name} buffer exceeds device limits"));
        }
    }
    Ok(())
}

/// A new `usage` buffer holding `contents`. Not `create_buffer_init`: it
/// maps the new buffer with an infallible `expect`, which unwinds when the
/// allocation failed; a queue write of an invalid buffer is a scoped error.
fn upload(device: &wgpu::Device, queue: &wgpu::Queue, label: &str, contents: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: contents.len().max(4) as u64,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, contents);
    buffer
}

impl ModelGpu {
    /// Upload `scene` and create `size_px` render targets plus the pick
    /// resources.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &ModelScene,
        size_px: (u32, u32),
    ) -> Result<Self, String> {
        // A device does not say its adapter's downlevel flags: the limits
        // refuse here, and the error scope below catches a missing flag.
        if let Some(lacking) = unsupported(&device.limits(), wgpu::DownlevelFlags::VERTEX_STORAGE) {
            return Err(format!("off on this GPU: {lacking}"));
        }
        let flat = flatten(scene)?;
        let marks_words = flat.faces.len().div_ceil(MARKS_PER_WORD).max(1);
        check_buffer_limits(device, &flat, marks_words)?;
        check_target_size(device, size_px)?;
        let vertex_count = u32::try_from(flat.indices.len()).map_err(|_| "model too large")?;
        // Everything below is checked by wgpu against the adapter (vertex
        // storage buffers need DownlevelFlags::VERTEX_STORAGE, MSAA needs
        // format support); capture rejections as an error instead of the
        // fatal uncaptured-error handler, as surface pipelines do.
        scoped(device, "model GPU resources rejected", || {
            let storage = |label, contents: &[u8]| upload(device, queue, label, contents, wgpu::BufferUsages::STORAGE);
            let uniform = |label, contents: &[u8]| upload(device, queue, label, contents, wgpu::BufferUsages::UNIFORM);
            let camera_bytes = [0u8; std::mem::size_of::<CameraUniform>()];
            let (camera, pick_camera) = (uniform("model camera", &camera_bytes), uniform("model pick camera", &camera_bytes));
            let display = uniform("model display", bytemuck::cast_slice(&display_records(&[])));
            let (positions, indices) = (
                storage("model positions", bytemuck::cast_slice(&flat.positions)),
                storage("model indices", bytemuck::cast_slice(&flat.indices)),
            );
            let faces = storage("model faces", bytemuck::cast_slice(&flat.faces));
            let marks = storage("model marks", &vec![0u8; marks_words * 4]);
            let buffers = ModelBuffers { positions: &positions, indices: &indices, faces: &faces, marks: &marks, display: &display };
            Self {
                pipelines: ModelPipelines::new(device, &buffers, &camera, &pick_camera),
                camera,
                pick_camera,
                marks,
                marks_words,
                marks_written: None,
                display,
                display_written: Some(Vec::new()),
                vertex_count,
                #[cfg(test)]
                geometry_bytes: geometry_bytes(flat.positions.len() as u64, flat.faces.len() as u64),
                pick_triangles: flat.pick_triangles,
                pick_request: None,
                targets: Targets::new(device, size_px),
                pick: PickTargets::new(device),
            }
        })
    }

    pub fn size_px(&self) -> (u32, u32) {
        (self.targets.width_px, self.targets.height_px)
    }

    /// The resolved colour texture and its view (shared with the surface
    /// cache, which composites them).
    pub fn texture(&self) -> (wgpu::Texture, wgpu::TextureView) {
        (self.targets.texture.clone(), self.targets.view.clone())
    }

    #[cfg(test)]
    /// Replace the render targets with `size_px` ones. The old targets stay
    /// until the new ones exist, so a failure leaves the model as it was.
    pub fn resize(&mut self, device: &wgpu::Device, size_px: (u32, u32)) -> Result<(), String> {
        let staged = Self::stage_targets(device, size_px)?;
        self.commit_targets(staged);
        Ok(())
    }

    /// Create `size_px` render targets without installing them, so a caller
    /// can prepare everything else that depends on them (the composite bind
    /// group) before committing any owner.
    pub(crate) fn stage_targets(
        device: &wgpu::Device,
        size_px: (u32, u32),
    ) -> Result<StagedTargets, String> {
        check_target_size(device, size_px)?;
        scoped(device, "model resize rejected", || {
            StagedTargets(Targets::new(device, size_px))
        })
    }

    /// Install staged targets; the old ones are dropped. Infallible.
    pub(crate) fn commit_targets(&mut self, staged: StagedTargets) {
        self.targets = staged.0;
    }

    /// Draw the scene into the colour texture: visible meshes, then ghosts.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draw: &ModelDraw,
    ) -> Result<(), String> {
        let background = clear_color(draw.background);
        let (uniform, regions) = draw_uniform(draw);
        let unchanged = self.marks_written.as_ref().is_some_and(|written| {
            written.len() == regions.len()
                && written.iter().zip(&regions).all(|((n, f), (m, g))| n == m && f.as_slice() == *g)
        });
        let marks = (!regions.is_empty() && !unchanged).then_some(&regions);
        let display = (self.display_written.as_deref() != Some(draw.display.as_slice()))
            .then(|| display_records(&draw.display));
        let ghosts = draw.display.iter().any(|d| d.mode == ModelMeshMode::Ghost);
        // The writes allocate staging memory: scope them with the pass.
        // What they hold counts as written only once the scope succeeds.
        let rendered = scoped(device, "model render rejected", || {
            if let Some(regions) = marks {
                queue.write_buffer(&self.marks, 0, bytemuck::cast_slice(&mark_words(regions, self.marks_words)));
            }
            if let Some(records) = &display {
                queue.write_buffer(&self.display, 0, bytemuck::cast_slice(records));
            }
            queue.write_buffer(&self.camera, 0, bytemuck::bytes_of(&uniform));
            queue.submit(Some(self.encode_render(device, background, ghosts)));
        });
        if rendered.is_ok() {
            if let Some(regions) = marks {
                self.marks_written = Some(regions.iter().map(|(n, faces)| (*n, faces.to_vec())).collect());
            }
            if display.is_some() {
                self.display_written = Some(draw.display.clone());
            }
        } else {
            self.marks_written = None;
            self.display_written = None;
        }
        rendered
    }

    /// The commands of one colour pass: the opaque pipeline, then the ghost
    /// pipeline over its depth when `ghosts`.
    fn encode_render(&self, device: &wgpu::Device, background: wgpu::Color, ghosts: bool) -> wgpu::CommandBuffer {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("model render"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("model pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.msaa,
                    depth_slice: None,
                    resolve_target: Some(&self.targets.view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(background),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.targets.depth,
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
            pass.set_bind_group(0, &self.pipelines.bind_group, &[]);
            pass.set_pipeline(&self.pipelines.opaque);
            pass.draw(0..self.vertex_count, 0..1);
            if ghosts {
                pass.set_pipeline(&self.pipelines.ghost);
                pass.draw(0..self.vertex_count, 0..1);
            }
        }
        encoder.finish()
    }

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
        let (w, h) = (request.size_px.0.max(1), request.size_px.1.max(1));
        let (x, y) = (request.texel.0.min(w - 1), request.texel.1.min(h - 1));
        let mut uniform = CameraUniform::new(&request.view, request.logical);
        // The texel centre in NDC (y up), magnified so one texel covers the
        // whole 1x1 target and its centre lands on the target's sample.
        uniform.pick = [
            (x as f32 + 0.5) / w as f32 * 2.0 - 1.0,
            1.0 - (y as f32 + 0.5) / h as f32 * 2.0,
            w as f32,
            h as f32,
        ];
        scoped(device, "model pick rejected", || {
            queue.write_buffer(&self.pick_camera, 0, bytemuck::bytes_of(&uniform));
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("model pick"),
            });
            {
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
            {
                let texture = &self.pick.ids;
                let offset = 0;
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &self.pick.staging,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset,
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
            queue.submit(Some(encoder.finish()));
        })?;
        self.pick_request = Some(*request);
        let state = self.pick.state.clone();
        state.store(PICK_MAPPING, Ordering::Release);
        self.pick
            .staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                state.store(
                    if result.is_ok() {
                        PICK_MAPPED
                    } else {
                        PICK_MAP_FAILED
                    },
                    Ordering::Release,
                );
            });
        Ok(())
    }

    /// Advance the outstanding pick without blocking.
    pub(crate) fn pick_poll(&mut self, device: &wgpu::Device) -> PickPoll {
        match self.pick.state.load(Ordering::Acquire) {
            PICK_IDLE => return PickPoll::Idle,
            PICK_MAPPING => {
                let _ = device.poll(wgpu::PollType::Poll);
            }
            _ => {}
        }
        match self.pick.state.load(Ordering::Acquire) {
            PICK_MAPPING => PickPoll::Pending,
            PICK_MAPPED => {
                let raw = {
                    let Ok(mapped) = self.pick.staging.slice(..).get_mapped_range() else {
                        self.pick.staging.unmap();
                        self.pick.state.store(PICK_IDLE, Ordering::Release);
                        return PickPoll::Failed("model pick readback unavailable".to_owned());
                    };
                    let ids: [u32; 2] = bytemuck::pod_read_unaligned(&mapped[0..8]);
                    if ids[1] == 0 {
                        Ok(RawPick { hit: None })
                    } else {
                        self.pick_request
                            .as_ref()
                            .and_then(|request| {
                                self.pick_triangles
                                    .get((ids[1] - 1) as usize)
                                    .and_then(|triangle| pick_weights(*triangle, request))
                            })
                            .map(|weights| RawPick {
                                hit: Some((ids[1] - 1, weights)),
                            })
                            .ok_or_else(|| "model pick intersection unavailable".to_owned())
                    }
                };
                self.pick.staging.unmap();
                self.pick.state.store(PICK_IDLE, Ordering::Release);
                self.pick_request = None;
                match raw {
                    Ok(raw) => PickPoll::Done(raw),
                    Err(error) => PickPoll::Failed(error),
                }
            }
            PICK_MAP_FAILED => {
                self.pick.state.store(PICK_IDLE, Ordering::Release);
                PickPoll::Failed("model pick readback failed".to_owned())
            }
            _ => PickPoll::Idle,
        }
    }
}

/// The camera uniform of `draw`, its highlight paints in its layers, and
/// its region layers as (layer number, global faces): each face's mark is
/// the number + 1 of the last region layer listing it, so the shader,
/// trying layers last first, finds the one that wins.
fn draw_uniform(draw: &ModelDraw) -> (CameraUniform, Vec<(u32, &[u32])>) {
    let mut uniform = CameraUniform::new(&draw.view, draw.logical);
    let paints = draw.highlight.paints();
    uniform.count[0] = paints.len() as f32;
    let mut regions = Vec::new();
    for (slot, (number, (color, paint))) in uniform.layers.iter_mut().zip(paints.into_iter().enumerate()) {
        slot.colour = [color[0], color[1], color[2], 1.0];
        match paint {
            PaintRef::Mesh(mesh) => slot.paint[0] = f32::from(mesh) + 1.0,
            PaintRef::Point(point) => {
                slot.paint[1] = f32::from(point.mesh) + 1.0;
                slot.point = [point.centre[0], point.centre[1], point.centre[2], point.radius];
            }
            PaintRef::Faces(faces) => {
                slot.paint[2] = 1.0;
                regions.push((number as u32, faces));
            }
        }
    }
    (uniform, regions)
}

/// The region-mark words of `regions` over `words` words: 4 bits per face.
fn mark_words(regions: &[(u32, &[u32])], words: usize) -> Vec<u32> {
    let mut out = vec![0u32; words];
    for (number, faces) in regions {
        for &face in *faces {
            let shift = (face as usize % MARKS_PER_WORD) * 4;
            if let Some(word) = out.get_mut(face as usize / MARKS_PER_WORD) {
                *word = (*word & !(0xf << shift)) | ((number + 1) << shift);
            }
        }
    }
    out
}

/// Intersect the orthographic texel-centre ray with the GPU-selected face.
/// GPU depth/tie/coverage decides identity; original f64 geometry decides
/// coordinates. Solving in camera XY is the ray/triangle intersection for
/// this orthographic camera, without an artificial ray-origin distance.
fn pick_weights(triangle: [[f64; 3]; 3], request: &PickRequest) -> Option<[f64; 3]> {
    let q = triangle.map(|p| request.view.camera_point(p));
    let (w, h) = (request.size_px.0.max(1), request.size_px.1.max(1));
    let (x, y) = (request.texel.0.min(w - 1), request.texel.1.min(h - 1));
    let (lw, lh) = (
        f64::from(request.logical.0.max(1)),
        f64::from(request.logical.1.max(1)),
    );
    let scale = request.view.zoom * 0.8;
    let sx = scale * (lh / lw).min(1.0);
    let sy = scale * (lw / lh).min(1.0);
    let p = [
        ((f64::from(x) + 0.5) / f64::from(w) * 2.0 - 1.0) / sx,
        (1.0 - (f64::from(y) + 0.5) / f64::from(h) * 2.0) / sy,
    ];
    let a = [q[1][0] - q[0][0], q[1][1] - q[0][1]];
    let b = [q[2][0] - q[0][0], q[2][1] - q[0][1]];
    let d = [p[0] - q[0][0], p[1] - q[0][1]];
    let det = a[0] * b[1] - a[1] * b[0];
    let b1 = (d[0] * b[1] - d[1] * b[0]) / det;
    let b2 = (a[0] * d[1] - a[1] * d[0]) / det;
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

/// The clear colour for an Emacs (sRGB) `background`: the target is an
/// `*Srgb` format, so the clear value is linear and the GPU encodes it back
/// to the caller's bytes (like the shader's decode of the bone colour).
pub(crate) fn clear_color(background: [f32; 4]) -> wgpu::Color {
    let [r, g, b, a] = background;
    let c = romacs_display_protocol::types::Color { r, g, b, a }.srgb_to_linear();
    wgpu::Color {
        r: f64::from(c.r),
        g: f64::from(c.g),
        b: f64::from(c.b),
        a: f64::from(c.a),
    }
}

#[cfg(test)]
mod tests;
