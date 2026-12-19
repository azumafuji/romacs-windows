//! The engine against a small PDF written here: three pages of Helvetica
//! text, an outline, a `GoTo` and a URI link, and page labels.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use romacs_documents::{
    DocId, Engine, Error, Heading, JobHandle, Pixels, Priority, RenderJob, Target,
};

const WAIT: Duration = Duration::from_secs(30);

/// Page 1's text: two lines of 24-point Helvetica at baselines 700 and 660.
const PAGE_ONE: &str = "BT /F1 24 Tf 72 700 Td (Hello World) Tj 0 -40 Td (Second line here) Tj ET";
const PAGE_TWO: &str = "BT /F1 24 Tf 72 700 Td (Target page) Tj ET";
/// Page 3's: a line, and a label turned a quarter, reading upwards.
const PAGE_THREE: &str =
    "BT /F1 12 Tf 20 300 Td (Small page) Tj ET BT /F1 10 Tf 0 1 -1 0 250 100 Tm (Deep palmar arch) Tj ET";

fn objects() -> Vec<String> {
    let page = |contents: u32, media: &str, extra: &str| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{media}] \
             /Resources << /Font << /F1 6 0 R >> >> /Contents {contents} 0 R {extra}>>"
        )
    };
    let stream = |body: &str| format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
    vec![
        "<< /Type /Catalog /Pages 2 0 R /Outlines 9 0 R \
         /PageLabels << /Nums [0 << /S /r >> 1 << /S /D >>] >> >>"
            .into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".into(),
        page(7, "0 0 612 792", "/Annots [12 0 R 13 0 R] "),
        page(8, "0 0 612 792", ""),
        page(14, "0 0 300 400", ""),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        stream(PAGE_ONE),
        stream(PAGE_TWO),
        "<< /Type /Outlines /First 10 0 R /Last 11 0 R /Count 2 >>".into(),
        "<< /Title (Chapter One) /Parent 9 0 R /Next 11 0 R /Dest [3 0 R /XYZ 0 792 0] \
         /First 15 0 R /Last 15 0 R /Count 1 >>"
            .into(),
        "<< /Title (Chapter Two) /Parent 9 0 R /Prev 10 0 R /Dest [5 0 R /Fit] >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [72 600 200 620] /Border [0 0 0] \
         /A << /S /GoTo /D [4 0 R /XYZ 0 700 0] >> >>"
            .into(),
        "<< /Type /Annot /Subtype /Link /Rect [72 560 200 580] /Border [0 0 0] \
         /A << /S /URI /URI (https://example.org/) >> >>"
            .into(),
        stream(PAGE_THREE),
        "<< /Title (Section A) /Parent 10 0 R /Dest [4 0 R /XYZ 0 700 0] >>".into(),
    ]
}

/// The objects as a PDF file, with the cross-reference table computed.
fn pdf_bytes() -> Vec<u8> {
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects().iter().enumerate() {
        offsets.push(out.len());
        let _ = write!(out, "{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let xref = out.len();
    let _ = write!(out, "xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
    for offset in &offsets {
        let _ = writeln!(out, "{offset:010} 00000 n ");
    }
    let _ = write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        offsets.len() + 1
    );
    out.into_bytes()
}

/// A fresh directory of this test's own, removed by nothing: the system's
/// temporary directory is cleared by the host.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "romacs-documents-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

fn fixture(name: &str) -> PathBuf {
    let path = scratch(name).join("fixture.pdf");
    std::fs::write(&path, pdf_bytes()).expect("write fixture");
    path
}

fn open(engine: &Engine, path: &Path) -> DocId {
    engine.open(path, None).expect("open fixture").id
}

fn render_now(engine: &Engine, job: RenderJob) -> Result<Pixels, Error> {
    let (sender, receiver) = channel();
    engine.render(job, Box::new(move |result| sender.send(result).expect("send")));
    receiver.recv_timeout(WAIT).expect("render calls back")
}

fn job(doc: DocId, page: u32, width: u32, priority: Priority) -> RenderJob {
    RenderJob {
        doc,
        page,
        width,
        rect: None,
        invert: false,
        priority,
    }
}

#[test]
fn open_reports_pages_and_reuses_the_id() {
    let engine = Engine::with_workers(2);
    let path = fixture("open");
    let info = engine.open(&path, None).expect("open");
    assert_eq!(info.pages, 3);
    assert_eq!(info.title, None);
    assert_eq!(engine.open(&path, None).expect("again").id, info.id);
}

#[test]
fn page_sizes_are_points_and_cached() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("sizes"));
    let sizes = engine.page_sizes(doc).expect("sizes");
    assert_eq!(*sizes, [(612.0, 792.0), (612.0, 792.0), (300.0, 400.0)]);
    assert!(Arc::ptr_eq(&sizes, &engine.page_sizes(doc).expect("cached")));
}

#[test]
fn labels_follow_the_page_label_tree() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("labels"));
    let expected = [Some("i".to_owned()), Some("1".to_owned()), Some("2".to_owned())];
    assert_eq!(engine.labels(doc).expect("labels"), expected);
    assert_eq!(engine.label(doc, 2).expect("label"), Some("1".to_owned()));
    assert!(matches!(
        engine.label(doc, 4),
        Err(Error::PageOutOfRange { page: 4, pages: 3 })
    ));
}

#[test]
fn text_and_words_come_in_reading_order() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("text"));
    let text = engine.text(doc, 1).expect("text");
    assert!(text.contains("Hello World"), "{text:?}");
    assert!(text.find("Hello") < text.find("Second"), "{text:?}");
    let words: Vec<_> = engine.words(doc, 1).expect("words");
    let texts: Vec<_> = words.iter().map(|word| word.text.as_str()).collect();
    assert_eq!(texts, ["Hello", "World", "Second", "line", "here"]);
    let hello = words[0].rect;
    assert!(hello[0] >= 71.0 && hello[0] < 74.0, "{hello:?}");
    assert!(hello[1] > 60.0 && hello[3] < 100.0, "top-left origin: {hello:?}");
}

#[test]
fn search_ignores_case_and_boxes_each_hit() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("search"));
    let hits = engine.search(doc, 1, "WORLD").expect("search");
    assert_eq!(hits.len(), 1);
    let [x0, y0, x1, y1] = hits[0][0];
    assert!(x0 > 72.0 && x1 > x0 && y0 > 60.0 && y1 < 100.0, "{:?}", hits[0]);
    assert!(engine.search(doc, 1, "absent").expect("search").is_empty());
    assert!(engine.search(doc, 1, "").expect("search").is_empty());
}

#[test]
fn a_hit_across_lines_keeps_all_its_boxes() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("search-lines"));
    let hits = engine.search(doc, 1, "world second").expect("search");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].len(), 2, "one box per line: {hits:?}");
    assert!(hits[0][0][1] < hits[0][1][1]);
}

#[test]
fn words_are_boxed_and_join_into_lines() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("words"));
    let words = engine.words(doc, 1).expect("words");
    let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
    assert_eq!(texts, ["Hello", "World", "Second", "line", "here"]);
    let lines = romacs_documents::lines(&words);
    let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(texts, ["Hello World", "Second line here"]);
    let first = romacs_documents::within(words, Some(lines[0].rect));
    assert_eq!(first.len(), 2, "a line's box holds its words");
}

#[test]
fn a_turned_label_stays_one_line() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("turned"));
    let words = engine.words(doc, 3).expect("words");
    let label: Vec<_> = words.iter().filter(|word| word.rect[0] > 200.0).collect();
    assert_eq!(label.len(), 3, "{words:?}");
    assert!(label.iter().all(|word| word.rect[3] - word.rect[1] > word.rect[2] - word.rect[0]), "{label:?}");
    let lines = romacs_documents::lines(&romacs_documents::within(words, Some([200.0, 0.0, 300.0, 400.0])));
    let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(texts, ["Deep palmar arch"]);
}

#[test]
#[expect(clippy::float_cmp, reason = "the area is the rect asked for, copied")]
fn a_crop_renders_its_area_at_the_width_asked() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("crop"));
    let line = romacs_documents::lines(&engine.words(doc, 1).expect("words"))[0].rect;
    let mut crop = job(doc, 1, 1000, Priority::Visible);
    crop.rect = Some(line);
    let pixels = render_now(&engine, crop).expect("render");
    assert_eq!(pixels.width, 1000);
    assert_eq!(pixels.area, line);
    let aspect = f64::from((line[3] - line[1]) / (line[2] - line[0]));
    assert!((f64::from(pixels.height) / 1000.0 - aspect).abs() < 0.01, "{} for {line:?}", pixels.height);
    assert!(count(&pixels, |p| p[0] < 100) > 1000, "the line's ink fills the crop");
    // 60 points at 4000 pixels: the whole page at that scale would be some
    // 40000 pixels wide, yet the limit holds the image drawn, not the page.
    crop.width = 4000;
    crop.rect = Some([line[0], line[1], line[0] + 60.0, line[3]]);
    let (sender, receiver) = channel();
    let _ = engine.render_with_limit(crop, Some(8192), Box::new(move |result| sender.send(result).expect("send")));
    assert_eq!(receiver.recv_timeout(WAIT).expect("render calls back").expect("render").width, 4000);
    crop.rect = Some([700.0, 0.0, 800.0, 10.0]);
    assert_eq!(render_now(&engine, crop), Err(Error::EmptyRender));
}

#[test]
fn select_takes_the_text_between_two_points() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("select"));
    let selection = engine.select(doc, 1, (70.0, 85.0), (300.0, 125.0)).expect("select");
    assert!(selection.text.starts_with("Hello World"), "{:?}", selection.text);
    assert!(selection.text.contains("\nSecond"), "{:?}", selection.text);
    assert_eq!(selection.rects.len(), 2);
    assert!(selection.rects[0][1] < selection.rects[1][1]);
}

#[test]
#[expect(clippy::float_cmp, reason = "PDF integer coordinates are exact")]
fn links_lead_to_pages_and_uris() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("links"));
    let links = engine.links(doc, 1).expect("links");
    assert_eq!(links.len(), 2, "{links:?}");
    let goto = links.iter().find(|link| matches!(link.target, Target::Page { .. }));
    let goto = goto.expect("a GoTo link");
    assert_eq!(goto.target, Target::Page { page: 2, y: Some(92.0) });
    assert_eq!(goto.rect, [72.0, 172.0, 200.0, 192.0]);
    let uri = links.iter().find(|link| matches!(link.target, Target::Uri(_)));
    assert_eq!(
        uri.expect("a URI link").target,
        Target::Uri("https://example.org/".to_owned())
    );
    assert!(engine.links(doc, 2).expect("links").is_empty());
}

#[test]
fn the_outline_is_flattened_depth_first() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("outline"));
    let heading = |level, title: &str, page| Heading {
        level,
        title: title.to_owned(),
        page: Some(page),
    };
    assert_eq!(
        engine.outline(doc).expect("outline"),
        [
            heading(1, "Chapter One", 1),
            heading(2, "Section A", 2),
            heading(1, "Chapter Two", 3),
        ]
    );
}

fn pixel(pixels: &Pixels, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * pixels.width + x) * 4) as usize;
    [pixels.rgba[at], pixels.rgba[at + 1], pixels.rgba[at + 2], pixels.rgba[at + 3]]
}

fn count(pixels: &Pixels, keep: impl Fn([u8; 4]) -> bool) -> usize {
    pixels
        .rgba
        .chunks_exact(4)
        .filter(|p| keep([p[0], p[1], p[2], p[3]]))
        .count()
}

#[test]
fn render_is_exactly_as_wide_as_asked_on_white() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("render"));
    let pixels = render_now(&engine, job(doc, 1, 306, Priority::Visible)).expect("render");
    assert_eq!((pixels.width, pixels.height), (306, 396));
    assert_eq!(pixels.rgba.len(), 306 * 396 * 4);
    assert_eq!(pixel(&pixels, 0, 0), [255, 255, 255, 255]);
    assert!(count(&pixels, |p| p[0] < 100) > 50, "dark text pixels");
    assert_eq!(count(&pixels, |p| p[3] != 255), 0, "opaque");
    let odd = render_now(&engine, job(doc, 3, 101, Priority::Visible)).expect("render");
    assert_eq!((odd.width, odd.height), (101, 135));
}

#[test]
fn bounded_prefetch_renders_the_loaded_page_within_the_texture_limit() {
    let engine = Engine::with_workers(1);
    let doc = open(&engine, &fixture("bounded"));
    let (sender, receiver) = channel();
    engine.render_with_limit(job(doc, 3, 128, Priority::Ahead), Some(64),
        Box::new(move |result| sender.send(result).expect("send")));
    let pixels = receiver.recv_timeout(WAIT).expect("callback").expect("render");
    assert_eq!((pixels.width, pixels.height), (48, 64));
    assert_eq!(pixels.rgba.len(), 48 * 64 * 4);
}

#[test]
fn invert_reverses_the_colours() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("invert"));
    let plain = render_now(&engine, job(doc, 1, 306, Priority::Visible)).expect("render");
    let mut inverted_job = job(doc, 1, 306, Priority::Visible);
    inverted_job.invert = true;
    let inverted = render_now(&engine, inverted_job).expect("render");
    assert_eq!(pixel(&inverted, 0, 0), [0, 0, 0, 255]);
    // Black text on white: each grey turns one grey, darker ones lighter.
    let mut turned = std::collections::BTreeMap::new();
    for (a, b) in plain.rgba.chunks_exact(4).zip(inverted.rgba.chunks_exact(4)) {
        assert!(a[0] == a[1] && a[1] == a[2] && b[0] == b[1] && b[1] == b[2] && b[3] == 255);
        assert_eq!(*turned.entry(a[0]).or_insert(b[0]), b[0]);
    }
    let order: Vec<u8> = turned.values().copied().collect();
    assert!(order.windows(2).all(|pair| pair[0] >= pair[1]), "{turned:?}");
    assert_eq!(turned.get(&255), Some(&0));
}

#[test]
fn bad_pages_and_widths_are_errors() {
    let engine = Engine::with_workers(2);
    let doc = open(&engine, &fixture("bad-pages"));
    let out_of_range = Error::PageOutOfRange { page: 4, pages: 3 };
    assert_eq!(engine.text(doc, 4), Err(out_of_range.clone()));
    assert!(engine.text(doc, 0).is_err());
    assert_eq!(render_now(&engine, job(doc, 4, 100, Priority::Visible)), Err(out_of_range));
    assert_eq!(render_now(&engine, job(doc, 1, 0, Priority::Visible)), Err(Error::EmptyRender));
    assert_eq!(engine.text(DocId(u64::MAX), 1), Err(Error::NotOpen(DocId(u64::MAX))));
}

#[test]
fn a_corrupt_or_missing_file_is_an_error() {
    let engine = Engine::with_workers(2);
    let dir = scratch("corrupt");
    let garbage = dir.join("garbage.pdf");
    std::fs::write(&garbage, b"%PDF-1.4\nthis is not a document\x00\xff").expect("write");
    assert!(engine.open(&garbage, None).is_err());
    let truncated = dir.join("truncated.pdf");
    std::fs::write(&truncated, &pdf_bytes()[..200]).expect("write");
    if let Ok(info) = engine.open(&truncated, None) {
        let _ = engine.text(info.id, 1);
        let _ = render_now(&engine, job(info.id, 1, 50, Priority::Visible));
    }
    assert!(engine.open(&dir.join("missing.pdf"), None).is_err());
}

#[test]
fn an_encrypted_file_needs_its_password() {
    let path = fixture("password");
    let locked = path.with_file_name("locked.pdf");
    let pdf = mupdf::pdf::PdfDocument::open(path.to_str().expect("utf-8")).expect("open");
    let mut options = mupdf::pdf::PdfWriteOptions::default();
    options
        .set_encryption(mupdf::pdf::Encryption::Aes128)
        .set_user_password("secret")
        .set_owner_password("owner");
    pdf.save_with_options(locked.to_str().expect("utf-8"), options).expect("save");
    let engine = Engine::with_workers(2);
    assert_eq!(engine.open(&locked, None), Err(Error::NeedsPassword));
    assert_eq!(engine.open(&locked, Some("wrong")), Err(Error::NeedsPassword));
    let doc = engine.open(&locked, Some("secret")).expect("open").id;
    // Another worker opens its own handle with the same password.
    let texts: Vec<_> = (0..4).map(|_| engine.text(doc, 2)).collect();
    assert!(texts.iter().all(|text| text.as_ref().is_ok_and(|t| t.contains("Target"))));
}

/// One worker, held busy by a render whose callback waits for `release`.
struct Held {
    engine: Engine,
    doc: DocId,
    release: Sender<()>,
}

fn held(name: &str) -> Held {
    let engine = Engine::with_workers(1);
    let doc = open(&engine, &fixture(name));
    let (started, has_started) = channel();
    let (release, released): (Sender<()>, Receiver<()>) = channel();
    let gate = job(doc, 1, 10, Priority::Visible);
    engine.render(
        gate,
        Box::new(move |_| {
            started.send(()).expect("started");
            let _ = released.recv_timeout(WAIT);
        }),
    );
    has_started.recv_timeout(WAIT).expect("the gate runs");
    Held { engine, doc, release }
}

fn record(engine: &Engine, job: RenderJob, log: &Arc<Mutex<Vec<String>>>, name: &str) -> JobHandle {
    let log = Arc::clone(log);
    let name = name.to_owned();
    engine.render(job, Box::new(move |_| log.lock().expect("log").push(name)))
}

/// Queues a last Background job and waits for it: every job before it ran.
fn drain(engine: &Engine, doc: DocId) {
    let (sender, receiver) = channel();
    let last = job(doc, 1, 10, Priority::Background);
    engine.render(last, Box::new(move |_| sender.send(()).expect("drained")));
    receiver.recv_timeout(WAIT).expect("the queue drains");
}

#[test]
fn visible_jobs_overtake_queued_background_jobs() {
    let Held { engine, doc, release } = held("priority");
    let log = Arc::new(Mutex::new(Vec::new()));
    for name in ["bg0", "bg1"] {
        record(&engine, job(doc, 2, 10, Priority::Background), &log, name);
    }
    record(&engine, job(doc, 2, 10, Priority::Ahead), &log, "ahead");
    record(&engine, job(doc, 3, 10, Priority::Visible), &log, "visible");
    let cancelled = record(&engine, job(doc, 2, 10, Priority::Visible), &log, "cancelled");
    cancelled.cancel();
    release.send(()).expect("release");
    drain(&engine, doc);
    assert_eq!(*log.lock().expect("log"), ["visible", "ahead", "bg0", "bg1"]);
}

#[test]
fn close_drops_pending_jobs_and_forgets_the_document() {
    let Held { engine, doc, release } = held("close");
    let log = Arc::new(Mutex::new(Vec::new()));
    record(&engine, job(doc, 1, 10, Priority::Background), &log, "never");
    engine.close(doc);
    release.send(()).expect("release");
    let other = open(&engine, &fixture("close-other"));
    drain(&engine, other);
    assert!(log.lock().expect("log").is_empty());
    assert_eq!(engine.text(doc, 1), Err(Error::NotOpen(doc)));
    assert_eq!(engine.page_sizes(doc).map(drop), Err(Error::NotOpen(doc)));
}

#[test]
fn the_global_engine_renders_pages() {
    let engine = Engine::global();
    let doc = open(engine, &fixture("global"));
    let receivers: Vec<_> = (1..=3)
        .map(|page| {
            let (sender, receiver) = channel();
            engine.render(
                job(doc, page, 120, Priority::Ahead),
                Box::new(move |result| sender.send(result.map(|p| p.height)).expect("send")),
            );
            receiver
        })
        .collect();
    let heights: Vec<_> = receivers
        .iter()
        .map(|receiver| receiver.recv_timeout(WAIT).expect("callback").expect("render"))
        .collect();
    assert_eq!(heights, [155, 155, 160]);
    engine.close(doc);
}

/// Leases and drops a document of its own `count` times over.
fn churn(engine: &Engine, name: &str, count: usize) -> DocId {
    let mut last = None;
    for index in 0..count {
        let lease = engine.lease(&fixture(&format!("{name}-{index}")), None).expect("lease");
        last = Some(lease.info().id);
    }
    last.expect("at least one lease")
}

#[test]
fn a_released_lease_stays_warm_until_many_others_follow_it() {
    let engine = Engine::with_workers(2);
    let path = fixture("lease-warm");
    let first = engine.lease(&path, None).expect("lease").info().id;
    let again = engine.lease(&path, None).expect("lease again");
    assert_eq!(again.info().id, first);
    assert_eq!(again.info().pages, 3);
    drop(again);
    let latest = churn(&engine, "lease-churn", 20);
    assert_eq!(engine.text(first, 1), Err(Error::NotOpen(first)));
    assert!(engine.text(latest, 1).expect("the latest stays open").contains("Hello"));
    let reopened = engine.lease(&path, None).expect("lease after eviction");
    assert_ne!(reopened.info().id, first);
}

#[test]
fn a_held_lease_and_a_viewer_open_outlive_any_number_of_released_ones() {
    let engine = Engine::with_workers(2);
    let path = fixture("lease-viewed");
    let viewed = engine.open(&path, None).expect("open").id;
    let held = engine.lease(&fixture("lease-held"), None).expect("lease");
    let asked = engine.lease(&path, None).expect("lease the viewed one");
    assert_eq!(asked.info().id, viewed);
    drop(asked);
    churn(&engine, "lease-pressure", 20);
    assert!(engine.text(viewed, 1).expect("viewed stays open").contains("Hello"));
    assert!(engine.text(held.info().id, 1).expect("held stays open").contains("Hello"));
}

#[test]
fn a_file_rewritten_in_place_leases_afresh() {
    let engine = Engine::with_workers(1);
    let path = fixture("lease-rewritten");
    let before = engine.lease(&path, None).expect("lease").info().id;
    let mut bytes = pdf_bytes();
    bytes.extend_from_slice(b"% rewritten\n");
    std::fs::write(&path, bytes).expect("rewrite");
    assert_ne!(engine.lease(&path, None).expect("lease again").info().id, before);
}

#[test]
fn search_pages_answers_each_page_and_a_cancel_withdraws_the_rest() {
    let Held { engine, doc, release } = held("search-pages");
    let (sender, receiver) = channel();
    let cancelled = engine.search_pages(doc, &[1, 2, 3], "world", move |page, _| {
        sender.send(page).expect("send");
    });
    cancelled.cancel();
    let (sender, found) = channel();
    engine.search_pages(doc, &[1, 2, 3], "world", move |page, hits| {
        sender.send((page, hits.expect("search").len())).expect("send");
    });
    release.send(()).expect("release");
    let mut pages: Vec<_> = (0..3).map(|_| found.recv_timeout(WAIT).expect("a page")).collect();
    pages.sort_unstable();
    assert_eq!(pages, [(1, 1), (2, 0), (3, 0)]);
    drain(&engine, doc);
    assert!(receiver.try_recv().is_err());
}
