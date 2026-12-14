//! Collector pools and the process policy for running work off-thread.
//! Isolates forbid both marking and releasing memory on another thread.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Threads a mark may use, set by the process's own entry point.
static WORKERS: AtomicUsize = AtomicUsize::new(1);

/// No collection in this process uses threads, whatever anything asks.
static FORBIDDEN: AtomicBool = AtomicBool::new(false);

/// Mark on N threads from now on: what a session's entry point asks. Nothing
/// about threads is in a `Vm` or a world.
pub fn set_workers(n: usize) {
    WORKERS.store(n.max(1), Ordering::Relaxed);
}

/// This process may fork, and a zygote must hold no thread
/// (`isolate_fork_refusal`): the rule that overrides every setting,
/// `ROMACS_GC_WORKERS` included, which an isolate inherits.
pub fn forbid_threads() {
    FORBIDDEN.store(true, Ordering::Release);
}

/// The threads a collection uses, ASKED being a test mode's (0: none): one in
/// a build, in a process that may fork, and in a builder, whose pool would
/// land in the heap that becomes its image. An idle collection's look for a
/// key stays on the calling thread, which holds the host; the others stop
/// when it finds one.
pub(crate) fn threads(asked: usize) -> usize {
    if crate::host::mode() != crate::host::Mode::Off || FORBIDDEN.load(Ordering::Acquire) || crate::world::arena::heap_is_image() {
        return 1;
    }
    match asked {
        0 => WORKERS.load(Ordering::Relaxed),
        n => n,
    }
}

/// A pool of its own, as the global one runs the user's fuzzy matching. Made
/// by the first collection that wants threads, at its N: the number is the
/// process's (`set_workers`), and a test asking for more gets these. Every VM
/// in the process shares it, so one collection's scope can wait behind
/// another's tasks: a longer pause, never a deadlock.
pub(super) fn pool(n: usize) -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| threads_named("romacs-gc", n))
}

/// Run after queued drops, or inline when this process must stay single-threaded.
pub(super) fn on_dropper(job: impl FnOnce() + Send + 'static) {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    if FORBIDDEN.load(Ordering::Acquire) {
        return job();
    }
    // HOST(pure): queues work on the process's collector pool
    POOL.get_or_init(|| threads_named("romacs-gc-graves", 1)).spawn(job);
}

/// Give back what an idle collection freed: behind its graves on the thread
/// that drops them, so that their storage is free by then and nobody waits.
/// Where a collection has no threads, here.
pub(crate) fn trim_after_graves(asked: usize) {
    if threads(asked) == 1 { return crate::world::arena::trim(); }
    on_dropper(|| {
        crate::world::arena::trim();
        #[cfg(test)]
        super::test::TRIMS.fetch_add(1, Ordering::AcqRel);
    });
}

/// A VM's last field: once the VM's other fields are dropped, the arena's
/// free memory goes back to the system (`world::arena::settle`), on the
/// graves' thread behind any graves the VM left, or inline in an isolate.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct ArenaSettle;

impl Drop for ArenaSettle {
    fn drop(&mut self) {
        on_dropper(crate::world::arena::settle);
    }
}

fn threads_named(name: &'static str, n: usize) -> rayon::ThreadPool {
    let pool = crate::host::with_signals_blocked(|| rayon::ThreadPoolBuilder::new().num_threads(n).thread_name(move |i| format!("{name}-{i}")).build());
    pool.expect("collector threads")
}
