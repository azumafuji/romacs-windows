//! The open documents: what any worker needs to open its own handle, and
//! what is computed once per document and shared.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use crate::mupdf_doc::Summary;
use crate::{DocId, DocInfo, Error};

/// The path, revision and password a document was opened with: also its
/// identity, so a file rewritten in place opens afresh.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Source {
    pub(crate) path: PathBuf,
    pub(crate) revision: Option<(u64, std::time::SystemTime)>,
    pub(crate) password: Option<String>,
}

/// One open document.
pub(crate) struct Entry {
    pub(crate) source: Source,
    pub(crate) info: DocInfo,
    pub(crate) sizes: OnceLock<Arc<Vec<(f32, f32)>>>,
    pub(crate) labels: OnceLock<Arc<Vec<Option<String>>>>,
}

/// How a caller holds a document open: a pin until `close`, as a view
/// holds it, or a lease until released, as one question holds it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Hold {
    Pin,
    Lease,
}

/// How many documents nobody holds stay open, the least recently released
/// closed first: enough for a reader going back and forth between a few
/// books to find them warm, and no more however many it has read.
pub(crate) const IDLE_KEEP: usize = 8;

struct Slot {
    entry: Arc<Entry>,
    pinned: bool,
    leases: usize,
}

#[derive(Default)]
struct Table {
    next: u64,
    by_source: HashMap<Source, DocId>,
    slots: HashMap<DocId, Slot>,
    /// Documents open but held by nobody, least recently released first.
    idle: VecDeque<DocId>,
}

impl Table {
    /// Takes `hold` on `id`, which leaves the idle list if it was there.
    fn hold(&mut self, id: DocId, hold: Hold) -> Option<DocInfo> {
        let slot = self.slots.get_mut(&id)?;
        match hold {
            Hold::Pin => slot.pinned = true,
            Hold::Lease => slot.leases += 1,
        }
        let info = slot.entry.info.clone();
        self.idle.retain(|idle| *idle != id);
        Some(info)
    }

    fn remove(&mut self, id: DocId) {
        if let Some(slot) = self.slots.remove(&id) {
            self.by_source.remove(&slot.entry.source);
        }
        self.idle.retain(|idle| *idle != id);
    }
}

/// The open documents, shared by the engine and its workers.
#[derive(Default)]
pub(crate) struct Registry {
    table: Mutex<Table>,
}

/// Locks `mutex`, taking its state over from a thread that panicked.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Registry {
    /// `source`'s info, with `hold` taken on it, if it is open.
    pub(crate) fn find(&self, source: &Source, hold: Hold) -> Option<DocInfo> {
        let mut table = lock(&self.table);
        let id = *table.by_source.get(source)?;
        table.hold(id, hold)
    }

    pub(crate) fn entry(&self, id: DocId) -> Result<Arc<Entry>, Error> {
        lock(&self.table)
            .slots
            .get(&id)
            .map(|slot| Arc::clone(&slot.entry))
            .ok_or(Error::NotOpen(id))
    }

    pub(crate) fn is_open(&self, id: DocId) -> bool {
        lock(&self.table).slots.contains_key(&id)
    }

    /// Records `source` as open, unless an open raced this one in first,
    /// and takes `hold` on it. Returns its info, and whether this call made
    /// the entry.
    pub(crate) fn register(&self, source: Source, summary: Summary, hold: Hold) -> (DocInfo, bool) {
        let mut table = lock(&self.table);
        if let Some(id) = table.by_source.get(&source).copied()
            && let Some(info) = table.hold(id, hold)
        {
            return (info, false);
        }
        table.next += 1;
        let info = DocInfo {
            id: DocId(table.next),
            pages: summary.pages,
            title: summary.title,
            first_page: summary.first_page,
        };
        let entry = Entry {
            source: source.clone(),
            info: info.clone(),
            sizes: OnceLock::new(),
            labels: OnceLock::new(),
        };
        let slot = Slot {
            entry: Arc::new(entry),
            pinned: hold == Hold::Pin,
            leases: usize::from(hold == Hold::Lease),
        };
        table.by_source.insert(source, info.id);
        table.slots.insert(info.id, slot);
        (info, true)
    }

    /// Ends a lease on `id`. A document then held by nobody joins the idle
    /// list; the documents that leaves more than `keep` idle are forgotten,
    /// and returned for the engine to drop.
    pub(crate) fn release(&self, id: DocId, keep: usize) -> Vec<DocId> {
        let mut table = lock(&self.table);
        let Some(slot) = table.slots.get_mut(&id) else {
            return Vec::new();
        };
        slot.leases = slot.leases.saturating_sub(1);
        if slot.pinned || slot.leases > 0 {
            return Vec::new();
        }
        table.idle.push_back(id);
        let excess = table.idle.len().saturating_sub(keep);
        let evicted: Vec<DocId> = table.idle.drain(..excess).collect();
        for &gone in &evicted {
            table.remove(gone);
        }
        evicted
    }

    pub(crate) fn forget(&self, id: DocId) {
        lock(&self.table).remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: &str) -> Source {
        Source {
            path: PathBuf::from(path),
            revision: None,
            password: None,
        }
    }

    fn summary() -> Summary {
        Summary {
            pages: 3,
            title: None,
            first_page: (1.0, 1.0),
        }
    }

    #[test]
    fn the_same_source_keeps_its_id_until_forgotten() {
        let registry = Registry::default();
        let (first, made) = registry.register(source("/a.pdf"), summary(), Hold::Pin);
        assert!(made);
        let (again, made) = registry.register(source("/a.pdf"), summary(), Hold::Pin);
        assert!(!made);
        assert_eq!(first.id, again.id);
        assert_eq!(registry.find(&source("/a.pdf"), Hold::Pin), Some(first.clone()));
        registry.forget(first.id);
        assert!(!registry.is_open(first.id));
        assert_eq!(registry.find(&source("/a.pdf"), Hold::Pin), None);
        let (reopened, _) = registry.register(source("/a.pdf"), summary(), Hold::Pin);
        assert_ne!(reopened.id, first.id);
    }

    #[test]
    fn released_documents_stay_idle_up_to_keep_then_go_oldest_first() {
        let registry = Registry::default();
        let ids: Vec<DocId> = ["/a", "/b", "/c"]
            .iter()
            .map(|path| registry.register(source(path), summary(), Hold::Lease).0.id)
            .collect();
        assert!(registry.release(ids[0], 2).is_empty());
        assert!(registry.release(ids[1], 2).is_empty());
        assert_eq!(registry.release(ids[2], 2), [ids[0]]);
        assert!(!registry.is_open(ids[0]));
        assert_eq!(registry.find(&source("/a"), Hold::Lease), None);
        // Leased again, an idle document leaves the idle list, so the next
        // release evicts the other one.
        assert_eq!(registry.find(&source("/b"), Hold::Lease).map(|i| i.id), Some(ids[1]));
        let (d, _) = registry.register(source("/d"), summary(), Hold::Lease);
        assert_eq!(registry.release(d.id, 2), Vec::<DocId>::new());
        assert_eq!(registry.release(ids[1], 2), [ids[2]]);
    }

    #[test]
    fn held_documents_are_never_evicted() {
        let registry = Registry::default();
        let (pinned, _) = registry.register(source("/pinned"), summary(), Hold::Pin);
        let (leased, _) = registry.register(source("/leased"), summary(), Hold::Lease);
        // A view opening a document a question holds pins it too.
        let (both, _) = registry.register(source("/both"), summary(), Hold::Lease);
        assert_eq!(registry.find(&source("/both"), Hold::Pin).map(|i| i.id), Some(both.id));
        assert_eq!(registry.find(&source("/leased"), Hold::Lease).map(|i| i.id), Some(leased.id));
        assert!(registry.release(leased.id, 0).is_empty());
        assert!(registry.release(both.id, 0).is_empty());
        assert!(registry.release(pinned.id, 0).is_empty());
        assert!(registry.is_open(pinned.id) && registry.is_open(leased.id) && registry.is_open(both.id));
        assert_eq!(registry.release(leased.id, 0), [leased.id]);
        assert!(registry.release(DocId(999), 0).is_empty());
    }
}
