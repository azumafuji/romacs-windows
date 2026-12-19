//! `CHARACTER_WIDTH` (buffer.h, character.h): the one rule Romacs counts a
//! character's columns by, wherever it counts them: `char-width`,
//! `string-width`, `current-column`, `format`'s precision, the mode line,
//! the pane headers, the mini-window and the display's glyphs.  A non-ASCII
//! character takes its `char-width-table` entry (international/
//! characters.el builds the table), a control character two columns under
//! `ctl-arrow` and four without, a tab `tab-width` columns or the next tab
//! stop.  The variables are read once per scan into this value, which
//! needs no VM, so a character costs a table lookup at most.
use crate::char_table::{CharTable, CharTableView};
use crate::data::Object;
use crate::{Known, Result, Value, Vm};
use std::hash::{Hash, Hasher};

/// Exact identity of a parentless [`WidthRule`], without hashing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct WidthIdentity {
    tab: usize,
    ctl_arrow: bool,
    table: Option<(u64, u64)>,
}

#[derive(Clone)]
pub(crate) struct WidthRule {
    /// `SANE_TAB_WIDTH`.
    pub(crate) tab: usize,
    /// `char-width-table`, then its parents: a table without a parent,
    /// as the standard one, costs no allocation.
    table: Option<CharTableView>,
    parents: Vec<CharTableView>,
    ctl_arrow: bool,
    /// The tables' identities and writes, and `ctl-arrow`: what changes
    /// whenever the rule does (`Columns::key`).
    key: u64,
    /// Exact identity when no parent table participates; `None` bypasses caching.
    identity: Option<WidthIdentity>,
}

/// A layout in character cells counts a character's columns by the rule.
impl romacs_layout_input::Columns for WidthRule {
    fn key(&self) -> u64 { self.key }
    fn columns(&self, ch: char) -> u32 { u32::try_from(self.width(ch as u32)).unwrap_or(u32::MAX) }
}

impl WidthRule {
    /// Keep a view and revision of the same tables, including at most
    /// 64 parents even if Lisp has built a cycle.
    pub(crate) fn from_tables<'a>(tab: Value, ctl_arrow: Value, tables: impl Iterator<Item = &'a CharTable>) -> Self {
        let tab = tab.index_value().filter(|n| (1..=1000).contains(n)).unwrap_or(8);
        let ctl_arrow = !matches!(ctl_arrow, Value::NIL | Value::UNBOUND);
        let mut key = rustc_hash::FxHasher::default();
        ctl_arrow.hash(&mut key);
        let mut table = None;
        let mut first_edits = None;
        let mut parents = Vec::new();
        for entry in tables.take(65) {
            let edits = entry.edits();
            edits.hash(&mut key);
            if table.is_none() {
                first_edits = Some(edits);
                table = Some(entry.view());
            } else {
                parents.push(entry.view());
            }
        }
        let identity = parents.is_empty().then_some(WidthIdentity { tab, ctl_arrow, table: first_edits });
        Self { tab, table, parents, ctl_arrow, key: key.finish(), identity }
    }

    /// Exact identity when no parent table participates; `None` bypasses caching.
    pub(crate) const fn exact_identity(&self) -> Option<WidthIdentity> {
        self.identity
    }

    // A parent's slot applies only where all earlier tables returned nil.
    fn width_span(&self, code: usize) -> (usize, usize, usize) {
        let (mut lo, mut hi) = (128, usize::MAX);
        for table in self.table.iter().chain(&self.parents) {
            let (value, from, to) = table.span(code);
            lo = lo.max(from);
            hi = hi.min(to);
            if value != Value::NIL {
                let width = value.integer_value().map_or(1, |w| usize::try_from(w).unwrap_or(1000).min(1000));
                return (lo, hi, width);
            }
        }
        (lo, hi, 1)
    }

    pub(crate) fn advance(&self, mut column: usize, text: &str) -> usize {
        let (mut lo, mut hi, mut width) = (1, 0, 0);
        for c in text.chars() {
            if c.is_ascii() {
                column += self.columns(u32::from(c), column);
            } else {
                let code = c as usize;
                if code < lo || code > hi {
                    (lo, hi, width) = self.width_span(code);
                }
                column += width;
            }
        }
        column
    }

    /// C's columns, a tab `tab-width` of them (`char_width`'s count).
    pub(crate) fn width(&self, c: u32) -> usize {
        match c {
            0x20..=0x7e => 1,
            0x80.. => self.width_span(c as usize).2,
            0x09 => self.tab,
            0x0a => 0,
            _ => if self.ctl_arrow { 2 } else { 4 },
        }
    }
    /// C's columns when it starts at COLUMN: a tab reaches the next stop
    /// (`scan_for_column`'s count).
    pub(crate) fn columns(&self, c: u32, column: usize) -> usize {
        if c == 0x09 { self.tab - column % self.tab } else { self.width(c) }
    }
    /// Tab stops every TAB columns, `ctl-arrow` on, and every other
    /// non-ASCII character one column: character.c's defaults.
    #[cfg(test)]
    pub(crate) fn plain(tab: usize) -> WidthRule {
        WidthRule {
            tab,
            table: None,
            parents: vec![],
            ctl_arrow: true,
            key: 0,
            identity: Some(WidthIdentity { tab, ctl_arrow: true, table: None }),
        }
    }
    /// The columns of S's characters, tabs counted from column 0.
    pub(crate) fn string_columns(&self, s: &str) -> usize {
        self.advance(0, s)
    }
}

impl Vm {
    /// The current buffer's width rule.
    pub(crate) fn width_rule(&mut self) -> Result<WidthRule> {
        let mut read = |k| { let slot = self.known_slot(k); self.variable_value(slot) };
        let tab = read(Known::TabWidth)?;
        let ctl_arrow = read(Known::CtlArrow)?;
        let mut next = read(Known::CharWidthTable)?;
        let tables = std::iter::from_fn(|| {
            let Object::CharTable(table) = self.object_if(next)? else { return None };
            next = table.parent();
            Some(table.as_ref())
        });
        Ok(WidthRule::from_tables(tab, ctl_arrow, tables))
    }
    /// BUFFER's width rule, its own `tab-width' and `ctl-arrow'.
    pub(crate) fn buffer_width_rule(&mut self, buffer: Value) -> Result<WidthRule> {
        let saved = self.replace_buffer_cell(buffer);
        let rule = self.width_rule();
        self.set_buffer_cell(saved);
        rule
    }
}

#[cfg(test)]
mod tests {
    use super::{CharTable, Value, Vm, WidthRule};

    #[test]
    fn width_spans_respect_parent_and_child_boundaries() {
        let mut child = CharTable::new(Value::NIL);
        let mut parent = CharTable::new(Value::NIL);
        parent.set_range(128, 65535, Value::expect_fixnum(2)).unwrap();
        child.set('字' as usize, Value::expect_fixnum(0)).unwrap();
        parent.set('λ' as usize, Value::expect_fixnum(3)).unwrap();
        let rule = WidthRule::from_tables(Value::NIL, Value::TRUE, [&child, &parent].into_iter());
        for text in ["界字界", "界λ界", "字λ字", "λaλ", "字界\tλ界", "界😀界"] {
            let expected = text.chars().fold(5, |col, c| col + rule.columns(u32::from(c), col));
            assert_eq!(rule.advance(5, text), expected, "{text}");
        }
    }

    #[test]
    fn parent_edits_change_the_key_without_changing_a_frozen_width() {
        let child = CharTable::new(Value::NIL);
        let mut parent = CharTable::new(Value::NIL);
        let wide = '界' as usize;
        parent.set(wide, Value::expect_fixnum(2)).unwrap();
        let before = WidthRule::from_tables(Value::NIL, Value::TRUE, [&child, &parent].into_iter());
        parent.set(wide, Value::expect_fixnum(3)).unwrap();
        let after = WidthRule::from_tables(Value::NIL, Value::TRUE, [&child, &parent].into_iter());
        assert_ne!(before.key, after.key);
        assert_eq!(before.string_columns("界"), 2);
        assert_eq!(after.string_columns("界"), 3);
        let cycle = WidthRule::from_tables(Value::NIL, Value::TRUE, std::iter::repeat(&child));
        assert_eq!(cycle.parents.len(), 64);
    }

    #[test]
    fn measuring_another_buffers_local_widths_restores_the_current_buffer() {
        let mut vm = Vm::new();
        vm.eval_source("(setq tab-width 9 ctl-arrow t)").unwrap();
        let other = vm.eval_source_raw(r#"(save-current-buffer
            (set-buffer (get-buffer-create "*other widths*"))
            (setq tab-width 3 ctl-arrow nil)
            (current-buffer))"#).unwrap();
        let selected = vm.buffer_cell();
        assert_eq!(vm.buffer_width_rule(other).unwrap().string_columns("\t\x01"), 7);
        assert_eq!(vm.buffer_cell(), selected);
        assert_eq!(vm.width_rule().unwrap().string_columns("\t\x01"), 11);
    }

    #[test]
    fn exact_identity_tracks_tab_ctl_arrow_table_edits_and_bypasses_parents() {
        let mut first = CharTable::new(Value::NIL);
        let second = CharTable::new(Value::NIL);
        let tab4 = Value::expect_fixnum(4);
        let plain8 = WidthRule::plain(8);
        let plain4 = WidthRule::plain(4);
        let no_arrow = WidthRule::from_tables(Value::NIL, Value::NIL, std::iter::empty());
        assert_ne!(plain8.exact_identity(), plain4.exact_identity());
        assert_ne!(plain8.exact_identity(), no_arrow.exact_identity());
        let with_first = WidthRule::from_tables(Value::NIL, Value::TRUE, [&first].into_iter());
        let with_second = WidthRule::from_tables(Value::NIL, Value::TRUE, [&second].into_iter());
        let with_first_tab4 = WidthRule::from_tables(tab4, Value::TRUE, [&first].into_iter());
        assert_ne!(plain8.exact_identity(), with_first.exact_identity());
        assert_ne!(with_first.exact_identity(), with_second.exact_identity());
        assert_ne!(with_first.exact_identity(), with_first_tab4.exact_identity());
        first.set('界' as usize, Value::expect_fixnum(2)).unwrap();
        let edited_first = WidthRule::from_tables(Value::NIL, Value::TRUE, [&first].into_iter());
        assert_ne!(with_first.exact_identity(), edited_first.exact_identity());
        let with_parent = WidthRule::from_tables(Value::NIL, Value::TRUE, [&first, &second].into_iter());
        assert_eq!(with_parent.exact_identity(), None);
    }
}
