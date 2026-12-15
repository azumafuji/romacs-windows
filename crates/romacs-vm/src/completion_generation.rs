//! A host can supersede an in-flight fzf completion without touching the VM.

use std::sync::atomic::{AtomicU64, Ordering};

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Make every completion pass in progress stale, so that it stops early:
/// for a host that has newer input than the pass was started for.
pub fn advance_completion_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Capture a pass's generation and report when newer input supersedes it.
pub(crate) fn watch_generation() -> impl Fn() -> bool {
    let generation = GENERATION.load(Ordering::Relaxed);
    move || GENERATION.load(Ordering::Relaxed) != generation
}
