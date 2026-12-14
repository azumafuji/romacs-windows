use romacs_display_protocol::px;
use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct Host {
    log: Vec<String>,
    draws: Vec<DocumentDraw>,
}

impl DocumentGpuHost for Host {
    fn document_target(&mut self, id: u32, logical: (u32, u32), scale: f32) -> Result<(u32, u32), String> {
        self.log.push(format!("target {id} {logical:?}"));
        Ok((px::extent(px::of(logical.0) * scale), px::extent(px::of(logical.1) * scale)))
    }
    fn document_page_upload(&mut self, _id: u32, key: PageKey, _w: u32, _h: u32, _rgba: &[u8]) -> Result<(), String> {
        self.log.push(format!("upload {} {}", key.page, key.width));
        Ok(())
    }
    fn document_page_drop(&mut self, _id: u32, key: PageKey) {
        self.log.push(format!("drop {}", key.page));
    }
    fn document_draw(&mut self, _id: u32, draw: &DocumentDraw) -> Result<(), String> {
        self.draws.push(draw.clone());
        Ok(())
    }
    fn document_free(&mut self, id: u32) {
        self.log.push(format!("free {id}"));
    }
}

struct NoPending;
impl Pending for NoPending {
    fn cancel(&self) {}
}

/// Renders every page at once, white, and remembers what was asked, and
/// in what order: `render PAGE` or `sizes`. Its pages are all 576 x 776
/// points, unless `real` gives each page's size. A render of page `hold`
/// waits in `held` until a test finishes it.
#[derive(Default)]
struct Source {
    asked: Mutex<Vec<(PageKey, bool)>>,
    calls: Mutex<Vec<String>>,
    pages: usize,
    real: Option<Vec<(f32, f32)>>,
    hold: Option<u32>,
    sizes_release: Option<Mutex<Receiver<()>>>,
    held: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

type Done = Box<dyn FnOnce(Result<Picture, String>) + Send>;

/// A page narrower and shorter than the first.
const SMALL: (f32, f32) = (300.0, 400.0);

impl PageSource for Source {
    fn render(&self, key: PageKey, ahead: bool, done: Box<dyn FnOnce(Result<Picture, String>) + Send>) -> Box<dyn Pending> {
        self.asked.lock().unwrap().push((key, ahead));
        self.calls.lock().unwrap().push(format!("render {}", key.page));
        let finish = move |done: Done| done(Ok(Picture { width: key.width, height: 1, rgba: vec![255; key.width as usize * 4] }));
        if self.hold == Some(key.page) {
            self.held.lock().unwrap().push(Box::new(move || finish(done)));
        } else {
            finish(done);
        }
        Box::new(NoPending)
    }
    fn link_at(&self, page: u32, _x: f32, _y: f32) -> Option<DocumentEvent> {
        Some(DocumentEvent::Link { page: Some(page + 1), y: None, uri: None })
    }
    fn select(&self, page: u32, _from: (f32, f32), _to: (f32, f32)) -> Result<(String, Vec<PageRect>), String> {
        Ok((format!("text of {page}"), vec![[0.0, 0.0, 10.0, 10.0]]))
    }
    fn page_sizes(&self) -> Result<Vec<(f32, f32)>, String> {
        self.calls.lock().unwrap().push("sizes".to_owned());
        if let Some(release) = &self.sizes_release {
            release.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
        }
        Ok(self.real.clone().unwrap_or_else(|| vec![(576.0, 776.0); self.pages]))
    }
}

/// A document of PAGES pages, as an open of SOURCE yields it.
fn opening(source: Arc<Source>, pages: u32) -> Opening {
    Opening { source, pages, first_page: (576.0, 776.0) }
}

fn source(pages: usize) -> Arc<Source> {
    Arc::new(Source { pages, ..Source::default() })
}

/// A view of a 10-page document whose pages SMALL names are `SMALL`, opening.
fn opened_uneven(small: &[usize]) -> (DocumentStore, Arc<Source>, Host, Instant) {
    let real = (1..=10).map(|page| if small.contains(&page) { SMALL } else { (576.0, 776.0) }).collect();
    opening_source(Source { pages: 10, real: Some(real), ..Source::default() })
}

/// A view of SOURCE's document, opening at page 1's size, 576 x 776.
fn opening_source(source: Source) -> (DocumentStore, Arc<Source>, Host, Instant) {
    let mut store = DocumentStore::default();
    let source = Arc::new(source);
    store.create(1, (600, 800));
    store.sender().send(Message::Opened(1, Ok(opening(source.clone(), 10)))).unwrap();
    (store, source, Host::default(), Instant::now())
}

fn opened(pages: usize) -> (DocumentStore, Arc<Source>, Host, Instant) {
    let mut store = DocumentStore::default();
    let source = self::source(pages);
    store.create(1, (600, 800));
    store.sender().send(Message::Opened(1, Ok(opening(source.clone(), u32::try_from(pages).unwrap())))).unwrap();
    let mut host = Host::default();
    let now = Instant::now();
    store.tick(now, &mut host);
    store.tick(now, &mut host);
    (store, source, host, now)
}

#[test]
fn opening_tells_lisp_and_draws_the_first_page() {
    let (mut store, source, host, _) = opened(10);
    let events = store.take_events();
    assert!(events.contains(&(1, DocumentEvent::Ready { pages: 10 })));
    assert!(matches!(events.last(), Some((1, DocumentEvent::Moved(place))) if place.page == 1));
    let draw = host.draws.last().unwrap();
    assert_eq!(draw.pages[0].key.page, 1);
    let asked = source.asked.lock().unwrap();
    assert!(asked.iter().any(|(k, ahead)| k.page == 1 && !ahead));
    assert!(asked.iter().any(|(k, ahead)| k.page == 2 && *ahead));
}

/// Tick while the store says it is busy, as the render loop does, and
/// expect view 1 to have its pages' own sizes then.
fn until_sized(store: &mut DocumentStore, host: &mut Host, now: Instant) {
    for _ in 0..500 {
        if !store.busy() {
            break;
        }
        store.tick(now, host);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(store.docs[&1].sizes_from, Sizes::Settled, "idle before the page sizes came");
}

#[test]
fn the_first_page_is_asked_for_before_every_page_size() {
    let (mut store, source, mut host, now) = opened_uneven(&[2]);
    store.tick(now, &mut host);
    assert!(store.take_events().contains(&(1, DocumentEvent::Ready { pages: 10 })), "ready at once, sizes unread");
    assert_eq!(source.calls.lock().unwrap().first().map(String::as_str), Some("render 1"));
    assert!(!source.calls.lock().unwrap().iter().any(|call| call == "sizes"), "no sizes before a page is shown");
    until_sized(&mut store, &mut host, now);
    let calls = source.calls.lock().unwrap().clone();
    assert_eq!(calls.iter().filter(|call| *call == "sizes").count(), 1, "{calls:?}");
    assert_eq!(store.docs[&1].sizes[1], SMALL, "the real sizes replace the estimate");
}

#[test]
fn real_sizes_keep_the_page_shown() {
    let (mut store, _, mut host, now) = opened_uneven(&[2]);
    store.update(1, DocumentChange::Goto { page: 7, y: Some(50.0), center: false });
    store.tick(now, &mut host);
    let (before, top) = (store.docs[&1].place().unwrap(), store.docs[&1].top);
    until_sized(&mut store, &mut host, now);
    let (after, moved) = (store.docs[&1].place().unwrap(), store.docs[&1].top);
    assert!(moved < top - 100.0, "page 2 shrank, so page 7 moved up the column: {top} -> {moved}");
    assert_eq!((after.page, after.top.round()), (before.page, before.top.round()));
}

/// A page gone to keeps its gap above it at the top when the page before it
/// changes size, and an unmoved view keeps the gap above page 1.
#[test]
fn real_sizes_keep_the_gap_above_the_page_gone_to() {
    let (mut store, _, mut host, now) = opened_uneven(&[6]);
    store.update(1, DocumentChange::Goto { page: 7, y: None, center: false });
    store.tick(now, &mut host);
    until_sized(&mut store, &mut host, now);
    let doc = &store.docs[&1];
    assert!((doc.column.tops[6] - doc.top - layout::GAP).abs() < 0.01, "page 7 a gap below the top");
    let (mut store, _, mut host, now) = opened_uneven(&[3]);
    store.tick(now, &mut host);
    until_sized(&mut store, &mut host, now);
    assert!(store.docs[&1].top.abs() < f32::EPSILON, "page 1 still a gap below the top");
}

#[test]
fn a_scroll_under_way_goes_on_when_the_sizes_come() {
    let (mut store, _, mut host, now) = opened(10);
    store.update(1, DocumentChange::Scroll { lines: 0.0, pages: 5.0 });
    store.tick(now, &mut host);
    let ahead = store.docs[&1].target - store.docs[&1].top;
    let mut real = vec![(576.0, 776.0); 10];
    real[1] = SMALL;
    store.sized(1, Ok(real));
    let doc = &store.docs[&1];
    assert!(ahead > 1000.0 && (doc.target - doc.top - ahead).abs() < 0.01, "{ahead} to go, then {}", doc.target - doc.top);
}

#[test]
fn a_scroll_eases_to_its_target_and_then_tells_where_it_is() {
    let (mut store, _, mut host, now) = opened(10);
    store.take_events();
    store.update(1, DocumentChange::Scroll { lines: 0.0, pages: 3.0 });
    let mut at = now;
    let mut frames = 0;
    loop {
        at += Duration::from_millis(8);
        frames += 1;
        if !store.tick(at, &mut host).moving || frames > 200 {
            break;
        }
        assert!(store.take_events().is_empty(), "nothing told while it moves");
    }
    assert!(frames > 5 && frames < 120, "eased over {frames} frames");
    let events = store.take_events();
    // Three screens down (2160 px) the top third is on page 4 (tops 12, 800, 1588, 2376).
    assert!(matches!(events.as_slice(), [(1, DocumentEvent::Moved(place))] if place.page == 4));
}

#[test]
fn goto_before_opening_lands_once_open() {
    let mut store = DocumentStore::default();
    store.create(1, (600, 800));
    store.update(1, DocumentChange::Goto { page: 7, y: None, center: false });
    store.sender().send(Message::Opened(1, Ok(opening(source(10), 10)))).unwrap();
    let mut host = Host::default();
    store.tick(Instant::now(), &mut host);
    let moved = store.take_events().into_iter().find_map(|(_, e)| match e { DocumentEvent::Moved(p) => Some(p), _ => None });
    assert_eq!(moved.map(|p| (p.page, p.top)), Some((7, 0.0)));
}

#[test]
fn zoom_keeps_the_place_and_shows_the_old_picture_meanwhile() {
    let mut store = DocumentStore::default();
    store.create(1, (600, 800));
    store.sender().send(Message::Opened(1, Ok(opening(source(10), 10)))).unwrap();
    let mut host = Host::default();
    store.tick(Instant::now(), &mut host);
    store.tick(Instant::now(), &mut host);
    store.update(1, DocumentChange::Goto { page: 4, y: Some(100.0), center: false });
    store.update(1, DocumentChange::Zoom(2.0));
    store.tick(Instant::now(), &mut host);
    let place = store.take_events().into_iter().rev().find_map(|(_, e)| match e { DocumentEvent::Moved(p) => Some(p), _ => None }).unwrap();
    assert_eq!(place.page, 4);
    assert!((place.scale - 2.0).abs() < 0.01);
}

#[test]
fn marks_on_shown_pages_become_tints() {
    let (mut store, _, mut host, now) = opened(3);
    store.update(1, DocumentChange::Marks(vec![
        DocumentMark { page: 1, rect: [0.0, 0.0, 100.0, 20.0], color: [1.0, 1.0, 0.0, 0.4] },
        DocumentMark { page: 3, rect: [0.0, 0.0, 100.0, 20.0], color: [1.0, 1.0, 0.0, 0.4] },
    ]));
    store.tick(now, &mut host);
    let tints = &host.draws.last().unwrap().tints;
    assert_eq!(tints.iter().filter(|t| t.color.map(f32::to_bits) == [1.0f32, 1.0, 0.0, 0.4].map(f32::to_bits)).count(), 1);
}

#[test]
fn a_drag_selects_and_a_click_follows_a_link() {
    let (mut store, _, mut host, now) = opened(3);
    store.take_events();
    store.press(1, (0.2, 0.2));
    assert!(store.motion(1, (0.6, 0.3)));
    store.release(1);
    store.press(1, (0.5, 0.5));
    store.release(1);
    let mut events = Vec::new();
    for _ in 0..200 {
        store.tick(now, &mut host);
        events.extend(store.take_events());
        if events.len() >= 2 { break; }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(events.iter().any(|(_, e)| matches!(e, DocumentEvent::Selected { page: 1, text, .. } if text == "text of 1")));
    assert!(events.iter().any(|(_, e)| matches!(e, DocumentEvent::Link { page: Some(2), .. })));
}

#[test]
fn pictures_past_the_limit_are_dropped_far_ones_first() {
    let (mut store, _, mut host, now) = opened(80);
    for page in 1..=60 {
        store.update(1, DocumentChange::Goto { page, y: None, center: false });
        store.tick(now, &mut host);
    }
    let held = store.docs[&1].held.len();
    assert!(held <= KEPT_PICTURES + 5, "held {held}");
    assert!(host.log.iter().any(|l| l == "drop 1"));
}

#[test]
fn free_cancels_and_releases_the_target() {
    let (mut store, _, mut host, _) = opened(3);
    store.free(1, Some(&mut host));
    assert!(store.is_empty());
    assert_eq!(host.log.last().unwrap(), "free 1");
}

/// A place deeper down its page than the estimate's height is found on that
/// page once the real sizes come, not on the page the estimate put there.
#[test]
fn a_place_lisp_sent_the_view_to_is_found_again_in_the_real_sizes() {
    let real = std::iter::once((576.0, 776.0)).chain(std::iter::repeat_n((576.0, 1200.0), 9)).collect();
    let (mut store, _, mut host, now) = opening_source(Source { pages: 10, real: Some(real), ..Source::default() });
    store.update(1, DocumentChange::Goto { page: 7, y: Some(1000.0), center: false });
    store.tick(now, &mut host);
    until_sized(&mut store, &mut host, now);
    let doc = &store.docs[&1];
    let (page, y) = doc.column.page_at(doc.top).unwrap();
    assert_eq!((page + 1, y.round()), (7, 1000.0));
}

#[test]
fn a_centered_jump_keeps_its_point_when_the_preceding_page_shrinks() {
    let (mut store, _, mut host, now) = opened_uneven(&[6]);
    store.tick(now, &mut host);
    store.update(1, DocumentChange::Goto { page: 7, y: Some(60.0), center: true });
    let doc = &store.docs[&1];
    assert_eq!(doc.column.page_at(doc.top).unwrap().0 + 1, 6);
    until_sized(&mut store, &mut host, now);
    let doc = &store.docs[&1];
    let (page, y) = doc.column.page_at(doc.top + doc.surface().1 / 3.0).unwrap();
    assert_eq!((page + 1, y.round()), (7, 60.0));
}

#[test]
fn a_pending_jump_centers_in_the_resized_view_even_if_the_estimate_was_right() {
    let (mut store, _, mut host, now) = opened_uneven(&[]);
    store.tick(now, &mut host);
    store.update(1, DocumentChange::Goto { page: 7, y: Some(60.0), center: true });
    store.update(1, DocumentChange::Resize { width: 600, height: 480 });
    until_sized(&mut store, &mut host, now);
    let doc = &store.docs[&1];
    let (page, y) = doc.column.page_at(doc.top + doc.surface().1 / 3.0).unwrap();
    assert_eq!((page + 1, y.round()), (7, 60.0));
}

#[test]
fn scrolling_supersedes_a_pending_bookmark() {
    let (mut store, _, mut host, now) = opened_uneven(&[2]);
    store.update(1, DocumentChange::Goto { page: 7, y: Some(50.0), center: false });
    store.tick(now, &mut host);
    store.wheel(1, 80.0);
    until_sized(&mut store, &mut host, now);
    let doc = &store.docs[&1];
    let (page, y) = doc.column.page_at(doc.top).unwrap();
    assert_eq!((page + 1, y.round()), (7, 130.0));
}

#[test]
fn page_sizes_wait_for_the_page_shown() {
    let (release, wait) = channel();
    let (mut store, source, mut host, now) = opening_source(Source {
        pages: 10, hold: Some(1), sizes_release: Some(Mutex::new(wait)), ..Source::default()
    });
    store.tick(now, &mut host);
    store.tick(now, &mut host);
    assert!(store.docs[&1].held.iter().any(|key| key.page == 2));
    assert!(host.draws.last().unwrap().pages.is_empty());
    assert_eq!(store.docs[&1].sizes_from, Sizes::Estimated);
    let finish = source.held.lock().unwrap().pop().unwrap();
    finish();
    store.tick(now, &mut host);
    assert_eq!(host.draws.last().unwrap().pages[0].key.page, 1);
    assert!(store.docs[&1].asked.is_empty());
    assert_eq!(store.docs[&1].sizes_from, Sizes::Asked);
    assert!(store.busy());
    release.send(()).unwrap();
    until_sized(&mut store, &mut host, now);
    assert!(!store.busy());
}

#[test]
fn showing_an_already_uploaded_page_starts_the_size_scan() {
    let (mut store, _, mut host, now) = opening_source(Source { pages: 10, hold: Some(1), ..Source::default() });
    store.tick(now, &mut host);
    store.tick(now, &mut host);
    assert_eq!(store.docs[&1].sizes_from, Sizes::Estimated);
    store.update(1, DocumentChange::Goto { page: 2, y: None, center: false });
    store.tick(now, &mut host);
    assert_eq!(host.draws.last().unwrap().pages[0].key.page, 2);
    assert_eq!(store.docs[&1].sizes_from, Sizes::Asked);
}
