//! Proportional memory of live workers. Reading `smaps_rollup` walks a
//! process's page tables, so the evaluator samples the pool off-thread
//! after the first dispatch.
use super::{Result, Vm, Worker};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

pub(super) struct PoolMemory {
    /// The processes to measure, as the evaluator last saw them.
    // CELL(Plain)
    pids: Mutex<Vec<i32>>,
    kilobytes: AtomicU64,
}

fn live_pid(worker: &Worker) -> Option<i32> {
    (worker.status.is_none() && worker.pid != 0).then_some(worker.pid)
}

/// A page shared by workers counts once across the sum.
fn kilobytes(pids: impl Iterator<Item = i32>) -> u64 {
    pids.filter_map(crate::host::process_pss).sum()
}

impl PoolMemory {
    /// Measure every half second until the owning VM is gone.
    fn sample(memory: &Weak<Self>) {
        // HOST(thread): the pool's memory sampler thread, which holds no Vm
        crate::host::lower_priority(crate::host::Priority::Worker);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let Some(memory) = memory.upgrade() else { return };
            let pids = memory.pids.lock().unwrap_or_else(PoisonError::into_inner).clone();
            memory.kilobytes.store(kilobytes(pids.into_iter()), Ordering::Relaxed);
        }
    }
}

impl Vm {
    /// Measure worker ID or the entire pool now, in kilobytes.
    pub(crate) fn isolate_pss(&self, id: Option<u64>) -> Result<u64> {
        let workers = &self.isolates.workers;
        if let Some(id) = id {
            let worker = workers.get(&id).ok_or_else(|| format!("no isolate {id}"))?;
            return Ok(live_pid(worker).and_then(crate::host::process_pss).unwrap_or(0));
        }
        Ok(kilobytes(workers.values().filter_map(live_pid)))
    }

    /// The latest sample in kilobytes. Only the first call measures here.
    pub(crate) fn isolate_pool_memory(&mut self) -> u64 {
        let pids: Vec<_> = self.isolates.workers.values().filter_map(live_pid).collect();
        if let Some(memory) = &self.isolates.pool_memory {
            *memory.pids.lock().unwrap_or_else(PoisonError::into_inner) = pids;
            return memory.kilobytes.load(Ordering::Relaxed);
        }
        let total = kilobytes(pids.iter().copied());
        let memory = Arc::new(PoolMemory { pids: Mutex::new(pids), kilobytes: total.into() });
        let sampler = Arc::downgrade(&memory);
        // Without the thread the figure stays as first measured.
        // HOST(pure): starts a thread of this process, no outside resource (rule 5)
        let _ = std::thread::Builder::new().name("romacs-pool-memory".into()).stack_size(64 * 1024).spawn(move || PoolMemory::sample(&sampler));
        self.isolates.pool_memory = Some(memory);
        total
    }
}
