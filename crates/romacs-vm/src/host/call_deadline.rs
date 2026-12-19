//! A deadline on one call the host admits (quit.rs `DEADLINE') (an agent's evaluation): out of
//! band, as the host's C-g, since a Lisp timer cannot reach a CPU loop.
//! One thread waits for the armed deadline; at expiry it marks the shared
//! word (`DEADLINE') with the call's generation recorded, whatever the
//! evaluator's state. The evaluator takes it at a safepoint while busy, as
//! a quit, only while that generation is still the current call: a call
//! that ended first (`disarm') retired its generation, so its deadline can
//! never reach a later command. A deadline that passes while the call waits
//! for input is kept until the call runs again. Cooperative like C-g:
//! `inhibit-quit', a long primitive or a compile defer it.
use crate::QuitSignal;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The current call's generation, 0 for none, and the one whose
/// deadline passed.
static CURRENT: AtomicU64 = AtomicU64::new(0);
static EXPIRED: AtomicU64 = AtomicU64::new(0);

struct Armed { generation: u64, at: Instant, signal: Arc<QuitSignal> }
// CELL(Plain)
struct Waiter { armed: Mutex<Option<Armed>>, changed: Condvar }

static WAITER: OnceLock<&'static Waiter> = OnceLock::new();

fn waiter() -> &'static Waiter {
    WAITER.get_or_init(|| {
        let waiter: &'static Waiter = Box::leak(Box::new(Waiter { armed: Mutex::new(None), changed: Condvar::new() }));
        std::thread::Builder::new().name("call-deadline".into()).spawn(move || run(waiter)).expect("deadline thread");
        waiter
    })
}

fn run(waiter: &'static Waiter) {
    let mut armed = waiter.armed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        armed = match armed.as_ref().map(|a| a.at.saturating_duration_since(Instant::now())) {
            None => waiter.changed.wait(armed).unwrap_or_else(std::sync::PoisonError::into_inner),
            Some(left) if left > Duration::ZERO => waiter.changed.wait_timeout(armed, left).unwrap_or_else(std::sync::PoisonError::into_inner).0,
            Some(_) => {
                let Armed { generation, signal, .. } = armed.take().expect("armed");
                EXPIRED.store(generation, Ordering::Release);
                signal.set_deadline(true);
                armed
            }
        };
    }
}

/// Call GENERATION (nonzero) starts with BUDGET before its quit.
// HOST(logged-inverse): the agent call's deadline: arming logs the previous pair, replay
// re-arms it; its waiter thread is in-process (rule 5)
pub fn arm(signal: Arc<QuitSignal>, generation: u64, budget: Duration) {
    CURRENT.store(generation, Ordering::Release);
    let waiter = waiter();
    *waiter.armed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Armed { generation, at: Instant::now() + budget, signal });
    waiter.changed.notify_one();
}

/// The call ended: its deadline, passed or not, reaches nothing more.
// HOST(logged-inverse): the agent call's deadline: arming logs the previous pair, replay
// re-arms it (L1 §2.3)
pub fn disarm(signal: &QuitSignal) {
    CURRENT.store(0, Ordering::Release);
    if let Some(waiter) = WAITER.get() {
        *waiter.armed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        waiter.changed.notify_one();
    }
    signal.set_deadline(false);
}

/// A call's deadline its parked turn took away (`suspend`), until it
/// resumes (`resume`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Suspended {
    generation: u64,
    at: Instant,
}

impl Suspended {
    /// When it passes.
    // HOST(pure): reads the suspended deadline, no host access
    pub(crate) fn at(&self) -> Instant {
        self.at
    }
}

/// The current call's deadline, if one is armed, taken away with its
/// turn as it parks: no call is current meanwhile, so what the host runs
/// beside the parked turn neither takes it nor quits for it.
// HOST(logged-inverse): the agent call's deadline: taken away as its turn parks, put back
// by `resume' as it resumes (L1 §2.3)
pub(crate) fn suspend(signal: &QuitSignal) -> Option<Suspended> {
    let generation = CURRENT.load(Ordering::Acquire);
    if generation == 0 { return None; }
    let armed = WAITER.get().and_then(|waiter| {
        let armed = waiter.armed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        waiter.changed.notify_one();
        armed
    });
    // Taking the alarm under the current generation distinguishes a
    // pending expiry from one already delivered as Lisp's quit-flag.
    let pending = signal.take_deadline();
    CURRENT.store(0, Ordering::Release);
    let at = if pending { Instant::now() } else { armed?.at };
    Some(Suspended { generation, at })
}

/// SUSPENDED's call current again as its turn resumes: armed for what is
/// left of it, or passed now if it passed meanwhile.
// HOST(logged-inverse): the agent call's deadline: put back as its turn resumes, taken away
// again by `suspend' or `disarm' (L1 §2.3)
pub(crate) fn resume(signal: Arc<QuitSignal>, suspended: Suspended) {
    let Suspended { generation, at } = suspended;
    let left = at.saturating_duration_since(Instant::now());
    if !left.is_zero() { return arm(signal, generation, left); }
    CURRENT.store(generation, Ordering::Release);
    EXPIRED.store(generation, Ordering::Release);
    signal.set_deadline(true);
}

// HOST(pure): looks at the deadline flags
pub(crate) fn expired_is_current() -> bool {
    let current = CURRENT.load(Ordering::Acquire);
    current != 0 && EXPIRED.load(Ordering::Acquire) == current
}
