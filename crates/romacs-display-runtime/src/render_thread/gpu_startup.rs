//! Driver discovery and device acquisition without worker-owned native surfaces.

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use winit::{
    event_loop::EventLoopProxy,
    window::{Window, WindowId},
};

type Reply<T> = Receiver<Result<T, String>>;

struct WorkerReply<T> {
    sender: Option<Sender<Result<T, String>>>,
    proxy: EventLoopProxy,
}

impl<T> Drop for WorkerReply<T> {
    fn drop(&mut self) {
        // Panic/disconnection must become visible before the native-loop wake.
        drop(self.sender.take());
        self.proxy.wake_up();
    }
}

/// The startup workers' threads.  A worker runs driver code (instance
/// creation, adapter enumeration, the device request) that cannot be
/// interrupted, so abandoning its result must not abandon the thread: a
/// process exit then unloads the driver under it (romacs#141).  The render
/// app owns this and joins every worker as it exits, while the display
/// connection still lives (a worker whose reply was dropped drops its GPU
/// objects itself); dropping it joins any left, so the render loop never
/// returns while one is still inside a driver.  Cancelling a startup drops
/// only the reply, and blocks nothing.
#[derive(Default)]
pub(super) struct GpuWorkers(Vec<std::thread::JoinHandle<()>>);

impl GpuWorkers {
    fn keep(&mut self, worker: std::thread::JoinHandle<()>) {
        let (done, running) = std::mem::take(&mut self.0).into_iter().partition(std::thread::JoinHandle::is_finished);
        Self::join(done);
        self.0 = running;
        self.0.push(worker);
    }

    /// Waits for every worker to leave its driver call.
    pub(super) fn join_all(&mut self) {
        Self::join(std::mem::take(&mut self.0));
    }

    fn join(workers: Vec<std::thread::JoinHandle<()>>) {
        for worker in workers {
            // A worker that panicked has left the driver: nothing to wait for.
            let _ = worker.join();
        }
    }
}

impl Drop for GpuWorkers {
    fn drop(&mut self) {
        self.join_all();
    }
}

fn spawn<T: Send + 'static>(
    name: &str,
    proxy: EventLoopProxy,
    workers: &mut GpuWorkers,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<Reply<T>, String> {
    let (sender, receiver) = crossbeam_channel::bounded(1);
    let reply = WorkerReply {
        sender: Some(sender),
        proxy,
    };
    let worker = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let result = work();
            let _ = reply.sender.as_ref().unwrap().send(result);
            drop(reply);
        })
        .map_err(|error| error.to_string())?;
    workers.keep(worker);
    Ok(receiver)
}

/// Only an empty, still-connected worker may keep a startup pending.
fn worker_result<T>(reply: &Reply<T>, worker: &str) -> Result<Option<T>, String> {
    match reply.try_recv() {
        Ok(result) => result.map(Some),
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => Err(format!("GPU {worker} worker exited without a result")),
    }
}

/// Runs in the device worker on startup and on the render thread during recovery.
pub(super) fn request_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), String> {
    pollster::block_on(romacs_renderer_wgpu::request_renderer_device(adapter, "Romacs Render Thread Device"))
}

pub(super) struct PreparedGpu {
    pub(super) window: Arc<dyn Window>,
    pub(super) instance: wgpu::Instance,
    pub(super) surface: wgpu::Surface<'static>,
    pub(super) adapter: wgpu::Adapter,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
}

pub(super) enum PendingGpu {
    SurfaceSize(PreparedGpu),
    Adapters {
        window: Arc<dyn Window>,
        reply: Reply<(wgpu::Instance, Vec<wgpu::Adapter>)>,
    },
    Device {
        window: Arc<dyn Window>,
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        adapter: wgpu::Adapter,
        reply: Reply<(wgpu::Device, wgpu::Queue)>,
    },
}

pub(super) enum GpuPoll {
    Pending(PendingGpu),
    Ready(PreparedGpu),
}

impl PendingGpu {
    pub(super) fn start(
        window: Arc<dyn Window>,
        descriptor: wgpu::InstanceDescriptor,
        proxy: EventLoopProxy,
        workers: &mut GpuWorkers,
    ) -> Result<Self, String> {
        crate::paint_host::trace_gpu("adapters-start");
        let reply = spawn("gpu-adapters", proxy, workers, move || {
            let instance = romacs_renderer_wgpu::new_instance(descriptor);
            crate::paint_host::trace_gpu("instance");
            let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
            crate::paint_host::trace_gpu("adapters");
            Ok((instance, adapters))
        })?;
        Ok(Self::Adapters { window, reply })
    }

    pub(super) fn window_id(&self) -> WindowId {
        self.window().id()
    }

    pub(super) fn window(&self) -> &dyn Window {
        match self {
            Self::SurfaceSize(prepared) => prepared.window.as_ref(),
            Self::Adapters { window, .. } | Self::Device { window, .. } => window.as_ref(),
        }
    }

    pub(super) fn poll(self, proxy: &EventLoopProxy, workers: &mut GpuWorkers) -> Result<GpuPoll, String> {
        let prepared = match self {
            Self::SurfaceSize(prepared) => prepared,
            Self::Adapters { window, reply } => {
                let Some((instance, adapters)) = worker_result(&reply, "adapter")? else {
                    return Ok(GpuPoll::Pending(Self::Adapters { window, reply }));
                };
                // The pinned desktop HALs ignore enumeration's surface hint.
                // Make the surface on the main thread and filter by it here.
                let surface = instance.create_surface(window.clone()).map_err(|error| error.to_string())?;
                let adapter = romacs_renderer_wgpu::choose_adapter(adapters, Some(&surface))
                    .ok_or_else(|| "no GPU adapter supports the native surface".to_owned())?;
                let worker_adapter = adapter.clone();
                crate::paint_host::trace_gpu("adapter-chosen");
                let reply = spawn("gpu-device", proxy.clone(), workers, move || {
                    let device = request_device(&worker_adapter);
                    crate::paint_host::trace_gpu("device");
                    device
                })?;
                return Ok(GpuPoll::Pending(Self::Device { window, instance, surface, adapter, reply }));
            }
            Self::Device { window, instance, surface, adapter, reply } => {
                let Some((device, queue)) = worker_result(&reply, "device")? else {
                    return Ok(GpuPoll::Pending(Self::Device { window, instance, surface, adapter, reply }));
                };
                PreparedGpu { window, instance, surface, adapter, device, queue }
            }
        };
        Ok(Self::when_sized(prepared))
    }

    fn when_sized(prepared: PreparedGpu) -> GpuPoll {
        let size = prepared.window.surface_size();
        if size.width == 0 || size.height == 0 {
            GpuPoll::Pending(Self::SurfaceSize(prepared))
        } else {
            GpuPoll::Ready(prepared)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::worker_result;

    #[test]
    fn only_a_live_worker_without_a_result_stays_pending() {
        let (sender, reply) = crossbeam_channel::bounded(1);
        assert_eq!(worker_result(&reply, "adapter"), Ok(None));
        sender.send(Ok(7)).unwrap();
        drop(sender);
        assert_eq!(worker_result(&reply, "adapter"), Ok(Some(7)));
        assert_eq!(worker_result(&reply, "adapter"), Err("GPU adapter worker exited without a result".into()));

        let (sender, reply) = crossbeam_channel::bounded(1);
        sender.send(Err::<(), _>("driver error".into())).unwrap();
        drop(sender);
        assert_eq!(worker_result(&reply, "device"), Err("driver error".into()));
        assert_eq!(worker_result(&reply, "device"), Err("GPU device worker exited without a result".into()));
    }
}
