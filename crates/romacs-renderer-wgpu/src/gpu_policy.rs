//! One GPU policy for every Romacs entry point: how an instance is made,
//! which adapter is chosen, and how the renderer's device is requested. The
//! program and its tests go through the same three functions, so a test
//! renders on the GPU the program would pick.

use std::sync::Mutex;

/// Instances are made one at a time, process-wide. Making one runs every
/// installed Vulkan driver's setup through the loader, and some drivers'
/// setup is not safe on two threads at once: a driver installed for a GPU
/// that is not even present crashed the loader that way.
static MAKING_INSTANCE: Mutex<()> = Mutex::new(());

/// A new wgpu instance for DESCRIPTOR. The program makes one at startup and
/// one per device-loss recovery, after the last is gone; tests share one
/// (`test_gpu`).
pub fn new_instance(descriptor: wgpu::InstanceDescriptor) -> wgpu::Instance {
    let _one_at_a_time = MAKING_INSTANCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    wgpu::Instance::new(descriptor)
}

/// The `RADV_PERFTEST` this process should run under, when that is not
/// CURRENT, the one it was started with: CURRENT and `nosam`.
///
/// Mesa's RADV gives every Vulkan command buffer two small buffers the CPU
/// writes, and puts them in the VRAM the CPU can see while *this process*
/// uses less than half of it ("SAM"). On a card whose CPU-visible VRAM is
/// 256 MB (no resizable BAR), a few Vulkan programs each within their own
/// half fill it between them. A buffer made after that lives in system
/// memory, and the kernel tries to move it into visible VRAM on every
/// command submission that names it, fails, and tries again on the next:
/// milliseconds in `amdgpu_cs_ioctl` a frame, on the thread that draws.
/// `nosam` asks for system memory for those buffers to begin with, where
/// nothing moves them. Other drivers do not read the variable.
///
/// A value that already says `nosam` or `sam` is the user's choice and
/// stands; options are separated by commas, spaces or newlines, as Mesa's
/// `parse_debug_string` reads them. The driver reads the variable when an
/// instance is made, so the caller sets it before the first one.
#[must_use]
pub fn radv_perftest(current: Option<&str>) -> Option<String> {
    let current = current.unwrap_or_default();
    let mut options = current.split([',', ' ', '\n']).filter(|option| !option.is_empty());
    if options.clone().any(|option| matches!(option, "nosam" | "sam")) {
        return None;
    }
    Some(if options.next().is_some() { format!("{current},nosam") } else { "nosam".to_owned() })
}

/// The power preference `ROMACS_GPU` asks for: `low` or `integrated` prefer
/// an integrated GPU, anything else (or nothing) a discrete one.
pub(crate) fn power_preference() -> wgpu::PowerPreference {
    match std::env::var("ROMACS_GPU").as_deref() {
        Ok("low" | "integrated") => wgpu::PowerPreference::LowPower,
        Ok("high" | "discrete") | Err(_) => wgpu::PowerPreference::HighPerformance,
        Ok(other) => {
            tracing::warn!("ROMACS_GPU={other}: unrecognized, preferring a discrete GPU");
            wgpu::PowerPreference::HighPerformance
        }
    }
}

/// How well an adapter of KIND fits PREFERENCE: lower is better.
fn adapter_rank(kind: wgpu::DeviceType, preference: wgpu::PowerPreference) -> u8 {
    use wgpu::{DeviceType, PowerPreference};
    match (preference, kind) {
        (PowerPreference::None, _)
        | (PowerPreference::LowPower, DeviceType::IntegratedGpu)
        | (PowerPreference::HighPerformance, DeviceType::DiscreteGpu) => 0,
        (_, DeviceType::IntegratedGpu | DeviceType::DiscreteGpu) => 1,
        (_, DeviceType::Other) => 2,
        (_, DeviceType::VirtualGpu) => 3,
        (_, DeviceType::Cpu) => 4,
    }
}

/// The adapter the program renders with, from ADAPTERS (an instance's
/// `enumerate_adapters`): the best fit for `power_preference`, keeping the
/// enumeration's order among equals, that can present to SURFACE when one
/// is given.
#[must_use]
pub fn choose_adapter(
    mut adapters: Vec<wgpu::Adapter>,
    surface: Option<&wgpu::Surface<'_>>,
) -> Option<wgpu::Adapter> {
    let preference = power_preference();
    adapters.sort_by_key(|adapter| adapter_rank(adapter.get_info().device_type, preference));
    adapters
        .into_iter()
        .find(|adapter| surface.is_none_or(|surface| adapter.is_surface_supported(surface)))
}

fn requested_features(adapter: &wgpu::Adapter) -> wgpu::Features {
    let requested = wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        | wgpu::Features::TEXTURE_FORMAT_NV12
        | wgpu::Features::TEXTURE_FORMAT_P010;
    // Root glyph-pass diagnostics also use timestamp queries without video.
    let requested = if std::env::var_os("ROMACS_GPU_FRAME_TIMING").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        requested | wgpu::Features::TIMESTAMP_QUERY
    } else {
        requested
    };
    adapter.features() & requested
}

/// The limits the renderer asks of a device on an adapter that allows
/// ADAPTER: what the adapter itself supports (after `adapter_limits`, so
/// `ROMACS_GPU_LIMITS=gl33` still simulates an OpenGL 3.3 GPU and features
/// that need more turn themselves off via `disabled_features`).
#[must_use]
pub fn renderer_limits(adapter: &wgpu::Limits) -> wgpu::Limits {
    adapter.clone()
}

/// What the adapter allows, as the renderer takes it. `ROMACS_GPU_LIMITS=gl33`
/// pretends the adapter is an OpenGL 3.3 GPU (WebGL 2's limits at the
/// adapter's resolution: no compute, no storage buffers), so a capable machine
/// can run the path an old one takes.
fn adapter_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    let limits = adapter.limits();
    match std::env::var("ROMACS_GPU_LIMITS").as_deref() {
        Ok("gl33") => gl33_limits(limits),
        Ok(other) => {
            tracing::warn!("ROMACS_GPU_LIMITS={other}: unrecognized, using the adapter's limits");
            limits
        }
        Err(_) => limits,
    }
}

/// ALLOWED lowered to an OpenGL 3.3 GPU's: WebGL 2's limits (no compute, no
/// storage buffers) at ALLOWED's texture resolution.
#[must_use]
pub fn gl33_limits(allowed: wgpu::Limits) -> wgpu::Limits {
    let gl33 = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(allowed.clone());
    allowed.or_worse_values_from(&gl33)
}

/// The renderer features a device with LIMITS on an adapter with DOWNLEVEL
/// cannot run, each with what it lacks: the display names them once when it
/// takes the device, and each such feature refuses its work.
#[must_use]
pub fn disabled_features(limits: &wgpu::Limits, downlevel: wgpu::DownlevelFlags) -> Vec<String> {
    crate::model::gpu::unsupported(limits, downlevel).into_iter().collect()
}

/// Create the renderer's device and queue.
///
/// Keeping this policy here keeps standalone and windowed renderer entry
/// points from silently creating devices with different capabilities.
///
/// # Errors
/// Returns the adapter error when the requested device cannot be created.
pub async fn request_renderer_device(
    adapter: &wgpu::Adapter,
    label: &'static str,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    request_device_within(adapter, label, &adapter_limits(adapter)).await
}

/// `request_renderer_device` on ADAPTER as though it allowed only ALLOWED.
async fn request_device_within(
    adapter: &wgpu::Adapter,
    label: &'static str,
    allowed: &wgpu::Limits,
) -> Result<(wgpu::Device, wgpu::Queue), String> {
    tracing::warn!(adapter = ?adapter.get_info(), "renderer adapter backend fingerprint");
    let required_limits = renderer_limits(allowed);
    let descriptor = wgpu::DeviceDescriptor {
        label: Some(label),
        required_features: requested_features(adapter),
        required_limits,
        memory_hints: wgpu::MemoryHints::default(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        trace: wgpu::Trace::Off,
    };
    // The browser's frames are DMA-BUFs: open the device that can import
    // them whenever the adapter can, and the standard one otherwise.
    #[cfg(target_os = "linux")]
    if romacs_dmabuf::adapter_has_interop(adapter) {
        match romacs_dmabuf::open_interop_device(adapter, &descriptor) {
            Ok(device) => return Ok(device),
            Err(error) => tracing::warn!(%error, "no DMA-BUF interop device; opening a standard one"),
        }
    }

    adapter
        .request_device(&descriptor)
        .await
        .map_err(|error| format!("failed to create renderer device: {error}"))
}

/// One GPU for a whole test process: one instance, made once, and the
/// adapter `choose_adapter` picks from it. Each test asks it for its own
/// device, so tests stay independent and run in parallel without ever making
/// two instances at once.
#[cfg(any(test, feature = "test-gpu"))]
pub mod test_gpu {
    use std::sync::OnceLock;

    /// Read a resolved four-byte texture, in its native channel order,
    /// without the row padding required for GPU transfers.
    ///
    /// # Panics
    ///
    /// Fails the test if mapping or waiting for the device fails.
    #[must_use]
    pub fn read_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        timeout: std::time::Duration,
    ) -> Vec<u8> {
        let row = texture.width() * 4;
        let pitch = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test readback"),
            size: u64::from(pitch) * u64::from(texture.height()),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: Some(texture.height()),
                },
            },
            texture.size(),
        );
        queue.submit(Some(encoder.finish()));
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |result| result.expect("map readback buffer"));
        device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(timeout),
        }).expect("readback completed");
        let mapped = slice.get_mapped_range().expect("readback buffer remains mapped");
        let mut bytes = Vec::with_capacity(row as usize * texture.height() as usize);
        for source in mapped.chunks_exact(pitch as usize) {
            bytes.extend_from_slice(&source[..row as usize]);
        }
        bytes
    }

    /// The process's instance, without a display: offscreen rendering only.
    pub fn instance() -> &'static wgpu::Instance {
        static INSTANCE: OnceLock<wgpu::Instance> = OnceLock::new();
        INSTANCE.get_or_init(|| {
            super::new_instance(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
        })
    }

    /// The adapter the program would choose, None without a usable GPU.
    pub fn adapter() -> Option<&'static wgpu::Adapter> {
        static ADAPTER: OnceLock<Option<wgpu::Adapter>> = OnceLock::new();
        ADAPTER
            .get_or_init(|| {
                let adapters = pollster::block_on(instance().enumerate_adapters(wgpu::Backends::all()));
                super::choose_adapter(adapters, None)
            })
            .as_ref()
    }

    /// The software (CPU) Vulkan adapter on the same instance, for tests
    /// that pin their pixels to a rasterizer every machine shares.
    pub fn software_adapter() -> Option<&'static wgpu::Adapter> {
        static SOFTWARE: OnceLock<Option<wgpu::Adapter>> = OnceLock::new();
        SOFTWARE
            .get_or_init(|| {
                pollster::block_on(instance().enumerate_adapters(wgpu::Backends::VULKAN))
                    .into_iter()
                    .find(|adapter| adapter.get_info().device_type == wgpu::DeviceType::Cpu)
            })
            .as_ref()
    }

    /// A device of its own on the shared adapter, as DESCRIPTOR asks.
    #[must_use]
    pub fn device(descriptor: &wgpu::DeviceDescriptor<'_>) -> Option<(wgpu::Device, wgpu::Queue)> {
        pollster::block_on(adapter()?.request_device(descriptor)).ok()
    }

    /// A device as the renderer requests it (`request_renderer_device`).
    #[must_use]
    pub fn renderer_device(label: &'static str) -> Option<(wgpu::Device, wgpu::Queue)> {
        pollster::block_on(super::request_renderer_device(adapter()?, label)).ok()
    }

    /// An offscreen renderer WIDTH by HEIGHT on a device of its own.
    ///
    /// # Errors
    /// Returns an error when no suitable offscreen device is available.
    pub fn renderer(width: u32, height: u32) -> Result<crate::WgpuRenderer, String> {
        let (device, queue) =
            renderer_device("Romacs Test Device").ok_or("no usable GPU adapter for a test renderer")?;
        Ok(crate::WgpuRenderer::offscreen(std::sync::Arc::new(device), std::sync::Arc::new(queue), width, height))
    }

    /// Whether the renderer's device on this adapter draws 3D models.
    #[must_use]
    pub fn draws_models() -> bool {
        adapter().is_some_and(|adapter| {
            let limits = super::renderer_limits(&super::adapter_limits(adapter));
            super::disabled_features(&limits, adapter.get_downlevel_capabilities().flags).is_empty()
        })
    }

    /// A device of its own on the shared adapter, with an OpenGL 3.3 GPU's
    /// limits (`gl33_limits`).
    #[must_use]
    pub fn gl33_device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let adapter = adapter()?;
        let allowed = super::gl33_limits(adapter.limits());
        pollster::block_on(super::request_device_within(adapter, "Romacs GL 3.3 Test Device", &allowed)).ok()
    }

    /// `renderer` on a device whose limits are an OpenGL 3.3 GPU's
    /// (`gl33_limits`), as `ROMACS_GPU_LIMITS=gl33` asks of the program.
    ///
    /// # Errors
    /// Returns an error when no suitable offscreen device is available.
    pub fn gl33_renderer(width: u32, height: u32) -> Result<crate::WgpuRenderer, String> {
        let (device, queue) = gl33_device().ok_or("no usable GPU adapter for a test renderer")?;
        Ok(crate::WgpuRenderer::offscreen(std::sync::Arc::new(device), std::sync::Arc::new(queue), width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{DeviceType, PowerPreference};

    #[test]
    fn the_preferred_kind_ranks_first_and_software_last() {
        let kinds = [DeviceType::Cpu, DeviceType::IntegratedGpu, DeviceType::VirtualGpu, DeviceType::DiscreteGpu];
        let ranked = |preference| {
            let mut kinds = kinds;
            kinds.sort_by_key(|kind| adapter_rank(*kind, preference));
            kinds
        };
        assert_eq!(ranked(PowerPreference::HighPerformance),
                   [DeviceType::DiscreteGpu, DeviceType::IntegratedGpu, DeviceType::VirtualGpu, DeviceType::Cpu]);
        assert_eq!(ranked(PowerPreference::LowPower),
                   [DeviceType::IntegratedGpu, DeviceType::DiscreteGpu, DeviceType::VirtualGpu, DeviceType::Cpu]);
    }

    #[test]
    fn radv_keeps_command_buffers_out_of_visible_vram_unless_the_user_chose() {
        assert_eq!(radv_perftest(None).as_deref(), Some("nosam"));
        assert_eq!(radv_perftest(Some("")).as_deref(), Some("nosam"));
        assert_eq!(radv_perftest(Some("gpl, nocache")).as_deref(), Some("gpl, nocache,nosam"), "the user's other options stand as written");
        assert_eq!(radv_perftest(Some(" , ")).as_deref(), Some("nosam"));
        for chosen in ["nosam", "sam", "gpl,sam", "nosam,gpl", "sam pswave32,cswave32", "gpl nosam", "sam\npswave32", "gpl\nnosam"] {
            assert_eq!(radv_perftest(Some(chosen)), None, "{chosen}");
        }
        assert_eq!(radv_perftest(Some("nosamples")).as_deref(), Some("nosamples,nosam"), "an option is its whole name");
    }

    /// Making instances on many threads at once crashed the Vulkan loader on
    /// a machine with a driver installed for absent hardware; they are made
    /// one at a time.
    #[test]
    fn instances_made_on_many_threads_at_once_all_arrive() {
        let made: Vec<_> = (0..8)
            .map(|_| std::thread::spawn(|| {
                new_instance(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
            }))
            .collect();
        for thread in made {
            thread.join().expect("an instance was made");
        }
    }

    /// A device asks for the limits its adapter allows (no clamping strong GPUs
    /// down to WebGPU minimums), while an OpenGL 3.3 adapter still gets its own
    /// limits with 3D models disabled.
    #[test]
    fn a_device_asks_only_what_its_adapter_allows() {
        let generous = wgpu::Limits { max_texture_dimension_2d: 16384, max_storage_buffers_per_shader_stage: 64, ..wgpu::Limits::default() };
        assert_eq!(renderer_limits(&generous), generous);
        assert_eq!(renderer_limits(&wgpu::Limits::default()), wgpu::Limits::default());
        let all = wgpu::DownlevelFlags::all();
        assert!(disabled_features(&wgpu::Limits::default(), all).is_empty());
        let no_vertex_storage = all - wgpu::DownlevelFlags::VERTEX_STORAGE;
        assert_eq!(disabled_features(&wgpu::Limits::default(), no_vertex_storage).len(), 1, "a flag limits cannot say");

        let gl33 = gl33_limits(wgpu::Limits { max_texture_dimension_2d: 8192, ..wgpu::Limits::default() });
        assert_eq!(gl33.max_compute_workgroups_per_dimension, 0);
        assert_eq!(gl33.max_texture_dimension_2d, 8192, "the adapter's resolution stands");
        let asked = renderer_limits(&gl33);
        assert!(asked.check_limits(&gl33), "every limit within the adapter's");
        let off = disabled_features(&asked, all);
        assert_eq!(off.len(), 1, "{off:?}");
        assert!(off[0].starts_with("3D models"), "{off:?}");
    }

    /// On this machine's GPU, the renderer requests the adapter's own limits.
    #[test]
    fn a_capable_gpu_gets_its_adapter_limits() {
        let Some(adapter) = test_gpu::adapter() else { return };
        assert_eq!(renderer_limits(&adapter.limits()), adapter.limits());
    }

    /// The renderer's device imports DMA-BUFs whenever its adapter can:
    /// it has `VK_EXT_queue_family_foreign`, which wgpu alone leaves out.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_renderer_device_can_import_dma_bufs_when_the_adapter_can() {
        let Some(adapter) = test_gpu::adapter() else { return };
        let (device, _) = test_gpu::renderer_device("Romacs Interop Test Device").expect("a renderer device");
        let interop = romacs_dmabuf::adapter_has_interop(adapter);
        println!("adapter has the DMA-BUF extensions: {interop}");
        assert_eq!(romacs_dmabuf::device_has_interop(&device), interop);
        assert_eq!(romacs_dmabuf::display(&device).is_some(), interop);
    }

    /// An adapter without the DMA-BUF extensions (or another backend) still
    /// gets the standard device.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_adapter_without_interop_gets_the_standard_device() {
        // An instance of its own: a GL device here keeps its EGL context
        // current on this thread, which the shared instance's other users
        // on other threads would then fail to make current.
        let instance = new_instance(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
        let Some(adapter) = adapters.into_iter().find(|adapter| !romacs_dmabuf::adapter_has_interop(adapter)) else {
            println!("skipped: every adapter here has the DMA-BUF extensions");
            return;
        };
        println!("without interop: {:?}", adapter.get_info());
        let device = pollster::block_on(request_device_within(&adapter, "Romacs Fallback Test Device", &adapter.limits()));
        let (device, _) = device.expect("a standard device");
        assert!(!romacs_dmabuf::device_has_interop(&device));
        assert!(romacs_dmabuf::display(&device).is_none());
    }

    #[test]
    fn the_test_gpu_is_the_programs_choice() {
        let Some(adapter) = test_gpu::adapter() else { return };
        let adapters = pollster::block_on(test_gpu::instance().enumerate_adapters(wgpu::Backends::all()));
        let chosen = choose_adapter(adapters, None).expect("an adapter");
        assert_eq!(adapter.get_info(), chosen.get_info());
    }
}
