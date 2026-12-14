//! Hash writes record new strong edges. A weak table is dirtied instead
//! so the next mark can apply its keep rule.
use super::{DIRTY, ImageSet, OLD, Table, Value};

/// Values a table's log holds before it gives up: only a native loop that
/// never polls puts so many between two collections.
pub(super) const LOG_GIVES_UP: usize = 1 << 19;

/// The keys and values put into a table's old strong hash tables since the
/// last collection. Apart from the entries, so a `Stores` can hold it beside
/// a `&mut HashTable`.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(super) struct Barrier {
    values: Vec<Value>,
    /// The log overflowed and was dropped: it records nothing until the next
    /// collection, which must not trust the generations.
    lost: bool,
}

/// Whether V can name an entry of a table: an object, a cons, a closure or a
/// cell, by its physical tag, and neither nil nor t, which share two of them.
#[inline]
fn names_entry(v: Value) -> bool {
    (0b0001_1101u64 >> (v.0 & 7)) & 1 != 0 && v.0 > Value::TRUE.0
}

impl Barrier {
    /// An old strong table now names NEW. It can reach an unmarked young
    /// entry or frozen region, so log it until the next collection.
    #[cold]
    #[inline(never)]
    fn record(&mut self, new: Value) {
        if self.lost { return; }
        self.values.push(new);
        if self.values.len() >= LOG_GIVES_UP {
            *self = Self { lost: true, ..Self::default() };
        }
    }
}

/// The barrier of the object a `HashTable` lives in, for that table's writing
/// methods to tell each key and value they put in.
pub(crate) struct Stores<'t> {
    barrier: &'t mut Barrier,
    color: &'t mut u8,
    /// A weak table's entries are no strong edges: the table is dirtied, for
    /// the next collection's weak rounds.
    weak: bool,
    /// An image table's word of the remembered bitmap and its bit: a put sets
    /// no DIRTY, so it is remembered here, whatever is put (a symbol of an
    /// obarray of its own, which only a full reclaims, too).
    image: Option<(&'t mut u64, u64)>,
}

impl<'t> Stores<'t> {
    #[inline]
    pub(super) fn at(
        i: usize, weak: bool, color: &'t mut u8, barrier: &'t mut Barrier,
        image: &'t mut ImageSet,
    ) -> Self {
        let image = (i < image.len).then(|| (&mut image.remembered[i / 64], 1 << (i % 64)));
        Self { barrier, color, weak, image }
    }
    #[inline]
    pub(crate) fn stored(&mut self, new: Value) {
        if self.weak {
            *self.color |= DIRTY;
            return;
        }
        if let Some((word, bit)) = &mut self.image { **word |= *bit; }
        if *self.color & OLD != 0 && names_entry(new) { self.barrier.record(new); }
    }
}

impl<T> Table<T> {
    /// The keys and values put into old strong hash tables since the last
    /// collection.
    pub(crate) fn logged(&self) -> &[Value] {
        &self.barrier.values
    }
    /// The log overflows, as a native loop of puts with no poll makes it.
    #[cfg(test)]
    pub(crate) fn lose_the_log(&mut self) {
        self.barrier.lost = true;
    }
    /// Whether the log overflowed since the last collection, and is void.
    pub(crate) fn log_lost(&self) -> bool {
        self.barrier.lost
    }
}
