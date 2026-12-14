//! Trace the phases of a GUI launch.
/// Startup's phases under the GUI's --trace-latency, one line each as they end:
/// `romacs-startup: {"phase": NAME, "at_ms": since the process began,
/// "ms": since the previous phase}`. The process began at its exec, as
/// the kernel records it; `main` is the first phase.
pub struct Phases { start: std::time::Instant, last: std::time::Instant }
thread_local! { static PHASES: std::cell::RefCell<Option<Phases>> = const { std::cell::RefCell::new(None) }; }
/// This thread's startup phases, from START; marks print only once begun
/// (the GUI begins them under --trace-latency).
pub fn begin_phases(start: std::time::Instant) { PHASES.with(|p| *p.borrow_mut() = Some(Phases::new(start))); }
/// Startup reached PHASE: timed under --trace-latency, and an event of the
/// launch screen's progress (loading.rs) whatever the trace.
pub fn mark_phase(phase: &str) {
    crate::loading::phase(phase);
    PHASES.with(|p| if let Some(p) = p.borrow_mut().as_mut() { p.mark(phase) });
}
impl Phases {
    #[must_use]
    pub fn new(start: std::time::Instant) -> Self { Self { start, last: start } }
    /// A clock of this process's exec: `main`'s now, less how long the
    /// kernel says the process has run (/proc/self/stat's start time
    /// against /proc/uptime, both in clock ticks).
    #[must_use]
    pub fn from_exec() -> Self {
        let now = std::time::Instant::now();
        let ticks = |text: &str| -> Option<f64> {
            let after = text.rsplit(") ").next()?;
            after.split(' ').nth(19)?.parse::<f64>().ok()
        };
        let running = (|| {
            let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
            let uptime: f64 = std::fs::read_to_string("/proc/uptime").ok()?.split(' ').next()?.parse().ok()?;
            let hz = f64::from(u32::try_from(romacs_vm::host::clock_ticks_per_second()).ok()?);
            Some(uptime - ticks(&stat)? / hz)
        })().filter(|s| *s >= 0.0 && *s < 60.0).unwrap_or(0.0);
        let start = now.checked_sub(std::time::Duration::from_secs_f64(running)).unwrap_or(now);
        Self { start, last: start }
    }
    /// When this clock began: the process's exec, for a thread's own phases.
    #[must_use]
    pub fn start(&self) -> std::time::Instant { self.start }
    pub fn mark(&mut self, phase: &str) {
        let now = std::time::Instant::now();
        romacs_vm::host::event_line("romacs-startup", &serde_json::json!({"phase": phase, "at_ms": (now - self.start).as_secs_f64() * 1000.0,
                                               "ms": (now - self.last).as_secs_f64() * 1000.0}));
        self.last = now;
    }
}
