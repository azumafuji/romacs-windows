//! Character table contents, parents, defaults and range assignments.
use super::{Fault, HashSet, Leaf, Value, char_table, data};
use crate::prim::Out;

impl Leaf<'_> {
    /// The char table V names, to write (`Vm::char_table_at_mut`).
    pub(crate) fn char_table_mut(&mut self, v: Value) -> std::result::Result<&mut char_table::CharTable, Fault> {
        let i = self.writable_object(v)?;
        Ok(self.vm.char_table_at_mut(i).expect("a checked char-table"))
    }

    /// Existing char-table lookup, including defaults and parent fallback.
    /// Callers validate the Lisp character index before entering the substrate.
    pub fn char_table_element(&self, table: Value, index: usize) -> Out {
        self.vm.char_table_get(table, index).map_err(Fault::Error)
    }

    pub fn char_table_edits(&self, table: Value) -> std::result::Result<u64, Fault> {
        self.vm.char_table_edits(table).map_err(Fault::Error)
    }
    /// TABLE's runs of one value, in character order.
    pub fn char_table_runs(&self, table: Value) -> std::result::Result<Vec<(u32, u32, Value)>, Fault> {
        self.vm.char_table_runs(table).map_err(Fault::Error)
    }

    /// TABLE's own value at INDEX or its default, ignoring the parent.
    pub fn char_table_own_element(&self, table: Value, index: usize) -> Out {
        self.vm.char_table_own(table, index).map_err(Fault::Error)
    }
    pub fn make_char_table(&mut self, purpose: Value, init: Value) -> Out {
        let mut plist = self.symbol_plist(purpose)?;
        let property = self.intern("char-table-extra-slots");
        let mut count = Value::NIL;
        for _ in 0..self.list_limit() {
            let Some((key, tail)) = self.pair(plist) else { break };
            let Some((value, tail)) = self.pair(tail) else { break };
            if key == property { count = value; break; }
            plist = tail;
        }
        let n = if count == Value::NIL { 0 } else {
            count.as_integer().ok().filter(|&n| n >= 0)
                .ok_or_else(|| Fault::Wrong("wholenump", count))? as usize
        };
        let mut table = char_table::CharTable::new(purpose);
        table.initialize(n, init).map_err(Fault::Error)?;
        let slot = self.vm.literal_table_slot(init);
        table.fill(&slot);
        Ok(self.vm.allocate_object(data::Object::CharTable(Box::new(table))))
    }
    pub fn char_table_extra(&mut self, table: Value, n: Value, set: Option<Value>) -> Out {
        let Some(data::Object::CharTable(t)) = self.vm.object_if(table) else {
            return Err(Fault::Wrong("char-table-p", table));
        };
        let i = n.as_integer().map_err(|_| Fault::Wrong("fixnump", n))?;
        if i < 0 || i as usize >= t.extras().len() { return Err(Fault::Range(table, n)); }
        let old = t.extras()[i as usize];
        if let Some(value) = set {
            self.char_table_mut(table)?.set_extra(i as usize, value);
            Ok(value)
        } else { Ok(old) }
    }
    pub fn char_table_subtype(&self, table: Value) -> std::result::Result<Value, Fault> {
        match self.vm.object_if(table) {
            Some(data::Object::CharTable(t)) => Ok(t.purpose()),
            _ => Err(Fault::Wrong("char-table-p", table)),
        }
    }
    pub fn char_table_parent(&mut self, table: Value, parent: Option<Value>) -> Out {
        let Some(data::Object::CharTable(t)) = self.vm.object_if(table) else {
            return Err(Fault::Wrong("char-table-p", table));
        };
        let old = t.parent();
        if let Some(parent) = parent {
            if parent != Value::NIL && !matches!(self.vm.object_if(parent), Some(data::Object::CharTable(_))) {
                return Err(Fault::Wrong("char-table-p", parent));
            }
            let mut next = parent;
            let mut seen = HashSet::default();
            while let Some(data::Object::CharTable(t)) = self.vm.object_if(next) {
                if next == table || !seen.insert(next.0) { return Err(Fault::Error("Attempt to make a chartable be its own parent".into())); }
                next = t.parent();
            }
            self.char_table_mut(table)?.set_parent(parent);
            Ok(parent)
        } else { Ok(old) }
    }
    pub fn set_char_table_range(&mut self, table: Value, range: Value, value: Value) -> Out {
        if !matches!(self.vm.object_if(table), Some(data::Object::CharTable(_))) {
            return Err(Fault::Wrong("char-table-p", table));
        }
        let bounds = if range == Value::NIL { None }
        else if range == Value::TRUE { Some((0, char_table::CharTable::LEN - 1)) }
        else if let Some(c) = range.integer_value().filter(|&n| n >= 0 && n < char_table::CharTable::LEN as i64) {
            Some((c as usize, c as usize))
        } else if let Some((from, to)) = self.pair(range) {
            let character = |v: Value| v.integer_value().filter(|&n| n >= 0 && n < char_table::CharTable::LEN as i64)
                .map(|n| n as usize).ok_or_else(|| Fault::Wrong("characterp", v));
            Some((character(from)?, character(to)?))
        } else { return Err(Fault::Error("Invalid RANGE argument to ‘set-char-table-range’".into())); };
        let slot = self.vm.literal_table_slot(value);
        let t = self.char_table_mut(table)?;
        if let Some((from, to)) = bounds { t.set_range_slot(from, to, slot).map_err(Fault::Error)?; }
        else { t.set_default(value); }
        Ok(value)
    }

    pub fn string_to_syntax(&mut self, string: Value) -> Out {
        let description = self.string_view(string)?;
        Ok(match crate::regexp::parse_syntax_descriptor(&description).map_err(Fault::Error)? {
            None => Value::NIL,
            Some((code, matching)) => self.vm.regexp_syntax_entry(code,
                matching.map_or(Value::NIL, |c| Value::integer(i64::from(c)).unwrap())),
        })
    }
}
