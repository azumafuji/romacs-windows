//! The import thread over a socketpair standing in for the browser helper,
//! with buffers exported from a second device on this machine's GPU. Each
//! test says `skipped:` without a GPU that imports DMA-BUFs.

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use romacs_browser_proto::FRAME_CLASS;
use romacs_browser_proto::frame::{self, Paint, Plane, PopupPaint};
use romacs_dmabuf::testing::{Exported, Tiling, export, read_back, verdict};
use romacs_record::{Decoder, Hello};
use romacs_renderer_wgpu::gpu_policy::test_gpu;

use super::{Gpu, STREAM, Shared, key, run};

const AR24: u32 = u32::from_le_bytes(*b"AR24");

/// The renderer's device, and a producer's on the same GPU.
fn devices() -> Option<(Gpu, (wgpu::Device, wgpu::Queue))> {
    let Some((device, queue)) = test_gpu::renderer_device("Romacs Browser Frames Test").filter(|(device, _)| romacs_dmabuf::device_has_interop(device)) else {
        println!("skipped: no GPU that imports DMA-BUFs");
        return None;
    };
    let producer = romacs_dmabuf::open_interop_device(test_gpu::adapter()?, &wgpu::DeviceDescriptor::default()).ok()?;
    Some((Gpu { device, queue, generation: 1 }, producer))
}

/// The helper's end: sends paints and reads acks.
struct Helper {
    socket: UnixStream,
    decoder: Decoder,
    seq: u64,
}

impl Helper {
    fn paint(&mut self, page: u64, buffer: &Exported) -> u64 {
        self.seq += 1;
        let planes = buffer.layouts.iter().map(|&(offset, stride)| Plane { stride, offset, size: 0 }).collect();
        let paint = Paint { page, seq: self.seq, width: buffer.width, height: buffer.height, format: buffer.fourcc, modifier: buffer.modifier, planes };
        let mut bytes = Vec::new();
        romacs_record::record::encode(self.seq, FRAME_CLASS, frame::PAINT, &paint.encode(), &mut bytes);
        let fds: Vec<_> = buffer.fds.iter().map(AsFd::as_fd).collect();
        romacs_record::channel::send_all(&self.socket, &bytes, &fds).expect("the paint went");
        self.seq
    }

    fn popup(&mut self, page: u64, (x, y): (i32, i32), buffer: &Exported) -> u64 {
        self.seq += 1;
        let planes = buffer.layouts.iter().map(|&(offset, stride)| Plane { stride, offset, size: 0 }).collect();
        let paint = Paint { page, seq: self.seq, width: buffer.width, height: buffer.height, format: buffer.fourcc, modifier: buffer.modifier, planes };
        let mut bytes = Vec::new();
        romacs_record::record::encode(self.seq, FRAME_CLASS, frame::POPUP_PAINT, &PopupPaint { x, y, paint }.encode(), &mut bytes);
        let fds: Vec<_> = buffer.fds.iter().map(AsFd::as_fd).collect();
        romacs_record::channel::send_all(&self.socket, &bytes, &fds).expect("the popup went");
        self.seq
    }

    fn hide(&mut self, page: u64) {
        self.seq += 1;
        let mut bytes = Vec::new();
        romacs_record::record::encode(self.seq, FRAME_CLASS, frame::POPUP_HIDE, &frame::hide(page), &mut bytes);
        romacs_record::channel::send_all(&self.socket, &bytes, &[]).expect("the hide went");
    }

    fn ack(&mut self) -> (u64, u64) {
        loop {
            if let Some(record) = self.decoder.pop().expect("a record") {
                if Hello::read(&record).is_ok() {
                    continue;
                }
                assert_eq!((record.class, record.kind), (FRAME_CLASS, frame::ACK));
                return frame::read_ack(&record.payload).expect("an ack");
            }
            let mut buffer = [0u8; 256];
            let count = romacs_record::channel::receive(&self.socket, &mut buffer, &mut Vec::new()).expect("read");
            assert!(count > 0, "the import thread hung up");
            self.decoder.push(&buffer[..count]);
        }
    }
}

/// An import thread on GPU reading one end of a socketpair; the helper's
/// end, the shared state and the count of wakes.
fn start(gpu: Gpu) -> (Helper, Arc<Shared>, Arc<AtomicUsize>, std::thread::JoinHandle<romacs_display_protocol::SurfaceStreamEnd>) {
    let (ours, theirs) = UnixStream::pair().expect("a socketpair");
    let shared = Arc::new(Shared::default());
    shared.set_gpu(Some(gpu));
    let wakes = Arc::new(AtomicUsize::new(0));
    let (thread_shared, thread_wakes) = (Arc::clone(&shared), Arc::clone(&wakes));
    let thread = std::thread::spawn(move || run(STREAM, &theirs, thread_shared, move || { thread_wakes.fetch_add(1, Ordering::Relaxed); }));
    (Helper { socket: ours, decoder: Decoder::default(), seq: 0 }, shared, wakes, thread)
}

#[test]
fn a_bound_pages_paint_lands_in_its_surface_and_is_acked() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
    let (mut helper, shared, wakes, thread) = start(gpu);
    let (imported, _) = super::paint_counts();
    shared.bind(key(7), 40);
    let colour = [0x30, 0x60, 0x90, 0xff];
    let buffer = export(&producer, &producer_queue, (320, 200), AR24, Tiling::Driver, colour).expect("exported");
    let seq = helper.paint(7, &buffer);
    assert_eq!(helper.ack(), (7, seq));
    let mail = shared.take_mail();
    assert_eq!(mail.installs.len(), 1, "a new page's texture goes to the render thread");
    let install = &mail.installs[0];
    assert_eq!((install.surface, install.generation), (40, 1));
    assert!(verdict("surface 40", colour, &read_back(&device, &queue, &install.texture).expect("read back")));

    let again = export(&producer, &producer_queue, (320, 200), AR24, Tiling::Driver, [1, 2, 3, 0xff]).expect("exported");
    let seq = helper.paint(7, &again);
    assert_eq!(helper.ack(), (7, seq));
    let mail = shared.take_mail();
    assert!(mail.installs.is_empty() && mail.painted.contains(&40), "the same size is written in place");
    assert!(verdict("surface 40 again", [1, 2, 3, 0xff], &read_back(&device, &queue, &install.texture).expect("read back")));
    assert_eq!(wakes.load(Ordering::Relaxed), 2);
    assert!(super::paint_counts().0 >= imported + 2, "each copy is counted, as the status reports it");
    drop(helper);
    assert_eq!(thread.join().expect("the thread ends when the helper hangs up"), romacs_display_protocol::SurfaceStreamEnd::Closed);
}

#[test]
fn an_unbound_pages_paint_is_acked_and_dropped() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (mut helper, shared, wakes, thread) = start(gpu);
    let (_, dropped) = super::paint_counts();
    let buffer = export(&producer, &producer_queue, (64, 64), AR24, Tiling::Linear, [9; 4]).expect("exported");
    let seq = helper.paint(3, &buffer);
    assert_eq!(helper.ack(), (3, seq));
    let mail = shared.take_mail();
    assert!(mail.installs.is_empty() && mail.painted.is_empty());
    assert_eq!(wakes.load(Ordering::Relaxed), 0);
    assert!(super::paint_counts().1 > dropped, "unbound paint is counted as dropped");
    drop(helper);
    thread.join().expect("ended");
}

#[test]
fn without_a_device_a_paint_is_acked_and_dropped() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (mut helper, shared, _, thread) = start(gpu);
    let (_, dropped) = super::paint_counts();
    shared.bind(key(3), 9);
    shared.set_gpu(None);
    let buffer = export(&producer, &producer_queue, (64, 64), AR24, Tiling::Linear, [9; 4]).expect("exported");
    let seq = helper.paint(3, &buffer);
    assert_eq!(helper.ack(), (3, seq));
    assert!(shared.take_mail().installs.is_empty());
    assert!(super::paint_counts().1 > dropped, "no-device paint is counted as dropped");
    drop(helper);
    thread.join().expect("ended");
}

#[test]
fn an_invalid_format_paint_is_acked_and_counted_as_dropped() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (mut helper, shared, wakes, thread) = start(gpu);
    let (_, dropped) = super::paint_counts();
    shared.bind(key(5), 11);
    let mut buffer = export(&producer, &producer_queue, (64, 64), AR24, Tiling::Linear, [9; 4]).expect("exported");
    buffer.fourcc = 0xFFFF_FFFF;
    let seq = helper.paint(5, &buffer);
    assert_eq!(helper.ack(), (5, seq));
    assert!(shared.take_mail().installs.is_empty());
    assert_eq!(wakes.load(Ordering::Relaxed), 0);
    assert!(super::paint_counts().1 > dropped, "import error is counted as dropped");
    drop(helper);
    thread.join().expect("ended");
}

/// A `surface-frames` peer's DMA-BUF paint takes the browser's import
/// path, and is acked in its own class.
#[test]
fn a_surface_frames_dmabuf_paint_lands_and_is_acked_in_its_class() {
    use romacs_record::surface::{self, DmabufPaint, SURFACE_CLASS};
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
    let (mut helper, shared, _, thread) = start(gpu);
    shared.bind(key(2), 50);
    let colour = [0x11, 0x22, 0x33, 0xff];
    let buffer = export(&producer, &producer_queue, (64, 32), AR24, Tiling::Linear, colour).expect("exported");
    let planes = buffer.layouts.iter().map(|&(offset, stride)| surface::Plane { stride, offset, size: 0 }).collect();
    let paint = DmabufPaint { producer: 2, seq: 8, width: 64, height: 32, fourcc: buffer.fourcc, modifier: buffer.modifier, planes };
    let mut bytes = Vec::new();
    romacs_record::record::encode(1, SURFACE_CLASS, surface::DMABUF_PAINT, &paint.encode(), &mut bytes);
    let fds: Vec<_> = buffer.fds.iter().map(AsFd::as_fd).collect();
    romacs_record::channel::send_all(&helper.socket, &bytes, &fds).expect("the paint went");
    let ack = loop {
        if let Some(record) = helper.decoder.pop().expect("a record") {
            if Hello::read(&record).is_err() { break record; }
            continue;
        }
        let mut chunk = [0u8; 256];
        let count = romacs_record::channel::receive(&helper.socket, &mut chunk, &mut Vec::new()).expect("read");
        assert!(count > 0, "the import thread hung up");
        helper.decoder.push(&chunk[..count]);
    };
    assert_eq!((ack.class, ack.kind), (SURFACE_CLASS, surface::ACK));
    assert_eq!(surface::read_ack(&ack.payload), Ok((2, 8)));
    let installs = shared.take_mail().installs;
    assert_eq!(installs.iter().map(|install| install.surface).collect::<Vec<_>>(), [50]);
    assert!(verdict("surface-frames DMA-BUF", colour, &read_back(&device, &queue, &installs[0].texture).expect("read back")));
    drop(helper);
    thread.join().expect("ended");
}

#[test]
fn a_closed_socket_ends_the_thread() {
    let (ours, theirs) = UnixStream::pair().expect("a socketpair");
    let thread = std::thread::spawn(move || run(STREAM, &theirs, Arc::new(Shared::default()), || {}));
    drop(ours);
    thread.join().expect("ended");
}

#[test]
fn a_helper_that_speaks_another_frame_version_ends_the_thread() {
    let (ours, theirs) = UnixStream::pair().expect("a socketpair");
    let thread = std::thread::spawn(move || run(STREAM, &theirs, Arc::new(Shared::default()), || {}));
    let other = romacs_record::ClassRange::new(FRAME_CLASS, romacs_browser_proto::FRAME_NAME, 9..=9);
    let mut bytes = Vec::new();
    Hello { epoch: 0, pid: 1, classes: vec![other] }.record().encode_into(&mut bytes);
    romacs_record::channel::send_all(&ours, &bytes, &[]).expect("sent");
    thread.join().expect("ended");
}

#[test]
fn a_paint_short_of_descriptors_ends_the_thread() {
    let (ours, theirs) = UnixStream::pair().expect("a socketpair");
    let thread = std::thread::spawn(move || run(STREAM, &theirs, Arc::new(Shared::default()), || {}));
    let paint = Paint { page: 1, seq: 1, width: 4, height: 4, format: AR24, modifier: 0, planes: vec![Plane { stride: 16, offset: 0, size: 64 }] };
    let mut bytes = Vec::new();
    romacs_record::record::encode(1, FRAME_CLASS, frame::PAINT, &paint.encode(), &mut bytes);
    romacs_record::channel::send_all(&ours, &bytes, &[]).expect("sent");
    thread.join().expect("ended");
    let mut rest = Vec::new();
    let mut buffer = [0u8; 256];
    while let Ok(count @ 1..) = romacs_record::channel::receive(&ours, &mut buffer, &mut Vec::new()) {
        rest.extend_from_slice(&buffer[..count]);
    }
    let mut decoder = Decoder::default();
    decoder.push(&rest);
    let hello = decoder.pop().expect("records").expect("the display's hello");
    assert!(Hello::read(&hello).is_ok());
    assert!(decoder.pop().expect("records").is_none(), "no ack: the thread hung up");
}

/// Bar 2: callback → ack at 1080p and 4K, measured on the helper's side
/// from before its send to after its ack read (an upper bound on the
/// import thread's socket read → ack write). One buffer, painted again
/// each time, as CEF's pool reuses its buffers. Run with `--ignored`.
#[test]
#[ignore = "a measurement: run alone with --ignored --nocapture"]
fn bar_2_paint_to_ack() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    for (width, height) in [(1920, 1080), (3840, 2160)] {
        let (mut helper, shared, _, thread) = start(gpu.clone());
        shared.bind(key(1), 1);
        let buffer = export(&producer, &producer_queue, (width, height), AR24, Tiling::Driver, [0x40; 4]).expect("exported");
        let render = submitter(gpu.clone());
        let mut took: Vec<Duration> = (0..330)
            .map(|_| {
                // CLOCK: a stopwatch around one paint's round trip.
                let start = Instant::now();
                helper.paint(1, &buffer);
                helper.ack();
                start.elapsed()
            })
            .skip(30)
            .collect();
        took.sort();
        let at = |percent: usize| took[(took.len() - 1) * percent / 100].as_secs_f64() * 1e3;
        println!("bar 2 {width}x{height} modifier {:#x}: {} paints, p50 {:.2} ms, p99 {:.2} ms, max {:.2} ms, load {}", buffer.modifier, took.len(), at(50), at(99), at(100), load());
        let mut submits = render.finish();
        submits.sort();
        let at = |percent: usize| submits[(submits.len() - 1) * percent / 100].as_secs_f64() * 1e3;
        println!("  a render thread's submit meanwhile: {} submits, p50 {:.3} ms, p99 {:.3} ms, max {:.3} ms", submits.len(), at(50), at(99), at(100));
        drop(helper);
        thread.join().expect("ended");
    }
}

/// A thread standing in for the render thread: it submits a small command
/// buffer on the same queue every 4 ms and times each submit, to see
/// whether the import thread's wait holds it up.
struct Submitter {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: std::thread::JoinHandle<Vec<Duration>>,
}

fn submitter(gpu: Gpu) -> Submitter {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        let mut took = Vec::new();
        while !stopped.load(Ordering::Relaxed) {
            let encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            // CLOCK: a stopwatch around one submit.
            let start = Instant::now();
            gpu.queue.submit([encoder.finish()]);
            took.push(start.elapsed());
            std::thread::sleep(Duration::from_millis(4));
        }
        took
    });
    Submitter { stop, thread }
}

impl Submitter {
    fn finish(self) -> Vec<Duration> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().expect("the submitter ended")
    }
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg").unwrap_or_default().split(' ').next().unwrap_or("?").to_owned()
}

/// B7: a copy that ends after its page was unbound (here, one that began
/// under the old binding and delivers after the unbind) leaves no mail and
/// keeps no texture; a page bound again takes a new epoch.
#[test]
fn a_copy_ending_after_its_unbind_is_never_delivered() {
    let Some((gpu, _)) = devices() else { return };
    let shared = Shared::default();
    shared.bind(key(7), 40);
    let during = shared.binding(key(7)).expect("bound");
    shared.unbind(key(7));
    let texture = romacs_renderer_wgpu::renderer::external_surfaces::texture(&gpu.device, (8, 8), wgpu::TextureFormat::Bgra8UnormSrgb);
    assert!(!shared.deliver(key(7), super::shared::PageTexture { binding: during, texture: texture.clone(), generation: 1, popup: None }, true));
    let mail = shared.take_mail();
    assert!(mail.installs.is_empty() && mail.painted.is_empty(), "nothing for the render thread");
    assert!(shared.kept_keys().is_empty(), "no texture kept");
    shared.bind(key(7), 40);
    let again = shared.binding(key(7)).expect("bound again");
    assert_ne!(again.epoch, during.epoch, "a new binding, a new epoch");
    assert!(!shared.deliver(key(7), super::shared::PageTexture { binding: during, texture, generation: 1, popup: None }, true), "the old copy is stale still");
}

/// B7: a page's texture is kept while it is bound, and goes as soon as it
/// is unbound, a new helper attaches, or the device changes.
#[test]
fn a_closed_pages_texture_is_freed() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (mut helper, shared, _, thread) = start(gpu.clone());
    let buffer = export(&producer, &producer_queue, (64, 64), AR24, Tiling::Linear, [9; 4]).expect("exported");
    for drop_it in [|shared: &Shared| { shared.unbind(key(7)); }, |shared: &Shared| shared.renew(STREAM), |shared: &Shared| shared.set_gpu(None)] {
        shared.set_gpu(Some(gpu.clone()));
        shared.bind(key(7), 40);
        let seq = helper.paint(7, &buffer);
        assert_eq!(helper.ack(), (7, seq));
        assert_eq!(shared.kept_keys(), vec![key(7)]);
        drop_it(&shared);
        assert!(shared.kept_keys().is_empty(), "its texture went at once");
        shared.take_mail();
    }
    drop(helper);
    thread.join().expect("ended");
}

/// Whether TEXTURE shows INSIDE within RECT (x, y, width, height) and
/// OUTSIDE everywhere else, printed as `PASS` or `FAIL` with the first
/// pixel that differs.
fn shows(gpu: &Gpu, what: &str, texture: &wgpu::Texture, rect: (u32, u32, u32, u32), inside: [u8; 4], outside: [u8; 4]) -> bool {
    let pixels = read_back(&gpu.device, &gpu.queue, texture).expect("read back");
    let (x0, y0, width, height) = rect;
    let width_of = texture.width() as usize;
    let wrong = pixels.chunks(4).enumerate().find_map(|(at, pixel)| {
        let (x, y) = (u32::try_from(at % width_of).ok()?, u32::try_from(at / width_of).ok()?);
        let expected = if (x0..x0 + width).contains(&x) && (y0..y0 + height).contains(&y) { inside } else { outside };
        (pixel != expected).then(|| format!("({x}, {y}) is {pixel:?}, expected {expected:?}"))
    });
    println!("{what}: {}", wrong.as_deref().map_or_else(|| "PASS".to_owned(), |wrong| format!("FAIL: {wrong}")));
    wrong.is_none()
}

/// Wait, ten seconds at most, for WAKES to pass SEEN: a hide has no ack.
fn woken(wakes: &AtomicUsize, seen: usize) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while wakes.load(Ordering::Relaxed) <= seen {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

const A: [u8; 4] = [0x30, 0x60, 0x90, 0xff];
const B: [u8; 4] = [0xf0, 0xe0, 0xd0, 0xff];
const C: [u8; 4] = [0x10, 0x80, 0x20, 0xff];
const D: [u8; 4] = [0x70, 0x10, 0x50, 0xff];

/// A popup paint lands over the view without touching the view under it:
/// a view paint while it shows keeps it on top, a new view size keeps it,
/// and its hide brings the view back at once, with no view paint.
#[test]
fn a_popup_shows_over_its_view_until_hidden() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (mut helper, shared, wakes, thread) = start(gpu.clone());
    shared.bind(key(7), 40);
    let export = |size, colour| export(&producer, &producer_queue, size, AR24, Tiling::Driver, colour).expect("exported");
    let seq = helper.paint(7, &export((320, 200), A));
    assert_eq!(helper.ack(), (7, seq));
    let texture = shared.take_mail().installs.pop().expect("installed").texture;

    let seq = helper.popup(7, (100, 50), &export((80, 60), B));
    assert_eq!(helper.ack(), (7, seq));
    assert!(shows(&gpu, "the popup over A", &texture, (100, 50, 80, 60), B, A));
    let seq = helper.paint(7, &export((320, 200), C));
    assert_eq!(helper.ack(), (7, seq));
    assert!(shows(&gpu, "the popup over a new view C", &texture, (100, 50, 80, 60), B, C));
    let mail = shared.take_mail();
    assert!(mail.installs.is_empty() && mail.painted.contains(&40), "the page's texture is written in place");

    let seen = wakes.load(Ordering::Relaxed);
    helper.hide(7);
    assert!(woken(&wakes, seen), "a hide wakes the render thread");
    assert!(shows(&gpu, "C back after the hide", &texture, (0, 0, 0, 0), C, C));

    let seq = helper.popup(7, (100, 50), &export((80, 60), B));
    assert_eq!(helper.ack(), (7, seq));
    let seq = helper.paint(7, &export((400, 300), D));
    assert_eq!(helper.ack(), (7, seq));
    let bigger = shared.take_mail().installs.pop().expect("a new size, a new texture").texture;
    assert!(shows(&gpu, "the popup over a bigger D", &bigger, (100, 50, 80, 60), B, D));
    let seen = wakes.load(Ordering::Relaxed);
    helper.hide(7);
    assert!(woken(&wakes, seen));
    assert!(shows(&gpu, "D back after the hide", &bigger, (0, 0, 0, 0), D, D));
    drop(helper);
    thread.join().expect("ended");
}

/// A popup reaching past its view is cut to it, one wholly outside draws
/// nothing, and neither is refused; a moved popup leaves no trace where it
/// was. A popup before any view paint, and a hide with no popup, do
/// nothing.
#[test]
fn a_popup_is_clipped_to_its_view() {
    let Some((gpu, (producer, producer_queue))) = devices() else { return };
    let (mut helper, shared, wakes, thread) = start(gpu.clone());
    shared.bind(key(7), 40);
    let export = |size, colour| export(&producer, &producer_queue, size, AR24, Tiling::Linear, colour).expect("exported");
    let popup = export((80, 60), B);
    let (_, dropped) = super::paint_counts();
    let seq = helper.popup(7, (0, 0), &popup);
    assert_eq!(helper.ack(), (7, seq));
    assert!(super::paint_counts().1 > dropped, "a popup over no view is dropped");
    helper.hide(7);
    let seq = helper.paint(7, &export((320, 200), A));
    assert_eq!(helper.ack(), (7, seq));
    assert_eq!(wakes.load(Ordering::Relaxed), 1, "the hide before woke nothing");
    let texture = shared.take_mail().installs.pop().expect("installed").texture;

    let cases = [((-20, 170), (0, 170, 60, 30)), ((300, -50), (300, 0, 20, 10)), ((1000, 1000), (0, 0, 0, 0)), ((i32::MIN, i32::MAX), (0, 0, 0, 0)), ((-80, 0), (0, 0, 0, 0))];
    for (origin, visible) in cases {
        let seen = wakes.load(Ordering::Relaxed);
        let seq = helper.popup(7, origin, &popup);
        assert_eq!(helper.ack(), (7, seq));
        assert_eq!(wakes.load(Ordering::Relaxed), seen + 1, "a popup at {origin:?} is drawn, not refused");
        assert!(shows(&gpu, &format!("a popup at {origin:?}"), &texture, visible, B, A));
    }
    let seen = wakes.load(Ordering::Relaxed);
    helper.hide(7);
    assert!(woken(&wakes, seen));
    assert!(shows(&gpu, "A after the hide", &texture, (0, 0, 0, 0), A, A));
    drop(helper);
    thread.join().expect("ended");
}
