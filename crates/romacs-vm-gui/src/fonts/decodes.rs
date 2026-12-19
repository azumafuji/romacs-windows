//! Decode images synchronously or in the background under the renderer's 32-bit IDs.
//! Only the VM and sequence cache widen those IDs to 64 bits.
use super::residency;
use romacs_imaging::decode::{SemanticImageDecoded, SemanticImageRequest, SemanticImageSource};
use romacs_vm::{ImageFacts, ImageQuery};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Decodes {
    pub(super) decoder: std::sync::Arc<romacs_imaging::decode::SemanticImageDecoder>,
    pub(super) pixels: residency::Shared,
    /// How many image ids the master has allocated.
    next_image: u32,
    /// The decode worker: images sized from their headers decode there,
    /// off the VM, and their results wait here until taken.
    worker: Option<Worker>,
    /// Finished decodes not yet taken, by image id.
    finished: HashMap<u32, Decoded>,
    pending: HashMap<u32, Delivery>,
    /// Wakes the GUI's wait when a decode finishes.
    pub(super) wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// Set by the worker after each result it sends: `finished_decodes`
    /// looks at the worker's results only then, not on every call.
    landed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

enum Delivery {
    Wanted,
    Released,
}

fn head(source: &SemanticImageSource, limit: usize) -> Option<Vec<u8>> {
    match source {
        SemanticImageSource::File(path) => {
            use std::io::Read;
            let mut head = Vec::with_capacity(limit);
            std::fs::File::open(path).and_then(|f| f.take(limit as u64).read_to_end(&mut head)).ok()?;
            Some(head)
        }
        SemanticImageSource::Data { data, .. } => Some(data.as_slice()[..data.as_slice().len().min(limit)].to_vec()),
    }
}

type Decoded = Result<SemanticImageDecoded, String>;

/// What `finish_decode` and `finished_decodes` give an image the decode
/// worker left pending when it stopped.
const WORKER_STOPPED: &str = "the decode worker stopped";

/// The worker's end of its results: it sets LANDED and wakes WAKE after
/// each result it sends, and once more when it ends, a panicking decode
/// included, after closing the channel, so the GUI then finds it closed.
struct Outbox {
    results: Option<std::sync::mpsc::Sender<(u32, Decoded)>>,
    landed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl Outbox {
    /// Sends image ID's RESULT: false when nobody takes results any more.
    fn send(&self, id: u32, result: Decoded) -> bool {
        let sent = self.results.as_ref().is_some_and(|results| results.send((id, result)).is_ok());
        if sent { self.notify(); }
        sent
    }
    fn notify(&self) {
        self.landed.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(wake) = &self.wake { wake(); }
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        self.results = None;
        self.notify();
    }
}

/// A decode for the worker: the image id, its request, and its sequence's
/// reservation, held from submission so a flush while it is queued fences
/// it (it cannot repopulate the sequence cache).
type Job = (u32, SemanticImageRequest,
            romacs_imaging::decode::SemanticImageSequenceReservation);

/// The decode worker's ends: jobs in, results out.
struct Worker {
    jobs: std::sync::mpsc::Sender<Job>,
    results: std::sync::mpsc::Receiver<(u32, Decoded)>,
}

impl Worker {
    /// A thread decoding with DECODER, setting LANDED and waking WAKE
    /// after each result and when it ends (`Outbox`).
    fn spawn(decoder: std::sync::Arc<romacs_imaging::decode::SemanticImageDecoder>,
             wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
             hold: Option<PathBuf>,
             landed: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Option<Worker> {
        let (jobs, inbox) = std::sync::mpsc::channel::<Job>();
        let (results, receiver) = std::sync::mpsc::channel();
        let outbox = Outbox { results: Some(results), landed, wake };
        std::thread::Builder::new().name("image-decode".into()).spawn(move || {
            for (id, request, reservation) in inbox {
                while hold.as_ref().is_some_and(|p| p.exists()) { std::thread::sleep(std::time::Duration::from_millis(10)); }
                let result = decoder.decode_pixels(request).map_err(|diagnostic| diagnostic.message());
                drop(reservation);
                if !outbox.send(id, result) { break; }
            }
        }).ok()?;
        Some(Worker { jobs, results: receiver })
    }
}

impl Decodes {
    pub(super) fn start_worker(&mut self, hold: Option<PathBuf>) -> bool {
        self.worker = Worker::spawn(self.decoder.clone(), self.wake.clone(), hold, self.landed.clone());
        self.worker.is_some()
    }
    /// The worker's results sent so far, kept in `finished`; a worker
    /// found stopped is dropped (`worker_stopped`).
    fn take_sent(&mut self) {
        let Some(worker) = &self.worker else { return };
        loop {
            match worker.results.try_recv() {
                Ok((id, result)) => { self.finished.insert(id, result); }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return self.worker_stopped(),
            }
        }
    }
    /// The worker has stopped, its channel found closed after the results
    /// it sent: every image still pending on it fails through `finished`
    /// (one released there is dropped), and the next decode starts a fresh
    /// worker.
    fn worker_stopped(&mut self) {
        self.worker = None;
        for &id in self.pending.keys() { self.finished.entry(id).or_insert_with(|| Err(WORKER_STOPPED.into())); }
    }
    /// A closed inbox refused JOB. Preserve any results already sent,
    /// settle requests lost with the thread and try this unsent job once.
    fn retry_unsent(&mut self, job: Job) -> Result<(), String> {
        self.take_sent();
        if self.worker.is_some() { self.worker_stopped(); }
        let id = job.0;
        if self.spawn_worker() && self.worker.as_ref().is_some_and(|worker| worker.jobs.send(job).is_ok()) { return Ok(()); }
        self.worker = None;
        self.release_image(id);
        Err(WORKER_STOPPED.into())
    }
    /// Start a worker.  `ROMACS_TEST_IMAGE_HOLD` keeps the live harness's
    /// decodes pending until the file goes.
    fn spawn_worker(&mut self) -> bool {
        self.start_worker(std::env::var_os("ROMACS_TEST_IMAGE_HOLD").map(PathBuf::from))
    }

    /// The final facts of DECODED, image ID, its pixels kept for the
    /// renderer: LANDED when a frame may have drawn it pending.
    fn decoded_facts(&mut self, id: u32, decoded: SemanticImageDecoded, landed: bool) -> ImageFacts {
        let metadata = decoded.metadata();
        let (width, height) = metadata.reported.dimensions();
        let facts = ImageFacts { id: u64::from(id), width, height, mask: metadata.mask.has_clipping_mask(),
                                            metadata: metadata.embedded.clone(),
                                            background: (!metadata.background_transparent).then_some(metadata.background),
                                            pending: false };
        if landed { self.pixels.borrow_mut().land(id, decoded) } else { self.pixels.borrow_mut().hold(id, decoded) }
        facts
    }
    /// A finished decode of image ID, taken: its facts, or the loader's error.
    fn take_result(&mut self, id: u32, result: Decoded) -> Result<ImageFacts, String> {
        self.pending.remove(&id);
        match result {
            Ok(decoded) => Ok(self.decoded_facts(id, decoded, true)),
            Err(message) => { self.release_image(id); Err(message) }
        }
    }
    /// The image id, the decode request and its source for QUERY, or the
    /// error GNU's loader gives for bytes plainly of another type.
    fn prepare(&mut self, query: ImageQuery) -> Result<(u32, SemanticImageRequest), String> {
        use romacs_display_protocol::image_diagnostic::{ImageDiagnosticSubject, ImageFormatName, ImageLoadIdentity};
        use romacs_display_protocol::{EncodedBytes, ImageSequenceId};
        // The renderer's image ids are 32 bits; the VM's take the upper half,
        // apart from those the renderer allocates for itself (its toolbar).
        if self.next_image >= u32::MAX >> 1 { return Err("too many images loaded".into()); }
        self.next_image += 1;
        let id = (1u32 << 31) + self.next_image;
        let (source, subject) = match query.source {
            romacs_vm::ImageSource::File(path) => {
                let path = path.to_string_lossy().into_owned();
                (SemanticImageSource::File(path.clone()), ImageDiagnosticSubject::File(path))
            }
            romacs_vm::ImageSource::Data { bytes, base_uri } => {
                let resources = base_uri.map_or(romacs_imaging::SvgResourceContext::Isolated,
                                                romacs_imaging::SvgResourceContext::BaseUri);
                (SemanticImageSource::Data { data: EncodedBytes::new(bytes), resources },
                 ImageDiagnosticSubject::Spec(format!("(image :type {} :data ...)", query.kind)))
            }
        };
        // GNU's loaders read only their own format: bytes that are plainly
        // another's fail as the declared type's loader reports them.
        let head = head(&source, 512);
        if let Some(found) = head.as_deref().and_then(romacs_imaging::image_probe::sniff_format) && found != query.kind {
            let diagnostic = romacs_display_protocol::image_diagnostic::ImageDiagnostic::NotAFormat {
                format: ImageFormatName::from_lisp_type(&query.kind), subject: subject.clone() };
            return Err(diagnostic.message());
        }
        Ok((id, SemanticImageRequest {
            source, size: query.size, rotation: query.rotation, realization: query.realization, colors: query.colors,
            mask: query.mask, frame: query.frame,
            sequence: ImageSequenceId::new(u64::from(id)).expect("image ids start at 1"), limit: query.limit,
            identity: ImageLoadIdentity::new(ImageFormatName::from_lisp_type(&query.kind), subject),
        }))
    }

    pub(super) fn decode_image(&mut self, query: ImageQuery) -> Result<ImageFacts, String> {
        let (id, request) = self.prepare(query)?;
        self.decode_now(id, request)
    }

    fn decode_now(&mut self, id: u32, request: SemanticImageRequest) -> Result<ImageFacts, String> {
        let decoded = self.decoder.decode_pixels(request).map_err(|diagnostic| {
            self.release_image(id);
            diagnostic.message()
        })?;
        Ok(self.decoded_facts(id, decoded, false))
    }
    pub(super) fn begin_decode(&mut self, query: ImageQuery) -> Result<ImageFacts, String> {
        use romacs_imaging::image_probe::{ImageProbeSource, admit, probe_image_reported, probe_svg_reported};
        // Rasters size from their header, SVGs from their root tag; the
        // rest (XBM, XPM, PBM: small, and sized by Lisp-side data) decode
        // here, as before.
        let svg = query.kind == "svg";
        if !svg && !matches!(query.kind.as_str(), "png" | "jpeg" | "gif" | "webp" | "tiff") { return self.decode_image(query); }
        let (size, rotation, realization, limit) = (query.size, query.rotation, query.realization, query.limit);
        let (id, request) = self.prepare(query)?;
        let probe = |source: &SemanticImageSource| match source {
            SemanticImageSource::File(_) | SemanticImageSource::Data { .. } if svg => (Ok(()), head(source, 64 * 1024).and_then(|head| {
                probe_svg_reported(&head, size, rotation, realization)
            })),
            SemanticImageSource::File(path) => (admit(ImageProbeSource::File(path), limit),
                                                 probe_image_reported(ImageProbeSource::File(path), size, rotation, realization)),
            SemanticImageSource::Data { data, .. } => (admit(ImageProbeSource::Data(data.as_slice()), limit),
                                                        probe_image_reported(ImageProbeSource::Data(data.as_slice()), size, rotation, realization)),
        };
        let (admitted, reported) = probe(&request.source);
        // Refused at admission, as the decode would refuse it.
        if admitted.is_err() {
            return Err(romacs_display_protocol::image_diagnostic::ImageDiagnostic::InvalidSize.message());
        }
        let Some((width, height)) = reported else { return self.decode_now(id, request) };
        if self.worker.is_none() { self.spawn_worker(); }
        let Some(worker) = &self.worker else { return self.decode_now(id, request) };
        let reservation = self.decoder.reserve_sequence(request.sequence);
        if let Err(unsent) = worker.jobs.send((id, request, reservation)) {
            self.retry_unsent(unsent.0)?;
        }
        self.pending.insert(id, Delivery::Wanted);
        Ok(ImageFacts { id: u64::from(id), width, height, mask: false, metadata: romacs_display_protocol::ImageEmbeddedMetadata::EMPTY,
                                   background: None, pending: true })
    }
    pub(super) fn finish_decode(&mut self, id: u32, quit: &dyn Fn() -> bool) -> Result<ImageFacts, String> {
        loop {
            if let Some(result) = self.finished.remove(&id) { return self.take_result(id, result); }
            let Some(worker) = &self.worker else { return Err("no decode worker".into()) };
            match worker.results.recv_timeout(std::time::Duration::from_millis(40)) {
                Ok((done, result)) => { self.finished.insert(done, result); }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => if quit() { return Err(romacs_vm::DECODE_QUIT.into()) },
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => self.worker_stopped(),
            }
        }
    }
    pub(super) fn finished_decodes(&mut self) -> Vec<(u64, Result<ImageFacts, String>)> {
        // Asked on every pass of the loop and of a read: nothing finished
        // since the last call unless the worker said so, or a wait for
        // another image (`finish_decode') took a result on the way.
        if !self.landed.swap(false, std::sync::atomic::Ordering::SeqCst) && self.finished.is_empty() { return vec![]; }
        romacs_display_protocol::call_count::count("decode.results");
        self.take_sent();
        let mut out = vec![];
        for (id, result) in std::mem::take(&mut self.finished) {
            if matches!(self.pending.get(&id), Some(Delivery::Released)) {
                self.pending.remove(&id);
                continue;
            }
            out.push((u64::from(id), self.take_result(id, result)));
        }
        out
    }

    pub(super) fn release_image(&mut self, id: u32) {
        if let Some(delivery) = self.pending.get_mut(&id) { *delivery = Delivery::Released; }
        // A multi-frame decode keeps its frames in the decoder's sequence
        // cache under the image's id, animation off or not.
        self.pixels.borrow_mut().release(id);
        if let Some(sequence) = romacs_display_protocol::ImageSequenceId::new(u64::from(id)) {
            self.decoder.retire(romacs_display_protocol::ImageSequenceRetirement::One(sequence));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A decode worker that stops (a panicking decode) settles each image
    /// it left pending once, as an error, whether `finished_decodes` or a
    /// wait finds it gone; results it sent stay, released images stay
    /// dropped, and the next decode starts a fresh worker.
    #[test]
    fn a_stopped_decode_worker_fails_its_pending_images_once() {
        use romacs_display_protocol::{AxisSize, ImageColorContext, ImageFrameIndex, ImageMaskPolicy, ImageRealization,
                                      ImageRotation, ImageSizeLimit, ImageSizeSpec};
        let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("harness/fixtures/images/plain.png");
        let query = || ImageQuery {
            kind: "png".into(), source: romacs_vm::ImageSource::File(png.clone()),
            size: ImageSizeSpec::new(AxisSize::Native, AxisSize::Native), rotation: ImageRotation::None,
            realization: ImageRealization::new(1.0, 1.0, 1.0), colors: ImageColorContext::default(),
            mask: ImageMaskPolicy::Preserve, frame: ImageFrameIndex::new(0), limit: ImageSizeLimit::UNLIMITED,
        };
        let renderer_id = |facts: ImageFacts| u32::try_from(facts.id).unwrap();
        for by_wait in [false, true] {
            let woken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let seen = woken.clone();
            let mut decodes = Decodes {
                wake: Some(std::sync::Arc::new(move || {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                })),
                ..Decodes::default()
            };
            // The worker's ends, held here: its jobs come to INBOX.
            let (jobs, inbox) = std::sync::mpsc::channel();
            let (results, receiver) = std::sync::mpsc::channel();
            decodes.worker = Some(Worker { jobs, results: receiver });
            let outbox = Outbox { results: Some(results), landed: decodes.landed.clone(), wake: decodes.wake.clone() };
            let [ok, failed, sent_released, released, waited]: [u32; 5] = std::array::from_fn(|_| {
                let facts = decodes.begin_decode(query()).unwrap();
                assert!(facts.pending);
                renderer_id(facts)
            });
            // Sent before it stopped: a decode, a loader error, and one
            // released after.
            let (_, request, _) = inbox.recv().unwrap();
            assert!(outbox.send(ok, Ok(decodes.decoder.decode_pixels(request).unwrap())));
            assert!(outbox.send(failed, Err("bad".into())));
            assert!(outbox.send(sent_released, Err("unseen".into())));
            decodes.release_image(sent_released);
            decodes.release_image(released);
            drop(inbox);
            let before = woken.load(std::sync::atomic::Ordering::SeqCst);
            drop(outbox);
            assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), before + 1, "one wake for the stop");
            if by_wait {
                assert_eq!(decodes.finish_decode(waited, &|| false).map(|_| ()), Err(WORKER_STOPPED.into()));
            }
            let mut out: Vec<_> = decodes.finished_decodes().into_iter()
                .map(|(id, result)| (id, result.map(|facts| (facts.width, facts.height, facts.pending)))).collect();
            out.sort_by_key(|(id, _)| *id);
            let mut expected = vec![(u64::from(ok), Ok((40, 24, false))), (u64::from(failed), Err("bad".to_owned()))];
            if !by_wait { expected.push((u64::from(waited), Err(WORKER_STOPPED.into()))); }
            assert_eq!(out, expected, "by_wait {by_wait}");
            assert!(decodes.worker.is_none() && decodes.pending.is_empty() && decodes.finished.is_empty());
            assert!(decodes.finished_decodes().is_empty(), "settled once");
            // The next image may also find the thread already gone
            // before the GUI gets its final wake.
            if by_wait {
                let (jobs, inbox) = std::sync::mpsc::channel();
                let (_, results) = std::sync::mpsc::channel();
                decodes.worker = Some(Worker { jobs, results });
                drop(inbox);
            }
            // A fresh worker decodes the next image.
            let next = decodes.begin_decode(query()).unwrap();
            assert!(next.pending);
            assert_eq!(decodes.finish_decode(renderer_id(next), &|| false).map(|facts| (facts.width, facts.height)), Ok((40, 24)));
        }
    }
}
