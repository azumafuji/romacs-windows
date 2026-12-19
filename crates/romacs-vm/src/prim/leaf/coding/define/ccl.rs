//! GNU ccl.c program registration, validation, and coding.c byte ranges.
use super::super::category::CATEGORY_CCL;
use super::{Attributes, Fault, Kind, Leaf, R, Value};
use crate::HashSet;

/// `Vccl_program_table`: entries [NAME PROGRAM RESOLVED UPDATED].
const TABLE: &str = "#:vm2-ccl-program-table";
const INITIAL_SLOTS: usize = 32;

enum Program {
    Invalid,
    Unresolved,
    Resolved(Vec<Value>),
}

impl Leaf<'_> {
    pub(super) fn define_ccl_coding(&mut self, args: &[Value], attrs: &mut Attributes) -> R<usize> {
        self.coding_short(args, 16)?;
        // A definition keeps the registered symbol or a copy of the
        // original vector. Symbol resolution belongs to registration.
        for (attr, &program) in attrs[17..19].iter_mut().zip(&args[13..15]) {
            if !self.ccl_program_p(program)? { return Err(Fault::Wrong("cclp", program)); }
            *attr = if self.is_vector(program) { self.coding_copy_sequence(program)? } else { program };
        }
        let mut valid = [0; 256];
        let mut tail = args[15];
        let mut seen = HashSet::default();
        while let Some((v, next)) = self.pair(tail) {
            if !seen.insert(tail.0) {
                return Err(Fault::Circular(args[15]));
            }
            tail = next;
            let (from, to) = if v.integer_value().is_some() {
                let byte = ccl_byte(v, 0)?;
                (byte, byte)
            } else {
                let (a, b) = self.pair(v).ok_or_else(|| Fault::Wrong("consp", v))?;
                let from = ccl_byte(a, 0)?;
                (from, ccl_byte(b, from)?)
            };
            valid[usize::from(from)..=usize::from(to)].fill(1);
        }
        attrs[19] = self.byte_string(&valid);
        Ok(CATEGORY_CCL)
    }

    /// `resolve_symbol_ccl_program` accepts signed C ints as instructions
    /// and nonnegative C ints as symbol indices. An unknown index can be
    /// registered for later resolution, but does not make a valid vector.
    fn resolve_ccl(&mut self, program: Value) -> R<Program> {
        let mut words = self.vector_values(program)?;
        if words.len() <= 2 || i32::try_from(words.len()).is_err() { return Ok(Program::Invalid); }
        let mut unresolved = false;
        for word in &mut words {
            if word.integer_value().is_some_and(|n| i32::try_from(n).is_ok()) { continue; }
            let index = match self.pair(*word) {
                Some((symbol, prop)) if self.kind(symbol) == Kind::Symbol && self.kind(prop) == Kind::Symbol => {
                    self.ccl_index(symbol, prop)?
                }
                None if self.kind(*word) == Kind::Symbol => self.ccl_symbol_index(*word)?,
                _ => return Ok(Program::Invalid),
            };
            if let Some(value) = index { *word = value; } else { unresolved = true; }
        }
        let magnification = words[0].index_value();
        let eof = words[1].index_value();
        if magnification.is_none() || eof.is_none_or(|n| n > words.len()) { return Ok(Program::Invalid); }
        Ok(if unresolved { Program::Unresolved } else { Program::Resolved(words) })
    }

    fn ccl_index(&self, symbol: Value, prop: Value) -> R<Option<Value>> {
        let value = self.vm.symbol_property(symbol, prop).map_err(Fault::Error)?;
        Ok(value.index_value().is_some_and(|n| i32::try_from(n).is_ok()).then_some(value))
    }

    fn ccl_symbol_index(&mut self, symbol: Value) -> R<Option<Value>> {
        for property in ["translation-table-id", "code-conversion-map-id", "ccl-program-idx"] {
            let key = self.intern(property);
            if let Some(value) = self.ccl_index(symbol, key)? { return Ok(Some(value)); }
        }
        Ok(None)
    }

    pub(crate) fn ccl_program_p(&mut self, object: Value) -> R<bool> {
        if self.is_vector(object) {
            return Ok(matches!(self.resolve_ccl(object)?, Program::Resolved(_)));
        }
        if self.kind(object) != Kind::Symbol { return Ok(false); }
        let key = self.intern("ccl-program-idx");
        let index = self.vm.symbol_property(object, key).map_err(Fault::Error)?.index_value();
        let size = match self.hidden_value_if_bound(TABLE) {
            Some(table) => self.vector_len(table)?,
            None => INITIAL_SLOTS,
        };
        Ok(index.is_some_and(|n| n < size))
    }

    pub(crate) fn register_ccl_program(&mut self, name: Value, source: Value) -> R<Value> {
        self.check_symbol(name)?;
        let (program, resolved) = if source == Value::NIL {
            (Value::NIL, Value::NIL)
        } else {
            match self.resolve_ccl(source)? {
                Program::Invalid => return Err(Fault::Error("Error in CCL program".into())),
                Program::Unresolved => (source, Value::NIL),
                Program::Resolved(words) => (self.vector_from(words), Value::TRUE),
            }
        };
        let mut entries = match self.hidden_value_if_bound(TABLE) {
            Some(table) => self.vector_values(table)?,
            None => vec![Value::NIL; INITIAL_SLOTS],
        };
        let mut free = entries.len();
        for (idx, &slot) in entries.iter().enumerate() {
            if !self.is_vector(slot) { free = idx; break; }
            if self.vector_get(slot, Value::expect_fixnum(0))? == name {
                for (i, v) in [(1, program), (2, resolved), (3, Value::TRUE)] {
                    self.vector_set(slot, Value::expect_fixnum(i), v)?;
                }
                return Value::integer(idx).map_err(Fault::Error);
            }
        }
        let entry = self.vector_from(vec![name, program, resolved, Value::TRUE]);
        if free == entries.len() { entries.push(entry); } else { entries[free] = entry; }
        let table = self.vector_from(entries);
        self.set_hidden_value(TABLE, table);
        let index = Value::integer(free).map_err(Fault::Error)?;
        let key = self.intern("ccl-program-idx");
        self.put_symbol_property(name, key, index)?;
        Ok(index)
    }
}

fn ccl_byte(value: Value, from: u8) -> R<u8> {
    let n = value.integer_value().ok_or_else(|| Fault::Wrong("integerp", value))?;
    u8::try_from(n)
        .ok()
        .filter(|&byte| byte >= from)
        .ok_or_else(|| Fault::Range3(value, Value::expect_fixnum(from), Value::expect_fixnum(255)))
}
