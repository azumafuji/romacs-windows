use romacs_display_protocol::{DeviceScale, px, types::Rect};
use std::num::NonZeroU32;

/// A non-empty physical-pixel scissor contained by its render target.
///
/// WGPU validates scissors when command buffers are submitted, so raw scene
/// geometry must cross this boundary before reaching `set_scissor_rect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SurfaceScissor {
    x: u32,
    y: u32,
    width: NonZeroU32,
    height: NonZeroU32,
}

impl SurfaceScissor {
    pub(super) fn intersect(
        (x, y, width, height): (u32, u32, u32, u32),
        surface_width: u32,
        surface_height: u32,
    ) -> Option<Self> {
        let right = x.saturating_add(width).min(surface_width);
        let bottom = y.saturating_add(height).min(surface_height);

        Some(Self {
            x,
            y,
            width: NonZeroU32::new(right.saturating_sub(x))?,
            height: NonZeroU32::new(bottom.saturating_sub(y))?,
        })
    }

    /// Logical bounds for culling geometry. Keep a device pixel at each
    /// edge for rounding through the vertex shader's projection.
    pub(super) fn cull_bounds(self, scale: DeviceScale) -> Rect {
        let scale = scale.get();
        Rect::new(
            (px::of(self.x) - 1.0) / scale,
            (px::of(self.y) - 1.0) / scale,
            (px::of(self.width.get()) + 2.0) / scale,
            (px::of(self.height.get()) + 2.0) / scale,
        )
    }

    pub(super) fn apply(self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_scissor_rect(self.x, self.y, self.width.get(), self.height.get());
    }
}

#[cfg(test)]
mod tests;
