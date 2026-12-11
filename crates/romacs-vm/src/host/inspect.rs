//! Inspecting a busy evaluator (`inspect.rs`) and stall watchdog sampling.
//!
//! A request is a generation: the listener and SIGUSR2 raise REQUESTED, the
//! evaluator's next poll answers with a snapshot and raises SERVED. The bytes
//! are in the slot before any disk work, so a stalled store never delays a
//! reply. Each process has one evaluator, and only a session's own process
//! starts a listener.
use std::cell::Cell;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use super::blocking;
#[cfg(unix)]
use super::record::gate;
#[cfg(unix)]
use super::sys;

#[cfg(unix)]
#[path = "inspect_listener.rs"]
mod listener;
#[cfg(unix)]
pub use listener::{inspect_listen, inspect_stop};

static INSPECT_ENABLED: AtomicBool = AtomicBool::new(false);
static INSPECT_REQUESTED: AtomicU64 = AtomicU64::new(0);
static INSPECT_SERVED: AtomicU64 = AtomicU64::new(0);
static INSPECT_SLOT: Mutex<Option<InspectSnapshot>> = Mutex::new(None);
#[derive(Clone)]
struct InspectSnapshot {
    generation: u64,
    at: Instant,
    span: u64,
    cpu: Option<Duration>,
    json: Arc<str>,
}

/// One cooperative inspection reply captured by the evaluator: its JSON, the
/// span stamp active when captured (`0` between spans), the monotonic capture
/// instant, and the evaluator's thread CPU time when watched.
#[derive(Debug, Clone)]
pub struct InspectAnswer {
    pub json: String,
    pub span: u64,
    pub at: Instant,
    pub cpu: Option<Duration>,
}

fn inspect_lock<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Which thread answers inspections: the evaluator's, the one that started
/// listening (or, in a test, the one that raised the request).  Every VM in
/// the process polls, worker VMs too, and only that thread's may answer, so
/// a worker's backtrace is never taken for the evaluator's.  A count, not a
/// thread id: each registration takes the next one, and the thread keeps
/// its own copy, so the check is two relaxed loads.
static INSPECT_TARGET: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static INSPECT_HERE: Cell<u64> = const { Cell::new(0) };
}
/// The stall watchdog asks for inspections (`inspect_watch').
static INSPECT_WATCHED: AtomicBool = AtomicBool::new(false);

/// Whether the calling thread is the watched evaluator thread (`blocking::evaluator_here`).
pub(super) fn is_watched_evaluator() -> bool {
    let target = INSPECT_TARGET.load(Ordering::Relaxed);
    INSPECT_WATCHED.load(Ordering::Relaxed) && target != 0 && INSPECT_HERE.with(Cell::get) == target
}

/// Async-signal-safe SIGUSR2 snapshot request from `isolate::note_user_signal`.
pub(super) fn note_sigusr2_inspect() {
    if INSPECT_ENABLED.load(Ordering::SeqCst) {
        INSPECT_REQUESTED.fetch_add(1, Ordering::SeqCst);
    }
}

/// Make the current thread the one that answers inspections.
fn inspect_target_here() {
    let token = INSPECT_TARGET.fetch_add(1, Ordering::SeqCst) + 1;
    INSPECT_HERE.with(|here| here.set(token));
}

/// A request this thread's evaluator has not answered. Two relaxed loads per
/// poll; whose thread answers is read only while a request waits.
// HOST(pure): reads the inspection state between this process's threads
#[expect(clippy::inline_always, reason = "polled on every evaluator safepoint")]
#[inline(always)]
pub fn inspect_pending() -> bool {
    INSPECT_SERVED.load(Ordering::Relaxed) != INSPECT_REQUESTED.load(Ordering::Relaxed)
        && INSPECT_HERE.with(Cell::get) == INSPECT_TARGET.load(Ordering::Relaxed)
}

/// Whether a listener runs or the stall watchdog watches, so that a native
/// loop should poll for requests.
// HOST(pure): reads the inspection state between this process's threads
pub fn inspect_enabled() -> bool {
    INSPECT_ENABLED.load(Ordering::Relaxed) || INSPECT_WATCHED.load(Ordering::Relaxed)
}

/// Raise a request, as a client does, for this thread's evaluator to answer.
#[cfg(test)]
pub fn inspect_request() {
    inspect_target_here();
    INSPECT_REQUESTED.fetch_add(1, Ordering::SeqCst);
}

/// Make the calling thread the one that answers inspections, for a request
/// another thread raises (`inspect_raise').
#[cfg(test)]
pub fn inspect_target() {
    inspect_target_here();
}

/// Whether native loops poll for requests, as a listener makes them.
#[cfg(test)]
pub fn inspect_enable(on: bool) {
    INSPECT_ENABLED.store(on, Ordering::Relaxed);
}

/// The JSON of the newest answer.
#[cfg(test)]
pub fn inspect_answer() -> Option<String> {
    inspect_lock(&INSPECT_SLOT).as_ref().map(|snapshot| snapshot.json.to_string())
}

/// The stall watchdog watches the calling thread, the evaluator's: it
/// answers inspections, unless a listener already named one
/// (`inspect_listen'), and native loops poll for them (`inspect_enabled'),
/// with a listener or without, for as long as the process runs.
// HOST(pure): sets flags shared between this process's threads; the watchdog thread is the GUI's
pub fn inspect_watch() {
    if INSPECT_TARGET.load(Ordering::SeqCst) == 0 { inspect_target_here(); }
    INSPECT_WATCHED.store(true, Ordering::SeqCst);
}

/// In a child just forked: no inspection is pending (one asked of the zygote
/// is the zygote's), and none is listened or watched for, since the threads
/// that did so are not in the child.
pub(super) fn forget_inherited() {
    INSPECT_SERVED.store(INSPECT_REQUESTED.load(Ordering::SeqCst), Ordering::SeqCst);
    INSPECT_ENABLED.store(false, Ordering::SeqCst);
    INSPECT_WATCHED.store(false, Ordering::SeqCst);
    STALL_SAMPLE_THREAD.store(0, Ordering::SeqCst);
    STALL_SAMPLE_CLOCK.store(i64::MIN, Ordering::SeqCst);
    crate::stall_sample::clear();
}

/// The evaluator's thread id, whose `/proc` state the stall watchdog reads
/// (`stall_sample_watch`); 0 for none.
static STALL_SAMPLE_THREAD: AtomicI32 = AtomicI32::new(0);
/// The evaluator's CPU-time clock (`clockid_t` widened to `i64`, `i64::MIN`
/// when unwatched), read lock-free from the watchdog's thread.
static STALL_SAMPLE_CLOCK: AtomicI64 = AtomicI64::new(i64::MIN);

/// Let the stall watchdog read the calling evaluator thread's `/proc` state
/// and CPU clock (no signal is installed or sent).
///
/// # Errors
/// Returns an error in world-build capture mode or if reading this thread's
/// CPU clock id fails.
// HOST(acquisition): keeps the evaluator thread's id and CPU clock for /proc stall sampling
#[cfg(unix)]
pub fn stall_sample_watch() -> io::Result<()> {
    gate(|| "stall sampler".into())?;
    let clock = sys::ThreadCpuClock::of_this_thread()?;
    STALL_SAMPLE_CLOCK.store(i64::from(clock.0), Ordering::SeqCst);
    STALL_SAMPLE_THREAD.store(rustix::thread::gettid().as_raw_nonzero().get(), Ordering::SeqCst);
    Ok(())
}

/// Refused: nothing on Windows reads another thread's state yet.
// HOST(pure): keeps nothing
#[cfg(windows)]
pub fn stall_sample_watch() -> io::Result<()> {
    Err(super::unavailable("Watching for stalls is"))
}

/// Stop watching the evaluator thread at session teardown and clear the
/// active native marker.
// HOST(pure): clears in-process thread-watch and active-native atomics
pub fn stall_sample_unwatch() {
    STALL_SAMPLE_THREAD.store(0, Ordering::SeqCst);
    STALL_SAMPLE_CLOCK.store(i64::MIN, Ordering::SeqCst);
    crate::stall_sample::clear();
}

/// The watched evaluator thread's Linux scheduler state (`R`, `S`, `D`, ...)
/// and, when not running (`!= 'R'`), the kernel function it waits in (`wchan`).
// HOST(pure): reads this process's own /proc/self/task/TID state and wchan
#[must_use]
pub fn stall_sample_state() -> Option<(char, String)> {
    let tid = STALL_SAMPLE_THREAD.load(Ordering::SeqCst);
    if tid == 0 { return None; }
    let stat = std::fs::read(format!("/proc/self/task/{tid}/stat")).ok()?;
    // stat's third field, after the parenthesized command name.
    let state = stat.iter().rposition(|&b| b == b')').and_then(|close| stat.get(close + 2)).map_or('?', |&b| b as char);
    let wchan = if state == 'R' {
        String::new()
    } else {
        std::fs::read_to_string(format!("/proc/self/task/{tid}/wchan")).unwrap_or_default().trim().to_owned()
    };
    Some((state, wchan))
}

/// The evaluator thread's CPU time, read from any thread, once watched.
// HOST(acquisition): reads the evaluator thread's CPU-time clock
#[cfg(unix)]
#[must_use]
pub fn stall_sample_cpu() -> Option<Duration> {
    if STALL_SAMPLE_THREAD.load(Ordering::Acquire) == 0 { return None; }
    let raw = STALL_SAMPLE_CLOCK.load(Ordering::Acquire);
    let clock = libc::clockid_t::try_from(raw).ok()?;
    let (seconds, nanos) = sys::ThreadCpuClock(clock).now()?;
    Some(Duration::new(u64::try_from(seconds).ok()?, u32::try_from(nanos).ok()?))
}

/// None: no thread is watched on Windows (`stall_sample_watch`).
// HOST(pure): asks nothing
#[cfg(windows)]
#[must_use]
pub fn stall_sample_cpu() -> Option<Duration> {
    None
}

/// Raise a request, as the stall watchdog does from its own thread, for
/// the target's evaluator to answer at its next safe point: its generation.
// HOST(pure): raises a request between this process's threads: no host access
pub fn inspect_raise() -> u64 {
    INSPECT_REQUESTED.fetch_add(1, Ordering::SeqCst) + 1
}

/// The newest answer, once it answers GENERATION or a later request.
// HOST(pure): reads the inspection state between this process's threads
#[must_use]
pub fn inspect_answer_since(generation: u64) -> Option<InspectAnswer> {
    inspect_lock(&INSPECT_SLOT).as_ref().filter(|s| s.generation >= generation)
        .map(|s| InspectAnswer { json: s.json.to_string(), span: s.span, at: s.at, cpu: s.cpu })
}

/// The main VM's stalls the watchdog recorded, as JSON lines, until the
/// usage log takes them (`romacs--take-stalls'), at most [`STALLS_KEPT`].
static STALLS: Mutex<(Vec<String>, u64)> = Mutex::new((Vec::new(), 0));
/// The record of a stall still going, while one is.
static ONGOING_STALL: Mutex<Option<String>> = Mutex::new(None);
/// Keep LINE as the record of the stall still going, or none.
// HOST(pure): keeps a stall record between this process's threads: no host access
pub fn note_ongoing_stall(line: Option<String>) {
    *inspect_lock(&ONGOING_STALL) = line;
}
const STALLS_KEPT: usize = 256;

/// Keep LINE, a stall's record, for the usage log.
// HOST(pure): keeps a stall record between this process's threads: no host access
pub fn note_stall(line: String) {
    let mut stalls = inspect_lock(&STALLS);
    if stalls.0.len() < STALLS_KEPT { stalls.0.push(line); } else { stalls.1 += 1; }
}

/// What brings the stall records up to date at once (the watchdog's look),
/// for a take while the session ends, and what the evaluator's meters
/// counted since the last take (the watchdog's `main' record).
struct StallHooks { look: fn(), totals: fn() -> String }
static STALL_LOOK: OnceLock<StallHooks> = OnceLock::new();

/// Let LOOK bring the stall records up to date before the session's last
/// take, and TOTALS make each take's `main' record (`take_stalls').
// HOST(pure): keeps the watchdog's functions: no host access
pub fn on_stall_take(look: fn(), totals: fn() -> String) { let _ = STALL_LOOK.set(StallHooks { look, totals }); }

/// The stalls kept since the last call, oldest first, and, when the
/// session is ENDING, the records brought up to date first and the stall
/// still going last (it ends inside it); then, taken on the evaluator's
/// thread, what its meters counted since the last take; and how many
/// stalls were dropped meanwhile.
// HOST(escape): drains stall records kept between threads; when ENDING, the watchdog's look may
// print a stall to stderr
pub fn take_stalls(ending: bool) -> (Vec<String>, u64) {
    if ending && let Some(hooks) = STALL_LOOK.get() { (hooks.look)(); }
    let (mut lines, dropped) = std::mem::take(&mut *inspect_lock(&STALLS));
    if ending { lines.extend(inspect_lock(&ONGOING_STALL).take()); }
    if blocking::evaluator_here() && let Some(hooks) = STALL_LOOK.get() { lines.push((hooks.totals)()); }
    (lines, dropped)
}

/// The newest request, which a snapshot taken now answers.
// HOST(pure): reads the inspection state between this process's threads
pub fn inspect_generation() -> u64 {
    INSPECT_REQUESTED.load(Ordering::SeqCst)
}

/// Publish JSON as the answer to GENERATION, then queue it for the store.
// HOST(pure): in-process: hands a snapshot to this process's own inspect listener, which a client
// reads off the mutator, as a debugger reads memory: an observation of the turn, never its effect
pub fn inspect_publish(generation: u64, json: String) {
    let snapshot = InspectSnapshot {
        generation, at: Instant::now(), span: blocking::current_span(), cpu: stall_sample_cpu(), json: json.into(),
    };
    *inspect_lock(&INSPECT_SLOT) = Some(snapshot.clone());
    INSPECT_SERVED.store(generation, Ordering::SeqCst);
    #[cfg(unix)]
    listener::keep(snapshot);
}

/// Listen for inspect requests: refused. It answers this user alone, whom
/// the kernel names on a Unix socket; a pipe that asks as much is not built.
///
/// # Errors
/// Always.
// HOST(pure): does nothing
#[cfg(windows)]
pub fn inspect_listen(_: &str, _: Option<&str>) -> io::Result<()> {
    Err(super::unavailable("Inspection is"))
}

/// Nothing: there is no listener to stop.
// HOST(pure): does nothing
#[cfg(windows)]
pub fn inspect_stop() {}
