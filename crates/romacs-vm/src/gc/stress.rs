//! Collector stress modes and fault injection for this process.
//! World images retain the previous padding but refresh the process settings.
use crate::Vm;

/// Forced movement and in-place stress are independent settings.
/// A request to move every collection takes precedence over in-place stress.
#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub(super) struct Compaction {
    /// Every collection compacts ([`crate::Vm::set_gc_moving`]): the fixtures that
    /// prove rooting under the moving collector.
    pub(super) always: bool,
    /// Stress collections free in place instead of moving
    /// (`ROMACS_GC_INPLACE`): free entries are reused at once, so a Value a
    /// native frame kept names something else.
    pub(super) inplace: bool,
}

/// Test mode: every Nth Lisp entry (`threaded::execute_args`) collects and
/// moves every live object, so a heap Value a native frame kept in a Rust
/// local across the call becomes a wrong object. Enabled by
/// `ROMACS_GC_STRESS=N` or [`crate::Vm::set_gc_stress`]; off (0) by default.
#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Stress {
    every: u32,
    entries: u32,
    /// Dead fillers the last collection left at the front of each arena.
    pads: usize,
    /// The collection about to run is a forced one.
    pub(super) shift: bool,
    /// `ROMACS_GC_VERIFY`: a freed entry is poisoned and never reused
    /// (`Table::sweep`), so a stale reference to it is seen, not hidden by
    /// the entry's next tenant.
    pub(crate) verify: bool,
    pub(super) compaction: Compaction,
    /// Mark on this many threads, whatever the process would
    /// (`ROMACS_GC_WORKERS` or [`crate::Vm::set_gc_threads`]); 0 leaves that to it.
    pub(crate) threads: usize,
    /// Automatic collections may be minors: on, unless `ROMACS_GC_MINOR` is
    /// 0 or [`crate::Vm::set_gc_minor`] says otherwise.
    pub(super) minor: bool,
    /// Faults a test plants in this VM's collections, and no other's.
    #[cfg(test)]
    pub(crate) faults: Faults,
    /// Graves this VM's collections have handed the dropper (or held, for a
    /// test that holds them), for a test to ask.
    #[cfg(test)]
    pub(crate) buried: usize,
    /// The last mark's weak rounds and `lambda_lists` entries traced, for a
    /// test to ask.
    #[cfg(test)]
    pub(crate) last_mark: (usize, usize),
    /// The buffers, and the holders of char-table nodes (`shares_nodes`),
    /// the last minor read, for a test to ask.
    #[cfg(test)]
    pub(crate) minor_holders_read: [usize; 2],
}

/// What a test breaks in a collection, to see a check catch it.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Faults {
    /// No string's properties handed over, in what both marks share.
    pub(crate) skip_properties: bool,
    /// The first chunk a pool worker takes panics.
    pub(crate) worker_panics: bool,
    pub(crate) allocate: AllocationFaults,
    /// A minor panics once it has begun, before its mark.
    pub(crate) minor_panics: bool,
}

/// Inject a cons allocation after marking, when the tables must stay put.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct AllocationFaults {
    pub(crate) before_scan: bool,
    pub(crate) before_sweep: bool,
}

impl Stress {
    pub(super) fn from_env() -> Self {
        // HOST(std::env::var, pure): stress interval for this process, reread on restore
        let every = std::env::var("ROMACS_GC_STRESS").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
        // HOST(std::env::var_os, pure): poison freed entries in this process, reread on restore
        let verify = std::env::var_os("ROMACS_GC_VERIFY").is_some_and(|v| !v.is_empty() && v != "0");
        // HOST(std::env::var, pure): worker count for this process, reread on restore
        let threads = std::env::var("ROMACS_GC_WORKERS").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
        // HOST(std::env::var_os, pure): stress collections may free in place, reread on restore
        let inplace = std::env::var_os("ROMACS_GC_INPLACE").is_some_and(|v| !v.is_empty() && v != "0");
        // HOST(std::env::var_os, pure): allow automatic minor collections, reread on restore
        let minor = std::env::var_os("ROMACS_GC_MINOR").is_none_or(|v| v != "0");
        let compaction = Compaction { inplace, ..Compaction::default() };
        Self { every, verify, compaction, threads, minor, ..Self::default() }
    }
    /// This process's test mode, from its environment, for a VM a world
    /// carried here: the fillers the last collection left stay counted.
    pub(crate) fn rearm(&mut self) {
        let fresh = Self::from_env();
        self.every = fresh.every;
        self.entries = 0;
        self.verify = fresh.verify;
        self.threads = fresh.threads;
        self.compaction.inplace = fresh.compaction.inplace;
        self.minor = fresh.minor;
        // A child or a restored VM plants none of its parent's faults.
        #[cfg(test)]
        { self.faults = Faults::default(); }
    }
    /// Changing the interval resets the counter and forced shift. Preserve
    /// the other modes and any faults the test has already planted.
    pub(super) fn set_interval(&mut self, every: u32) {
        let Self { verify, compaction, threads, minor, .. } = *self;
        *self = Self {
            every, verify, compaction, threads, minor,
            #[cfg(test)]
            faults: self.faults,
            #[cfg(test)]
            buried: self.buried,
            ..Self::default()
        };
    }

    /// Compaction is a long stall that no key can end. A normal sweep
    /// gives back its dead tail without moving anything.
    pub(super) fn compacts(&self, requested: bool) -> bool {
        requested || self.compaction.always || (self.every > 0 && !self.compaction.inplace)
    }

    /// Count one Lisp entry. A forced shift survives intervening calls
    /// until a collection can run.
    pub(crate) fn due(&mut self) -> bool {
        if self.every == 0 {
            return false;
        }
        self.entries += 1;
        let due = self.entries.is_multiple_of(self.every);
        self.shift |= due;
        due
    }
    /// Fillers for the next collection: a forced one changes the count from
    /// the last, so every object with no other garbage below it moves.
    pub(super) fn take_pads(&mut self) -> usize {
        let pads = match std::mem::take(&mut self.shift) {
            false => 0,
            true if self.pads == 1 => 2,
            true => 1,
        };
        self.pads = pads;
        pads
    }
}

impl Vm {
    /// Collect every Nth Lisp entry. Zero disables the interval without
    /// changing the verify or moving modes.
    pub fn set_gc_stress(&mut self, every: u32) {
        self.gc.stress.set_interval(every);
    }
    /// Mark on N threads, in this VM, for a test. A process that may fork
    /// must not (`gc_mark::set_workers`).
    pub fn set_gc_threads(&mut self, n: usize) {
        self.gc.stress.threads = n;
    }
    /// Turn `ROMACS_GC_VERIFY` on or off, for a fixture that needs free
    /// entries reused (or quarantined).
    pub fn set_gc_verify(&mut self, verify: bool) {
        self.gc.stress.verify = verify;
    }
    /// Let automatic collections be minors, or not (`ROMACS_GC_MINOR`).
    pub fn set_gc_minor(&mut self, minor: bool) {
        self.gc.stress.minor = minor;
    }
    /// Make every collection compact, as stress collections do, or return
    /// to compacting on demand (`will_compact`).
    pub fn set_gc_moving(&mut self, moving: bool) {
        self.gc.stress.compaction.always = moving;
    }
}

#[cfg(test)]
mod tests {
    use super::Stress;

    #[test]
    fn explicit_compaction_overrides_in_place_stress() {
        let mut stress = Stress::default();
        assert!(!stress.compacts(false));
        stress.set_interval(1);
        assert!(stress.compacts(false));
        stress.compaction.inplace = true;
        assert!(!stress.compacts(false));
        assert!(stress.compacts(true));
        stress.compaction.always = true;
        assert!(stress.compacts(false));
        stress.set_interval(0);
        assert!(stress.compacts(false));
        stress.compaction.always = false;
        stress.set_interval(1);
        assert!(!stress.compacts(false));
    }
}
