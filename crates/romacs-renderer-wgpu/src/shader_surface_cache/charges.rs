//! What each shader surface costs the media budget, and which surface an
//! over-budget charge evicts.
//!
//! Only surfaces the renderer charges are here: created and resized shader
//! surfaces, and scene placements (never recreatable). A charge outlives
//! texture replacement and goes with the surface's `free`.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
struct Charge {
    bytes: usize,
    /// When the surface was last charged or composited; lower is older.
    stamp: u64,
    /// Whether the renderer can drop it: a declarative surface re-resolves on
    /// the next redisplay walk, an imperative id handed to Lisp cannot.
    recreatable: bool,
}

/// The bytes charged per surface id, with their least-recently-used order.
#[derive(Debug, Default)]
pub(crate) struct SurfaceCharges {
    charges: HashMap<u32, Charge>,
    total: usize,
    clock: u64,
}

impl SurfaceCharges {
    /// Charge surface ID BYTES in place of its earlier charge, as the most
    /// recently used.
    pub(crate) fn charge(&mut self, id: u32, bytes: usize, recreatable: bool) {
        self.uncharge(id);
        self.clock += 1;
        self.charges.insert(id, Charge { bytes, stamp: self.clock, recreatable });
        self.total += bytes;
    }

    /// Drop surface ID's charge, if it has one.
    pub(crate) fn uncharge(&mut self, id: u32) {
        if let Some(charge) = self.charges.remove(&id) {
            self.total -= charge.bytes;
        }
    }

    /// Mark surface ID as just used; an uncharged surface stays uncharged.
    pub(crate) fn touch(&mut self, id: u32) {
        if let Some(charge) = self.charges.get_mut(&id) {
            self.clock += 1;
            charge.stamp = self.clock;
        }
    }

    pub(crate) fn is_recreatable(&self, id: u32) -> bool {
        self.charges.get(&id).is_some_and(|charge| charge.recreatable)
    }

    /// The bytes charged to every surface.
    pub(crate) const fn total(&self) -> usize {
        self.total
    }

    /// The surface to evict while OTHER bytes (images) and these charges
    /// exceed LIMIT, or `None` once they fit or nothing may go.
    ///
    /// Images count as the oldest media and are never evicted here, so a
    /// shortfall they alone cover evicts no surface. Otherwise the oldest
    /// recreatable surface other than SPARE goes, as long as the older media
    /// before it do not already cover the shortfall.
    pub(crate) fn victim(&self, other: usize, limit: usize, spare: u32) -> Option<u32> {
        let shortfall = (other + self.total).checked_sub(limit).filter(|&bytes| bytes > 0)?;
        let mut oldest_first: Vec<(u32, Charge)> =
            self.charges.iter().map(|(&id, &charge)| (id, charge)).collect();
        oldest_first.sort_unstable_by_key(|(_, charge)| charge.stamp);
        let mut covered = other;
        for (id, charge) in oldest_first {
            if covered >= shortfall {
                return None;
            }
            if charge.recreatable && id != spare {
                return Some(id);
            }
            covered += charge.bytes;
        }
        None
    }
}

#[cfg(test)]
#[path = "charges_tests.rs"]
mod tests;
