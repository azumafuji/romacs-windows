//! Work a turn hands to a worker thread while it parks (`Step::Park`,
//! `prim/leaf/job_wait.rs`). Each kind has its own `Pool`, so one kind's
//! queue never holds another's up. `start` hands back a `Ticket` whose
//! descriptor turns readable once the answer is in. Dropping the ticket
//! gives the job up: a queued one never runs, and a running one sees its
//! stop at its next poll.
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(windows)]
use crate::subprocess::endpoint::{Endpoint, Held};
use crate::subprocess::endpoint::WaitSource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// A job's stop: true once its asker gave it up.
pub(crate) type Stop<'a> = &'a (dyn Fn() -> bool + Sync);

/// A VM's jobs of one kind in flight, by id. A parked continuation keeps
/// only the id, its every exit retires it, and the VM's drop gives up any
/// still parked.
pub(crate) struct JobTickets<T> {
    // CELL(Generic)
    tickets: std::collections::BTreeMap<u64, Ticket<T>>,
    next: u64,
}

impl<T> Default for JobTickets<T> {
    fn default() -> Self {
        JobTickets { tickets: std::collections::BTreeMap::new(), next: 0 }
    }
}

impl<T> JobTickets<T> {
    /// TICKET kept while its turn waits: its id.
    pub(crate) fn keep(&mut self, ticket: Ticket<T>) -> u64 {
        self.next += 1;
        self.tickets.insert(self.next, ticket);
        self.next
    }

    /// Hand a waking turn its ticket back. Another park stores it anew.
    pub(crate) fn take(&mut self, id: u64) -> Option<Ticket<T>> {
        self.tickets.remove(&id)
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.tickets.is_empty()
    }
}

enum Progress<T> {
    #[cfg_attr(windows, expect(dead_code, reason = "worker jobs are Unix-only"))]
    Queued,
    Running,
    #[cfg_attr(windows, expect(dead_code, reason = "worker jobs are Unix-only"))]
    Ready(T),
}

/// A job in flight, shared by its asker and its worker.
struct WorkerJob<T> {
    /// Its asker gave it up: a worker skips it, or stops it at its next poll.
    cancelled: AtomicBool,
    /// The worker's answer, plain data: never a Lisp value.
    // CELL(Generic)
    progress: Mutex<Progress<T>>,
    /// An eventfd, written once the answer is in.
    #[cfg(unix)]
    ready: std::fs::File,
    #[cfg(windows)]
    ready: Endpoint,
}

/// A job as its asker holds it: its descriptor to wait on and its answer
/// to take. Dropping it gives the job up.
pub(crate) struct Ticket<T> {
    // CELL(Generic)
    job: Arc<WorkerJob<T>>,
}

impl<T> Ticket<T> {
    /// Readable once the answer is in.
    pub(crate) fn fd(&self) -> WaitSource {
        #[cfg(unix)]
        { self.job.ready.as_raw_fd() }
        #[cfg(windows)]
        { self.job.ready.source() }
    }

    /// The answer, once its worker has left it.
    pub(crate) fn take(&self) -> Option<T> {
        let mut progress = self.job.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*progress, Progress::Ready(_))
            && let Progress::Ready(answer) = std::mem::replace(&mut *progress, Progress::Running) {
            return Some(answer);
        }
        None
    }

    /// The quit check and the worker's decision to start must agree.
    /// On a quit, cancel before releasing the lock. A worker never
    /// keeps this lock across the actual work.
    pub(crate) fn while_queued<E>(&self, check: impl FnOnce() -> Result<bool, E>) -> Result<bool, E> {
        let progress = self.job.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if !matches!(*progress, Progress::Queued) { return Ok(false); }
        let result = check();
        if result.is_err() { self.job.cancelled.store(true, Ordering::Release); }
        result
    }
}

impl<T> Drop for Ticket<T> {
    fn drop(&mut self) {
        self.job.cancelled.store(true, Ordering::Release);
    }
}

/// A kind's threads, which take jobs in order (`spawn_fifo`) and block
/// their signals so the main thread takes them. A turn holds at most
/// one ticket as it waits. Dropped tickets cancel queued work.
pub(crate) struct Pool {
    #[cfg_attr(windows, expect(dead_code, reason = "worker jobs are Unix-only"))]
    threads: rayon::ThreadPool,
}

impl Pool {
    /// WORKERS threads named for KIND, or none if they could not start.
    pub(crate) fn new(kind: &'static str, workers: usize) -> Option<Pool> {
        let built = crate::host::with_signals_blocked(|| {
            rayon::ThreadPoolBuilder::new().num_threads(workers).thread_name(move |i| format!("romacs-{kind}-{i}")).build()
        });
        built.ok().map(|threads| Pool { threads })
    }

    /// WORK queued. A panic in it answers PANICKED's value.
    ///
    /// # Errors
    /// Returns the host error if the ticket could not get a descriptor.
    #[cfg(unix)]
    pub(crate) fn start<T: Send + 'static>(&self, work: impl FnOnce(Stop<'_>) -> T + Send + 'static, panicked: fn() -> T)
                                           -> std::io::Result<Ticket<T>> {
        // HOST(via eventfd): the descriptor a parked turn waits on
        let ready = std::fs::File::from(crate::host::eventfd()?);
        let job = Arc::new(WorkerJob { cancelled: AtomicBool::new(false), progress: Mutex::new(Progress::Queued), ready });
        let mine = Arc::clone(&job);
        self.threads.spawn_fifo(move || run(&mine, work, panicked));
        Ok(Ticket { job })
    }

    #[cfg(windows)]
    #[expect(clippy::unused_self, reason = "matches the Unix start signature")]
    pub(crate) fn start<T: Send + 'static>(&self, _work: impl FnOnce(Stop<'_>) -> T + Send + 'static, _panicked: fn() -> T)
                                           -> std::io::Result<Ticket<T>> {
        Err(crate::host::unavailable("Worker jobs are"))
    }
}

/// JOB's WORK done, unless given up first: its answer left, then its
/// descriptor made readable.
#[cfg(unix)]
fn run<T: Send>(job: &WorkerJob<T>, work: impl FnOnce(Stop<'_>) -> T, panicked: fn() -> T) {
    let cancelled = || job.cancelled.load(Ordering::Acquire);
    {
        let mut progress = job.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if cancelled() { return; }
        *progress = Progress::Running;
    }
    let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&cancelled))).unwrap_or_else(|_| panicked());
    *job.progress.lock().unwrap_or_else(PoisonError::into_inner) = Progress::Ready(answer);
    let _ = std::io::Write::write(&mut &job.ready, &1u64.to_ne_bytes());
}
