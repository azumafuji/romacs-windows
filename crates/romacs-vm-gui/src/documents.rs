//! The document engine (crates/romacs-documents) as the VM asks it
//! (`romacs-document-query`): each question, its open included, answered
//! on a document worker of the VM's (romacs-vm's `document_host.rs`) while
//! the asking turn is parked. Showing a document is the render thread's
//! (romacs-display-runtime's `render_thread/documents.rs`).
use romacs_display_protocol::document::{DocumentAnswer, DocumentQuery, LinkTarget, PageRect};
use romacs_documents::{DocId, Engine, Target};
use romacs_vm::DocumentHostError;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

/// The process's engine, as the VM's document host.
pub struct Host;

/// Pages a search reads at once, on as many engine threads.
const SEARCH_BATCH: u32 = 16;
/// Poll interval while waiting on parallel search workers.
const SEARCH_POLL: Duration = Duration::from_millis(25);
/// Poll interval while waiting on a synchronous page render.
const PICTURE_POLL: Duration = Duration::from_millis(25);
/// Maximum polls before declaring a synchronous page render stuck (~30 s).
const PICTURE_MAX_POLLS: u32 = 1_200;
/// The longest edge of a picture, whole page or crop, in pixels.
const PICTURE_MAX_EDGE: u32 = 8192;

type SearchPageResult = (u32, Result<Vec<Vec<PageRect>>, romacs_documents::Error>);
type SearchBatchItem = (usize, SearchPageResult);

impl romacs_vm::DocumentHost for Host {
    fn query(
        &self,
        path: &str,
        password: Option<&str>,
        query: DocumentQuery,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<DocumentAnswer, DocumentHostError> {
        let engine = Engine::global();
        let info = engine
            .open(Path::new(path), password)
            .map_err(|e| DocumentHostError::Failed(e.to_string()))?;
        answer(engine, info.id, info.pages, info.title, query, cancelled)
    }
}

fn answer(
    engine: &'static Engine,
    id: DocId,
    pages: u32,
    title: Option<String>,
    query: DocumentQuery,
    cancelled: &dyn Fn() -> bool,
) -> Result<DocumentAnswer, DocumentHostError> {
    let text = |e: romacs_documents::Error| DocumentHostError::Failed(e.to_string());
    Ok(match query {
        DocumentQuery::Info => DocumentAnswer::Info { pages, title },
        DocumentQuery::Labels => DocumentAnswer::Labels(engine.labels(id).map_err(text)?),
        DocumentQuery::Outline => DocumentAnswer::Outline(
            engine
                .outline(id)
                .map_err(text)?
                .into_iter()
                .map(|h| (h.level, h.title, h.page))
                .collect(),
        ),
        DocumentQuery::Text { page } => DocumentAnswer::Text(engine.text(id, page).map_err(text)?),
        DocumentQuery::Links { page } => DocumentAnswer::Links(
            engine
                .links(id, page)
                .map_err(text)?
                .into_iter()
                .map(|l| (l.rect, target(l.target)))
                .collect(),
        ),
        DocumentQuery::Search { first, last, text: needle } => {
            DocumentAnswer::Hits(search(engine, id, first.max(1)..=last.min(pages), &needle, cancelled)?)
        }
        DocumentQuery::Select { page, from, to } => {
            let selection = engine.select(id, page, from, to).map_err(text)?;
            DocumentAnswer::Selection { text: selection.text, rects: selection.rects }
        }
        DocumentQuery::Picture { page, width, file, rect } => {
            let shot = Shot { page, width, rect };
            let (width, height, area) = picture(engine, id, shot, &file, cancelled)?;
            DocumentAnswer::Picture { width, height, area }
        }
        DocumentQuery::Words { page, rect } => words(engine.words(id, page).map_err(text)?, rect),
    })
}

/// A page's words centred in RECT, and the same joined into lines.
fn words(words: Vec<romacs_documents::Word>, rect: Option<PageRect>) -> DocumentAnswer {
    let words = romacs_documents::within(words, rect);
    let pairs = |words: Vec<romacs_documents::Word>| words.into_iter().map(|w| (w.text, w.rect)).collect();
    let lines = romacs_documents::lines(&words);
    DocumentAnswer::Words { words: pairs(words), lines: pairs(lines) }
}

pub fn target(target: Target) -> LinkTarget {
    match target {
        Target::Page { page, y } => LinkTarget::Page { page, y },
        Target::Uri(uri) => LinkTarget::Uri(uri),
    }
}

/// Where TEXT is on PAGES, read `SEARCH_BATCH` pages at a time in parallel.
fn search(
    engine: &'static Engine,
    id: DocId,
    pages: std::ops::RangeInclusive<u32>,
    text: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<(u32, Vec<PageRect>)>, DocumentHostError> {
    let pages: Vec<u32> = pages.collect();
    let needle = Arc::<str>::from(text);
    let mut hits = Vec::new();
    for batch in pages.chunks(SEARCH_BATCH as usize) {
        if cancelled() {
            return Err(DocumentHostError::Cancelled);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        for (idx, &page) in batch.iter().enumerate() {
            let tx = tx.clone();
            let needle = Arc::clone(&needle);
            std::thread::spawn(move || {
                let _ = tx.send((idx, (page, engine.search(id, page, &needle))));
            });
        }
        drop(tx);
        for (page, found) in collect_batch_cancellable(&rx, batch.len(), cancelled, SEARCH_POLL)? {
            let found = found.map_err(|e| DocumentHostError::Failed(e.to_string()))?;
            hits.extend(found.into_iter().map(|rects| (page, rects)));
        }
    }
    Ok(hits)
}

fn collect_batch_cancellable(
    receiver: &std::sync::mpsc::Receiver<SearchBatchItem>,
    expected: usize,
    cancelled: &dyn Fn() -> bool,
    poll: Duration,
) -> Result<Vec<SearchPageResult>, DocumentHostError> {
    let mut ordered: Vec<Option<SearchPageResult>> = (0..expected).map(|_| None).collect();
    let mut done = 0usize;
    while done < expected {
        if cancelled() {
            return Err(DocumentHostError::Cancelled);
        }
        match receiver.recv_timeout(poll) {
            Ok((idx, result)) => {
                if let Some(slot) = ordered.get_mut(idx) {
                    *slot = Some(result);
                }
                done += 1;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(DocumentHostError::Failed("search thread panicked".to_owned()));
            }
        }
    }
    Ok(ordered
        .into_iter()
        .map(|slot| {
            slot.unwrap_or_else(|| {
                (0, Err(romacs_documents::Error::MuPdf("search thread panicked".into())))
            })
        })
        .collect())
}

/// What a picture shows: PAGE, or RECT of it, WIDTH pixels wide.
#[derive(Clone, Copy)]
struct Shot {
    page: u32,
    width: u32,
    rect: Option<PageRect>,
}

/// Render SHOT into the PNG FILE, both edges within `PICTURE_MAX_EDGE`:
/// its size and the area of the page it shows.
fn picture(
    engine: &Engine,
    id: DocId,
    shot: Shot,
    file: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<(u32, u32, PageRect), DocumentHostError> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let job = romacs_documents::RenderJob {
        doc: id,
        page: shot.page,
        width: shot.width.clamp(16, PICTURE_MAX_EDGE),
        rect: shot.rect,
        invert: false,
        priority: romacs_documents::Priority::Visible,
    };
    let send = Box::new(move |pixels| { let _ = sender.send(pixels); });
    let handle = engine.render_with_limit(job, Some(PICTURE_MAX_EDGE), send);
    let pixels = recv_cancellable(&receiver, &|| handle.cancel(), cancelled, PICTURE_POLL, PICTURE_MAX_POLLS)?;
    if cancelled() { return Err(DocumentHostError::Cancelled); }
    write_png(&pixels, file).map_err(DocumentHostError::Failed)?;
    Ok((pixels.width, pixels.height, pixels.area))
}

fn recv_cancellable(
    receiver: &std::sync::mpsc::Receiver<Result<romacs_documents::Pixels, romacs_documents::Error>>,
    cancel_job: &dyn Fn(),
    cancelled: &dyn Fn() -> bool,
    poll: Duration,
    max_polls: u32,
) -> Result<romacs_documents::Pixels, DocumentHostError> {
    let mut polls = 0u32;
    loop {
        if cancelled() {
            cancel_job();
            return Err(DocumentHostError::Cancelled);
        }
        match receiver.recv_timeout(poll) {
            Ok(Ok(pixels)) => return Ok(pixels),
            Ok(Err(err)) => return Err(DocumentHostError::Failed(err.to_string())),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(DocumentHostError::Failed("the engine stopped".to_owned()));
            }
            Err(RecvTimeoutError::Timeout) => {
                polls += 1;
                if polls >= max_polls {
                    cancel_job();
                    return Err(DocumentHostError::Failed(
                        "document page render timed out".to_owned(),
                    ));
                }
            }
        }
    }
}

fn write_png(pixels: &romacs_documents::Pixels, file: &Path) -> Result<(), String> {
    let out = std::fs::File::create(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(out), pixels.width, pixels.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().and_then(|mut writer| writer.write_image_data(&pixels.rgba)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn picture_wait_aborts_on_cancel_and_cancels_render_job() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let job_cancelled = AtomicBool::new(false);
        let quit_flag = AtomicBool::new(false);
        std::thread::scope(|s| {
            let flag = &quit_flag;
            let job_c = &job_cancelled;
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                flag.store(true, Ordering::Release);
            });
            let res = recv_cancellable(
                &rx,
                &|| job_c.store(true, Ordering::Release),
                &|| flag.load(Ordering::Acquire),
                Duration::from_millis(5),
                200,
            );
            assert!(matches!(res, Err(DocumentHostError::Cancelled)));
        });
        assert!(job_cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn picture_wait_times_out_and_cancels_render_job() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let job_cancelled = AtomicBool::new(false);
        let res = recv_cancellable(
            &rx,
            &|| job_cancelled.store(true, Ordering::Release),
            &|| false,
            Duration::from_millis(2),
            3,
        );
        assert!(matches!(res, Err(DocumentHostError::Failed(ref msg)) if msg.contains("timed out")));
        assert!(job_cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn picture_wait_returns_pixels_when_engine_completes() {
        let (tx, rx) = std::sync::mpsc::channel();
        let job_cancelled = AtomicBool::new(false);
        tx.send(Ok(romacs_documents::Pixels { width: 2, height: 1, rgba: vec![0; 8], area: [0.0; 4] })).unwrap();
        let pixels = recv_cancellable(
            &rx,
            &|| job_cancelled.store(true, Ordering::Release),
            &|| false,
            Duration::from_millis(5),
            10,
        )
        .unwrap();
        assert_eq!((pixels.width, pixels.height), (2, 1));
        assert!(!job_cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn search_batch_aborts_on_cancel_without_waiting_for_workers() {
        let (_tx, rx) = std::sync::mpsc::channel::<SearchBatchItem>();
        let quit_flag = AtomicBool::new(false);
        std::thread::scope(|s| {
            let flag = &quit_flag;
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                flag.store(true, Ordering::Release);
            });
            let res = collect_batch_cancellable(
                &rx,
                4,
                &|| flag.load(Ordering::Acquire),
                Duration::from_millis(5),
            );
            assert!(matches!(res, Err(DocumentHostError::Cancelled)));
        });
    }

    #[test]
    fn search_batch_preserves_order_and_reports_panicked_worker() {
        let (tx, rx) = std::sync::mpsc::channel::<SearchBatchItem>();
        tx.send((1, (20, Ok(vec![])))).unwrap();
        tx.send((0, (10, Ok(vec![])))).unwrap();
        let ordered =
            collect_batch_cancellable(&rx, 2, &|| false, Duration::from_millis(5)).unwrap();
        assert_eq!(ordered.len(), 2);
        assert_eq!(ordered[0].0, 10);
        assert_eq!(ordered[1].0, 20);

        let (tx2, rx2) = std::sync::mpsc::channel::<SearchBatchItem>();
        tx2.send((0, (10, Ok(vec![])))).unwrap();
        drop(tx2);
        let err = collect_batch_cancellable(&rx2, 2, &|| false, Duration::from_millis(5));
        assert!(matches!(err, Err(DocumentHostError::Failed(ref msg)) if msg.contains("panicked")));
    }
}
