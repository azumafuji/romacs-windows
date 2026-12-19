use super::RenderApp;

impl RenderApp {
    /// Render pending shader-surface passes (call each frame before the main
    /// pass samples the surface textures).
    pub(super) fn process_shader_surfaces(&mut self) {
        if let Some(ref mut renderer) = self.renderer {
            renderer.process_shader_surfaces();
        }
    }

    /// Check if any animated shader surface was composited recently (needs
    /// continuous rendering while visible).
    pub(super) fn has_active_shader_surfaces(&self) -> bool {
        self.renderer
            .as_ref()
            .is_some_and(romacs_renderer_wgpu::WgpuRenderer::has_active_shader_surfaces)
            // A dirty model redraws once (no continuous cadence).
            || self.models.has_dirty()
    }

    /// The cadence the shader-surface demand should run at (max of active
    /// `:fps` caps, else the display rate); see
    /// `WgpuRenderer::shader_surface_demand_rate`.
    pub(super) fn shader_surface_demand_rate(&self, display_rate: u32) -> u32 {
        self.renderer
            .as_ref()
            .map_or(display_rate, |r| r.shader_surface_demand_rate(display_rate))
    }

    /// Evict image textures over the cache budget (call each frame, after
    /// the presentation fence is published).
    pub(super) fn evict_images(&mut self) {
        let evicted = self
            .renderer
            .as_mut()
            .map(romacs_renderer_wgpu::WgpuRenderer::evict_images)
            .unwrap_or_default();
        for image in evicted {
            self.comms.tell(crate::thread_comm::Fact::ImageEvicted(image.get()));
        }
    }

    /// Publish the complete set of image identities which can still be drawn:
    /// those of the accepted presentations.
    pub(super) fn synchronize_image_residency(&mut self) {
        let retained = self.frame_windows.retained_images();
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.synchronize_retained_images(retained);
        }
    }
}
