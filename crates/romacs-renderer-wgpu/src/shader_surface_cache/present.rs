//! How a cached surface presents in a glyph: the fit a glyph's default
//! `:fit` takes, the texture size placement reads, and the bind group a
//! glyph's `:filter` samples through
//! (`romacs_display_protocol::surface_fit`).

use romacs_display_protocol::{SurfaceFilter, SurfaceFit};

use super::{CachedShaderSurface, PreparedSurface, ShaderSurfaceCache};

impl PreparedSurface {
    /// The same entry, its glyphs fit as FIT unless they ask otherwise:
    /// another process's pictures are native.
    pub fn fit(mut self, fit: SurfaceFit) -> Self {
        self.0.default_fit = fit;
        self
    }
}

impl CachedShaderSurface {
    /// The fit a glyph's default `:fit` takes, and the texture's size in
    /// device pixels: what `surface_place` reads, drawing and hit testing.
    #[must_use]
    pub fn geometry(&self) -> (SurfaceFit, (u32, u32)) {
        (self.default_fit, (self.texture.width(), self.texture.height()))
    }

    /// The bind group FILTER samples through: nearest's once made
    /// (`ShaderSurfaceCache::ensure_nearest`), else linear's.
    #[must_use]
    pub fn bind_group_for(&self, filter: SurfaceFilter) -> &wgpu::BindGroup {
        match (filter, &self.nearest_bind_group) {
            (SurfaceFilter::Nearest, Some(nearest)) => nearest,
            _ => &self.composite_bind_group,
        }
    }

    /// Draw from TEXTURE through VIEW and GROUP from now on: a nearest
    /// group made over the old view goes with it.
    pub(super) fn retarget(&mut self, texture: wgpu::Texture, view: wgpu::TextureView, group: wgpu::BindGroup) {
        (self.width_px, self.height_px) = (texture.width(), texture.height());
        (self.texture, self.view, self.composite_bind_group, self.nearest_bind_group) = (texture, view, group, None);
    }
}

impl ShaderSurfaceCache {
    /// Make surface ID's nearest-sampling bind group, over LAYOUT and
    /// NEAREST, unless it has one: once per view, not per frame.
    pub(crate) fn ensure_nearest(&mut self, id: u32, device: &wgpu::Device, layout: &wgpu::BindGroupLayout, nearest: &wgpu::Sampler) {
        let Some(surface) = self.surfaces.get_mut(&id).filter(|s| s.nearest_bind_group.is_none()) else { return };
        surface.nearest_bind_group = Some(Self::composite_bind_group(device, layout, nearest, &surface.view));
    }
}
