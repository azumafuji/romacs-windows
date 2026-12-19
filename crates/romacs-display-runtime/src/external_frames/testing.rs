//! The import thread for a test outside this crate (feature
//! `browser-testing`): the renderer's device when it imports DMA-BUFs, the
//! display a framed helper is told of, and the thread that reads its paints
//! from a frame socket, as the render thread runs it.

#[cfg(feature = "browser-testing")]
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
#[cfg(feature = "browser-testing")]
use std::sync::Arc;

use romacs_renderer_wgpu::gpu_policy::test_gpu;

#[cfg(feature = "browser-testing")]
use super::{Gpu, STREAM, Shared, key, run};

/// The renderer's device, when it imports DMA-BUFs.
#[must_use]
pub fn importing_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    test_gpu::renderer_device("Romacs Browser Helper Test").filter(|(device, _)| romacs_dmabuf::device_has_interop(device))
}

/// The helper binary: `ROMACS_BROWSER_HELPER`, or the one built into the
/// running test's target directory.
#[must_use]
pub fn helper_binary() -> Option<PathBuf> {
    // HOST(std::env::var_os, pure): the helper a test names, in a test build only.
    let path = std::env::var_os("ROMACS_BROWSER_HELPER").map(PathBuf::from).or_else(|| {
        // HOST(std::env::current_exe, pure): the test binary's target directory, in a test build only.
        let exe = std::env::current_exe().ok()?;
        Some(exe.parent()?.parent()?.join(romacs_browser_proto::stage::HELPER))
    })?;
    path.is_file().then_some(path)
}

/// An import thread's state on the renderer's device, for a test outside
/// this crate.
#[cfg(feature = "browser-testing")]
pub struct Import {
    shared: Arc<Shared>,
    display: romacs_dmabuf::Display,
}

#[cfg(feature = "browser-testing")]
impl Import {
    /// On the renderer's device; None when it imports no DMA-BUFs.
    #[must_use]
    pub fn new() -> Option<Self> {
        let (device, queue) = importing_device()?;
        let display = romacs_dmabuf::display(&device)?;
        let shared = Arc::new(Shared::default());
        shared.set_gpu(Some(Gpu { device, queue, generation: 1 }));
        Some(Self { shared, display })
    }

    /// The render node and (fourcc, modifier) pairs a helper is told.
    #[must_use]
    pub fn display(&self) -> (u64, Vec<(u32, u64)>) { (self.display.render_node, self.display.formats.clone()) }

    /// Read a helper's paints from STREAM on a thread of their own, until
    /// it ends.
    pub fn attach(&self, stream: UnixStream) {
        let shared = Arc::clone(&self.shared);
        std::thread::spawn(move || run(STREAM, &stream, shared, || {}));
    }

    /// Show PAGE's paints in SURFACE: an unbound page's are dropped.
    pub fn bind(&self, page: u64, surface: u32) { let _ = self.shared.bind(key(page), surface); }

    /// The (page, surface) of each paint imported since the last call.
    #[must_use]
    pub fn take_installs(&self) -> Vec<(u64, u32)> {
        self.shared.take_mail().installs.into_iter().map(|install| (install.key.producer, install.surface)).collect()
    }
}
