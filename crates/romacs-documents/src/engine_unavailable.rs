//! The engine where `MuPDF` is not built (Windows, for now): the same API as
//! `engine.rs`, every operation refused with [`Error::Unavailable`].
//!
//! Nothing here pretends to have a document. `open` fails, so no [`DocId`]
//! is ever handed out, and a query or render naming one is refused the same
//! way. A render's callback still runs on a thread of its own, never on the
//! caller's, as the real engine's runs on a worker: a caller that holds a lock
//! its callback takes keeps working.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crate::{DocId, DocInfo, Error, Heading, Link, Pixels, Rect, RenderJob, Selection, Word};

/// The document engine: here, a handle that refuses every operation.
#[derive(Clone, Default)]
pub struct Engine(());

/// A document held open by [`Engine::lease`] until this drops.
pub struct Lease {
    info: DocInfo,
}

impl Lease {
    /// What the open learnt of the document.
    #[must_use]
    pub fn info(&self) -> &DocInfo {
        &self.info
    }
}

/// A queued render or search, which [`JobHandle::cancel`] withdraws.
#[derive(Clone, Debug)]
pub struct JobHandle(Arc<AtomicBool>);

impl JobHandle {
    /// Withdraws the job: a cancelled job never calls back.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}

#[expect(
    clippy::missing_errors_doc,
    reason = "every operation fails with `Error::Unavailable`: this build has no document engine"
)]
impl Engine {
    /// The process's engine.
    pub fn global() -> &'static Engine {
        static GLOBAL: OnceLock<Engine> = OnceLock::new();
        GLOBAL.get_or_init(Engine::default)
    }

    /// An engine of its own; the worker count is not used.
    #[must_use]
    pub fn with_workers(_workers: usize) -> Engine {
        Engine(())
    }

    /// Refused: no document can be opened in this build.
    pub fn open(&self, _path: &Path, _password: Option<&str>) -> Result<DocInfo, Error> {
        Err(Error::Unavailable)
    }

    /// Refused: no document can be leased in this build.
    pub fn lease(&self, _path: &Path, _password: Option<&str>) -> Result<Lease, Error> {
        Err(Error::Unavailable)
    }

    /// Nothing to close: no document was ever opened.
    pub fn close(&self, _id: DocId) {}

    pub fn page_sizes(&self, _id: DocId) -> Result<Arc<Vec<(f32, f32)>>, Error> {
        Err(Error::Unavailable)
    }

    pub fn label(&self, _id: DocId, _page: u32) -> Result<Option<String>, Error> {
        Err(Error::Unavailable)
    }

    pub fn labels(&self, _id: DocId) -> Result<Vec<Option<String>>, Error> {
        Err(Error::Unavailable)
    }

    pub fn text(&self, _id: DocId, _page: u32) -> Result<String, Error> {
        Err(Error::Unavailable)
    }

    pub fn words(&self, _id: DocId, _page: u32) -> Result<Vec<Word>, Error> {
        Err(Error::Unavailable)
    }

    pub fn links(&self, _id: DocId, _page: u32) -> Result<Vec<Link>, Error> {
        Err(Error::Unavailable)
    }

    pub fn outline(&self, _id: DocId) -> Result<Vec<Heading>, Error> {
        Err(Error::Unavailable)
    }

    pub fn search(&self, _id: DocId, _page: u32, _needle: &str) -> Result<Vec<Vec<Rect>>, Error> {
        Err(Error::Unavailable)
    }

    /// Refused: `done` is called with [`Error::Unavailable`] for each page on
    /// a thread of its own, unless the search is cancelled first.
    pub fn search_pages(
        &self,
        _id: DocId,
        pages: &[u32],
        _needle: &str,
        done: impl Fn(u32, Result<Vec<Vec<Rect>>, Error>) + Send + Sync + 'static,
    ) -> JobHandle {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let pages = pages.to_vec();
        std::thread::spawn(move || {
            for page in pages {
                if flag.load(Ordering::Acquire) {
                    break;
                }
                done(page, Err(Error::Unavailable));
            }
        });
        JobHandle(cancelled)
    }

    pub fn select(&self, _id: DocId, _page: u32, _from: (f32, f32), _to: (f32, f32)) -> Result<Selection, Error> {
        Err(Error::Unavailable)
    }

    /// Refused: `done` is called with [`Error::Unavailable`] on a thread of
    /// its own, unless the job is cancelled first.
    #[expect(clippy::must_use_candidate, reason = "a caller may queue a render it never cancels")]
    pub fn render(&self, job: RenderJob, done: Box<dyn FnOnce(Result<Pixels, Error>) + Send>) -> JobHandle {
        self.render_with_limit(job, None, done)
    }

    /// Refused, as [`Engine::render`].
    #[expect(clippy::must_use_candidate, reason = "a caller may queue a render it never cancels")]
    pub fn render_with_limit(
        &self,
        _job: RenderJob,
        _max_edge: Option<u32>,
        done: Box<dyn FnOnce(Result<Pixels, Error>) + Send>,
    ) -> JobHandle {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            if !flag.load(Ordering::Acquire) {
                done(Err(Error::Unavailable));
            }
        });
        JobHandle(cancelled)
    }
}
