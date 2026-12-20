//! Clocks, performance counters, thread meters, machine metrics, entropy,
//! timezone file reads, and the CPU profiler's sampling thread.
use std::cell::Cell;
#[cfg(unix)]
use std::cell::{OnceCell, RefCell};
#[cfg(unix)]
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

#[cfg(unix)]
use super::fs::random_source;
#[cfg(unix)]
use super::os;
#[cfg(unix)]
use super::record::gate;
use super::record::{Fact, building, capturing, p_read, pinned_clock, pinned_seed};
use super::sys;

// Performance counters.

/// User-space instructions the calling thread has retired since its first
/// call: a pinned Linux hardware counter (`perf_event_open`), opened once per
/// thread. Unlike time it is load-insensitive and repeatable, so scaling
/// probes compare work at two sizes by it. None where the kernel refuses
/// counters (`perf_event_paranoid` above 2, no PMU) or cannot keep this one
/// counting all the time: a number is always a whole count.
// HOST(pure): reads through instruction_count, whose first call gates the counter's open
pub(crate) fn thread_instructions() -> Option<u64> {
    crate::host_calls::counted("instructions", instruction_count)
}

/// `thread_instructions` as a meter reads it (redisplay's bracket, twice
/// a cycle): neither logged for a replay nor counted among the host
/// calls. What a meter hands on to Lisp is a host result, and logged
/// there. A session installs it as the render thread's meter too
/// (`romacs_display_protocol::meter`).
// HOST(pure): this thread's own perf counter, opened on its first call and read: in-process, since
// no other process sees the counter
#[cfg(unix)]
#[must_use]
pub fn instruction_count() -> Option<u64> {
    INSTRUCTION_COUNTER.with_borrow(|counter| {
        counter.get_or_init(sys::open_instruction_counter).as_ref().and_then(read_counter)
    })
}

/// None, as where a kernel refuses counters: nothing on Windows counts a
/// thread's instructions for it.
// HOST(pure): asks nothing
#[cfg(windows)]
#[must_use]
pub fn instruction_count() -> Option<u64> {
    None
}

#[cfg(unix)]
thread_local! {
    /// Remember even a refused open until a fork resets the cell.
    static INSTRUCTION_COUNTER: RefCell<OnceCell<Option<OwnedFd>>> = const { RefCell::new(OnceCell::new()) };
}

/// Drop any inherited perf counter after a fork, so the child opens its own.
#[cfg(unix)]
pub(super) fn reset_instruction_counter() {
    INSTRUCTION_COUNTER.take();
}

/// The counter's value; none once a pinned counter lost its PMU slot,
/// which the kernel reports as end of file.
#[cfg(unix)]
fn read_counter(fd: &OwnedFd) -> Option<u64> {
    let mut count = [0u8; 8];
    (rustix::io::read(fd, &mut count) == Ok(8)).then(|| u64::from_ne_bytes(count))
}

// Time and thread meters.

/// The kernel's clock ticks per second (`_SC_CLK_TCK`), the unit of
/// /proc's process times.
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(unix)]
#[must_use]
pub fn clock_ticks_per_second() -> u64 {
    Some(rustix::param::clock_ticks_per_second()).filter(|&n| n > 0).unwrap_or(100)
}

/// What Windows counts a process's times in: 100 ns, a FILETIME's unit.
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(windows)]
#[must_use]
pub fn clock_ticks_per_second() -> u64 {
    sys::TICKS_PER_SECOND
}

/// The calling thread's CPU time (`CLOCK_THREAD_CPUTIME_ID`).  A meter, as
/// [`instruction_count`] is: the stall watchdog reads it on the evaluator's
/// thread to split a span of work into running and waiting, so it is
/// neither logged for a replay nor counted among the host calls.
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(unix)]
#[must_use]
pub fn thread_cpu_time() -> Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(u64::try_from(t.tv_sec).unwrap_or(0), u32::try_from(t.tv_nsec).unwrap_or(0))
}

/// The calling thread's processor time, in steps of Windows's clock
/// interrupt, about 16 ms: enough to tell a second's work from a wait.
///
/// # Panics
/// Never: a thread may always ask its own times.
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(windows)]
#[must_use]
pub fn thread_cpu_time() -> Duration {
    sys::thread_cpu_time().expect("a thread's own times")
}

/// How long the calling thread has been ready to run and was not, ever: the
/// kernel's run delay (the second figure of `/proc/thread-self/schedstat`),
/// which grows while other work has the processors.  A meter, as
/// [`instruction_count`] is.  None where the kernel keeps no scheduler
/// statistics, or the file cannot be read.
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(unix)]
#[must_use]
pub fn thread_run_delay() -> Option<Duration> {
    RUN_DELAY_FILE.with(|file| run_delay(thread_stat(file.as_ref()?, &mut [0; 96])?))
}

/// None: Windows tells no thread how long it was ready and did not run.
// HOST(pure): asks nothing
#[cfg(windows)]
#[must_use]
pub fn thread_run_delay() -> Option<Duration> {
    None
}

/// The run delay in a `schedstat` file's TEXT: its second figure, in
/// nanoseconds.  None when its first, the thread's time on a processor, is
/// zero: a thread that reads its own has run, so the kernel keeps none.
#[cfg(any(unix, test))]
fn run_delay(text: &str) -> Option<Duration> {
    let mut figures = text.split_whitespace().map(|figure| figure.parse::<u64>().ok());
    figures.next()?.filter(|&ran| ran > 0)?;
    figures.next()?.map(Duration::from_nanos)
}

#[cfg(unix)]
thread_local! {
    // Resolve each thread's own file just once, including a failed open.
    static RUN_DELAY_FILE: Option<File> = File::open("/proc/thread-self/schedstat").ok();
    static STAT_FILE: Option<File> = File::open("/proc/thread-self/stat").ok();
}

#[cfg(unix)]
fn thread_stat<'a>(file: &File, text: &'a mut [u8]) -> Option<&'a str> {
    let n = file.read_at(text, 0).ok()?;
    std::str::from_utf8(&text[..n]).ok()
}

/// The calling thread's major page faults, ever: the pages it waited for
/// the disk to bring in (`majflt`, the twelfth field of
/// `/proc/thread-self/stat`).  A meter, as [`thread_run_delay`] is.  None
/// where the file cannot be read.
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(unix)]
#[must_use]
pub fn thread_major_faults() -> Option<u64> {
    STAT_FILE.with(|file| major_faults(thread_stat(file.as_ref()?, &mut [0; 512])?))
}

/// None: Windows counts a process's page faults, not a thread's.
// HOST(pure): asks nothing
#[cfg(windows)]
#[must_use]
pub fn thread_major_faults() -> Option<u64> {
    None
}

/// `majflt` in a `stat` file's TEXT: the tenth figure after the command's
/// closing parenthesis (a command can hold spaces and parentheses).
#[cfg(any(unix, test))]
fn major_faults(text: &str) -> Option<u64> {
    text.rsplit_once(')')?.1.split_whitespace().nth(9)?.parse().ok()
}

thread_local! {
    /// The time this thread's collections took, ever, in nanoseconds
    /// ([`collection_time`]).
    static COLLECTION_NS: Cell<u64> = const { Cell::new(0) };
}

/// A collection on this thread took NS nanoseconds (`Vm::collect_until_key`).
// HOST(pure): a clock, a meter or entropy: a query
pub(crate) fn note_collection_time(ns: u64) {
    COLLECTION_NS.with(|total| total.set(total.get().saturating_add(ns)));
}

/// The time the calling thread's collections took, ever: the stall
/// watchdog's share of a span spent collecting.  A meter, like
/// [`thread_cpu_time`]; collections in build mode are not timed
/// ([`collection_clock`]), so they add nothing.
// HOST(pure): a clock, a meter or entropy: a query
#[must_use]
pub fn collection_time() -> Duration {
    Duration::from_nanos(COLLECTION_NS.with(Cell::get))
}

/// The time since boot, suspended time included (`CLOCK_BOOTTIME`), as
/// GNU's `get_host_uptime` reads it; None where the clock is missing. macOS's
/// `CLOCK_MONOTONIC` is that clock: it counts from boot, through sleep.
// HOST(pure): a clock, a meter or entropy: a query
#[must_use]
pub fn boot_clock() -> Option<Duration> {
    crate::host_calls::counted("boot-clock", live_boot_clock)
}

#[cfg(unix)]
fn live_boot_clock() -> Option<Duration> {
    #[cfg(target_os = "linux")]
    const BOOT: rustix::time::DynamicClockId<'static> = rustix::time::DynamicClockId::Boottime;
    #[cfg(target_os = "macos")]
    const BOOT: rustix::time::DynamicClockId<'static> = rustix::time::DynamicClockId::Known(rustix::time::ClockId::Monotonic);
    let t = rustix::time::clock_gettime_dynamic(BOOT).ok()?;
    Duration::try_from(t).ok()
}

#[cfg(windows)]
#[expect(clippy::unnecessary_wraps, reason = "Unix's, which may lack the clock")]
fn live_boot_clock() -> Option<Duration> {
    Some(sys::boot_clock())
}

/// RAM and swap totals and free amounts in bytes, from Linux's `sysinfo`,
/// macOS's `sysctl`, or Windows's page files. The order is total RAM, free
/// RAM, total swap and free swap.
// HOST(pure): a clock, a meter or entropy: a query
#[must_use]
pub fn memory_info() -> Option<[u64; 4]> {
    p_read(Fact::Machine, "memory-info");
    #[cfg(target_os = "linux")]
    let read = || {
        let si = rustix::system::sysinfo();
        let unit = u64::from(si.mem_unit);
        Some([si.totalram as u64 * unit, si.freeram as u64 * unit, si.totalswap as u64 * unit, si.freeswap as u64 * unit])
    };
    #[cfg(target_os = "macos")]
    let read = || {
        let total = sys::sysctl::<u64>(c"hw.memsize")?;
        let free = u64::from(sys::sysctl::<u32>(c"vm.page_free_count")?) * rustix::param::page_size() as u64;
        let swap = sys::sysctl::<libc::xsw_usage>(c"vm.swapusage")?;
        Some([total, free, swap.xsu_total, swap.xsu_avail])
    };
    #[cfg(windows)]
    let read = || sys::memory_info().ok();
    crate::host_calls::counted("memory-info", read)
}

/// getloadavg(3): the 1, 5 and 15 minute averages, as glibc derives them
/// from sysinfo(2)'s fixed-point loads (`SI_LOAD_SHIFT`, 16 bits).
// HOST(pure): a clock, a meter or entropy: a query
#[must_use]
pub fn load_average() -> Option<Vec<f64>> {
    p_read(Fact::Machine, "load-average");
    #[cfg(target_os = "linux")]
    let read = || {
        #[expect(clippy::cast_precision_loss, reason = "getloadavg rounds the kernel's fixed-point word to double before scaling")]
        let loads = rustix::system::sysinfo().loads.map(|load| load as f64 / 65_536.0);
        Some(loads.to_vec())
    };
    #[cfg(target_os = "macos")]
    let read = sys::load_average;
    #[cfg(windows)]
    let read = || None;
    crate::host_calls::counted("load-average", read)
}

/// The memory page size in bytes (`getpagesize`).
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(unix)]
#[must_use]
pub fn page_size() -> u64 {
    Some(rustix::param::page_size() as u64).filter(|&n| n > 0).unwrap_or(4096)
}

/// The memory page size in bytes.
// HOST(pure): a clock, a meter or entropy: a query
#[cfg(windows)]
#[must_use]
pub fn page_size() -> u64 {
    sys::page_size()
}

/// A time-zone file's bytes: `/etc/localtime`, a TZ file or a zoneinfo entry.
///
/// # Errors
/// Propagates file open and read errors. A world build refuses a path to a
/// credential file with `EPERM`.
// HOST(block): reads a time-zone file by path, which TZ may name: a FIFO there blocks
pub fn zone_file(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    super::fs::read_path(path.as_ref())
}

/// The wall clock; in build mode the build time.
// HOST(pure): a clock, a meter or entropy: a query
pub fn clock() -> SystemTime {
    if capturing() {
        p_read(Fact::Clock, "clock");
        return pinned_clock();
    }
    crate::host_calls::counted("clock", SystemTime::now)
}

/// The processor time this process has used, user and system, as
/// `getrusage (RUSAGE_SELF)` sums them (GNU sysdep.c
/// `get-internal-run-time`); a world build returns zero.
///
/// # Errors
/// Returns the `getrusage` error when querying the live process.
// HOST(pure): a clock, a meter or entropy: a query
pub fn run_time() -> io::Result<Duration> {
    if capturing() {
        p_read(Fact::Monotonic, "run time");
        return Ok(Duration::ZERO);
    }
    crate::host_calls::counted("run-time", live_run_time)
}

/// The processor time this process has used, read live and never logged:
/// for a process outside the session's own results (a mark twin's child,
/// `twin.rs`, whose usage starts at its fork).
// HOST(pure): a clock, a meter or entropy: a query
pub(crate) fn live_run_time() -> io::Result<Duration> {
    sys::self_usage().map(|(user, system)| user + system)
}

/// The monotonic clock, for deadlines and measurement.
// HOST(pure): a clock, a meter or entropy: a query
#[must_use]
pub fn monotonic() -> Instant {
    if building() {
        p_read(Fact::Monotonic, "monotonic clock");
    }
    romacs_display_protocol::call_count::count_monotonic();
    Instant::now()
}

/// When a collection started, for `gc-elapsed`; none in build mode, nor in
/// a builder whose recording has ended (its capture collects), so a world's
/// heap never depends on how long its collections took.
// HOST(pure): a clock, a meter or entropy: a query
pub fn collection_clock() -> Option<Instant> {
    (!building() && !crate::world::arena::heap_is_image()).then(Instant::now)
}

/// Now, for a timing statistic of the VM's own (`romacs-macro-invalidation-stats`):
/// none where `collection_clock` gives none, so a world's heap never
/// depends on how long anything took.
// HOST(pure): a clock, a meter or entropy: a query
#[must_use]
pub fn stat_clock() -> Option<Instant> {
    collection_clock()
}

/// Four bytes of kernel entropy; in build mode the pinned seed.
///
/// # Errors
/// Returns an open or read error if `/dev/urandom` cannot supply four bytes.
// HOST(pure): a clock, a meter or entropy: a query
pub fn random_seed() -> io::Result<[u8; 4]> {
    if capturing() {
        p_read(Fact::Seed, "random seed");
        return Ok(pinned_seed());
    }
    let mut bytes = [0u8; 4];
    random_source()?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The system's random source, read as `/dev/urandom` is on Unix.
#[cfg(windows)]
pub struct RandomSource(());

/// The system's random source, which never blocks.
///
/// # Errors
/// Cannot fail on Windows.
// HOST(pure): opens nothing: each read asks the system
#[cfg(windows)]
pub fn random_source() -> io::Result<RandomSource> {
    if building() {
        p_read(Fact::Seed, "random source");
    }
    Ok(RandomSource(()))
}

#[cfg(windows)]
impl RandomSource {
    /// BYTES filled, or an error and none of them to be used.
    ///
    /// # Errors
    /// Returns any error from the system random source.
    // HOST(pure): a clock, a meter or entropy: a query
    pub fn read_exact(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        sys::random(bytes)
    }
}

/// profiler.c's SIGPROF timer, as a thread that only counts: every
/// INTERVAL nanoseconds it looks at the calling thread, and when that
/// thread is running, adds one to TICKS. A late wake samples once: the
/// thread's state over the intervals it missed is unknown. The evaluator
/// takes them at its next call boundary, a moment later, under the stack
/// that was running. A sample is never counted for a thread that waits,
/// so like GNU's `CLOCK_THREAD_CPUTIME_ID` timer the samples measure the
/// thread's CPU time, and no wait is charged with work done before it.
/// On Linux, running means the thread's CPU clock advances between two
/// reads. Its scheduler state would not do, since `R` also holds while a
/// woken thread waits for a CPU, and on a loaded host that wait follows
/// every sleep. (A thread CPU-time timer itself
/// is not used: under a zero `RLIMIT_RTTIME` hard limit Linux kills a
/// thread whose CPU timer fires.) On macOS we use the Mach run state.
/// Dropping the sender ends the thread.
///
/// # Errors
/// A world build returns `EPERM`. Setup can fail when acquiring the CPU clock,
/// reading affinity or thread status, testing the clock, or starting the
/// sampling thread.
// HOST(acquisition): a sampler thread with its clock and /proc descriptors, in place of a signal timer
#[cfg(unix)]
pub fn cpu_sampler(interval: u64, ticks: std::sync::Arc<std::sync::atomic::AtomicU64>) -> io::Result<std::sync::mpsc::Sender<()>> {
    gate(|| "cpu profiler sampler".into())?;
    let clock = sys::ThreadCpuClock::of_this_thread()?;
    #[cfg(target_os = "linux")]
    let running = running_check(clock)?;
    // Mach counts threads waiting for a CPU as running. Its microsecond
    // CPU clock is too coarse to tell two reads apart.
    #[cfg(target_os = "macos")]
    let running = move || clock.running();
    running().ok_or_else(|| io::Error::other("unreadable thread CPU clock"))?;
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let period_ns = interval.max(100_000);
    let period = Duration::from_nanos(period_ns);
    std::thread::Builder::new().name("romacs-profiler".into()).stack_size(64 * 1024).spawn(move || {
        let mut due = Instant::now() + period;
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(due.saturating_duration_since(Instant::now())) {
            due = next_sample(due, Instant::now(), period);
            // The profiled thread is gone: its clock no longer reads.
            let Some(running) = running() else { break };
            if running {
                ticks.fetch_add((period_ns / interval).max(1), std::sync::atomic::Ordering::Relaxed);
            }
        }
    })?;
    Ok(stop)
}

/// Whether the thread CLOCK reads is on a CPU, as `cpu_sampler` asks.
#[cfg(target_os = "linux")]
fn running_check(clock: sys::ThreadCpuClock) -> io::Result<impl Fn() -> Option<bool> + Send + 'static> {
    let cpu_time = move || clock.now();
    // A thread allowed only one CPU shares it with the sampler, which
    // never sees it there: for it, runnable has to stand for running.
    // Read once: an affinity changed later takes a profiler restart.
    let alone = rustix::thread::sched_getaffinity(None).map_err(super::os)?.count() == 1;
    let stat = File::open("/proc/thread-self/stat")?;
    // stat's third field, after the parenthesized command name.
    let runnable = move || {
        let mut text = [0u8; 512];
        let n = stat.read_at(&mut text, 0).ok()?;
        let close = text[..n].iter().rposition(|&b| b == b')')?;
        Some(text.get(close + 2) == Some(&b'R'))
    };
    // A clock read is a system call, so a thread on a CPU has run between
    // two of them; a waiting one has not.
    Ok(move || Some(cpu_time()? < cpu_time()? || alone && runnable()?))
}

/// No sampler: a thread's processor time moves by the clock interrupt on
/// Windows, so two reads say nothing of whether it runs.
///
/// # Errors
/// Always returns an unavailable error on Windows.
// HOST(pure): starts nothing
#[cfg(windows)]
pub fn cpu_sampler(_: u64, _: std::sync::Arc<std::sync::atomic::AtomicU64>) -> io::Result<std::sync::mpsc::Sender<()>> {
    Err(super::unavailable("Sampling a thread's processor time is"))
}

/// The first sampling deadline after NOW, on DUE's period: a late wake
/// skips the deadlines it missed.
#[cfg(any(unix, test))]
fn next_sample(due: Instant, now: Instant, period: Duration) -> Instant {
    let period = period.as_nanos();
    let elapsed = now.saturating_duration_since(due).as_nanos();
    now.max(due) + Duration::from_nanos_u128(period - elapsed % period)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `schedstat`'s second figure is the run delay; one the kernel does
    /// not fill is no delay read, and a thread's own only grows.
    #[test]
    fn a_threads_run_delay_is_read() {
        assert_eq!(run_delay("370074 1500000 2\n"), Some(Duration::from_micros(1500)));
        assert_eq!(run_delay(""), None);
        assert_eq!(run_delay("12 x 3"), None);
        assert_eq!(run_delay("12 0 3\n"), Some(Duration::ZERO));
        assert_eq!(run_delay("0 0 0\n"), None);
        let Some(first) = thread_run_delay() else { return };
        assert!(thread_run_delay() >= Some(first));
    }

    /// `majflt` is the tenth figure after the command, whatever the command
    /// holds; a thread's own only grows.
    #[test]
    fn a_threads_major_faults_are_read() {
        assert_eq!(major_faults("7 (a) b) S 1 7 7 0 -1 4194560 120 0 9 0 3"), Some(9));
        assert_eq!(major_faults("7 (x) S 1"), None);
        assert_eq!(major_faults(""), None);
        let Some(first) = thread_major_faults() else { return };
        assert!(thread_major_faults() >= Some(first));
    }

    /// A late wake samples once, at the next deadline after it.
    #[test]
    fn a_late_sampler_wake_skips_the_deadlines_it_missed() {
        let ms = Duration::from_millis(1);
        let due = Instant::now();
        assert_eq!(next_sample(due, due, ms), due + ms);
        assert_eq!(next_sample(due + ms, due, ms), due + ms * 2);
        assert_eq!(next_sample(due, due + ms * 2, ms), due + ms * 3);
        assert_eq!(next_sample(due, due + ms * 150 + ms / 2, ms), due + ms * 151);
    }
}
