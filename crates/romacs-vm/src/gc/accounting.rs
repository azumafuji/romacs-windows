//! Heap accounting and the allocation limits set by embedders and workers.
use super::{metrics::{CollectionLog, GcTimes, HeapStats}, stress::Stress};
use crate::{Value, Vm, forwarded::Forwarded, request_code::RequestCode};

/// Bytes charged per heap object against `gc-cons-threshold`: GNU's cons.
const CONS_BYTES: u8 = 16;
/// Allocation between the running engine's requests to poll for a
/// collection (`Allocation::poll_requested`).
const POLL_STEP: u64 = 256 << 10;
/// Bytes handed out since the last collection that make a minor due: 256K
/// objects at a cons's charge. A late poll adds up to `POLL_STEP`.
const MINOR_BYTES: u64 = (256 << 10) * CONS_BYTES as u64;
/// GNU's floor under `gc-cons-threshold` (alloc.c:5747, `GC_DEFAULT_THRESHOLD` / 10).
const MIN_CONS_THRESHOLD: i64 = 80_000;
/// Traced heaps a collection waits for, per unit of `gc-cons-percentage`:
/// GNU's 0.1 collects after one traced heap (VM2-GC-PACING).
const DEFERRAL_SCALE: f64 = 10.0;
/// The most traced heaps a large setting can defer by.
const MAX_DEFERRAL: f64 = 18.0;

/// GC ratios and elapsed seconds are doubles. Keep counters exact until
/// the calculation, including whole-cons payload charges.
#[expect(clippy::cast_precision_loss, reason = "GC measurements round counts above 2^53 to the nearest representable double")]
pub(super) fn metric(count: u64) -> f64 {
    count as f64
}

/// A table can keep only whole entries from its share of a collection budget.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss,
    reason = "floor nonnegative budgets to whole slots, saturating at usize::MAX")]
pub(super) fn table_slack(budget: f64) -> usize {
    budget as usize
}

/// `gc-cons-percentage` P as traced heaps to wait for, in proportion up to
/// `MAX_DEFERRAL`; a negative or NaN P leaves only the threshold, as GNU's does.
fn deferral(p: f64) -> f64 {
    if p.is_nan() { 0.0 } else { (p * DEFERRAL_SCALE).clamp(0.0, MAX_DEFERRAL) }
}

/// What the funnels count as they hand entries out (`Vm::alloc_cons` and its
/// siblings, data.rs).
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Allocation {
    /// Bytes the funnels have handed out, ever. Two meters read it: the
    /// memory profiler's (profiler.rs), which table growth no longer
    /// measures, and the engine's request to poll (`Allocation::poll_requested`).
    /// So every funnel adds what it allocates, whatever its kind.
    pub(crate) allocated: u64,
    /// Where ALLOCATED next asks the running engine to poll: `POLL_STEP`
    /// past the last settled request, or 0 to poll now (`Allocation::request_poll`).
    poll_at: u64,
    /// GNU's consing counters, ever (`memory-use-counts`).
    pub(crate) consed: Consed,
    /// The next collection compacts (`Vm::collect_compacting`).
    pub(crate) compact: bool,
    /// A full collection was explicitly requested (e.g. frozen regions under
    /// id pressure, `Allocation::request_full_collection`).
    pub(crate) collect_full: bool,
    /// ALLOCATED when the last collection ended: what was handed out since
    /// is the young, and makes a minor due (`Accounting::minor_due`).
    pub(crate) collected_at: u64,
    /// The epoch the last collection ended at (`crate::epoch`): storage
    /// stamped below it holds only what that collection, or one before,
    /// promoted.
    pub(crate) since: u64,
}

/// Counters for `memory-use-counts`. The symbol table counts symbols.
/// Text properties have no interval objects to count (VM2-MEMCOUNT1).
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Consed {
    pub(crate) conses: u64,
    pub(crate) floats: u64,
    pub(crate) vector_cells: u64,
    pub(crate) reused_symbols: u64,
    pub(crate) string_chars: u64,
    pub(crate) strings: u64,
}

impl Allocation {
    /// Bytes handed out since the last collection, full or minor.
    fn young_bytes(&self) -> u64 {
        self.allocated - self.collected_at
    }

    pub(super) fn minor_late(&self) -> f64 {
        metric(self.young_bytes().saturating_sub(MINOR_BYTES)) / f64::from(CONS_BYTES)
    }

    /// Whether the running engine should poll at its next tick: allocation
    /// passed another `POLL_STEP` since the last settled request, or
    /// something asked for a poll.
    #[inline]
    pub(crate) fn poll_requested(&self) -> bool {
        self.allocated >= self.poll_at
    }
    /// Ask the running engine, or the one it returns to, to poll soon.
    pub(crate) fn request_poll(&mut self) {
        self.poll_at = 0;
    }
    /// Ask for a full collection at the next ordinary safepoint (e.g. when
    /// frozen region ids cross `frozen::COLLECT_AT`).
    pub(crate) fn request_full_collection(&mut self) {
        self.collect_full = true;
        self.request_poll();
    }
    /// A poll or a collection settled the request: the next is `POLL_STEP`
    /// of allocation away.
    pub(crate) fn settle_poll(&mut self) {
        self.poll_at = self.allocated + POLL_STEP;
    }

    pub(super) fn collected(&mut self) {
        self.collected_at = self.allocated;
        self.settle_poll();
    }
}

fn threshold_objects(vars: &Forwarded) -> f64 {
    let bytes = vars.gc_cons_threshold().max(MIN_CONS_THRESHOLD);
    metric(bytes.cast_unsigned()) / f64::from(CONS_BYTES)
}

/// GC accounting, timing, log, pacing, and stress state (`gc.rs`).
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Accounting {
    pub(crate) stats: HeapStats,
    /// Where the last collection's time went (`romacs--gc-phases`).
    pub(crate) times: GcTimes,
    /// The collections since the usage log last read them.
    pub(crate) collection_log: CollectionLog,
    pub(crate) retained: usize,
    /// Payload charged to the next full, including string text and vector
    /// slots (GNU alloc.c `make_uninit_multibyte_string`, `allocate_vectorlike`).
    pub(super) payload_bytes: usize,
    /// The part promoted in this process since the last full.
    #[snapshot(fresh)]
    payload_settled: usize,
    /// The payload (`data::payload_bytes`) the last full's mark traced:
    /// with `retained`, the live heap the proportional rule paces by, so
    /// a big kept vector or string spaces out the collections that trace it.
    pub(crate) marked_payload: usize,
    /// Compiled code units (IR ops, lowered instructions) the last
    /// collection traced: with `retained`, what a collection traverses.
    pub(crate) code: usize,
    /// An embedder's pacing floor (`set_collection_floor`), which replaces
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

    /// The lazy float reported by `gc-elapsed`.
    pub(crate) fn elapsed_seconds(&self) -> f64 {
        metric(self.stats.elapsed_ns) / 1e9
    }

    pub(crate) fn reset_counters(&mut self) {
        self.stats.elapsed_ns = 0;
        self.collection_log = CollectionLog::default();
    }

    #[inline]
    pub(crate) fn charge_payload(&mut self, bytes: usize) {
        self.payload_bytes = self.payload_bytes.saturating_add(bytes);
    }

    /// Replace the nursery's allocation charges with the payload its survivors
    /// hold now. Old entries read again by the mark count as no growth.
    pub(super) fn retain_young_payload(&mut self, marked: usize, rescanned: usize) {
        self.payload_bytes = self.payload_settled;
        self.charge_payload(marked.saturating_sub(rescanned));
    }

    /// Everything still charged after a minor or a promote-all is old.
    pub(super) fn promote_payload(&mut self) {
        self.payload_settled = self.payload_bytes;
    }

    pub(crate) fn reset_promotions(&mut self) {
        self.payload_settled = 0;
    }

    pub(super) fn settle_full(&mut self, retained: usize) {
        self.retained = retained;
        self.payload_bytes = 0;
        self.reset_promotions();
    }

    /// Moving collections and jobs with their own budget require a full.
    fn minor_allowed(&self, allocation: &Allocation) -> bool {
        self.stress.minor && !self.stress.compacts(allocation.compact) && self.job_budget.is_none()
    }

    /// GNU's most-positive-fixnum threshold suppresses automatic minors.
    pub(super) fn minor_due(&self, allocation: &Allocation, vars: &Forwarded) -> bool {
        self.minor_allowed(allocation)
            && allocation.young_bytes() >= MINOR_BYTES
            && vars.gc_cons_threshold() < Value::MAX_FIXNUM
    }

    pub(super) fn minor_chosen(&self, allocation: &Allocation, vars: &Forwarded) -> bool {
        self.minor_due(allocation, vars) || (self.stress.shift && self.minor_allowed(allocation))
    }

    /// The payload charge is in whole conses, in addition to the objects.
    fn allocated_objects(&self, objects: usize) -> f64 {
        let payload = self.payload_bytes / usize::from(CONS_BYTES);
        metric(objects.saturating_sub(self.retained) as u64) + metric(payload as u64)
    }

    /// Avoid looking up `gc-cons-percentage` until the threshold is met.
    pub(super) fn under_threshold(&self, objects: usize, vars: &Forwarded, factor: f64) -> bool {
        self.job_budget.is_none() && self.floor.is_none()
            && factor * self.allocated_objects(objects) < threshold_objects(vars)
    }

    /// A full waits for both the absolute threshold and the live heap's
    /// proportional share. Resolve a bound percentage only if needed.
    pub(super) fn budget(&self, objects: usize, vars: &Forwarded, float: impl FnOnce(Value) -> Option<f64>) -> (f64, f64) {
        let allocated = self.allocated_objects(objects);
        if let Some(budget) = self.budget_override() {
            return (allocated, metric(budget as u64));
        }
        let threshold = threshold_objects(vars);
        let percentage = match vars.gc_cons_percentage() {
            Ok(value) => float(value),
            Err(initial) => Some(initial),
        };
        let proportional = percentage.map_or(0.0, |p| {
            let live = self.retained + self.code + self.marked_payload / usize::from(CONS_BYTES);
            deferral(p) * metric(live as u64)
        });
        (allocated, threshold.max(proportional))
    }

    /// A forked job's growth allowance takes precedence over an embedder's
    /// pacing floor. Without either, the Lisp thresholds govern collection.
    fn budget_override(&self) -> Option<usize> {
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
        let objects = (bytes / usize::from(CONS_BYTES)).max(1);
        self.job_budget = Some((self.job_live(), objects));
    }
    /// What the last collection kept, in objects at the collector's charge:
    /// the retained objects and the payload allocation charged for them.
    fn job_live(&self) -> usize {
        self.retained + self.retained_payload / usize::from(CONS_BYTES)
    }
    /// Whether what survived the last collection alone exceeds the job's
    /// budget: the child's memory is exhausted.
    pub(super) fn job_over_budget(&self) -> bool {
        self.job_budget.is_some_and(|(base, objects)| self.job_live().saturating_sub(base) > objects)
    }
}

impl RequestCode {
    /// The request code compiled since the last collection over its threshold.
    fn collection_share(&self) -> f64 {
        let (used, limit) = self.budget();
        metric(used as u64) / metric(limit as u64)
    }
}

impl Vm {
    /// A primitive's return can act on a request only when this engine
    /// is free to collect. A held request survives for a later poll.
    #[inline]
    pub(crate) fn engine_poll_requested(&self) -> bool {
        self.allocation.poll_requested() && self.may_collect(1)
    }
    /// Read the live Lisp thresholds at each poll (alloc.c:5740-5809).
    /// A full collection waits for both thresholds, a minor for the
    /// nursery budget. See `Accounting::budget` and `Accounting::minor_due`.
    pub(crate) fn collection_due(&self) -> bool {
        self.full_due() || self.gc.minor_due(&self.allocation, &self.forwarded)
    }
    /// In-place stress can force a minor before verification. Heap growth,
    /// scarce region IDs or request code due for retirement require a full.
    pub(crate) fn minor_chosen(&self) -> bool {
        // Owed where it can be paid: only a collection at a request's
        // boundary retires request code and starts the count again.
        let code = self.mutator.stack.at_rest() && self.owner_turns.none_parked()
            && self.request_code.collection_due();
        !self.full_due() && !code && self.gc.minor_chosen(&self.allocation, &self.forwarded)
    }
    /// A request for a full collection overrides normal pacing.
    pub(crate) fn full_due(&self) -> bool {
        // Frozen region ids are scarce (or a test requested a full collection).
        if self.allocation.collect_full {
            return true;
        }
        if self.gc.under_threshold(self.heap_objects(), &self.forwarded, 1.0) { return false; }
        let (allocated, budget) = self.collection_budget();
        allocated >= budget
    }
    /// The objects allocated since the last full and the next full's trigger.
    pub(crate) fn collection_budget(&self) -> (f64, f64) {
        self.gc.budget(self.heap_objects(), &self.forwarded, |value| match self.object_if(value) {
            Some(crate::data::Object::Float(f)) => Some(*f),
            _ => None,
        })
    }
    /// Fraction of the heap or code budget used, whichever is greater.
    /// Only a collection at a request boundary can retire request code.
    pub(crate) fn collection_share(&self) -> f64 {
        let (allocated, budget) = self.collection_budget();
        (allocated / budget).max(self.request_code.collection_share())
    }
    /// Has the share passed 1/FACTOR? With `OBJECTS_ONLY`, ignore code.
    pub(crate) fn collection_share_over(&self, factor: f64, objects_only: bool) -> bool {
        if !objects_only && factor * self.request_code.collection_share() > 1.0 { return true; }
        if self.gc.under_threshold(self.heap_objects(), &self.forwarded, factor) { return false; }
        let (allocated, budget) = self.collection_budget();
        factor * allocated / budget > 1.0
    }
    /// Objects past the automatic trigger now (`CollectionRecord::late`):
    /// a minor's, `MINOR_BYTES` since the last collection, or a full's.
    pub(crate) fn collection_late(&self, minor: bool) -> f64 {
        if minor {
            return self.allocation.minor_late();
        }
        let (allocated, budget) = self.collection_budget();
        (allocated - budget).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_charges_saturate_before_and_after_a_minor() {
        let mut gc = Accounting::default();
        gc.charge_payload(usize::MAX - 1);
        gc.promote_payload();
        gc.charge_payload(2);
        assert_eq!(gc.payload_bytes, usize::MAX);
        gc.retain_young_payload(2, 3);
        assert_eq!(gc.payload_bytes, usize::MAX - 1);
        gc.retain_young_payload(5, 3);
        assert_eq!(gc.payload_bytes, usize::MAX);
    }

    #[test]
    fn promoted_payload_counts_once_until_the_next_full() {
        use crate::prim::Leaf;
        let mut vm = Vm::new();
        vm.collect(&mut []);
        let vector = Leaf::new(&mut vm).vector(&[Value::NIL; 2]);
        vm.promote_all();
        let young = vm.make_lisp_string(vec![b'x'; 32], false);
        assert!(Leaf::new(&mut vm).vector_set(vector, Value::expect_fixnum(0), young).is_ok());
        vm.make_lisp_string(vec![b'y'; 64], false);
        for _ in 0..2 {
            assert!(vm.collect_minor(&[vector]));
            assert_eq!(vm.gc.payload_bytes, 2 * size_of::<Value>() + 32, "the old vector and the string it now holds");
        }
        vm.collect(&mut []);
        assert_eq!(vm.gc.payload_bytes, 0);
        assert!(vm.collect_minor(&[]));
        assert_eq!(vm.gc.payload_bytes, 0);
    }

    #[test]
    fn gc_metrics_round_large_counts_and_keep_whole_slots() {
        let exact = 1_u64 << 53;
        assert_eq!(metric(exact + 1).to_bits(), 9_007_199_254_740_992_f64.to_bits());
        assert_eq!(metric(exact + 3).to_bits(), 9_007_199_254_740_996_f64.to_bits());
        assert_eq!(metric(u64::MAX).to_bits(), 18_446_744_073_709_551_616_f64.to_bits());
        assert_eq!(table_slack(9.75), 9);
        assert_eq!(table_slack(-1.0), 0);
        assert_eq!(table_slack(f64::NAN), 0);
        assert_eq!(table_slack(f64::MAX), usize::MAX);
    }

    #[test]
    fn gc_cons_percentage_defers_in_proportion_without_a_cliff() {
        assert_eq!(DEFERRAL_SCALE.to_bits(), 10.0_f64.to_bits(), "the measured choice (VM2-GC-PACING)");
        assert!((deferral(0.1) - 1.0).abs() < 1e-12, "GNU's default");
        assert!((deferral(0.2) - 2.0).abs() < 1e-12);
        assert!((deferral(0.6) - 6.0).abs() < 1e-12, "gcmh-style settings stay proportional");
        for large in [1.8, 2.0, 1e300, f64::INFINITY] {
            assert_eq!(deferral(large).to_bits(), MAX_DEFERRAL.to_bits(), "{large}");
        }
        assert_eq!(deferral(-0.5).to_bits(), 0.0_f64.to_bits());
        assert_eq!(deferral(f64::NAN).to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn a_job_pays_for_growth_after_fork_and_overrides_the_floor() {
        let mut gc = Accounting { retained: 4, ..Accounting::default() };
        assert_eq!(gc.budget_override(), None);
        gc.floor = Some(10);
        assert_eq!(gc.budget_override(), Some(6));
        gc.set_job_budget(3 * usize::from(CONS_BYTES));
        assert_eq!(gc.budget_override(), Some(3));
        gc.retained_payload += usize::from(CONS_BYTES);
        assert_eq!(gc.budget_override(), Some(2));
        gc.retained += 2;
        assert!(!gc.job_over_budget());
        assert_eq!(gc.budget_override(), Some(1));
        gc.retained += 1;
        assert!(gc.job_over_budget());
    }
}
