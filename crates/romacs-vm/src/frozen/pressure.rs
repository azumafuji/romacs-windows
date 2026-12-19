//! When attaching a region asks for a full collection: once half the ids
//! the last full collection left free are taken, so half of them all at
//! first. A collection frees no region a program still holds, so held
//! regions cost one collection each time the free ids halve, never one at
//! every poll (romacs#366); dropped ones still go at the first.
use super::MAX_REGIONS;

/// Half the ids live: with none held, the next engine poll collects, which
/// a tight freeze loop reaches within a budget of a few thousand frozen
/// values.
pub(crate) const COLLECT_AT: usize = MAX_REGIONS / 2;

/// The live regions at which an attachment asks for a full collection,
/// after one that left LIVE.
pub(super) fn collect_at(live: usize) -> usize {
    live + (MAX_REGIONS - live) / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_regions_halve_the_free_ids_before_the_next_collection() {
        assert_eq!(collect_at(0), COLLECT_AT);
        assert_eq!(collect_at(COLLECT_AT), COLLECT_AT + MAX_REGIONS / 4);
        assert_eq!(collect_at(MAX_REGIONS - 2), MAX_REGIONS - 1);
        assert_eq!(collect_at(MAX_REGIONS - 1), MAX_REGIONS - 1);
    }
}
