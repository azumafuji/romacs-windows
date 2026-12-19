//! Buffer referrer index: windows, per-buffer marker/overlay chains, and
//! a weak `AnchorId -> marker object index` map for O(1) marker lookup.
use crate::{HashMap, Value, data::Object, table};
use romacs_store::AnchorId;

/// The objects that name a buffer, by index in `objects` (`Vm::referrers`).
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Referrers {
    /// Every window.
    pub(crate) windows: Vec<usize>,
    /// Each buffer's markers and overlays, by the buffer's index: GNU's
    /// `BUF_MARKERS` and overlay tree.
    pub(super) chains: HashMap<usize, Chain>,
}

/// One buffer's markers and overlays. A member may since have moved to
/// another buffer or died, or be listed again after it came back.
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(super) struct Chain {
    pub(super) members: Vec<usize>,
    /// The length when members that left were last dropped.
    pub(super) pruned: usize,
    /// Weak `(origin, serial) -> marker object index` map. Not a strong GC
    /// root; updated on compaction/sweep in `forward`/`forget` and pruned
    /// alongside `members`.
    markers: HashMap<(u32, u32), usize>,
    /// Marker object indices attached before their `anchor` was assigned
    /// (e.g. `indirect.rs`), drained lazily on marker lookup.
    unindexed: Vec<usize>,
}

impl Chain {
    fn index_marker(&mut self, i: usize, anchor: Option<AnchorId>) {
        if let Some(a) = anchor {
            self.markers.insert((a.origin, a.serial), i);
        } else {
            self.unindexed.push(i);
        }
    }

    fn sync_unindexed(&mut self, buffer: Value, objects: &table::Table<Object>) {
        if self.unindexed.is_empty() {
            return;
        }
        let mut pending = Vec::new();
        for i in self.unindexed.drain(..) {
            if let Some(Object::Marker(m)) = objects.get(i) && m.buffer == buffer {
                if let Some(a) = m.anchor {
                    self.markers.insert((a.origin, a.serial), i);
                } else {
                    pending.push(i);
                }
            }
        }
        self.unindexed = pending;
    }

    fn prune(&mut self, buffer: Value, objects: &table::Table<Object>) {
        self.members.retain(|&i| match objects.get(i) {
            Some(Object::Marker(m)) => m.buffer == buffer,
            Some(Object::Overlay(o)) => o.buffer == buffer,
            _ => false,
        });
        self.members.sort_unstable();
        self.members.dedup();
        self.pruned = self.members.len();
        self.sync_unindexed(buffer, objects);
        self.markers.retain(|&(origin, serial), &mut i| {
            matches!(
                objects.get(i),
                Some(Object::Marker(m)) if m.buffer == buffer && m.anchor == Some(AnchorId { origin, serial })
            )
        });
    }
}

impl Referrers {
    /// Note OBJECT, at index I, if it names a buffer.
    pub(crate) fn list(&mut self, i: usize, object: &Object) {
        match object {
            Object::Window(_) => self.windows.push(i),
            Object::Marker(m) => {
                if let Some(chain) = self.attach(m.buffer, i) {
                    chain.index_marker(i, m.anchor);
                }
            }
            Object::Overlay(o) => {
                self.attach(o.buffer, i);
            }
            _ => {}
        }
    }

    /// List the object at index I in BUFFER's chain, returned.
    fn attach(&mut self, buffer: Value, i: usize) -> Option<&mut Chain> {
        let chain = self.chains.entry(chain_key(buffer)?).or_default();
        chain.members.push(i);
        Some(chain)
    }

    /// Record INDEX as a referrer of BUFFER, indexing any marker anchor and
    /// pruning the chain when it has doubled since its last prune.
    pub(super) fn note(&mut self, buffer: Value, index: usize, objects: &table::Table<Object>) {
        let Some(chain) = self.attach(buffer, index) else { return };
        if let Some(Object::Marker(m)) = objects.get(index) {
            chain.index_marker(index, m.anchor);
        }
        if chain.members.len() >= 2 * chain.pruned.max(32) {
            chain.prune(buffer, objects);
        }
    }

    /// Drain any unindexed markers for the buffer indices in OWNERS.
    pub(super) fn sync_markers(&mut self, owners: &[usize], objects: &table::Table<Object>) {
        for &owner in owners {
            if let Some(chain) = self.chains.get_mut(&owner) {
                chain.sync_unindexed(Value::reference(owner + 1, 0), objects);
            }
        }
    }

    /// O(1) lookup of the live marker object index owning ANCHOR in OWNERS.
    pub(super) fn marker_index(
        &self,
        owners: &[usize],
        anchor: AnchorId,
        objects: &table::Table<Object>,
    ) -> Option<usize> {
        let key = (anchor.origin, anchor.serial);
        for &owner in owners {
            let Some(chain) = self.chains.get(&owner) else { continue };
            let Some(&i) = chain.markers.get(&key) else { continue };
            let buffer = Value::reference(owner + 1, 0);
            if matches!(objects.get(i), Some(Object::Marker(m)) if m.buffer == buffer && m.anchor == Some(anchor)) {
                return Some(i);
            }
        }
        None
    }

    /// After a collection that moved the heap: each entry at the index TO
    /// gives it, or gone with what died (None).
    pub(crate) fn forward(&mut self, to: impl Fn(usize) -> Option<usize>) {
        self.windows = self.windows.iter().filter_map(|&i| to(i)).collect();
        self.chains = std::mem::take(&mut self.chains)
            .into_iter()
            .filter_map(|(buffer, mut chain)| {
                chain.members = chain.members.iter().filter_map(|&i| to(i)).collect();
                chain.pruned = chain.pruned.min(chain.members.len());
                chain.markers.retain(|_, i| {
                    if let Some(next) = to(*i) {
                        *i = next;
                        true
                    } else {
                        false
                    }
                });
                chain.unindexed = chain.unindexed.iter().filter_map(|&i| to(i)).collect();
                Some((to(buffer)?, chain))
            })
            .collect();
    }

    /// The sweep has already set each dead slot's colour, but its
    /// object still identifies the kind and the table is not yet cut.
    pub(crate) fn forget(&mut self, mut dead: impl Iterator<Item = usize>, objects: &table::Table<Object>) {
        use Object::{Buffer, ByteBuffer, Marker, Overlay, Window};
        if !dead.any(|i| matches!(objects[i],
            Window(_) | Marker(_) | Overlay(_) | Buffer(_) | ByteBuffer(_))) {
            return;
        }
        let live = |&i: &usize| !objects.is_free(i);
        self.windows.retain(live);
        self.chains.retain(|buffer, chain| {
            if !live(buffer) { return false; }
            chain.members.retain(live);
            chain.pruned = chain.pruned.min(chain.members.len());
            chain.markers.retain(|_, i| live(i));
            chain.unindexed.retain(live);
            true
        });
    }
}

/// The key of BUFFER's chain: its index in `objects`, or None for nil.
fn chain_key(buffer: Value) -> Option<usize> {
    buffer.index_if(0)?.checked_sub(1)
}
