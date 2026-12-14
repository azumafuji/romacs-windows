//! Vertex types for wgpu rendering.

use bytemuck::{Pod, Zeroable};

/// Vertex for solid color rectangles.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct RectVertex {
    pub position: [f32; 2],
    pub color: [f32; 4],
}

impl RectVertex {
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<RectVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: std::mem::size_of::<[f32; 2]>() as wgpu::BufferAddress,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        }
    }
}

/// One solid rectangle, drawn as an instanced quad: four strip vertices the
/// vertex shader places from its bounds, where a vertex list needs six.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct RectInstance {
    /// `[left, top, right, bottom]` in logical pixels.
    pub bounds: [f32; 4],
    pub color: [f32; 4],
}

impl RectInstance {
    const ATTRIBUTES: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];

    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        instance_layout::<Self>(&Self::ATTRIBUTES)
    }
}

/// How a stream encodes a solid rectangle: as six triangle-list vertices,
/// or as one instance.
pub(crate) trait SolidRect: Sized {
    /// Append the rectangle BOUNDS, `[left, top, right, bottom]`, in COLOR.
    fn push_solid(out: &mut Vec<Self>, bounds: [f32; 4], color: [f32; 4]);
}

impl SolidRect for RectVertex {
    fn push_solid(out: &mut Vec<Self>, [x0, y0, x1, y1]: [f32; 4], color: [f32; 4]) {
        let corners = [[x0, y0], [x1, y0], [x0, y1], [x1, y0], [x1, y1], [x0, y1]];
        out.extend(corners.map(|position| Self { position, color }));
    }
}

impl SolidRect for RectInstance {
    fn push_solid(out: &mut Vec<Self>, bounds: [f32; 4], color: [f32; 4]) {
        out.push(Self { bounds, color });
    }
}

/// Vertex for textured quads (images, video, webkit).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct TextureVertex {
    pub position: [f32; 2],
    pub tex_coords: [f32; 2],
}

impl TextureVertex {
    #[cfg(test)]
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<TextureVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: std::mem::size_of::<[f32; 2]>() as wgpu::BufferAddress,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x2,
                },
            ],
        }
    }
}

/// Vertex for glyph rendering (textured with color).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct GlyphVertex {
    pub position: [f32; 2],
    pub tex_coords: [f32; 2],
    pub color: [f32; 4],
}

impl GlyphVertex {
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GlyphVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: std::mem::size_of::<[f32; 2]>() as wgpu::BufferAddress,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    // position (2) + tex_coords (2) = 4 floats offset
                    offset: (std::mem::size_of::<[f32; 2]>() + std::mem::size_of::<[f32; 2]>())
                        as wgpu::BufferAddress,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        }
    }
}

/// One grayscale or LCD coverage glyph, drawn as an instanced quad: four
/// strip vertices the vertex shader places from these, where a vertex list
/// would repeat them six times. Unlike an image quad, a coverage quad
/// cannot omit its background: grayscale and LCD coverage both compose the
/// linear foreground over it.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct CoverageGlyphInstance {
    /// `[left, top, right, bottom]` in logical pixels.
    pub bounds: [f32; 4],
    /// `[u_min, v_min, u_max, v_max]`: the atlas texels at those corners.
    pub uv: [f32; 4],
    pub fg_color: [f32; 4],
    pub bg_color: [f32; 4],
}

impl CoverageGlyphInstance {
    const ATTRIBUTES: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];

    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        instance_layout::<Self>(&Self::ATTRIBUTES)
    }
}

/// A buffer of one T per instance, read through ATTRIBUTES.
fn instance_layout<T>(attributes: &'static [wgpu::VertexAttribute]) -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<T>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes,
    }
}

/// The vertices of an instanced quad: a four-vertex triangle strip.
pub(crate) const QUAD_VERTICES: std::ops::Range<u32> = 0..4;

/// Vertex for SDF rounded rectangle borders.
///
/// Each vertex carries the full rect geometry so the fragment shader can
/// compute the signed distance field per-pixel for anti-aliased rounded corners.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct RoundedRectVertex {
    /// Quad corner position (screen pixels, slightly oversized for AA fringe)
    pub position: [f32; 2],
    /// Border color (RGBA, linear)
    pub color: [f32; 4],
    /// Top-left corner of the logical box (screen pixels)
    pub rect_min: [f32; 2],
    /// Bottom-right corner of the logical box (screen pixels)
    pub rect_max: [f32; 2],
    /// `[border_width, corner_radius]` in pixels
    pub params: [f32; 2],
    /// `[style_id, speed, _reserved1, _reserved2]`
    pub style_params: [f32; 4],
    /// Secondary color (RGBA, linear) for gradient/neon effects
    pub color2: [f32; 4],
}

impl RoundedRectVertex {
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        use std::mem::size_of;
        wgpu::VertexBufferLayout {
            array_stride: size_of::<RoundedRectVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                // @location(0) position
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                // @location(1) color
                wgpu::VertexAttribute {
                    offset: size_of::<[f32; 2]>() as wgpu::BufferAddress,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
                // @location(2) rect_min
                wgpu::VertexAttribute {
                    offset: (size_of::<[f32; 2]>() + size_of::<[f32; 4]>()) as wgpu::BufferAddress,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x2,
                },
                // @location(3) rect_max
                wgpu::VertexAttribute {
                    offset: (size_of::<[f32; 2]>() + size_of::<[f32; 4]>() + size_of::<[f32; 2]>())
                        as wgpu::BufferAddress,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x2,
                },
                // @location(4) params [border_width, corner_radius]
                wgpu::VertexAttribute {
                    offset: (size_of::<[f32; 2]>()
                        + size_of::<[f32; 4]>()
                        + size_of::<[f32; 2]>()
                        + size_of::<[f32; 2]>()) as wgpu::BufferAddress,
                    shader_location: 4,
                    format: wgpu::VertexFormat::Float32x2,
                },
                // @location(5) style_params [style_id, speed, reserved, reserved]
                wgpu::VertexAttribute {
                    offset: (size_of::<[f32; 2]>()
                        + size_of::<[f32; 4]>()
                        + size_of::<[f32; 2]>()
                        + size_of::<[f32; 2]>()
                        + size_of::<[f32; 2]>()) as wgpu::BufferAddress,
                    shader_location: 5,
                    format: wgpu::VertexFormat::Float32x4,
                },
                // @location(6) color2 [r, g, b, a]
                wgpu::VertexAttribute {
                    offset: (size_of::<[f32; 2]>()
                        + size_of::<[f32; 4]>()
                        + size_of::<[f32; 2]>()
                        + size_of::<[f32; 2]>()
                        + size_of::<[f32; 2]>()
                        + size_of::<[f32; 4]>()) as wgpu::BufferAddress,
                    shader_location: 6,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        }
    }
}

/// Uniforms passed to shaders.
///
/// Layout must match the WGSL `Uniforms` struct (`shaders/common.wgsl`)
/// field for field.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct Uniforms {
    pub screen_size: [f32; 2],
    /// Global multiplier on every alpha this draw produces.
    ///
    /// The child-frame composition path scales a translucent frame's whole
    /// picture — background, border, shadow and glyphs alike — by one
    /// value; everything else passes 1.0.
    pub content_alpha: f32,
    /// How round `clip_rect`'s corners are, in device pixels; negative
    /// when the draw is not cut at all.
    pub clip_radius: f32,
    /// The box (left, top, right, bottom), in target device pixels, the
    /// draw's fragments are cut to: a rounded child frame's inside.
    pub clip_rect: [f32; 4],
}

impl Uniforms {
    /// A draw onto a target `screen_size` logical pixels large, every
    /// alpha it produces scaled by `content_alpha`, uncut.
    #[must_use]
    pub const fn new(screen_size: [f32; 2], content_alpha: f32) -> Self {
        Self { screen_size, content_alpha, clip_radius: -1.0, clip_rect: [0.0; 4] }
    }

    /// The same draw cut to RECT, (left, top, right, bottom) in device
    /// pixels, its corners RADIUS device pixels round (square when not
    /// positive).
    #[must_use]
    pub const fn clipped(self, rect: [f32; 4], radius: f32) -> Self {
        Self { clip_rect: rect, clip_radius: radius.max(0.0), ..self }
    }
}

#[cfg(test)]
mod tests;
