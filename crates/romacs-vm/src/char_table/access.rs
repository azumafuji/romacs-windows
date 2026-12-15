//! VM access to character tables, including compressed Unicode properties.
use super::{CharTable, Result, Value, Vm, data, span};

impl Vm {
    /// Entry I to write as the char table it is: every write to a table
    /// this VM made goes through here or `char_table_mut`, and is counted.
    pub(crate) fn char_table_at_mut(&mut self, i: usize) -> Option<&mut CharTable> {
        self.char_table_writes += 1;
        match self.objects.entry_mut(i) {
            data::Object::CharTable(table) => Some(table),
            _ => None,
        }
    }
    /// `char_table_at_mut` of the char table TABLE names.
    pub(crate) fn char_table_mut(&mut self, table: Value) -> Result<&mut CharTable> {
        let i = self.writable_object(table)?;
        self.char_table_at_mut(i).ok_or_else(|| "char-table required".into())
    }
    /// What `char_table_writes` stands at.
    pub(crate) fn char_table_writes(&self) -> u64 {
        self.char_table_writes
    }
    /// Watch VALUE when it is a cons cell so in-place `setcar`/`setcdr` on a
    /// syntax-table descriptor increments `Kind::SyntaxTable` watch stores.
    #[inline]
    pub(crate) fn watch_syntax_cons(&mut self, value: Value) {
        if let Some(i) = value.index_if(3).filter(|&i| i < self.conses.len()) {
            self.conses.watch.watch(i, crate::list_index::Kind::SyntaxTable as usize);
        }
    }
    pub(crate) fn initialize_case_table_slot(&mut self, name: &str, slot: usize) {
        // These purposes first appear after startup. The category-table
        // primitive is already interned then (see `observe_builtin_plist`).
        let count = match name {
            "case-table" => 3,
            "translation-table" => 2,
            "char-script-table" | "glyphless-char-display" => 1,
            _ => return,
        };
        self.slots[slot].plist = self.char_table_plist(count, Value::NIL);
    }
    pub(crate) fn char_table_plist(&mut self, count: usize, rest: Value) -> Value {
        let property = self.intern("char-table-extra-slots");
        let tail = self.alloc_cons(Value::expect_fixnum(count), rest);
        self.alloc_cons(property, tail)
    }

    /// GNU `UNIPROP_TABLE_P`: purpose `char-code-property-table`, 5 extras.
    pub(crate) fn is_uniprop_table(&self, t: &CharTable) -> bool {
        // The extras first: a name lookup on every read cost more than the read.
        t.extras.len() == 5 && self.names.get("char-code-property-table")
            .is_some_and(|&slot| t.purpose == Value::reference(slot + 1, 7))
    }

    /// The codes of VALUE when it is a compressed uniprop block
    /// (GNU `UNIPROP_COMPRESSED_FORM_P`: a string starting with 1 or 2).
    pub(crate) fn uniprop_compressed(&self, value: Value) -> Option<Vec<u32>> {
        let mut codes = self.str_view(value)?.chars();
        let kind @ (1 | 2) = codes.next()? else { return None };
        Some(std::iter::once(kind).chain(codes).collect())
    }

    /// TABLE's own value for INDEX, its default for nil, never its parent's
    /// (`char_table_ref_simple`).
    pub(crate) fn char_table_own(&self, table: Value, index: usize) -> Result<Value> {
        self.own_entry(CharTable::from_object(self.object(table)?)?, index)
    }

    fn own_entry(&self, t: &CharTable, index: usize) -> Result<Value> {
        let mut value = t.get(index)?;
        // GNU sub_char_table_ref uncompresses the block in place; reading
        // it without storing keeps this lookup read-only.
        if self.is_uniprop_table(t)
            && let Some(codes) = self.uniprop_compressed(value) {
            value = uniprop_block(&codes)?[index % 128];
            if value == Value::NIL { value = t.default; }
        }
        Ok(value)
    }

    /// TABLE's serial, which no other table has had (0 for a value that is
    /// not a char table).
    pub(crate) fn char_table_serial(&self, table: Value) -> u64 {
        match self.object_if(table) {
            Some(data::Object::CharTable(t)) => t.serial,
            _ => 0,
        }
    }

    /// TABLE's version with its parents': a key any write to one of them
    /// renews, and a new parent too.
    pub(crate) fn char_table_versions(&self, mut table: Value) -> u64 {
        let mut key = 0u64;
        // A literal's parents may cycle: no chain is near this long.
        for _ in 0..1024 {
            let Some(data::Object::CharTable(t)) = self.object_if(table) else { break };
            key = (key.rotate_left(23) ^ t.serial).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ t.edits.get();
            table = t.parent;
        }
        key
    }

    pub(crate) fn char_table_edits(&self, table: Value) -> Result<u64> {
        Ok(CharTable::from_object(self.object(table)?)?.edits.get())
    }

    /// TABLE's own runs of one value, in character order, each slot of the
    /// table once: `char_table_ref_and_range` walked over the characters.
    pub(crate) fn char_table_runs(&self, table: Value) -> Result<Vec<(u32, u32, Value)>> {
        let table = CharTable::from_object(self.object(table)?)?;
        table.runs(table.default)
    }

    pub(crate) fn char_table_get(&self, table: Value, index: usize) -> Result<Value> {
        let mut current = CharTable::from_object(self.object(table)?)?;
        let mut walk = crate::annotations::TailWalk::new(table);
        loop {
            let value = self.own_entry(current, index)?;
            if value != Value::NIL { return Ok(value); }
            let Some(data::Object::CharTable(parent)) = self.object_if(current.parent) else { return Ok(Value::NIL) };
            // A reader literal can link back to itself or an earlier parent.
            if walk.cycle(current.parent) { return Err("cyclic char-table parent".into()); }
            current = parent;
        }
    }
}

/// GNU `uniprop_table_uncompress`: the 128 values of a compressed block, whose
/// CODES start with 1 (simple: start index, then values, 0 meaning nil) or
/// 2 (run-length: each value optionally followed by 128 + count).
pub(crate) fn uniprop_block(codes: &[u32]) -> Result<Vec<Value>> {
    let mut values = vec![Value::NIL; 128];
    let mut chars = codes[1..].iter().copied().peekable();
    if codes[0] == 1 {
        let start = chars.next().ok_or("incomplete Unicode property block")? as usize;
        for (index, code) in (start..128).zip(chars) {
            values[index] = if code == 0 { Value::NIL } else { Value::expect_fixnum(code) };
        }
    } else {
        let mut index = 0;
        while let Some(code) = chars.next() {
            let count = chars.next_if(|&n| n >= 128).map_or(1, |n| (n - 128) as usize);
            if index + count > 128 { return Err("Unicode property block exceeds 128 characters".into()); }
            values[index..index + count].fill(Value::expect_fixnum(code));
            index += count;
        }
    }
    Ok(values)
}

impl CharTable {
    fn from_object(object: &data::Object) -> Result<&Self> {
        let data::Object::CharTable(table) = object else { return Err("char-table required".into()) };
        Ok(table)
    }

    /// The table's own values, the default not applied, as maximal runs
    /// (FROM, TO, VALUE) over every character: what a copy built with
    /// `set_range` from them holds.
    pub(crate) fn own_runs(&self) -> Result<Vec<(u32, u32, Value)>> {
        self.runs(Value::NIL)
    }

    fn runs(&self, default: Value) -> Result<Vec<(u32, u32, Value)>> {
        let mut runs = Vec::new();
        let mut at = 0;
        while at < Self::LEN {
            let (value, _, to) = span(&self.root, &self.ascii, default, at)?;
            append_run(&mut runs, at, to, value)?;
            at = to + 1;
        }
        Ok(runs)
    }
}

/// Merge a slot with the preceding run when their Lisp values are identical.
pub(crate) fn append_run(runs: &mut Vec<(u32, u32, Value)>, from: usize, to: usize, value: Value) -> Result<()> {
    let code = |n| u32::try_from(n).map_err(|_| "char-table index out of range");
    let end = code(to)?;
    if let Some(last) = runs.last_mut() && last.2 == value {
        last.1 = end;
    } else {
        runs.push((code(from)?, end, value));
    }
    Ok(())
}
