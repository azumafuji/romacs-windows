//! The model loader thread (design §4.2).
//!
//! One thread, FIFO, at most [`MAX_QUEUED_LOADS`] requests waiting. It reads
//! and parses OBJ files and builds the [`ModelScene`]; it never touches wgpu.
//! Results come back on a channel the render thread drains; while any load
//! is pending the render loop polls, so an idle editor still completes a
//! load.
//!
//! Cancellation is a flag per request, polled between 1 MB reads, inside the
//! incremental parse (also within one long line) and through scene
//! validation and framing. Dropping the loader cancels everything queued or
//! running and closes the channel, so the thread exits within one step.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use romacs_display_protocol::model::ModelMeshSpec;

use super::obj::read_obj_file;
use super::scene::{ModelScene, remaining_limits};

/// Most requests waiting behind the one being loaded.
pub(crate) const MAX_QUEUED_LOADS: usize = 4;

/// One model to load. `token` is the store's identity for this load; a
/// result whose (id, token) is no longer live is dropped by the caller.
pub(crate) struct LoadRequest {
    pub id: u32,
    pub token: u64,
    pub meshes: Vec<ModelMeshSpec>,
    pub cancel: Arc<AtomicBool>,
}

/// The outcome of one [`LoadRequest`].
pub(crate) struct LoadResult {
    pub id: u32,
    pub token: u64,
    pub outcome: Result<Arc<ModelScene>, String>,
}

/// Load `meshes` into a scene, polling `cancel` through reading, parsing and
/// scene construction.
pub(crate) fn load_scene(
    meshes: &[ModelMeshSpec],
    cancel: &AtomicBool,
) -> Result<ModelScene, String> {
    if meshes.is_empty() || meshes.len() > super::scene::MAX_MODEL_MESHES {
        return Err(format!(
            "model needs 1..={} meshes",
            super::scene::MAX_MODEL_MESHES
        ));
    }
    let cancelled = || cancel.load(Ordering::Relaxed);
    let mut parsed = Vec::with_capacity(meshes.len());
    for spec in meshes {
        let mesh = read_obj_file(
            &spec.path,
            spec.sha256.as_ref(),
            remaining_limits(&parsed),
            &cancelled,
        )
        .map_err(|e| format!("{}: {e}", spec.path.display()))?;
        parsed.push(mesh);
    }
    // The scene's own polls report its phase to a test observer.
    let scene_poll = || {
        probe("scene", &meshes[0].path);
        cancelled()
    };
    ModelScene::new_cancellable(parsed, &scene_poll).map_err(|e| e.to_string())
}

#[cfg(test)]
type PhaseObserver = (std::path::PathBuf, Arc<dyn Fn(&'static str) + Send + Sync>);

/// Test-only observers of the phase a load is in, each for one file:
/// called from the parser's and the scene's own cancellation polls
/// ("parse", "scene"), so a test can act while a load is genuinely inside
/// that phase. Keyed by path, so tests running in one process (plain
/// `cargo test`) never see or replace each other's observers.
#[cfg(test)]
pub(crate) static PROBES: std::sync::Mutex<Vec<PhaseObserver>> = std::sync::Mutex::new(Vec::new());


#[cfg(test)]
pub(crate) fn probe(phase: &'static str, path: &std::path::Path) {
    // Called outside the lock: an observer may block its own load.
    let observers: Vec<_> = PROBES
        .lock()
        .unwrap()
        .iter()
        .filter(|(file, _)| file == path)
        .map(|(_, observer)| observer.clone())
        .collect();
    for observer in observers {
        observer(phase);
    }
}

#[cfg(not(test))]
#[inline(always)]
pub(crate) fn probe(_phase: &'static str, _path: &std::path::Path) {}

/// Handle to the loader thread, owned by the render thread.
pub(crate) struct ModelLoader {
    requests: Option<mpsc::SyncSender<LoadRequest>>,
    results: mpsc::Receiver<LoadResult>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Cancel flags of every request submitted and not yet answered.
    live: Vec<(u32, u64, Arc<AtomicBool>)>,
}

impl ModelLoader {
    pub fn spawn() -> std::io::Result<Self> {
        let (requests, inbox) = mpsc::sync_channel::<LoadRequest>(MAX_QUEUED_LOADS);
        let (outbox, results) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("romacs-model-loader".to_owned())
            .spawn(move || {
                while let Ok(request) = inbox.recv() {
                    let outcome = if request.cancel.load(Ordering::Relaxed) {
                        Err("model load cancelled".to_owned())
                    } else {
                        load_scene(&request.meshes, &request.cancel).map(Arc::new)
                    };
                    let result = LoadResult {
                        id: request.id,
                        token: request.token,
                        outcome,
                    };
                    if outbox.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            requests: Some(requests),
            results,
            thread: Some(thread),
            live: Vec::new(),
        })
    }

    /// Queue a load. Errors ("loader busy") when [`MAX_QUEUED_LOADS`] are
    /// already waiting, or when as many loads as the loader holds at once
    /// (queued, running, or finished and not yet drained) are outstanding:
    /// completed scenes awaiting admission are bounded too. Errors also
    /// when the thread is gone.
    pub fn submit(&mut self, request: LoadRequest) -> Result<(), String> {
        let sender = self.requests.as_ref().ok_or("model loader stopped")?;
        if self.live.len() > MAX_QUEUED_LOADS {
            return Err("model loader busy".to_owned());
        }
        let entry = (request.id, request.token, request.cancel.clone());
        match sender.try_send(request) {
            Ok(()) => {
                self.live.push(entry);
                Ok(())
            }
            Err(mpsc::TrySendError::Full(_)) => Err("model loader busy".to_owned()),
            Err(mpsc::TrySendError::Disconnected(_)) => Err("model loader stopped".to_owned()),
        }
    }

    /// Cancel the load of `id`, if one is queued or running. Its result
    /// still arrives (as an error) and is dropped by the caller.
    pub fn cancel(&mut self, id: u32) {
        for (live_id, _, flag) in &self.live {
            if *live_id == id {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Whether any submitted load has not been answered yet.
    pub(crate) fn has_pending(&self) -> bool {
        !self.live.is_empty()
    }

    /// Every result available now, without blocking.
    pub fn drain(&mut self) -> Vec<LoadResult> {
        let mut out = Vec::new();
        loop {
            match self.results.try_recv() {
                Ok(result) => {
                    self.live
                        .retain(|(id, token, _)| !(*id == result.id && *token == result.token));
                    out.push(result);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                // The thread is gone: nothing still pending will answer,
                // so stop polling for it.
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.live.clear();
                    break;
                }
            }
        }
        out
    }
}

impl Drop for ModelLoader {
    fn drop(&mut self) {
        for (_, _, flag) in &self.live {
            flag.store(true, Ordering::Relaxed);
        }
        self.requests = None;
        if let Some(thread) = self.thread.take() {
            // Exits within one cancellation step (a 1 MB read, a bounded run
            // of parsing, or of scene work): every request is cancelled and
            // the request channel is closed.
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
