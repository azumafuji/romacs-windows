//! Indexes of the growing lists Lisp keeps and reads as plain lists
//! (`features`, the timer lists, a Custom group's members, a theme's
//! settings, `current-load-list`'s end), so that a lookup or a change
//! finds its cell without walking the list. Each is derived from its list
//! and is current exactly while no collection has run and nothing has
//! stored into a cell or object it watches (`table::watch`); else it is
//! made again from the list. The lists stay the truth: what Lisp writes
//! to them it writes as GNU's code does.
//! An index holds Values as bits only, read while it is current.
use crate::{Result, Value, Vm, table::watch::Watch};

pub(crate) mod custom;
pub(crate) mod features;
pub(crate) mod load_list;
pub(crate) mod timers;

/// The kinds of index, each watching for itself: a store a timer list
/// sees leaves `features`' index current.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Features,
    Timers,
    IdleTimers,
    LoadList,
    Groups,
    Themes,
    Syntax,
}

/// When an index of a kind was made current: the collections, and the
/// stores into the conses and objects its kind watches.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Stamp([u64; 3]);

#[derive(Default)]
pub(crate) struct ListIndexes {
    features: Option<features::FeatureIndex>,
    load_list: Option<load_list::LoadList>,
    /// `timer-list`'s and `timer-idle-list`'s.
    timers: [Option<timers::TimerIndex>; 2],
    groups: custom::Indexes<custom::Group>,
    themes: custom::Indexes<custom::Theme>,
}

impl Vm {
    /// What KIND's indexes compare their stamps with.
    pub(crate) fn list_stamp(&self, kind: Kind) -> Stamp {
        let kind = kind as usize;
        Stamp([self.forwarded.collection_epoch, self.conses.watch.stores(kind), self.objects.watch.stores(kind)])
    }
    /// Cells added in front of STOP, or the whole list when STOP is nil.
    /// A short prefix can extend an existing index. A longer one rebuilds it.
    fn index_cells(&self, mut tail: Value, stop: Value) -> impl Iterator<Item = Result<(Value, Value)>> + '_ {
        let limit = if stop == Value::NIL { self.list_limit() } else { 64 };
        (0..=limit).map_while(move |n| {
            if tail == stop { return None; }
            let cell = std::mem::replace(&mut tail, stop);
            Some(self.cons_pair(cell).and_then(|(entry, rest)| {
                if n == limit { return Err("circular list".into()); }
                tail = rest;
                Ok((cell, entry))
            }))
        })
    }

    /// Only private conses and objects can change. Frozen entries are
    /// outside the tables, as are some entries a collection discarded.
    fn change_watches(&mut self, kind: Kind, values: impl IntoIterator<Item = Value>,
                      change: fn(&mut Watch, usize, usize)) {
        for value in values {
            if let Some(i) = value.index_if(3).filter(|&i| i < self.conses.len()) {
                change(&mut self.conses.watch, i, kind as usize);
            } else if let Some(i) = value.object_index_if().filter(|&i| i < self.objects.len()) {
                change(&mut self.objects.watch, i, kind as usize);
            }
        }
    }
    /// Watch every cons stored as a `syntax-table` text property on buffer INDEX
    /// when its property generation moved, returning the syntax-cons store count.
    pub(crate) fn watch_syntax_properties(&mut self, index: usize) -> u64 {
        let conses: Vec<_> = if let crate::data::Object::Buffer(b) = &self.objects[index] {
            let prop_gen = b.syntax_unset_cache().1;
            let mut idx = b.syntax.borrow_mut();
            if idx.watched_prop_gen == prop_gen {
                Vec::new()
            } else {
                idx.watched_prop_gen = prop_gen;
                let syn_k = crate::store_val::store_key(crate::properties::Key::SYNTAX_TABLE);
                if b.store().has_prop_key(syn_k) {
                    b.store()
                        .prop_runs(0..b.len_bytes())
                        .filter_map(|(_, set)| set.get(syn_k))
                        .map(|prop| self.store_pool.resolve(&prop.value))
                        .filter(|v| v.tag_is(3))
                        .collect()
                } else {
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        self.change_watches(Kind::Syntax, conses, Watch::watch);
        self.conses.watch.stores(Kind::Syntax as usize)
    }
}
