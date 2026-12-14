//! Render thread implementation.
//!
//! Owns winit event loop, wgpu, GLib/WebKit. Runs at native VSync.

mod app_handler;
mod asset_commands;
mod bootstrap;
#[cfg(target_os = "linux")]
mod browser_frames;
pub(crate) mod busy_toast;
pub(crate) mod child_frames;
mod command_processing;
mod cursor;
mod cursor_runtime;
#[cfg(all(test, target_os = "linux"))]
#[path = "tests/deferred_gui_native_test.rs"]
mod deferred_gui_native_test;
mod device_loss;
mod display_selection;
mod frame_compositor;
mod frame_cost;
mod frame_ingest;
mod frame_sched;
mod frame_state;
pub(crate) mod frame_stats;
pub(crate) mod frame_windows;
mod gpu_startup;
mod input;
mod key_repeat;
#[cfg(test)]
#[path = "tests/legacy_frame_admission_test.rs"]
mod legacy_frame_admission_test;
mod lifecycle;
mod media;
mod models;
mod documents;
mod page_scenes;
#[cfg(test)]
#[path = "tests/modifier_policy_cooking_test.rs"]
mod modifier_policy_cooking_test;
mod modifier_sides;
mod pointer_events;
pub(in crate::render_thread) mod render_pass;
mod render_quality;
#[cfg(test)]
#[path = "tests/render_thread_test.rs"]
mod runtime_tests;
mod scroll_input;
mod startup;
mod state;
mod surface_readback;
mod text_animations;
#[cfg(test)]
#[path = "tests/core_free_paint_test.rs"]
mod tests;
#[cfg(test)]
#[path = "tests/texture_discipline_test.rs"]
mod texture_discipline_test;

mod geometry_hints;
mod surface_resize;
#[cfg(test)]
#[path = "tests/time_discipline_test.rs"]
mod time_discipline_test;
mod ui_commands;
mod window_commands;
mod window_events;

pub(crate) use bootstrap::run_render_loop_current_thread;
pub(crate) use bootstrap::build_render_event_loop;
pub use display_selection::DisplaySelection;
pub(crate) use display_selection::PixelPolicy;
pub(crate) use startup::{
    InitialWindowLifetime, InitialWindowReceiver, InitialWindowReply, InitialWindowSize,
};
pub use startup::{RenderLoopError, RenderLoopExit};
pub use state::RenderShutdownReason;
use state::{FpsCounter, ImeCursorArea, RenderApp};
pub(crate) use state::{ImageDecodeTerminal, SharedImageRenderState, SharedMonitorInfo};
#[cfg(test)]
pub(crate) use state::ImageRenderState;

pub use romacs_renderer_wgpu::SvgResourceContext;
/// Complete CPU semantic decoding, independent of render-loop service.
pub use romacs_renderer_wgpu::image_cache::{
    SemanticImageDecoded, SemanticImageDecoder, SemanticImageRequest,
    SemanticImageSequenceReservation, SemanticImageSource,
};
/// Header-only image geometry, for placing an image whose pixels have not been
/// decoded yet (see `romacs_renderer_wgpu::image_probe`).
pub use romacs_renderer_wgpu::image_probe::{ImageProbeSource, probe_image_layout};

/// Rows of an image whose decode is still running, as published by
/// `ImageDecodeTerminal::Band`.
pub use romacs_renderer_wgpu::RowRange;

use winit::event_loop::EventLoopProxy;

/// Whether `ROMACS_DIAGNOSTICS=1` asks for diagnostics on stderr.
fn diagnostics() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ROMACS_DIAGNOSTICS").is_some_and(|v| v == "1"))
}

pub(crate) type RenderEventLoopProxy = EventLoopProxy;
pub(crate) type RenderEventLoop = winit::event_loop::EventLoop;

// All GPU caches (image, video, webkit) are managed by WgpuRenderer
