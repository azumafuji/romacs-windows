//! GNU category.c: category tables are char-tables of purpose
//! `category-table` whose entries are 128-bit category sets (bool-vectors).
//! Extra slot 0 holds the 95 category docstrings (` ` to `~`), slot 1 the
//! `equal` hash table that interns category sets.
use super::{Fault, Leaf, Value, data};
use crate::char_table::CharTable;
use crate::prim::Out;

const STANDARD: &str = "#:vm2-standard-category-table";

impl Leaf<'_> {
    fn category_set(&mut self) -> Out {
        let bits = data::BoolVector::new(128, false).map_err(Fault::Error)?;
        Ok(self.bool_vector_from(bits))
    }

    /// `Fmake_category_table`: empty sets as the default and in each top slot.
    fn empty_category_table(&mut self, purpose: Value, slots: usize) -> Out {
        let mut table = CharTable::new(purpose);
        table.initialize(slots, Value::NIL).map_err(Fault::Error)?;
        table.set_default(self.category_set()?);
        let width = crate::char_table::CharTableNode::WIDTHS[0];
        for start in (0..CharTable::LEN).step_by(width) {
            table.set_range(start, start + width - 1, self.category_set()?).map_err(Fault::Error)?;
        }
        let table = self.vm.allocate_object(data::Object::CharTable(Box::new(table)));
        let docs = self.vector(&[Value::NIL; 95]);
        self.char_table_extra(table, Value::expect_fixnum(0), Some(docs))?;
        Ok(table)
    }

    pub(crate) fn make_category_table(&mut self) -> Out {
        let purpose = self.intern(CharTable::CATEGORY);
        let slots = self.char_table_extra_count(purpose)?;
        self.empty_category_table(purpose, slots)
    }

    pub(crate) fn standard_category_table(&mut self) -> Out {
        let slot = self.vm.slot(STANDARD);
        if matches!(self.vm.var(slot), Value::UNBOUND | Value::NIL) {
            // GNU creates this table before Lisp can change the slot count.
            let purpose = self.intern(CharTable::CATEGORY);
            let table = self.empty_category_table(purpose, CharTable::CATEGORY_SLOTS)?;
            self.vm.set_var(slot, table);
        }
        Ok(self.vm.var(slot))
    }

    pub(crate) fn is_category_table(&mut self, value: Value) -> bool {
        let purpose = self.intern(CharTable::CATEGORY);
        matches!(self.vm.object_if(value), Some(data::Object::CharTable(t)) if t.purpose() == purpose)
    }

    /// The current buffer's table (BVAR `category_table`).
    pub(crate) fn current_category_table(&mut self) -> Out {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let table = match &self.vm.objects[index] {
            data::Object::Buffer(b) => b.category_table,
            data::Object::ByteBuffer(b) => b.category_table,
            _ => unreachable!("buffer_index validates"),
        };
        if table == Value::NIL { self.standard_category_table() } else { Ok(table) }
    }

    pub(crate) fn set_current_category_table(&mut self, table: Value) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        match self.vm.objects.entry_mut(index) {
            data::Object::Buffer(b) => b.category_table = table,
            data::Object::ByteBuffer(b) => b.category_table = table,
            _ => unreachable!("buffer_index validates"),
        }
        Ok(())
    }

    /// `CHAR_HAS_CATEGORY` of C in TABLE.
    pub(crate) fn char_has_category(&mut self, table: Value, c: usize, category: u8) -> std::result::Result<bool, Fault> {
        let set = self.char_table_element(table, c)?;
        Ok(self.bool_vector_ref(set).ok().and_then(|bits| bits.get(usize::from(category))).unwrap_or(false))
    }

    /// `check_category_table`: nil is the current buffer's table.
    pub(crate) fn check_category_table(&mut self, table: Value) -> Out {
        if table == Value::NIL { return self.current_category_table(); }
        if self.is_category_table(table) { Ok(table) } else { Err(Fault::Wrong("category-table-p", table)) }
    }

    /// TABLE, checked, for reading: private or frozen.
    fn category_table_ref(&self, table: Value) -> Result<&CharTable, Fault> {
        match self.vm.object(table).map_err(Fault::Error)? {
            data::Object::CharTable(t) => Ok(t),
            _ => unreachable!("checked category table"),
        }
    }

    pub(crate) fn category_docstring(&mut self, table: Value, category: u8) -> Out {
        let docs = self.char_table_extra(table, Value::expect_fixnum(0), None)?;
        self.vector_get(docs, Value::expect_fixnum(category - b' '))
    }

    pub(crate) fn set_category_docstring(&mut self, table: Value, category: u8, doc: Value) -> std::result::Result<(), Fault> {
        let docs = self.char_table_extra(table, Value::expect_fixnum(0), None)?;
        self.vector_set(docs, Value::expect_fixnum(category - b' '), doc).map(|_| ())
    }

    /// `hash_get_category_set`: one shared set per distinct contents.
    fn intern_category_set(&mut self, table: Value, set: Value) -> Out {
        let mut hash = self.char_table_extra(table, Value::expect_fixnum(1), None)?;
        if hash == Value::NIL {
            hash = self.vm.allocate_object(data::Object::HashTable(Box::new(
                crate::hash::HashTable::new(crate::hash::Test::Equal, crate::hash::Weakness::None, 65))));
            self.char_table_extra(table, Value::expect_fixnum(1), Some(hash))?;
        }
        if let Some((key, _)) = self.vm.completion_hash_find(hash, set)? { return Ok(key); }
        self.vm.declaration_hash_put(hash, set, Value::NIL).map_err(Fault::Error)?;
        Ok(set)
    }

    /// `Fmodify_category_entry` over [START, END], one slot range at a time.
    pub(crate) fn modify_category_entry(&mut self, table: Value, start: usize, end: usize, category: usize, add: bool) -> std::result::Result<(), Fault> {
        let mut start = start;
        while start <= end {
            let (set, _, to) = self.char_table_mut(table)?.span(start).map_err(Fault::Error)?;
            let to = to.min(end);
            let mut bits = self.bool_vector(set)?;
            if bits.get(category) != Some(add) {
                bits.set(category, add);
                let copy = self.bool_vector_from(bits);
                let set = self.intern_category_set(table, copy)?;
                self.char_table_mut(table)?.set_range(start, to, set).map_err(Fault::Error)?;
            }
            start = to + 1;
        }
        Ok(())
    }

    /// `copy_category_table`: fresh sets everywhere, a fresh docstring vector.
    pub(crate) fn copy_category_table(&mut self, table: Value) -> Out {
        let docs = self.char_table_extra(table, Value::expect_fixnum(0), None)?;
        let docs = self.vector_values(docs)?;
        let mut copy = self.category_table_ref(table)?.clone();
        let entries = copy.entry_values();
        let mut copies = Vec::with_capacity(entries.len());
        for value in entries {
            copies.push(match self.bool_vector(value) { Ok(bits) => self.bool_vector_from(bits), Err(_) => value });
        }
        let mut next = copies.into_iter();
        copy.map_entries(&mut |value| if let Some(item) = next.next() { *value = item; });
        if let Ok(bits) = self.bool_vector(copy.default()) { copy.set_default(self.bool_vector_from(bits)); }
        copy.set_extra(0, self.vector_from(docs));
        Ok(self.vm.allocate_object(data::Object::CharTable(Box::new(copy))))
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn category_slots_exist_before_the_first_category_table() -> crate::Result<()> {
        let mut vm = Vm::new();
        assert_eq!(vm.heap_stats().live_objects, 0);
        let property = "(get 'category-table 'char-table-extra-slots)";
        assert_eq!(vm.eval_source(property)?.as_integer()?, 2);
        assert!(vm.eval_source("(char-table-extra-slot (make-char-table 'category-table) 1)")?.is_nil());
        vm.eval_source("(put 'category-table 'char-table-extra-slots 3)")?;
        assert!(vm.eval_source("(char-table-extra-slot (make-category-table) 2)")?.is_nil());
        assert_eq!(vm.eval_source(property)?.as_integer()?, 3);
        Ok(())
    }

    #[test]
    fn only_the_registered_category_symbol_has_startup_properties() -> crate::Result<()> {
        let mut vm = Vm::new();
        assert!(vm.eval_source("(fboundp 'category-table)")?.is_t());
        assert!(vm.eval_source(r#"(symbol-plist (make-symbol "category-table"))"#)?.is_nil());
        assert!(vm.eval_source("(equal (symbol-plist 'category-table) '(char-table-extra-slots 2))")?.is_t());
        Ok(())
    }

    #[test]
    fn category_table_factories_see_the_initial_count_without_a_prior_get() -> crate::Result<()> {
        for table in ["(make-char-table 'category-table)", "(make-category-table)"] {
            let query = format!("(char-table-extra-slot {table} 1)");
            assert!(Vm::new().eval_source(&query)?.is_nil(), "{table}");
        }
        Ok(())
    }

    #[test]
    fn first_put_preserves_and_first_setplist_replaces_category_properties() -> crate::Result<()> {
        let mut vm = Vm::new();
        vm.eval_source("(put 'category-table 'custom 7)")?;
        assert!(vm.eval_source("(equal (symbol-plist 'category-table) '(char-table-extra-slots 2 custom 7))")?.is_t());
        let mut vm = Vm::new();
        vm.eval_source("(put 'category-table 'char-table-extra-slots 3)")?;
        assert!(vm.eval_source("(char-table-extra-slot (make-category-table) 2)")?.is_nil());
        let mut vm = Vm::new();
        vm.eval_source("(setplist 'category-table nil)")?;
        assert!(vm.eval_source("(get 'category-table 'char-table-extra-slots)")?.is_nil());
        assert!(vm.eval_source("(condition-case nil (make-category-table) (args-out-of-range t))")?.is_t());
        Ok(())
    }

    #[test]
    fn category_table_factories_follow_the_compiler_property_override() -> crate::Result<()> {
        let mut vm = Vm::new();
        let value = vm.eval_source(
            "(let ((overriding-plist-environment '((category-table char-table-extra-slots 3))))
               (list (get 'category-table 'char-table-extra-slots)
                     (char-table-extra-slot (make-category-table) 2)
                     (char-table-extra-slot (make-char-table 'category-table) 2)))"
        )?;
        assert_eq!(value.display()?, "(3 nil nil)");
        assert_eq!(vm.eval_source("(get 'category-table 'char-table-extra-slots)")?.as_integer()?, 2);
        Ok(())
    }

    #[test]
    fn changing_the_slot_count_only_affects_new_category_tables() -> crate::Result<()> {
        let mut vm = Vm::new();
        for (count, error) in [
            ("0", "args-out-of-range"), ("nil", "args-out-of-range"),
            ("-1", "wrong-type-argument"), ("'bad", "wrong-type-argument"),
        ] {
            let check = format!("(put 'category-table 'char-table-extra-slots {count})
                (condition-case nil (make-category-table) ({error} t))");
            assert!(vm.eval_source(&check)?.is_t(), "{count}");
        }
        assert_eq!(vm.eval_source("(length (char-table-extra-slot (standard-category-table) 0))")?.as_integer()?, 95);
        Ok(())
    }
}
