//! What the render thread, the session's sender and the import threads
//! share: the device, the streams, the (stream, producer)→surface bindings
//! (which the sender sets as Lisp binds), the textures producers are
//! copied into (with any popup widget over them), and the mail.
//!
//! Each binding carries an epoch, new at every bind and at every attach of
//! its stream. An import thread copies under the epoch it read; what it
//! leaves for a binding that has since changed is never installed, and a
//! texture is kept only while its binding is current. Unbinding, a stream
//! attached again or detached, and a new or lost device drop the textures
//! at once.
//!
//! A surface shows one producer: binding a second producer to it unbinds
//! the first, so a surface's binding is found by the surface alone.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use romacs_display_protocol::SurfaceStreamEnd;

/// One stream of pictures from another process: the browser helper's
/// frame socket, or a socket Lisp connected
/// (`romacs-surface-connect-stream`). Allocated counting up from 1, never
/// reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StreamId(pub u64);

/// One producer of one stream: a page of the browser, a view of a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub stream: StreamId,
    pub producer: u64,
}

/// The device and queue the renderer draws with, and which of the render
/// thread's devices it is: a texture of an older one is never installed.
#[derive(Clone)]
pub(crate) struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub generation: u64,
}

/// KEY's new texture, copied for its binding to SURFACE at EPOCH on
/// device GENERATION, for the render thread to show as SURFACE.
pub(crate) struct Install {
    pub key: Key,
    pub surface: u32,
    pub epoch: u64,
    pub texture: wgpu::Texture,
    pub generation: u64,
}

/// What the import threads leave the render thread.
#[derive(Default)]
pub(crate) struct Mail {
    pub installs: Vec<Install>,
    /// The surfaces whose texture, already shown, was written.
    pub painted: HashSet<u32>,
    /// The import threads that ended, each by its stream, the serial its
    /// start was given and how it ended.
    pub ended: Vec<(StreamId, u64, SurfaceStreamEnd)>,
}

/// Where a producer's paints go: SURFACE, as bound at EPOCH.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub surface: u32,
    pub epoch: u64,
}

/// A producer's texture, copied for BINDING on device GENERATION, and the
/// popup widget drawn over it while one shows.
#[derive(Clone)]
pub(super) struct PageTexture {
    pub binding: Binding,
    pub texture: wgpu::Texture,
    pub generation: u64,
    pub popup: Option<super::popup::Popup>,
}

#[derive(Default)]
struct Bindings {
    keys: HashMap<Key, Binding>,
    /// Each bound surface's key: the inverse of `keys`.
    surfaces: HashMap<u32, Key>,
    /// The textures belong to their bindings and retire under the same lock.
    textures: HashMap<Key, PageTexture>,
    last_epoch: u64,
}

impl Bindings {
    fn next_epoch(&mut self) -> u64 {
        self.last_epoch += 1;
        self.last_epoch
    }

    /// KEY's binding, gone; the surface it had.
    fn remove(&mut self, key: Key) -> Option<u32> {
        let old = self.keys.remove(&key)?;
        self.surfaces.remove(&old.surface);
        self.textures.remove(&key);
        Some(old.surface)
    }
}

/// The streams allocated, and which are attached.
#[derive(Default)]
struct Streams {
    last: u64,
    live: HashSet<StreamId>,
}

#[derive(Default)]
pub(crate) struct Shared {
    gpu: Mutex<Option<Gpu>>,
    streams: Mutex<Streams>,
    bindings: Mutex<Bindings>,
    mail: Mutex<Mail>,
    /// How long each copy took, for the tests' measurements.
    #[cfg(test)]
    pub(super) copies: Mutex<Vec<std::time::Duration>>,
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> { mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner) }

impl Shared {
    /// The renderer's device from now on; `None` while it is lost. The
    /// textures of the last one go.
    pub fn set_gpu(&self, gpu: Option<Gpu>) {
        *lock(&self.gpu) = gpu;
        lock(&self.bindings).textures.clear();
    }

    pub(super) fn gpu(&self) -> Option<Gpu> { lock(&self.gpu).clone() }

    /// A new stream id, not yet attached.
    pub fn new_stream(&self) -> StreamId {
        let mut streams = lock(&self.streams);
        streams.last += 1;
        StreamId(streams.last)
    }

    /// STREAM is attached, from now on.
    pub fn open_stream(&self, stream: StreamId) { lock(&self.streams).live.insert(stream); }

    /// Whether STREAM is attached.
    pub fn is_open(&self, stream: StreamId) -> bool { lock(&self.streams).live.contains(&stream) }

    /// STREAM is detached: its bindings and textures go. Whether it was
    /// attached.
    pub fn close_stream(&self, stream: StreamId) -> bool {
        let was = lock(&self.streams).live.remove(&stream);
        let mut bindings = lock(&self.bindings);
        let keys: Vec<Key> = bindings.keys.keys().copied().filter(|key| key.stream == stream).collect();
        for key in keys {
            bindings.remove(key);
        }
        was
    }

    /// Paints of KEY show as SURFACE, under a new epoch; the surface it
    /// showed as before. Its texture goes, and any other key SURFACE
    /// showed is unbound.
    pub fn bind(&self, key: Key, surface: u32) -> Option<u32> {
        let mut bindings = lock(&self.bindings);
        let epoch = bindings.next_epoch();
        if let Some(other) = bindings.surfaces.get(&surface).copied().filter(|other| *other != key) {
            bindings.remove(other);
        }
        let old = bindings.remove(key);
        bindings.keys.insert(key, Binding { surface, epoch });
        bindings.surfaces.insert(surface, key);
        old
    }

    /// KEY's paints are dropped, and its texture; the surface it showed as.
    pub fn unbind(&self, key: Key) -> Option<u32> {
        lock(&self.bindings).remove(key)
    }

    /// Whatever SURFACE shows is unbound, as it is freed.
    pub fn unbind_surface(&self, surface: u32) {
        let mut bindings = lock(&self.bindings);
        if let Some(key) = bindings.surfaces.get(&surface).copied() {
            bindings.remove(key);
        }
    }

    /// STREAM is attached again, to a new peer: each of its bindings
    /// takes a new epoch, so nothing the last peer's thread leaves is
    /// installed, and its textures go.
    pub fn renew(&self, stream: StreamId) {
        let mut bindings = lock(&self.bindings);
        let keys: Vec<Key> = bindings.keys.keys().copied().filter(|key| key.stream == stream).collect();
        for key in keys {
            let epoch = bindings.next_epoch();
            if let Some(binding) = bindings.keys.get_mut(&key) {
                binding.epoch = epoch;
            }
        }
        bindings.textures.retain(|key, _| key.stream != stream);
    }

    /// Where KEY's paints go now.
    pub fn binding(&self, key: Key) -> Option<Binding> { lock(&self.bindings).keys.get(&key).copied() }

    /// Whether KEY is still bound as BINDING.
    pub fn is_current(&self, key: Key, binding: Binding) -> bool { self.binding(key) == Some(binding) }

    /// KEY's texture and popup when they were copied for BINDING on
    /// device GENERATION.
    pub(super) fn kept(&self, key: Key, binding: Binding, generation: u64) -> Option<PageTexture> {
        lock(&self.bindings).textures.get(&key).filter(|kept| kept.binding == binding && kept.generation == generation).cloned()
    }

    /// Keep KEPT as KEY's texture and tell the render thread, when KEY is
    /// still bound as KEPT was copied for; whether it was. FRESH says the
    /// texture is new to the render thread.
    pub(super) fn deliver(&self, key: Key, kept: PageTexture, fresh: bool) -> bool {
        let mut bindings = lock(&self.bindings);
        if bindings.keys.get(&key) != Some(&kept.binding) {
            return false;
        }
        let mut mail = lock(&self.mail);
        if fresh {
            let PageTexture { binding, ref texture, generation, .. } = kept;
            mail.installs.push(Install { key, surface: binding.surface, epoch: binding.epoch, texture: texture.clone(), generation });
        } else {
            mail.painted.insert(kept.binding.surface);
        }
        drop(mail);
        bindings.textures.insert(key, kept);
        true
    }

    /// What the import threads left since the last take.
    pub fn take_mail(&self) -> Mail { std::mem::take(&mut *lock(&self.mail)) }

    /// The import thread started as SERIAL on STREAM ended, as END says.
    pub fn ended(&self, stream: StreamId, serial: u64, end: SurfaceStreamEnd) { lock(&self.mail).ended.push((stream, serial, end)); }

    /// The keys whose texture is kept.
    #[cfg(test)]
    pub fn kept_keys(&self) -> Vec<Key> { lock(&self.bindings).textures.keys().copied().collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(stream: u64, producer: u64) -> Key { Key { stream: StreamId(stream), producer } }

    #[test]
    fn two_streams_with_the_same_producer_never_collide() {
        let shared = Shared::default();
        let (a, b) = (shared.new_stream(), shared.new_stream());
        assert_ne!(a, b);
        shared.bind(Key { stream: a, producer: 1 }, 40);
        shared.bind(Key { stream: b, producer: 1 }, 41);
        assert_eq!(shared.binding(Key { stream: a, producer: 1 }).map(|b| b.surface), Some(40));
        assert_eq!(shared.binding(Key { stream: b, producer: 1 }).map(|b| b.surface), Some(41));
        shared.open_stream(a);
        assert!(shared.close_stream(a));
        assert!(!shared.close_stream(a), "closed once");
        assert_eq!(shared.binding(Key { stream: a, producer: 1 }), None);
        assert_eq!(shared.binding(Key { stream: b, producer: 1 }).map(|b| b.surface), Some(41));
    }

    #[test]
    fn a_surface_shows_one_producer() {
        let shared = Shared::default();
        assert_eq!(shared.bind(key(1, 1), 40), None);
        assert_eq!(shared.bind(key(1, 1), 42), Some(40), "rebinding gives the old surface");
        shared.bind(key(2, 9), 42);
        assert_eq!(shared.binding(key(1, 1)), None, "the surface's last producer is unbound");
        shared.unbind_surface(42);
        assert_eq!(shared.binding(key(2, 9)), None);
        shared.unbind_surface(42);
    }

    #[test]
    fn freeing_a_surface_and_rebinding_its_producer_commute() {
        let shared = Shared::default();
        let producer = key(1, 1);
        for free_first in [true, false] {
            shared.bind(producer, 40);
            let old = shared.binding(producer).unwrap();
            if free_first {
                shared.unbind_surface(40);
            }
            assert_eq!(shared.bind(producer, 42), (!free_first).then_some(40));
            let replacement = shared.binding(producer).unwrap();
            assert_eq!(replacement.surface, 42);
            assert_ne!(replacement.epoch, old.epoch);
            shared.unbind_surface(40);
            assert!(shared.is_current(producer, replacement));
        }
    }

    #[test]
    fn renewing_a_stream_moves_only_its_epochs() {
        let shared = Shared::default();
        shared.bind(key(1, 1), 40);
        shared.bind(key(2, 1), 41);
        let (one, two) = (shared.binding(key(1, 1)).unwrap(), shared.binding(key(2, 1)).unwrap());
        shared.renew(StreamId(1));
        assert!(!shared.is_current(key(1, 1), one));
        assert!(shared.is_current(key(2, 1), two));
    }
}
