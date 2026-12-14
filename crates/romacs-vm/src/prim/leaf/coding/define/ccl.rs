//! CCL program validation and the set of byte ranges those programs accept.
use super::super::category::CATEGORY_CCL;
use super::{Attributes, Fault, Kind, Leaf, R, Value};
use crate::HashSet;

impl Leaf<'_> {
    pub(super) fn define_ccl_coding(&mut self, args: &[Value], attrs: &mut Attributes) -> R<usize> {
        self.coding_short(args, 16)?;
        // Registry validation does not execute CCL. Symbolic programs need
        // the real CCL registry; do not pretend an arbitrary symbol works.
        for (index, &program) in args[13..15].iter().enumerate() {
            if !self.coding_ccl_valid(program)? {
                return Err(Fault::Wrong("cclp", program));
            }
            attrs[17 + index] = self.vector(&self.vector_values(program)?);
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

    fn coding_ccl_valid(&mut self, program: Value) -> R<bool> {
        if self.kind(program) != Kind::Vector {
            return Ok(false);
        }
        let values = self.vector_values(program)?;
        if values.len() <= 2 || values.len() > i32::MAX as usize {
            return Ok(false);
        }
        let mut header = [0; 2];
        for (index, &value) in values.iter().enumerate() {
            let Some(word) = self.ccl_word(value)? else {
                return Ok(false);
            };
            if index < header.len() {
                header[index] = word;
            }
        }
        Ok(header[0] >= 0 && (0..=values.len() as i64).contains(&header[1]))
    }

    fn ccl_word(&mut self, value: Value) -> R<Option<i64>> {
        if let Some(word) = value.integer_value().filter(|&n| i32::try_from(n).is_ok()) {
            return Ok(Some(word));
        }
        let nonnegative = |v: Value| v.integer_value().filter(|n| (0..=i64::from(i32::MAX)).contains(n));
        if let Some((symbol, prop)) = self.pair(value) {
            if self.kind(symbol) != Kind::Symbol || self.kind(prop) != Kind::Symbol {
                return Ok(None);
            }
            let found = self.coding_plist_get(self.symbol_plist(symbol)?, prop)?;
            return Ok(nonnegative(found));
        }
        if self.kind(value) == Kind::Symbol {
            for key in ["translation-table-id", "code-conversion-map-id", "ccl-program-idx"] {
                let prop = self.intern(key);
                let found = self.coding_plist_get(self.symbol_plist(value)?, prop)?;
                if let Some(word) = nonnegative(found) {
                    return Ok(Some(word));
                }
            }
        }
        Ok(None)
    }
}

fn ccl_byte(value: Value, from: u8) -> R<u8> {
    let n = value.integer_value().ok_or_else(|| Fault::Wrong("integerp", value))?;
    u8::try_from(n)
        .ok()
        .filter(|&byte| byte >= from)
        .ok_or_else(|| Fault::Range3(value, Value::expect_fixnum(from), Value::expect_fixnum(255)))
}
