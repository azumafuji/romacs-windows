use image::AnimationDecoder;
use romacs_display_protocol::{
    ImageEmbeddedMetadata, ImageFrameDelay, ImageFrameIndex, ImageSequenceId,
    ImageSequenceRetirement,
};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::{Arc, Mutex};

const DEFAULT_SEQUENCE_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct DecodedImageSequence {
    frames: Vec<DecodedSequenceFrame>,
    memory_size: usize,
}

#[derive(Clone)]
struct DecodedSequenceFrame {
    width: u32,
    height: u32,
    rgba: Arc<[u8]>,
    delay: ImageFrameDelay,
}

impl DecodedImageSequence {
    /// Assemble a uniform-delay sequence from already-decoded frames.
    #[cfg(test)]
    pub fn from_frames(
        frames: Vec<(u32, u32, Vec<u8>)>,
        delay: ImageFrameDelay,
    ) -> Arc<Self> {
        let mut memory_size = 0_usize;
        let frames = frames
            .into_iter()
            .map(|(width, height, rgba)| {
                memory_size = memory_size.saturating_add(rgba.len());
                let rgba: Arc<[u8]> = rgba.into();
                DecodedSequenceFrame {
                    width,
                    height,
                    rgba,
                    delay,
                }
            })
            .collect();
        Arc::new(Self { frames, memory_size })
    }

    fn frame(&self, index: ImageFrameIndex) -> Option<ImageSequenceFrame> {
        let index = usize::try_from(index.get()).ok()?;
        let frame = self.frames.get(index)?;
        let embedded = if self.frames.len() > 1 {
            ImageEmbeddedMetadata::animation(u32::try_from(self.frames.len()).ok()?, frame.delay)
        } else {
            ImageEmbeddedMetadata::EMPTY
        };
        Some(ImageSequenceFrame {
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba.to_vec(),
            embedded,
        })
    }
}

pub struct ImageSequenceFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    embedded: ImageEmbeddedMetadata,
}

impl ImageSequenceFrame {
    pub const fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn into_parts(self) -> (Vec<u8>, ImageEmbeddedMetadata) {
        (self.rgba, self.embedded)
    }

    #[cfg(test)]
    fn rgba(&self) -> &[u8] {
        &self.rgba
    }
}

pub enum ImageSequenceResolution {
    NotAnimated,
    Frame(ImageSequenceFrame),
    MissingFrame,
}

impl ImageSequenceResolution {
    #[cfg(test)]
    fn expect_frame(self, message: &str) -> ImageSequenceFrame {
        match self {
            Self::Frame(frame) => frame,
            Self::NotAnimated | Self::MissingFrame => panic!("{message}"),
        }
    }
}

enum SequenceCacheEntry {
    Animated {
        sequence: Arc<DecodedImageSequence>,
        last_access: u64,
    },
}

impl SequenceCacheEntry {
    const fn last_access(&self) -> u64 {
        match self {
            Self::Animated { last_access, .. } => *last_access,
        }
    }

    fn memory_size(&self) -> usize {
        match self {
            Self::Animated { sequence, .. } => sequence.memory_size,
        }
    }

    fn sequence(&self) -> Arc<DecodedImageSequence> {
        match self {
            Self::Animated { sequence, .. } => Arc::clone(sequence),
        }
    }

    fn touch(&mut self, stamp: u64) {
        match self {
            Self::Animated { last_access, .. } => {
                *last_access = stamp;
            }
        }
    }

    fn resolve(&self, frame: ImageFrameIndex) -> ImageSequenceResolution {
        match self {
            Self::Animated { sequence, .. } => sequence
                .frame(frame)
                .map(ImageSequenceResolution::Frame)
                .unwrap_or(ImageSequenceResolution::MissingFrame),
        }
    }
}

#[derive(Default)]
struct ImageSequenceCacheState {
    entries: HashMap<ImageSequenceId, SequenceCacheEntry>,
    in_flight: HashMap<ImageSequenceId, usize>,
    individually_retired: HashSet<ImageSequenceId>,
    retired_through: Option<ImageSequenceId>,
    total_bytes: usize,
    access_clock: u64,
    hits: u64,
    misses: u64,
}

impl ImageSequenceCacheState {
    fn next_access(&mut self) -> u64 {
        self.access_clock = self.access_clock.saturating_add(1);
        self.access_clock
    }

    fn is_retired(&self, sequence: ImageSequenceId) -> bool {
        self.retired_through
            .is_some_and(|retired_through| sequence <= retired_through)
            || self.individually_retired.contains(&sequence)
    }

    /// The resident entry for `sequence`, if any.
    fn entry_for(&mut self, sequence: ImageSequenceId) -> Option<&mut SequenceCacheEntry> {
        let stamp = self.next_access();
        match self.entries.get_mut(&sequence) {
            Some(entry) => {
                self.hits = self.hits.saturating_add(1);
                entry.touch(stamp);
                Some(entry)
            }
            None => {
                self.misses = self.misses.saturating_add(1);
                None
            }
        }
    }

    fn remove(&mut self, sequence: ImageSequenceId) {
        if let Some(entry) = self.entries.remove(&sequence) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.memory_size());
        }
    }

    fn begin_decode(&mut self, sequence: ImageSequenceId) {
        *self.in_flight.entry(sequence).or_default() += 1;
    }

    fn finish_decode(&mut self, sequence: ImageSequenceId) {
        let Some(count) = self.in_flight.get_mut(&sequence) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            self.in_flight.remove(&sequence);
            self.individually_retired.remove(&sequence);
        }
    }
}

/// Decoder/compositor cache shared by the semantic image decode jobs.
///
/// It owns CPU-side composited animation frames only. GPU textures remain in
/// `ImageCache`, keyed by `ImageId`; this separation matches GNU's independent
/// animation and image caches and avoids re-decoding an entire sequence for
/// every `:index` mutation. Concurrent misses may decode redundantly rather
/// than holding the mutex across decoder work; publication coalesces them into
/// one resident entry and retirement fences every late result.
pub struct ImageSequenceCache {
    max_bytes: usize,
    state: Mutex<ImageSequenceCacheState>,
}

/// Holds sequence retirement validity across queueing and source I/O, before
/// the decoder's own lease exists. A queued retired job may finish its private
/// pixels, but can never repopulate the sequence cache.
pub struct ImageSequenceReservation {
    cache: Arc<ImageSequenceCache>,
    sequence: ImageSequenceId,
}

impl Drop for ImageSequenceReservation {
    fn drop(&mut self) {
        self.cache
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .finish_decode(self.sequence);
    }
}

impl Default for ImageSequenceCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageSequenceCache {
    pub fn reserve(self: &Arc<Self>, sequence: ImageSequenceId) -> ImageSequenceReservation {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin_decode(sequence);
        ImageSequenceReservation {
            cache: Arc::clone(self),
            sequence,
        }
    }

    pub fn new() -> Self {
        Self::with_max_bytes(DEFAULT_SEQUENCE_CACHE_BYTES)
    }

    fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            state: Mutex::new(ImageSequenceCacheState::default()),
        }
    }

    pub fn resolve(
        &self,
        sequence: ImageSequenceId,
        data: &[u8],
        frame: ImageFrameIndex,
    ) -> ImageSequenceResolution {
        self.resolve_with(sequence, frame, || decode_sequence(data))
    }

    fn resolve_with(
        &self,
        sequence: ImageSequenceId,
        frame: ImageFrameIndex,
        decode: impl FnOnce() -> Option<Arc<DecodedImageSequence>>,
    ) -> ImageSequenceResolution {
        let decode_lease = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = state.entry_for(sequence) {
                return entry.resolve(frame);
            }
            state.begin_decode(sequence);
            DecodeLease {
                cache: self,
                sequence,
            }
        };

        let Some(decoded) = decode() else {
            return if frame.is_first() {
                ImageSequenceResolution::NotAnimated
            } else {
                ImageSequenceResolution::MissingFrame
            };
        };
        let published = decode_lease.publish(decoded);
        published
            .frame(frame)
            .map(ImageSequenceResolution::Frame)
            .unwrap_or(ImageSequenceResolution::MissingFrame)
    }

    fn publish_decoded(
        &self,
        sequence: ImageSequenceId,
        decoded: Arc<DecodedImageSequence>,
    ) -> Arc<DecodedImageSequence> {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.is_retired(sequence) {
            return decoded;
        }
        if let Some(entry) = state.entries.get(&sequence) {
            // A duplicate decode must return the same sequence every subsequent
            // hit will serve, including its frame count and delay metadata.
            return entry.sequence();
        }
        let memory_size = decoded.memory_size;
        if memory_size > self.max_bytes {
            return decoded;
        }
        while state.total_bytes.saturating_add(memory_size) > self.max_bytes {
            let Some(victim) = state
                .entries
                .iter()
                .filter(|(_, entry)| entry.memory_size() > 0)
                .min_by_key(|(id, entry)| (entry.last_access(), **id))
                .map(|(id, _)| *id)
            else {
                break;
            };
            state.remove(victim);
        }
        let stamp = state.next_access();
        state.total_bytes = state.total_bytes.saturating_add(memory_size);
        state.entries.insert(
            sequence,
            SequenceCacheEntry::Animated {
                sequence: Arc::clone(&decoded),
                last_access: stamp,
            },
        );
        decoded
    }

    pub fn retire(&self, retirement: ImageSequenceRetirement) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match retirement {
            ImageSequenceRetirement::One(sequence) => {
                state.remove(sequence);
                if state.in_flight.contains_key(&sequence) {
                    state.individually_retired.insert(sequence);
                }
            }
            ImageSequenceRetirement::AllocatedThrough(sequence) => {
                let retired_through = state
                    .retired_through
                    .map_or(sequence, |current| current.max(sequence));
                state.retired_through = Some(retired_through);
                state
                    .individually_retired
                    .retain(|id| *id > retired_through);
                let stale = state
                    .entries
                    .keys()
                    .copied()
                    .filter(|id| *id <= retired_through)
                    .collect::<Vec<_>>();
                for id in stale {
                    state.remove(id);
                }
            }
        }
    }

    #[cfg(test)]
    fn contains(&self, sequence: ImageSequenceId) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .contains_key(&sequence)
    }

    #[cfg(test)]
    fn stats(&self) -> ImageSequenceCacheStats {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        ImageSequenceCacheStats {
            hits: state.hits,
            misses: state.misses,
        }
    }

    pub fn publish_size_snapshot(&self, snapshot: &std::sync::atomic::AtomicU64) {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        snapshot.store(
            state.total_bytes as u64,
            std::sync::atomic::Ordering::Release,
        );
    }

    #[cfg(test)]
    pub fn resident_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .total_bytes
    }
}

/// Balances a cache miss independently of decoder success or panic unwinding.
struct DecodeLease<'a> {
    cache: &'a ImageSequenceCache,
    sequence: ImageSequenceId,
}

impl DecodeLease<'_> {
    fn publish(self, decoded: Arc<DecodedImageSequence>) -> Arc<DecodedImageSequence> {
        self.cache.publish_decoded(self.sequence, decoded)
    }
}

impl Drop for DecodeLease<'_> {
    fn drop(&mut self) {
        let mut state = self
            .cache
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.finish_decode(self.sequence);
    }
}

#[cfg(test)]
#[derive(Debug, Eq, PartialEq)]
struct ImageSequenceCacheStats {
    hits: u64,
    misses: u64,
}

pub fn decode_sequence(data: &[u8]) -> Option<Arc<DecodedImageSequence>> {
    let frames = match image::guess_format(data).ok()? {
        image::ImageFormat::Gif => {
            let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(data)).ok()?;
            decoder.into_frames()
        }
        image::ImageFormat::WebP => {
            let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(data)).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            decoder.into_frames()
        }
        image::ImageFormat::Png => {
            let decoder = image::codecs::png::PngDecoder::new(Cursor::new(data)).ok()?;
            if !decoder.is_apng().ok()? {
                return None;
            }
            decoder.apng().ok()?.into_frames()
        }
        _ => return None,
    };

    let mut decoded = Vec::new();
    let mut memory_size = 0_usize;
    for frame in frames {
        let frame = frame.ok()?;
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let rgba = frame.into_buffer();
        let (width, height) = rgba.dimensions();
        let bytes: Arc<[u8]> = rgba.into_raw().into();
        memory_size = memory_size.checked_add(bytes.len())?;
        decoded.push(DecodedSequenceFrame {
            width,
            height,
            rgba: bytes,
            delay: ImageFrameDelay::milliseconds(numerator, denominator)?,
        });
    }
    (!decoded.is_empty()).then(|| {
        Arc::new(DecodedImageSequence {
            frames: decoded,
            memory_size,
        })
    })
}

#[cfg(test)]
#[path = "image_sequence/tests/image_sequence_test.rs"]
mod tests;
