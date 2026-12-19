use super::RenderApp;

/// Next unique generation for a frame scene and its derived render state.
pub(super) fn next_scene_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static GENERATION: AtomicU64 = AtomicU64::new(1);
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

impl RenderApp {
    pub(super) fn prepare_frame_state_for_render(&mut self) {
        self.render_dirty_models();
        self.render_dirty_documents(romacs_display_protocol::frame_time::observe_platform_now().into_instant());
        romacs_display_protocol::meter::spent(super::frame_cost::SCENES, || {
            self.prepare_page_scenes();
            self.process_shader_surfaces();
            self.render_page_scenes();
        });
        self.synchronize_image_residency();
        self.evict_images();
    }
}
