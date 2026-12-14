use super::{Fault, HashSet, Leaf, Value, char_table, data};
use crate::data::Object;
use crate::char_table::{CharTable, CharTableNode, CharTableNodeHandle, CharTableSlot};

impl Leaf<'_> {
    pub fn standard_case_table(&mut self) -> crate::prim::Out {
        if self.vm.standard_case_tables[0] != Value::NIL {
            return Ok(self.vm.standard_case_tables[0]);
        }
        // GNU casetab.c:init_casetab_once, before Lisp Unicode enrichment.
        // This entire construction is a non-collecting leaf window.
        let purpose = self.intern("case-table");
        let mut values = [Value::NIL; 4];
        for (kind, slot) in values.iter_mut().enumerate() {
            let mut table = char_table::CharTable::new(purpose);
            table.initialize(3, Value::NIL).map_err(Fault::Error)?;
            for byte in 0u8..=127 {
                let mapped = match kind {
                    1 | 3 if byte.is_ascii_lowercase() => byte.to_ascii_uppercase(),
                    1 => byte,
                    _ => byte.to_ascii_lowercase(),
                };
                table.set(usize::from(byte), Value::expect_fixnum(mapped)).map_err(Fault::Error)?;
            }
            self.vm.native_case_serials[kind] = table.serial();
            *slot = self.vm.allocate_object(data::Object::CharTable(Box::new(table)));
        }
        self.char_table_mut(values[0])?.set_extras(&values[1..]);
        self.char_table_mut(values[2])?.set_extra(2, values[3]);
        self.vm.standard_case_tables = values;
        Ok(values[0])
    }

    /// Owned word flags from the current syntax table, ignoring text
    /// syntax properties as GNU's string case conversion does.
    pub(crate) fn casing_word_flags(&mut self, codes: &[u32], defaults: &[u8]) -> std::result::Result<Vec<bool>, Fault> {
        use romacs_regex::SyntaxClass;
        let slot = self.vm.known_captured(crate::known::Known::CaseSymbolsAsWords);
        let value = self.vm.variable_value(slot).map_err(Fault::Error)?;
        let symbols = value != Value::NIL && value != Value::UNBOUND;
        let i = self.vm.buffer_index().map_err(Fault::Error)?;
        let table = match &self.vm.objects[i] {
            data::Object::Buffer(b) => b.syntax_table,
            data::Object::ByteBuffer(b) => b.syntax_table,
            _ => unreachable!("buffer_index validates"),
        };
        let [table, standard] = self.syntax_tables(table).map(|table| self.vm.char_table_reader(table));
        let lookup = |table: &crate::char_table::TableReader<'_>, code| table.get(code).ok().map(|entry| self.vm.syntax_entry_class(entry));
        Ok(codes.iter().zip(defaults).map(|(&code, &default)| {
            let class = lookup(&table, code)
                .or_else(|| lookup(&standard, code))
                .unwrap_or(match default { 1 => SyntaxClass::Word, 2 => SyntaxClass::Symbol, _ => SyntaxClass::Punctuation });
            class == SyntaxClass::Word || (symbols && class == SyntaxClass::Symbol)
        }).collect())
    }
    /// `syntax_prefix_flag_p` of each of CODES in the current buffer's
    /// syntax table, as casing a buffer region reads it.
    pub(crate) fn casing_prefix_flags(&mut self, codes: &[u32]) -> std::result::Result<Vec<bool>, Fault> {
        let i = self.vm.buffer_index().map_err(Fault::Error)?;
        let table = match &self.vm.objects[i] {
            data::Object::Buffer(b) => b.syntax_table,
            data::Object::ByteBuffer(b) => b.syntax_table,
            _ => unreachable!("buffer_index validates"),
        };
        let [table, standard] = self.syntax_tables(table).map(|table| self.vm.char_table_reader(table));
        let code_of = |table: &crate::char_table::TableReader<'_>, code: u32| table.get(code).ok()
            .and_then(|entry| self.vm.cons_pair(entry).ok()).and_then(|(n, _)| n.integer_value());
        Ok(codes.iter().map(|&code| {
            let entry = code_of(&table, code).or_else(|| code_of(&standard, code));
            entry.is_some_and(|n| (n >> 20) & 1 != 0)
        }).collect())
    }
    /// TABLE, a buffer's syntax table or nil, and the standard syntax
    /// table once it is made, each ready to read flat: a reader of
    /// what is no table gives no entry.
    fn syntax_tables(&mut self, table: Value) -> [Value; 2] {
        let standard = self.vm.names.get("#:vm2-standard-syntax").map_or(Value::NIL, |&slot| self.vm.var(slot));
        self.vm.flatten_table(table);
        self.vm.flatten_table(standard);
        [table, standard]
    }

    pub fn case_table_p(&self, value: Value) -> bool {
        let Some(Object::CharTable(t)) = self.vm.object_if(value) else {
            return false;
        };
        if !self
            .vm
            .names
            .get("case-table")
            .is_some_and(|slot| t.purpose() == Value::reference(*slot + 1, 7))
            || t.extras().len() < 3
        {
            return false;
        }
        let [up, canon, eqv] = [t.extras()[0], t.extras()[1], t.extras()[2]];
        let table = |v| matches!(self.vm.object_if(v), Some(Object::CharTable(_)));
        (up == Value::NIL || table(up))
            && ((canon == Value::NIL && eqv == Value::NIL)
                || (table(canon) && (eqv == Value::NIL || table(eqv))))
    }

    /// GNU `reset_buffer` installs the standard down table and its current extras.
    pub(crate) fn standard_case_roots(&mut self) -> std::result::Result<[Value; 4], Fault> {
        let down = self.standard_case_table()?;
        let Object::CharTable(t) = self.vm.object_if(down).unwrap() else { unreachable!() };
        let roots = [down, t.extras()[0], t.extras()[1], t.extras()[2]];
        if roots[1..].iter().any(|v| !matches!(self.vm.object_if(*v), Some(Object::CharTable(_)))) {
            self.install_case_table(down, true)?;
            return Ok(self.vm.standard_case_tables);
        }
        Ok(roots)
    }

    // A buffer made before the standard tables existed has no roots of its
    // own: it stands for the standard roots, whatever they are now.  So only
    // a change of the standard roots needs every such buffer to take them
    // first, by this walk of the heap; installing a buffer's own table, the
    // hot path, changes no other buffer and walks nothing.
    fn snapshot_case_roots(&mut self) -> std::result::Result<(), Fault> {
        self.standard_case_table()?;
        let roots = self.vm.standard_case_tables;
        for i in 0..self.vm.objects.len() {
            if !matches!(self.vm.objects[i], Object::Buffer(_) | Object::ByteBuffer(_)) {
                continue;
            }
            let buffer_roots = match self.vm.objects.entry_mut(i) {
                Object::Buffer(b) if b.state.live => &mut b.case_tables,
                Object::ByteBuffer(b) if b.state.live => &mut b.case_tables,
                _ => continue,
            };
            if buffer_roots[0] == Value::NIL {
                *buffer_roots = roots;
            }
        }
        Ok(())
    }

    fn current_case_roots(&mut self) -> Result<[Value; 4], Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let current = match &self.vm.objects[index] {
            Object::Buffer(b) => b.case_tables,
            Object::ByteBuffer(b) => b.case_tables,
            _ => unreachable!(),
        };
        // Initialized roots are only read; the entry is taken `&mut' to
        // install the standard ones.
        let roots = if current[0] == Value::NIL {
            self.standard_case_table()?;
            let standard = self.vm.standard_case_tables;
            match self.vm.objects.entry_mut(index) {
                Object::Buffer(b) => b.case_tables = standard,
                Object::ByteBuffer(b) => b.case_tables = standard,
                _ => unreachable!(),
            }
            standard
        } else { current };
        Ok(roots)
    }

    pub fn current_case_mapping(&mut self, down: bool) -> super::super::Out {
        Ok(self.current_case_roots()?[usize::from(!down)])
    }

    /// The current buffer's case-canon table, the one completion folds with.
    pub(crate) fn completion_case_canon(&mut self) -> Result<Value, Fault> {
        Ok(self.current_case_roots()?[2])
    }

    pub(crate) fn completion_case_ranges(&mut self) -> std::result::Result<Vec<(u32, u32, i64)>, Fault> {
        let canon = self.completion_case_canon()?;
        let native = self.native_case_mapping(canon, 2);
        Ok(self.case_ranges(canon)?.into_iter().filter_map(|(start, end, value)| {
            if native && value == Value::NIL {
                (start < 128).then_some((start, end.min(127), -1))
            } else {
                Some((start, end, value.integer_value().filter(|&n| n >= 0).unwrap_or(-1)))
            }
        }).collect())
    }

    pub(crate) fn native_case_mapping(&self, table: Value, kind: usize) -> bool {
        let Some(Object::CharTable(table)) = self.vm.object_if(table) else { return false };
        self.vm.native_case_serials[kind] == table.serial()
    }

    /// The current buffer's downcase (DOWN) or upcase table to read a
    /// character after another: its flat view (`crate::char_table::flat`)
    /// is made current, and holds until the VM is next written.
    pub(crate) fn case_table(&mut self, down: bool) -> std::result::Result<super::casing::CaseTable, Fault> {
        let table = self.current_case_mapping(down)?;
        self.vm.flatten_table(table);
        let native = self.native_case_mapping(table, usize::from(!down));
        Ok(super::casing::CaseTable { table, native, down })
    }

    /// `upcase' or `downcase' of the character CODE in the current buffer.
    pub(crate) fn case_mapping_character(&mut self, code: u32, down: bool) -> std::result::Result<u32, Fault> {
        let (table, multibyte) = (self.case_table(down)?, self.buffer_multibyte()?);
        table.reader(self.vm).character(code, multibyte)
    }

    /// `case_mapping_character` of each of CODES, the table found once.
    pub(crate) fn case_mapping_characters(&mut self, codes: &[u32], down: bool) -> std::result::Result<Vec<u32>, Fault> {
        let (table, multibyte) = (self.case_table(down)?, self.buffer_multibyte()?);
        let table = table.reader(self.vm);
        codes.iter().map(|&code| table.character(code, multibyte)).collect()
    }

    fn case_set(
        &mut self,
        table: Value,
        from: usize,
        to: usize,
        value: Value,
    ) -> std::result::Result<(), Fault> {
        self.char_table_mut(table)?.set_range(from, to, value).map_err(Fault::Error)
    }

    // Collect effective ranges including default/parent fallback, without a
    // four-million-character scan for sparse Unicode tables.
    fn case_ranges(&self, table: Value) -> std::result::Result<Vec<(u32, u32, Value)>, Fault> {
        fn boundaries(node: &CharTableNodeHandle, out: &mut Vec<usize>) {
            let width = CharTableNode::WIDTHS[node.depth()];
            for (i, slot) in node.slots().iter().enumerate() {
                out.push(node.min_char() + i * width);
                if let CharTableSlot::Node(child) = slot {
                    boundaries(child, out);
                }
            }
        }
        let mut points = vec![0, CharTable::LEN];
        let mut at = table;
        let mut seen = HashSet::default();
        while let Some(Object::CharTable(t)) = self.vm.object_if(at) {
            if !seen.insert(at.0) {
                return Err(Fault::Error("cyclic char-table parent".into()));
            }
            CharTableNode::validate_traversal(t.root(), 0, 0).map_err(Fault::Error)?;
            boundaries(t.root(), &mut points);
            at = t.parent();
        }
        points.sort_unstable();
        points.dedup();
        let mut ranges = Vec::new();
        for pair in points.windows(2) {
            let value = self.char_table_element(table, pair[0])?;
            char_table::append_run(&mut ranges, pair[0], pair[1] - 1, value).map_err(Fault::Error)?;
        }
        Ok(ranges)
    }

    fn case_inverse(&mut self, source: Value, target: Value) -> std::result::Result<(), Fault> {
        let ranges = self.case_ranges(source)?;
        for &(from, to, elt) in &ranges {
            if elt.integer_value().is_some_and(|n| n >= 0) {
                for c in from as usize..=to as usize {
                    self.case_set(target, c, c, Value::expect_fixnum(c))?;
                }
            }
        }
        for (from, to, elt) in ranges {
            if let Some(n) = elt.integer_value().filter(|n| *n >= 0) {
                let n = usize::try_from(n).map_err(|_| Fault::Range(source, elt))?;
                for c in from as usize..=to as usize {
                    let old = self.char_table_element(target, n)?;
                    self.case_set(target, n, n, Value::expect_fixnum(c))?;
                    self.case_set(target, c, c, old)?;
                }
            }
        }
        Ok(())
    }

    /// The canonical entry for each mapped character is `down[up[down[c]]]`.
    fn canonicalize_case_table(&mut self, down: Value, up: Value, canon: Value) -> Result<(), Fault> {
        for (from, to, elt) in self.case_ranges(down)? {
            if let Some(n) = elt.integer_value().filter(|n| *n >= 0) {
                let index = usize::try_from(n).map_err(|_| Fault::Range(down, elt))?;
                let upper = self.char_table_element(up, index)?;
                let code = super::charset::character(upper)?;
                let canonical = self.char_table_element(down, code as usize)?;
                self.case_set(canon, from as usize, to as usize, canonical)?;
            }
        }
        Ok(())
    }

    pub fn install_case_table(&mut self, table: Value, standard: bool) -> super::super::Out {
        if !self.case_table_p(table) {
            return Err(Fault::Wrong("case-table-p", table));
        }
        if standard {
            self.snapshot_case_roots()?;
        } else {
            self.standard_case_table()?;
        }
        let Some(Object::CharTable(t)) = self.vm.object_if(table) else {
            return Err(Fault::Wrong("case-table-p", table));
        };
        let mut roots = [table, t.extras()[0], t.extras()[1], t.extras()[2]];
        let purpose = t.purpose();
        if roots[1] == Value::NIL {
            roots[1] = self.make_char_table(purpose, Value::NIL)?;
            self.case_inverse(table, roots[1])?;
            self.char_table_extra(table, Value::expect_fixnum(0), Some(roots[1]))?;
        }
        if roots[2] == Value::NIL {
            roots[2] = self.make_char_table(purpose, Value::NIL)?;
            self.char_table_extra(table, Value::expect_fixnum(1), Some(roots[2]))?;
            self.canonicalize_case_table(table, roots[1], roots[2])?;
        }
        if roots[3] == Value::NIL {
            roots[3] = self.make_char_table(purpose, Value::NIL)?;
            self.case_inverse(roots[2], roots[3])?;
            self.char_table_extra(table, Value::expect_fixnum(2), Some(roots[3]))?;
        }
        self.char_table_extra(roots[2], Value::expect_fixnum(2), Some(roots[3]))?;
        if standard {
            self.vm.standard_case_tables = roots;
        } else {
            let index = self.vm.buffer_index().map_err(Fault::Error)?;
            match self.vm.objects.entry_mut(index) {
                Object::Buffer(b) => b.case_tables = roots,
                Object::ByteBuffer(b) => b.case_tables = roots,
                _ => unreachable!(),
            }
        }
        Ok(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vm;

    fn roots(vm: &Vm, buffer: Value) -> [Value; 4] {
        match vm.object_if(buffer).unwrap() {
            Object::Buffer(b) => b.case_tables,
            Object::ByteBuffer(b) => b.case_tables,
            _ => panic!("buffer required"),
        }
    }

    #[test]
    fn casetab_reset_installs_current_standard_four_roots() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(set-case-table (make-char-table 'case-table)) (set-standard-case-table (make-char-table 'case-table)) (kill-all-local-variables)").unwrap();
        let buffer = vm.buffer_cell();
        assert_eq!(roots(&vm, buffer), vm.standard_case_tables);
    }

    #[test]
    fn casetab_new_and_reset_buffers_snapshot_current_standard_extras() {
        for action in ["(get-buffer-create \"new-case\")", "(progn (kill-all-local-variables) (current-buffer))"] {
            let mut vm = Vm::new();
            let source = format!("(let ((d (standard-case-table))) (current-buffer) (dotimes (i 3) (set-char-table-extra-slot d i (make-char-table 'case-table))) {action})");
            let buffer = vm.eval_source_raw(&source).unwrap();
            let down = vm.standard_case_tables[0];
            let Object::CharTable(t) = vm.object_if(down).unwrap() else { unreachable!() };
            assert_eq!(roots(&vm, buffer), [down, t.extras()[0], t.extras()[1], t.extras()[2]]);
        }
    }

    #[test]
    fn casetab_creation_and_reset_regenerate_missing_standard_extras() {
        for action in ["(get-buffer-create \"new-case\")", "(progn (kill-all-local-variables) (current-buffer))"] {
            let mut vm = Vm::new();
            let source = format!("(let ((d (standard-case-table))) (current-buffer) (dotimes (i 3) (set-char-table-extra-slot d i nil)) {action})");
            let buffer = vm.eval_source_raw(&source).unwrap();
            let down = vm.standard_case_tables[0];
            let Object::CharTable(t) = vm.object_if(down).unwrap() else { unreachable!() };
            let expected = [down, t.extras()[0], t.extras()[1], t.extras()[2]];
            assert!(expected.iter().all(|v| matches!(vm.object_if(*v), Some(Object::CharTable(_)))));
            assert_eq!(roots(&vm, buffer), expected);
        }
    }

    #[test]
    fn casetab_creation_and_reset_reject_malformed_standard_extras() {
        for action in ["(get-buffer-create \"new-case\")", "(kill-all-local-variables)"] {
            let mut vm = Vm::new();
            let source = format!("(let ((d (standard-case-table))) (current-buffer) (set-char-table-extra-slot d 0 17) (condition-case e {action} (error (list (car e) (car (cdr e)) (eq d (car (cdr (cdr e))))))))");
            let result = vm.eval_source_raw(&source).unwrap();
            assert_eq!(vm.display(result).unwrap(), "(wrong-type-argument case-table-p t)", "{action}");
        }
    }

    #[test]
    fn casetab_a_rootless_buffer_keeps_the_standard_it_stood_for() {
        // A buffer with no roots of its own (made before the standard tables
        // existed) stands for the standard ones.  Another buffer's own table
        // leaves it so; a new standard has it take the old one first.
        let mut vm = Vm::new();
        let first = vm.eval_source_raw("(current-buffer)").unwrap();
        match vm.objects.entry_mut(first.index(0).unwrap() - 1) {
            Object::Buffer(b) => b.case_tables = [Value::NIL; 4],
            _ => unreachable!(),
        }
        let result = vm.eval_source_raw(
            "(let ((old (standard-case-table)))
               (with-temp-buffer (set-case-table (make-char-table 'case-table)))
               (set-standard-case-table (make-char-table 'case-table))
               (list (eq old (current-case-table)) (eq old (standard-case-table))))").unwrap();
        assert_eq!(vm.display(result).unwrap(), "(t nil)");
    }

    #[test]
    fn casetab_canonicalization_invalid_up_mapping_requires_character() {
        for invalid in ["nil", "-1", "4194304", "'bad"] {
            let mut vm = Vm::new();
            let source = format!("(let ((d (make-char-table 'case-table)) (up (make-char-table 'case-table))) (aset d 65 97) (aset up 97 {invalid}) (set-char-table-extra-slot d 0 up) (condition-case e (set-case-table d) (error e)))");
            let result = vm.eval_source_raw(&source).unwrap();
            let expected = format!("(wrong-type-argument characterp {})", if invalid == "'bad" { "bad" } else { invalid });
            assert_eq!(vm.display(result).unwrap(), expected);
        }
    }

    #[test]
    fn casetab_installed_upcase_is_independent_of_mutated_extras() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(let ((d (copy-sequence (standard-case-table)))) (set-case-table d) (set-char-table-extra-slot d 0 nil) (set-char-table-extra-slot d 1 nil) (set-char-table-extra-slot d 2 nil))").unwrap();
        vm.collect(&mut []);
        let mut leaf = Leaf { vm: &mut vm };
        let up = leaf.current_case_mapping(false).ok().unwrap();
        assert_eq!(
            leaf.char_table_element(up, 97).ok().unwrap().integer_value(),
            Some(65)
        );
        let down = leaf.current_case_mapping(true).ok().unwrap();
        assert_eq!(
            leaf.char_table_element(down, 65).ok().unwrap().integer_value(),
            Some(97)
        );
    }
}
