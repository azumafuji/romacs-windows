//! Custom's indexes: a group's members (`custom-add-to-group`'s `member`
//! and `nconc`) and a theme's settings (`custom-push-theme`'s scan and
//! `delq`). Each kind holds an index per group or theme, all made again
//! once a store into a cell any of them watches, or a collection, makes
//! the kind stale. A list of other shapes than Custom makes is walked as
//! GNU walks it.
use super::{Conses, Kind, Stamp, Watch};
use crate::{Value, Vm};
use std::collections::{HashMap, HashSet};

pub(super) struct Indexes<T> {
    stamp: Stamp,
    by_owner: HashMap<u64, T>,
    watched: Vec<Value>,
}

impl<T> Default for Indexes<T> {
    fn default() -> Self {
        Self { stamp: Stamp::default(), by_owner: HashMap::new(), watched: Vec::new() }
    }
}

impl<T> Indexes<T> {
    fn invalidate(&mut self, stamp: Stamp) -> Vec<Value> {
        if stamp == self.stamp { return Vec::new(); }
        self.stamp = stamp;
        self.by_owner.clear();
        std::mem::take(&mut self.watched)
    }
}

/// A group's members, each (OPTION WIDGET) of symbols, and its last cell.
pub(super) struct Group {
    head: Value,
    last: Value,
    members: HashSet<(u64, u64)>,
}

/// A theme has at most one setting for each (PROP SYMBOL ...) key.
pub(super) struct Theme {
    head: Value,
    cells: HashMap<(u64, u64), Value>,
    previous: HashMap<u64, Value>,
}

struct Entry {
    key: (u64, u64),
    // The list cell and both conses holding the key.
    cells: [Value; 3],
    group_pair: bool,
}

fn symbolp(v: Value) -> bool {
    v.tag_is(7) || v == Value::NIL || v == Value::TRUE
}

impl Group {
    fn build(head: Value, entries: impl Iterator<Item = Option<Entry>>, watched: &mut Vec<Value>) -> Option<Self> {
        let mut group = Self { head, last: Value::NIL, members: HashSet::new() };
        for entry in entries {
            let item = entry.filter(|item| item.group_pair)?;
            group.members.insert(item.key);
            group.last = item.cells[0];
            watched.extend(item.cells);
        }
        Some(group)
    }
}

impl Theme {
    /// Prepend settings in list order, linking the old head last. A duplicate
    /// key needs Custom's full walk to choose the last matching setting.
    fn prepend(mut self, head: Value, entries: impl Iterator<Item = Option<Entry>>, watched: &mut Vec<Value>) -> Option<Self> {
        let mut previous = Value::NIL;
        for entry in entries {
            let item = entry?;
            let cell = item.cells[0];
            if self.cells.insert(item.key, cell).is_some() { return None; }
            self.previous.insert(cell.0, previous);
            watched.extend(item.cells);
            previous = cell;
        }
        if self.head != Value::NIL { self.previous.insert(self.head.0, previous); }
        self.head = head;
        Some(self)
    }

    fn location(&self, key: (u64, u64)) -> (Value, Value) {
        self.cells.get(&key).map_or((Value::NIL, Value::NIL), |&cell| (cell, self.previous[&cell.0]))
    }
}

impl<'a> Conses<'a> {
    fn custom_entry(self, cell: Value, entry: Value) -> Option<Entry> {
        let (first, rest) = self.pair_if(entry)?;
        let (second, tail) = self.pair_if(rest)?;
        Some(Entry {
            key: (first.0, second.0),
            cells: [cell, entry, rest],
            group_pair: tail == Value::NIL && symbolp(first) && symbolp(second),
        })
    }

    fn custom_entries(self, head: Value, stop: Value) -> impl Iterator<Item = Option<Entry>> + 'a {
        self.index_cells(head, stop).map(move |pair| {
            let (cell, entry) = pair.ok()?;
            self.custom_entry(cell, entry)
        })
    }
}

impl Vm {
    /// Whether GROUP's MEMBERS hold (OPTION WIDGET), and their last cell
    /// (nil when none); None when MEMBERS have no index.
    pub(crate) fn group_member(&mut self, group: Value, members: Value, [option, widget]: [Value; 2]) -> Option<(bool, Value)> {
        if !symbolp(option) || !symbolp(widget) { return None; }
        let stamp = self.list_stamp(Kind::Groups);
        let stale = self.list_indexes.groups.invalidate(stamp);
        self.change_watches(Kind::Groups, stale, Watch::unwatch);
        // Appending through another group can change a shared list's last cell.
        let rebuild = self.list_indexes.groups.by_owner.get(&group.0)
            .is_none_or(|index| index.head != members || self.cons_pair_if(index.last).is_some_and(|(_, rest)| rest != Value::NIL));
        if rebuild {
            let mut watched = Vec::new();
            let index = Group::build(members, self.conses().custom_entries(members, Value::NIL), &mut watched)?;
            self.change_watches(Kind::Groups, watched.iter().copied(), Watch::watch);
            self.list_indexes.groups.watched.extend(watched);
            self.list_indexes.groups.by_owner.insert(group.0, index);
        }
        let index = &self.list_indexes.groups.by_owner[&group.0];
        Some((index.members.contains(&(option.0, widget.0)), index.last))
    }

    /// GROUP's members are HEAD now, CELL holding ENTRY last.
    pub(crate) fn group_added(&mut self, group: Value, [head, cell, entry]: [Value; 3]) {
        let Some(item) = self.conses().custom_entry(cell, entry) else { return };
        let Some(index) = self.list_indexes.groups.by_owner.get_mut(&group.0) else { return };
        index.members.insert(item.key);
        (index.head, index.last) = (head, cell);
        self.change_watches(Kind::Groups, item.cells, Watch::watch);
        self.list_indexes.groups.watched.extend(item.cells);
        self.list_indexes.groups.stamp = self.list_stamp(Kind::Groups);
    }

    /// The cell of THEME's SETTINGS holding (PROP SYMBOL ...) and the cell
    /// before it (nil when the head), both nil when none does; None when
    /// SETTINGS have no index.
    pub(crate) fn theme_entry(&mut self, theme: Value, settings: Value, key: (u64, u64)) -> Option<(Value, Value)> {
        let stamp = self.list_stamp(Kind::Themes);
        let stale = self.list_indexes.themes.invalidate(stamp);
        self.change_watches(Kind::Themes, stale, Watch::unwatch);
        let mut watched = Vec::new();
        let current = self.list_indexes.themes.by_owner.remove(&theme.0).and_then(|index| {
            let index = if index.head == settings { index } else {
                let entries = self.conses().custom_entries(settings, index.head);
                index.prepend(settings, entries, &mut watched)?
            };
            // Another theme sharing the list may have spliced this cell out.
            let (cell, previous) = index.location(key);
            let linked = cell == Value::NIL || if previous == Value::NIL { cell == settings }
                else { self.cons_pair_if(previous).is_some_and(|(_, rest)| rest == cell) };
            linked.then_some((index, (cell, previous)))
        });
        let (index, found) = if let Some(current) = current { current } else {
            watched.clear();
            let empty = Theme { head: Value::NIL, cells: HashMap::new(), previous: HashMap::new() };
            let index = empty.prepend(settings, self.conses().custom_entries(settings, Value::NIL), &mut watched)?;
            let found = index.location(key);
            (index, found)
        };
        self.change_watches(Kind::Themes, watched.iter().copied(), Watch::watch);
        self.list_indexes.themes.watched.extend(watched);
        self.list_indexes.themes.by_owner.insert(theme.0, index);
        Some(found)
    }

    /// THEME's CELL, before NEXT, left its settings at `theme_entry`, its
    /// key KEY: HEAD is the list now.
    pub(crate) fn theme_removed(&mut self, theme: Value, key: (u64, u64), [cell, next, head]: [Value; 3]) {
        let stamp = self.list_stamp(Kind::Themes);
        let Some(index) = self.list_indexes.themes.by_owner.get_mut(&theme.0) else { return };
        index.cells.remove(&key);
        let previous = index.previous.remove(&cell.0).unwrap_or(Value::NIL);
        if next != Value::NIL { index.previous.insert(next.0, previous); }
        index.head = head;
        self.list_indexes.themes.stamp = stamp;
    }
}

#[cfg(test)]
mod tests {
    use crate::{Value, Vm};

    #[test]
    fn prepended_theme_settings_keep_their_predecessors_and_refuse_duplicates() {
        let mut vm = Vm::new();
        let theme = vm.intern("theme");
        let prop = vm.intern("setting");
        let mut settings = Value::NIL;
        let mut expected = Vec::new();
        for count in [1, 2, 64, 65] {
            for _ in 0..count {
                let name = vm.intern(&format!("arg-{}", expected.len()));
                let entry = vm.list_value(&[prop, name, Value::TRUE]);
                settings = vm.alloc_cons(entry, settings);
                expected.push(((prop.0, name.0), settings));
            }
            let mut previous = Value::NIL;
            for &(key, cell) in expected.iter().rev() {
                assert_eq!(vm.theme_entry(theme, settings, key), Some((cell, previous)));
                previous = cell;
            }
        }
        let (entry, _) = vm.cons_pair(settings).unwrap();
        let repeated = vm.alloc_cons(entry, settings);
        assert_eq!(vm.theme_entry(theme, repeated, expected[0].0), None);
        assert_eq!(vm.theme_entry(theme, settings, expected[0].0), Some((expected[0].1, expected[1].1)));
    }
}
