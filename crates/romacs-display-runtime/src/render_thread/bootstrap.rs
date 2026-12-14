use super::startup::{
    self, InitialWindow, InitialWindowReceiver, RenderLoopError,
};
use super::{RenderApp, SharedImageRenderState, SharedMonitorInfo, surface_readback};
use crate::render_thread::frame_windows::{FrameLifecycle, GuiFrameNativeWindowState};
use crate::render_thread::state::RenderGpuContext;
use crate::thread_comm::{InputEvent, RenderComms};
use romacs_renderer_wgpu::WgpuRenderer;
use std::sync::Arc;
use winit::event_loop::{ActiveEventLoop, EventLoop};
#[cfg(target_os = "linux")]
use winit::platform::wayland::EventLoopBuilderExtWayland;
use winit::window::Window;

impl RenderApp {
    pub(super) fn init_wgpu(&mut self, event_loop: &dyn ActiveEventLoop, window: Arc<dyn Window>) {
        tracing::info!("Initializing wgpu for render thread");

        let instance_descriptor =
            crate::wgpu_instance_descriptor_with_display(event_loop.owned_display_handle());
        tracing::info!(
            "wgpu requested backends: {:?}",
            instance_descriptor.backends
        );
        let instance = romacs_renderer_wgpu::new_instance(instance_descriptor);

        let surface = match instance.create_surface(window.clone()) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("Failed to create wgpu surface: {:?}", e);
                return;
            }
        };

        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
        let Some(adapter) = romacs_renderer_wgpu::choose_adapter(adapters, Some(&surface)) else {
            tracing::error!("Failed to find a GPU adapter that supports the native surface");
            return;
        };

        let (device, queue) = match pollster::block_on(
            romacs_renderer_wgpu::request_renderer_device(&adapter, "Romacs Render Thread Device"),
        ) {
            Ok((d, q)) => (d, q),
            Err(e) => {
                tracing::error!("Failed to create wgpu device: {e}");
                return;
            }
        };

        self.install_wgpu(super::gpu_startup::PreparedGpu {
            window,
            instance,
            surface,
            adapter,
            device,
            queue,
        });
    }

    /// A renderer is up on a new device: the models it draws and the
    /// browser's frames it imports use it from now on.
    fn note_renderer_ready(&mut self) {
        self.note_models_renderer_ready();
        #[cfg(target_os = "linux")]
        self.note_browser_device_ready();
    }

    /// The renderer and its device are gone (a loss, or the loop's end).
    pub(super) fn note_renderer_lost(&mut self) {
        self.note_models_renderer_lost();
        #[cfg(target_os = "linux")]
        self.note_browser_device_lost();
    }

    pub(super) fn install_wgpu(&mut self, prepared: super::gpu_startup::PreparedGpu) {
        let super::gpu_startup::PreparedGpu {
            window,
            instance,
            surface,
            adapter,
            device,
            queue,
        } = prepared;
        let adapter_info = adapter.get_info();
        eprintln!(
            "romacs: gpu {} backend={:?} type={:?} driver={} driver_info={}",
            adapter_info.name,
            adapter_info.backend,
            adapter_info.device_type,
            adapter_info.driver,
            adapter_info.driver_info
        );
        let off = romacs_renderer_wgpu::gpu_policy::disabled_features(
            &device.limits(),
            adapter.get_downlevel_capabilities().flags,
        );
        if !off.is_empty() {
            eprintln!("romacs: gpu lacks what some features need; off: {}", off.join("; "));
        }
        if adapter_info.device_type == wgpu::DeviceType::Cpu {
            eprintln!(
                "romacs: WARNING: software GPU adapter; rendering uses the CPU, not native GPU acceleration (intentional for headless oracles)"
            );
        }
        let backend_profile =
            super::render_quality::RenderBackendProfile::from_device_type(adapter_info.device_type);
        self.comms.tell(crate::thread_comm::Fact::AdapterChosen { software: adapter_info.device_type == wgpu::DeviceType::Cpu });
        tracing::info!(
            "wgpu adapter: {} (vendor={:04x}, device={:04x}, type={:?}, backend={:?})",
            adapter_info.name,
            adapter_info.vendor,
            adapter_info.device,
            adapter_info.device_type,
            adapter_info.backend
        );
        let device = Arc::new(device);
        let queue = Arc::new(queue);

        // Device-loss detection (docs/display-engine/SHADER_SURFACES.md): a
        // user shader with an infinite loop can hang the GPU; the driver
        // resets (TDR) and this device is lost. Latch the loss and let
        // handle_about_to_wait rebuild the GPU state. The callback may fire
        // on any thread from inside wgpu's maintain paths. `Destroyed` is an
        // intentional teardown (shutdown or a recovery rebuild), never a
        // loss.
        let lost_flag = self.device_lost.shared_flag();
        device.set_device_lost_callback(move |reason, message| {
            if matches!(reason, wgpu::DeviceLostReason::Destroyed) {
                return;
            }
            tracing::error!(?reason, message, "wgpu device lost");
            lost_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        // Never wgpu's default, which panics on any validation error.
        device.on_uncaptured_error(Arc::new(self.device_lost.uncaptured_errors()));

        crate::paint_host::trace_gpu("installing");
        let phys = window.surface_size();
        let raw_scale_factor = window.scale_factor();
        let effective_scale = self.comms.pixel_policy.effective_scale(raw_scale_factor);

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);

        let alpha_mode = composite_alpha_mode(&caps.alpha_modes);
        let surface_usage = surface_readback::surface_usage_for_debug_readback(
            caps.usages,
            &mut self.debug_first_frame_readback_pending,
            &mut self.debug_surface_readback_frames_remaining,
        );

        {
            let primary = self.frame_windows.primary_window_mut().unwrap();
            if let FrameLifecycle::Pending {
                width: pw,
                height: ph,
                scale_factor: sf,
                ..
            } = &mut primary.lifecycle
            {
                *pw = phys.width;
                *ph = phys.height;
                *sf = effective_scale;
            }
        }

        let (pending_width, pending_height) = self
            .frame_windows
            .primary_window()
            .unwrap()
            .lifecycle
            .native_size();
        let pending_scale_factor = self
            .frame_windows
            .primary_window()
            .unwrap()
            .lifecycle
            .scale_factor();

        let config = wgpu::SurfaceConfiguration {
            usage: surface_usage,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: pending_width,
            height: pending_height,
            present_mode: crate::presentation::pacing::present_mode(&caps.present_modes),
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: crate::presentation::pacing::MAXIMUM_FRAME_LATENCY,
        };
        surface.configure(&device, &config);
        romacs_renderer_wgpu::diagnostics::surface_fingerprint(&adapter, &surface, &config);

        let renderer = WgpuRenderer::with_device(
            device.clone(),
            queue.clone(),
            pending_width,
            pending_height,
            format,
            pending_scale_factor as f32,
        );

        tracing::info!(
            "wgpu initialized: {}x{}, format: {:?}",
            pending_width,
            pending_height,
            format
        );

        self.gpu = Some(RenderGpuContext {
            instance,
            adapter,
            device: device.clone(),
            queue: queue.clone(),
        });
        let mut renderer = renderer;
        if let Some(max_bytes) = super::state::media_budget_env_limit() {
            renderer.set_media_budget_limit(max_bytes);
        }
        self.renderer = Some(renderer);
        self.publish_image_cache_usage();
        self.note_renderer_ready();

        self.frame_windows
            .populate_primary_native(self.comms.pixel_policy, GuiFrameNativeWindowState {
                window_chrome: Default::default(),
                content_insets: Default::default(),
                window,
                surface: Some(surface),
                surface_backend: adapter_info.backend,
                surface_config: config,
                width: pending_width,
                height: pending_height,
                scale_factor: pending_scale_factor,
                chrome: {
                    let primary = self.frame_windows.primary_window().unwrap();
                    primary.lifecycle.chrome().clone()
                },
                // Hints may have changed while the GPU was starting, after
                // the window was created; apply the next request regardless.
                applied_geometry_hints: None,
            });

        if let Some(state) = self.frame_windows.primary_window()
            && let FrameLifecycle::Active { native, .. } = &state.lifecycle
        {
            // Reconcile native resize/scale changes received while adapter or
            // device acquisition was pending, including default-inset windows.
            let (width, height) = native.content_size();
            let (width, height) =
                super::state::emacs_pixels_from_window_size(width, height, native.scale_factor);
            self.comms.send_input(InputEvent::WindowResize {
                width,
                height,
                scale_factor: native.scale_factor,
                emacs_frame_id: state.render.emacs_frame_id,
            });
        }
        self.frame_windows
            .primary_window_mut()
            .unwrap()
            .render
            .populate_glyph_atlas(&device, pending_scale_factor);
        self.install_backend_profile(backend_profile);

    }

    /// Rebuild the entire GPU stack after the wgpu device was lost (a user
    /// shader hang / TDR, or a simulated loss via
    /// `AssetCommand::DebugSimulateDeviceLoss`).
    ///
    /// Everything renderer-owned (pipelines and the image/video/
    /// shader-surface caches) dies with the old device and is recreated
    /// empty; each window's committed `current_frame` is CPU data and is
    /// kept, so the next redraw re-renders the same scene (media quads stay
    /// blank for a moment while the native video system reopens its retained
    /// GPU-independent recovery manifests; other media is re-resolved after
    /// `Fact::DisplayReset`.
    pub(super) fn recover_from_device_loss(&mut self, event_loop: &dyn ActiveEventLoop) -> bool {
        tracing::error!(
            "wgpu device lost — rebuilding GPU state and asking the evaluator to re-resolve media"
        );

        // Renderer first: pipelines and every media cache (image, video,
        // shader surfaces, frame post shader) hold old-device
        // objects.
        self.renderer = None;
        self.note_renderer_lost();
        self.publish_image_cache_usage();

        // Per-window GPU-resident compositor state. `current_frame` (CPU
        // glyph data) is deliberately kept.
        self.frame_windows.clear_gpu_resident_state();

        // Destroy every old swapchain/native association before replacement creation.
        // Keep the windows and their CPU/input state, not their old surfaces.
        self.frame_windows.retire_native_surfaces();

        // Old instance/adapter/device/queue handles can now be released.
        self.gpu = None;

        let Some(primary_window) = self
            .frame_windows
            .primary_window()
            .and_then(|window_state| window_state.window())
            .cloned()
        else {
            tracing::error!("device-loss recovery: no active primary window, cannot rebuild wgpu");
            return false;
        };

        // New instance/adapter/device/queue + primary surface + renderer;
        // also re-registers the device-lost callback and repopulates the
        // primary glyph atlas (cleared above). populate_primary_native is
        // replace-safe: it re-keys the same winit window id and preserves
        // the Active lifecycle's IME/mouse state.
        self.init_wgpu(event_loop, primary_window);

        if self.gpu.is_none() {
            // The driver may still be resetting. Leave the latch set so the
            // next event-loop pass retries; no explicit wake, so this cannot
            // busy-spin.
            tracing::error!(
                "device-loss recovery: wgpu re-initialization failed; will retry on the next wake"
            );
            self.device_lost.mark_lost_now();
            return false;
        }

        // Secondary top-level windows: their surfaces belong to the dropped
        // instance and can never be configured against the new device;
        // recreate them on the new instance and rebuild their glyph atlases.
        if let Some(gpu) = self.gpu.as_ref()
            && !self.frame_windows.recreate_secondary_native_surfaces(
                &gpu.instance,
                &gpu.device,
                &gpu.adapter,
            ) {
                self.device_lost.mark_lost_now();
                return false;
            }

        // Everything re-renders from the kept CPU frames on the next pass.
        self.frame_windows.mark_top_level_dirty();
        self.frame_windows
            .for_each_top_level_window(|window_state| window_state.request_redraw());

        // Tell the evaluator: declarative surfaces re-create on the
        // next redisplay walk, video memo IDs remain stable for the restored
        // native sessions, the frame shader/images are re-uploaded, and a
        // full redisplay is forced.
        self.comms.tell(crate::thread_comm::Fact::DisplayReset);
        true
    }
}

/// The surface's composite mode: pre-multiplied alpha, which `alpha' and
/// `alpha-background' need, else the surface's first mode, opaque in effect.
pub(super) fn composite_alpha_mode(modes: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    if modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
        return wgpu::CompositeAlphaMode::PreMultiplied;
    }
    eprintln!("romacs: surface composites {modes:?}, not pre-multiplied alpha; frame transparency renders opaque");
    modes[0]
}

#[cfg(target_os = "linux")]
pub(crate) fn build_render_event_loop(display: &super::DisplaySelection) -> Result<EventLoop, String> {
    use std::os::unix::net::UnixStream;
    use winit::platform::x11::EventLoopBuilderExtX11;

    let Some(socket) = display.wayland_socket() else {
        return EventLoop::builder().with_x11().build().map_err(|error| {
            format!("Cannot open X11 display {}: {error}", display.name().to_string_lossy())
        });
    };
    let stream = UnixStream::connect(socket).map_err(|error| {
        format!(
            "Cannot connect to Wayland socket {}: {error}",
            socket.display()
        )
    })?;
    build_render_event_loop_wayland_stream(stream, socket)
}

/// The Win32 event loop. Built, as on Linux, on the process's main thread
/// (`PaintHost::new`), which winit's Windows backend requires.
#[cfg(windows)]
pub(crate) fn build_render_event_loop(display: &super::DisplaySelection) -> Result<EventLoop, String> {
    EventLoop::builder()
        .build()
        .map_err(|error| format!("Cannot open the Windows display {}: {error}", display.name().to_string_lossy()))
}

/// The caller retains an owned socket duplicate for cancellation of the actual
/// synchronous registry waits. Native construction remains on the caller.
#[cfg(target_os = "linux")]
pub(crate) fn build_render_event_loop_wayland_stream(
    stream: std::os::unix::net::UnixStream,
    socket: &std::path::Path,
) -> Result<EventLoop, String> {
    use winit::platform::wayland::WaylandConnection;
    let connection = WaylandConnection::from_socket(stream).map_err(|error| {
        format!(
            "Cannot initialize Wayland socket {}: {error}",
            socket.display()
        )
    })?;
    let mut builder = EventLoop::builder();
    builder.with_wayland_connection(connection);
    builder
        .build()
        .map_err(|error| format!("Cannot open Wayland socket {}: {error}", socket.display()))
}

fn run_render_loop_with_startup(
    event_loop: EventLoop,
    comms: RenderComms,
    initial: InitialWindow,
    title: String,
    image_metadata: SharedImageRenderState,
    shared_monitors: SharedMonitorInfo,
    poll_when_idle: bool,
) -> Result<super::RenderLoopExit, RenderLoopError> {
    tracing::info!("Render thread starting");


    tracing::info!("Render thread entering winit event loop");
    let exit_input = comms.input_tx.clone();
    let interrupt = comms.input_interrupt.clone();
    let result = startup::run(event_loop, initial, move |size| {
        RenderApp::new(
            comms,
            size.width,
            size.height,
            title,
            image_metadata,
            shared_monitors,
            poll_when_idle,
        )
    });
    // Notify Emacs that the render thread is exiting so it can shut down gracefully.
    // This handles cases like Wayland connection loss (ExitFailure(1)) where the
    // window disappears without an explicit close request.
    tracing::info!("Render thread exiting, sending WindowClose to Emacs");
    if let Some(hook) = interrupt { hook.window_closed(); }
    let _ = exit_input.send(InputEvent::WindowClose { emacs_frame_id: 0 });

    result
}

/// Run the render loop on the current OS thread. Product GUI startup uses
/// this path so winit ownership stays on the process main
/// thread; evaluator-to-render traffic must wake it via EventLoopProxy.
pub(crate) fn run_render_loop_current_thread(
    event_loop: EventLoop,
    comms: RenderComms,
    initial: InitialWindowReceiver,
    title: String,
    image_metadata: SharedImageRenderState,
    shared_monitors: SharedMonitorInfo,
) -> Result<super::RenderLoopExit, RenderLoopError> {
    run_render_loop_with_startup(
        event_loop,
        comms,
        InitialWindow::Waiting(initial),
        title,
        image_metadata,
        shared_monitors,
        false,
    )
}
