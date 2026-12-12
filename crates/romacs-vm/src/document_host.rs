//! The document engine as the VM asks it: questions about a document (its
//! pages' text, outline, labels, search) answered by the embedder
//! (crates/romacs-vm-gui/src/documents.rs), which owns the engine. The
//! engine is the process's, shared by every VM in it, so the host is too:
//! set once at startup. Showing a document is the display's
//! (`DisplayHost::create_document`).
//!
//! A question, its document's open included, runs on one of this module's
//! workers, never on the VM's thread: `start` queues it and hands back a
//! `Ticket` whose descriptor turns readable once the answer is in, which
//! `romacs-document-query` parks its turn on (prim/leaf/document.rs). At
//! most `WORKERS` questions run at once; the rest wait in order, and one
//! given up before it runs never does. An isolate worker, whose process
//! must hold no thread, asks in place instead (`query`).
use romacs_display_protocol::document::{DocumentAnswer, DocumentQuery};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Why [`DocumentHost::query`] did not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentHostError {
    /// The caller's quit predicate fired while waiting.
    Cancelled,
    /// The engine reported an error (missing file, wrong password, damaged PDF, timeout).
    Failed(String),
}

/// The embedder's document engine.
pub trait DocumentHost: Send + Sync {
    /// QUERY about the document in PATH, opened with PASSWORD if it needs one,
    /// polling CANCELLED during blocking waits. Called on a document worker,
    /// or in place on an isolate worker's thread.
    ///
    /// # Errors
    /// [`DocumentHostError::Cancelled`] when CANCELLED fired, or
    /// [`DocumentHostError::Failed`] for engine/document errors.
    fn query(
        &self,
        path: &str,
        password: Option<&str>,
        query: DocumentQuery,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<DocumentAnswer, DocumentHostError>;
}

// CELL(Plain): the embedder's engine, no Lisp value
static HOST: OnceLock<Box<dyn DocumentHost>> = OnceLock::new();

/// How many questions the workers answer at once. A search reads a batch
/// of pages on threads of its own, so few: a slow question leaves the
/// others workers to run on.
const WORKERS: usize = 4;

/// Make HOST the process's document engine; a second call is ignored.
pub fn set_document_host(host: Box<dyn DocumentHost>) {
    let _ = HOST.set(host);
}

fn host() -> Result<&'static dyn DocumentHost, DocumentHostError> {
    HOST.get().map(|host| &**host)
        .ok_or_else(|| DocumentHostError::Failed("Romacs was built without a document engine".to_owned()))
}

/// QUERY of the process's document engine about PATH, asked in place,
/// polling CANCELLED: an isolate worker's way.
///
/// # Errors
/// The engine's, cancellation, or that no engine is set (a VM embedded without one).
pub(crate) fn query(path: &str, password: Option<&str>, query: DocumentQuery, cancelled: &dyn Fn() -> bool)
                    -> Result<DocumentAnswer, DocumentHostError> {
    host()?.query(path, password, query, cancelled)
}

/// QUERY about PATH, queued for the process's workers, started on first use.
///
/// # Errors
/// No engine is set, or no descriptor or worker could be made.
pub(crate) fn start(path: String, password: Option<String>, query: DocumentQuery) -> Result<Ticket, DocumentHostError> {
    let host = host()?;
    // CELL(Plain): the workers, no Lisp value
    static POOL: OnceLock<Option<Pool>> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(host, WORKERS)).as_ref()
        .ok_or_else(|| DocumentHostError::Failed("No document worker could start".to_owned()))?
        .start(path, password, query)
}

/// A VM's questions in flight, by id: a parked continuation keeps only the
/// id (prim/leaf/document.rs), its every exit retires it, and the VM's
/// drop, with turns still parked, gives the rest up.
#[derive(Default)]
pub(crate) struct Waits {
    tickets: std::collections::BTreeMap<u64, Ticket>,
    next: u64,
}

impl Waits {
    /// TICKET kept while its turn waits: its id.
    pub(crate) fn keep(&mut self, ticket: Ticket) -> u64 {
        self.next += 1;
        self.tickets.insert(self.next, ticket);
        self.next
    }

    /// Question ID's descriptor, while it is kept.
    pub(crate) fn fd(&self, id: u64) -> Option<RawFd> {
        self.tickets.get(&id).map(Ticket::fd)
    }

    /// Question ID's answer once it is in, its ticket then retired.
    pub(crate) fn answer(&mut self, id: u64) -> Option<Answer> {
        let answer = self.tickets.get(&id)?.take()?;
        self.tickets.remove(&id);
        Some(answer)
    }

    /// Give question ID up: its ticket retired, its worker told.
    pub(crate) fn give_up(&mut self, id: u64) {
        self.tickets.remove(&id);
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.tickets.is_empty()
    }
}

/// A question's answer as its worker leaves it.
pub(crate) type Answer = Result<DocumentAnswer, DocumentHostError>;

/// A question in flight, shared by its asker and its worker.
struct Job {
    /// Its asker gave it up: a worker skips it, or stops it at its next poll.
    cancelled: AtomicBool,
    // CELL(Plain): the worker's answer, plain data
    answer: Mutex<Option<Answer>>,
    /// An eventfd, written once the answer is in.
    ready: std::fs::File,
}

/// A question for a worker.
struct Ask {
    path: String,
    password: Option<String>,
    query: DocumentQuery,
    job: Arc<Job>,
}

/// A question in flight, as its asker holds it: its descriptor to wait on
/// and its answer to take. Dropping it gives the question up.
pub(crate) struct Ticket {
    job: Arc<Job>,
}

impl Ticket {
    /// Readable once the answer is in.
    pub(crate) fn fd(&self) -> RawFd {
        self.job.ready.as_raw_fd()
    }

    /// The answer, once its worker has left it.
    pub(crate) fn take(&self) -> Option<Answer> {
        self.job.answer.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.job.cancelled.store(true, Ordering::Release);
    }
}

/// `WORKERS` threads answering with HOST, the questions in order
/// (`spawn_fifo`); their signals blocked, so the main thread takes them.
struct Pool {
    threads: rayon::ThreadPool,
    host: &'static dyn DocumentHost,
}

impl Pool {
    /// N workers answering with HOST, or None when they could not start.
    fn new(host: &'static dyn DocumentHost, n: usize) -> Option<Pool> {
        let built = crate::host::with_signals_blocked(|| {
            rayon::ThreadPoolBuilder::new().num_threads(n).thread_name(|i| format!("romacs-document-{i}")).build()
        });
        built.ok().map(|threads| Pool { threads, host })
    }

    fn start(&self, path: String, password: Option<String>, query: DocumentQuery) -> Result<Ticket, DocumentHostError> {
        let failed = |e: std::io::Error| DocumentHostError::Failed(format!("Document query: {e}"));
        // HOST(via eventfd): the descriptor a parked turn waits on
        let ready = std::fs::File::from(crate::host::eventfd().map_err(failed)?);
        let job = Arc::new(Job { cancelled: AtomicBool::new(false), answer: Mutex::new(None), ready });
        let ask = Ask { path, password, query, job: Arc::clone(&job) };
        let host = self.host;
        self.threads.spawn_fifo(move || answer(host, ask));
        Ok(Ticket { job })
    }
}

/// ASK answered, unless given up first: its answer left, then its
/// descriptor made readable. A panic in the engine answers as a failure.
fn answer(host: &dyn DocumentHost, ask: Ask) {
    let Ask { path, password, query, job } = ask;
    let cancelled = || job.cancelled.load(Ordering::Acquire);
    if cancelled() { return; }
    let asked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host.query(&path, password.as_deref(), query, &cancelled)));
    let answer = asked.unwrap_or_else(|_| Err(DocumentHostError::Failed("The document engine failed".to_owned())));
    *job.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
    let _ = std::io::Write::write(&mut &job.ready, &1u64.to_ne_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::Condvar;
    use std::time::Duration;

    /// A host whose questions wait until released or given up, counting
    /// how many run at once and which ran.
    #[derive(Default)]
    struct Gated {
        // CELL(Plain): test state
        state: Mutex<GateState>,
        changed: Condvar,
    }

    #[derive(Default)]
    struct GateState {
        released: BTreeSet<String>,
        ran: Vec<String>,
        running: usize,
        most: usize,
    }

    impl Gated {
        fn release(&self, path: &str) {
            self.state.lock().unwrap().released.insert(path.to_owned());
            self.changed.notify_all();
        }

        /// Wait until F holds of the state.
        fn until(&self, f: impl Fn(&GateState) -> bool) {
            let state = self.state.lock().unwrap();
            let (_state, timeout) = self.changed.wait_timeout_while(state, Duration::from_secs(10), |s| !f(s)).unwrap();
            assert!(!timeout.timed_out(), "the workers never got there");
        }
    }

    impl DocumentHost for Gated {
        fn query(&self, path: &str, _: Option<&str>, _: DocumentQuery, cancelled: &dyn Fn() -> bool) -> Answer {
            let mut state = self.state.lock().unwrap();
            state.ran.push(path.to_owned());
            state.running += 1;
            state.most = state.most.max(state.running);
            self.changed.notify_all();
            while !state.released.contains(path) && !cancelled() {
                state = self.changed.wait_timeout(state, Duration::from_millis(5)).unwrap().0;
            }
            state.running -= 1;
            self.changed.notify_all();
            if cancelled() { Err(DocumentHostError::Cancelled) } else { Ok(DocumentAnswer::Text(path.to_owned())) }
        }
    }

    fn gated() -> &'static Gated {
        Box::leak(Box::default())
    }

    fn wait_answer(ticket: &Ticket) -> Answer {
        let revents = crate::subprocess::poll(&[(ticket.fd(), libc::POLLIN)], Some(Duration::from_secs(10))).unwrap();
        assert_ne!(revents[0], 0, "the descriptor turned readable");
        ticket.take().expect("the answer is in once the descriptor is readable")
    }

    #[test]
    fn at_most_the_pool_s_workers_answer_at_once() {
        let host = gated();
        let pool = Pool::new(host, 2).unwrap();
        let tickets: Vec<Ticket> = ["a", "b", "c"].iter().map(|p| pool.start((*p).into(), None, DocumentQuery::Info).unwrap()).collect();
        host.until(|s| s.running == 2);
        assert_eq!(host.state.lock().unwrap().ran.len(), 2, "the third waits for a worker");
        for path in ["a", "b", "c"] { host.release(path); }
        for (ticket, path) in tickets.iter().zip(["a", "b", "c"]) {
            assert_eq!(wait_answer(ticket), Ok(DocumentAnswer::Text(path.into())));
        }
        assert_eq!(host.state.lock().unwrap().most, 2);
    }

    #[test]
    fn a_question_given_up_stops_and_one_given_up_queued_never_runs() {
        let host = gated();
        let pool = Pool::new(host, 1).unwrap();
        let first = pool.start("first".into(), None, DocumentQuery::Info).unwrap();
        host.until(|s| s.running == 1);
        let queued = pool.start("queued".into(), None, DocumentQuery::Info).unwrap();
        let last = pool.start("last".into(), None, DocumentQuery::Info).unwrap();
        drop(queued);
        drop(first);
        host.release("last");
        assert_eq!(wait_answer(&last), Ok(DocumentAnswer::Text("last".into())));
        assert_eq!(host.state.lock().unwrap().ran, ["first", "last"], "the first stopped at its poll, the queued one never ran");
    }

    struct Panics;
    impl DocumentHost for Panics {
        fn query(&self, _: &str, _: Option<&str>, _: DocumentQuery, _: &dyn Fn() -> bool) -> Answer {
            panic!("engine bug")
        }
    }

    #[test]
    fn a_panic_in_the_engine_answers_as_a_failure() {
        let pool = Pool::new(&Panics, 1).unwrap();
        let ticket = pool.start("x".into(), None, DocumentQuery::Info).unwrap();
        assert!(matches!(wait_answer(&ticket), Err(DocumentHostError::Failed(_))));
        let again = pool.start("y".into(), None, DocumentQuery::Info).unwrap();
        assert!(matches!(wait_answer(&again), Err(DocumentHostError::Failed(_))), "the worker lives on");
    }

    /// The process's engine for the Lisp-level tests: `wait` waits until
    /// given up, `fail` fails, any other answers at once.
    struct Lisp;
    impl DocumentHost for Lisp {
        fn query(&self, path: &str, _: Option<&str>, _: DocumentQuery, cancelled: &dyn Fn() -> bool) -> Answer {
            match path {
                "fail" => Err(DocumentHostError::Failed("Broken".into())),
                "wait" => {
                    while !cancelled() { std::thread::sleep(Duration::from_millis(1)); }
                    Err(DocumentHostError::Cancelled)
                }
                _ => Ok(DocumentAnswer::Info { pages: 1, title: None }),
            }
        }
    }

    fn lisp_vm() -> crate::Vm {
        set_document_host(Box::new(Lisp));
        let mut vm = crate::Vm::new();
        vm.share_quit_signal(Arc::new(crate::QuitSignal::new()));
        vm.enter_busy();
        vm
    }

    fn resumed(vm: &mut crate::Vm, id: romacs_core::TurnId, mut step: romacs_core::Step) {
        while let romacs_core::Step::Waiting(romacs_core::Wait::Poll { fds, .. }) = &step {
            let woke = crate::subprocess::poll(fds, Some(Duration::from_secs(10))).unwrap();
            step = vm.resume_turn(id, romacs_core::Woke::Polled(woke)).unwrap();
        }
        assert_eq!(step, romacs_core::Step::Done);
    }

    /// Every way a parked question's wait ends retires its ticket.
    #[test]
    fn each_end_of_a_wait_retires_its_ticket() {
        let mut vm = lisp_vm();
        for (n, form) in [r#"(romacs-document-query "ok" nil '(info))"#, r#"(condition-case nil (romacs-document-query "fail" nil '(info)) (error nil))"#].into_iter().enumerate() {
            let id = romacs_core::TurnId(n as u64 + 1);
            let step = vm.run_turn(id, form).unwrap();
            resumed(&mut vm, id, step);
            assert!(vm.owner_turns.documents.is_empty(), "{form}");
        }
        let id = romacs_core::TurnId(9);
        let step = vm.run_turn(id, r#"(condition-case nil (romacs-document-query "wait" nil '(info)) (quit nil))"#).unwrap();
        assert!(matches!(step, romacs_core::Step::Waiting(_)), "{step:?}");
        assert!(!vm.owner_turns.documents.is_empty(), "kept while it waits");
        assert_eq!(vm.resume_turn(id, romacs_core::Woke::Quit).unwrap(), romacs_core::Step::Done);
        assert!(vm.owner_turns.documents.is_empty(), "a quit retires it");
    }
}
