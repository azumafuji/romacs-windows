//! Heap accounting and the allocation limits set by embedders and workers.
use super::{CONS_BYTES, CollectionLog, GcTimes, HeapStats, Stress};

/// GC accounting, timing, log, pacing, and stress state (`gc.rs`).
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Accounting {
    pub(crate) stats: HeapStats,
    /// Where the last collection's time went (`romacs--gc-phases').
    pub(crate) times: GcTimes,
    /// The collections since the usage log last read them.
    pub(crate) collection_log: CollectionLog,
    pub(crate) retained: usize,
    /// Payload bytes (string text, vector slots) allocated since the last
    /// collection, which GNU charges to `consing_until_gc' with the objects
    /// themselves (alloc.c make_uninit_multibyte_string, allocate_vectorlike).
    pub(crate) payload_bytes: usize,
    /// The payload (`data::payload_bytes`) the last full's mark traced:
    /// with `retained', the live heap the proportional rule paces by, so
    /// a big kept vector or string spaces out the collections that trace it.
    pub(crate) marked_payload: usize,
    /// Compiled code units (IR ops, lowered instructions) the last
    /// collection traced: with `retained', what a collection traverses.
    pub(crate) code: usize,
    /// An embedder's pacing floor (`set_collection_floor'), which replaces
    /// the Lisp pacing variables while set.
    pub(crate) floor: Option<usize>,
    /// The payload the last collection kept, as allocation charges it
    /// (`data::payload_bytes`), measured only for a job's budget
    /// (`job_live`).
    pub(crate) retained_payload: usize,
    /// In a child forked for one job: the heap it was forked with and the
    /// growth over it allowed, in objects (`set_job_budget`).
    pub(super) job_budget: Option<(usize, usize)>,
    /// Test mode: a moving collection at every Nth Lisp entry (`gc.rs`).
    pub(crate) stress: Stress,
}

impl Accounting {
    pub(crate) fn new() -> Self {
        Self { stress: Stress::from_env(), ..Self::default() }
    }

    /// A forked job's growth allowance takes precedence over an embedder's
    /// pacing floor. Without either, the Lisp thresholds govern collection.
    pub(super) fn budget_override(&self) -> Option<usize> {
        if let Some((base, objects)) = self.job_budget {
            return Some(objects.saturating_sub(self.job_live().saturating_sub(base)).max(1));
        }
        self.floor.map(|floor| self.retained.saturating_mul(2).max(floor).saturating_sub(self.retained))
    }

    /// In a child forked for one job: BYTES of growth over the heap it was
    /// forked with, at the collector's charge per object, pace its
    /// collections in place of the default rule. A collection in a child
    /// rewrites what it shares with its zygote, so an ordinary job should
    /// never run one; its garbage dies with the process.
    pub(crate) fn set_job_budget(&mut self, bytes: usize) {
        let objects = (bytes / CONS_BYTES as usize).max(1);
        self.job_budget = Some((self.job_live(), objects));
    }
    /// What the last collection kept, in objects at the collector's charge:
    /// the retained objects and the payload allocation charged for them.
    fn job_live(&self) -> usize {
        self.retained + self.retained_payload / CONS_BYTES as usize
    }
    /// Whether what survived the last collection alone exceeds the job's
    /// budget: the child's memory is exhausted.
    pub(super) fn job_over_budget(&self) -> bool {
        self.job_budget.is_some_and(|(base, objects)| self.job_live().saturating_sub(base) > objects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_pays_for_growth_after_fork_and_overrides_the_floor() {
        let mut gc = Accounting { retained: 4, ..Accounting::default() };
        assert_eq!(gc.budget_override(), None);
        gc.floor = Some(10);
        assert_eq!(gc.budget_override(), Some(6));
        gc.set_job_budget(3 * CONS_BYTES as usize);
        assert_eq!(gc.budget_override(), Some(3));
        gc.retained_payload += CONS_BYTES as usize;
        assert_eq!(gc.budget_override(), Some(2));
        gc.retained += 2;
        assert!(!gc.job_over_budget());
        assert_eq!(gc.budget_override(), Some(1));
        gc.retained += 1;
        assert!(gc.job_over_budget());
    }
}
