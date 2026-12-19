//! ISO-2022 register designations, requests and coding category.
use super::super::category::{
    CATEGORY_ISO_7, CATEGORY_ISO_7_ELSE, CATEGORY_ISO_7_TIGHT, CATEGORY_ISO_8_1, CATEGORY_ISO_8_2, CATEGORY_ISO_8_ELSE,
};
use super::{Attributes, Fault, Kind, Leaf, R, Value};
use crate::prim::leaf::coding_mule::{FULL_SUPPORT, LOCKING_SHIFT, SEVEN_BITS, SINGLE_SHIFT};

impl Leaf<'_> {
    pub(super) fn define_iso_coding(&mut self, args: &[Value], attrs: &mut Attributes) -> R<usize> {
        self.coding_short(args, 17)?;
        let initial = self.iso_designations(args[13], attrs)?;
        let (a, b) = self.pair(args[14]).ok_or_else(|| Fault::Wrong("consp", args[14]))?;
        let reg94 = a.integer_value().ok_or_else(|| Fault::Wrong("fixnump", a))?;
        let reg96 = b.integer_value().ok_or_else(|| Fault::Wrong("fixnump", b))?;
        let (request_copy, requests) = self.iso_requests(args[15])?;
        let flags = args[16].integer_value().filter(|n| *n >= 0).ok_or_else(|| Fault::Wrong("wholenump", args[16]))?
            & 0x7fff_ffff;
        let full = self.kind(args[3]) == Kind::Symbol && args[3] == self.intern("iso-2022");
        let flags = flags | if full { FULL_SUPPORT } else { 0 };
        if flags & FULL_SUPPORT != 0 && !full {
            self.expand_iso_charsets(attrs, &requests, reg94, reg96);
        }
        attrs[20] = self.vector(&initial);
        attrs[21] = args[14];
        attrs[22] = request_copy;
        attrs[23] = Value::expect_fixnum(flags);
        let category = self.iso_category(flags, full, initial[1]);
        if !matches!(category, CATEGORY_ISO_8_1 | CATEGORY_ISO_8_2) {
            attrs[5] = Value::NIL;
        }
        Ok(category)
    }

    fn iso_designations(&mut self, source: Value, attrs: &mut Attributes) -> R<Vec<Value>> {
        let initial_copy = self.coding_copy_sequence(source)?;
        let mut initial = self.vector_values(initial_copy)?;
        for i in 0..4 {
            let v = *initial.get(i).ok_or_else(|| Fault::Range(source, Value::expect_fixnum(i)))?;
            initial[i] = if v == Value::NIL {
                Value::expect_fixnum(-1)
            } else {
                let record = self.charset_record(v)?;
                let r = &self.vm.charsets.records[record];
                if i == 0 && r.ascii_compatible {
                    attrs[5] = Value::TRUE;
                }
                r.attrs[0]
            };
        }
        Ok(initial)
    }

    // GNU copies the outer request list but rewrites the shared pairs.
    fn iso_requests(&mut self, source: Value) -> R<(Value, Vec<Value>)> {
        let request_copy = self.coding_copy_sequence(source)?;
        let requests = if self.pair(request_copy).is_some() { self.coding_items(request_copy)? } else { Vec::new() };
        for &entry in &requests {
            let (name, reg) = self.pair(entry).ok_or_else(|| Fault::Wrong("consp", entry))?;
            let record = self.charset_record(name)?;
            if !reg.integer_value().is_some_and(|n| (0..=3).contains(&n)) {
                return Err(if reg.integer_value().is_none() {
                    Fault::Wrong("integerp", reg)
                } else {
                    Fault::Range3(reg, Value::expect_fixnum(0), Value::expect_fixnum(3))
                });
            }
            self.setcar(entry, self.vm.charsets.records[record].attrs[0])?;
        }
        Ok((request_copy, requests))
    }

    fn expand_iso_charsets(&mut self, attrs: &mut Attributes, requests: &[Value], reg94: i64, reg96: i64) {
        let ids = self.vm.charsets.iso_list.clone();
        attrs[4] = self.charset_id_list(&ids);
        let mut safe = vec![255; ids.iter().max().copied().unwrap_or(0) + 1];
        for id in ids {
            let explicit = requests.iter().find_map(|&v| {
                let (key, reg) = self.pair(v)?;
                if key == Value::expect_fixnum(id) { reg.integer_value() } else { None }
            });
            let r = self.charset_record_of(id);
            let reg = explicit.unwrap_or(if r.codes.bytes[..2] == [32, 127] { reg96 } else { reg94 });
            if reg < 4 {
                safe[id] = reg.to_le_bytes()[0];
            }
        }
        attrs[15] = self.byte_string(&safe);
    }

    fn iso_category(&self, flags: i64, full: bool, second: Value) -> usize {
        if flags & SEVEN_BITS != 0 {
            if flags & (LOCKING_SHIFT | SINGLE_SHIFT) != 0 {
                CATEGORY_ISO_7_ELSE
            } else if full {
                CATEGORY_ISO_7
            } else {
                CATEGORY_ISO_7_TIGHT
            }
        } else {
            let Some(id) = second.index_value() else { return CATEGORY_ISO_8_ELSE };
            if flags & LOCKING_SHIFT != 0 || full {
                CATEGORY_ISO_8_ELSE
            } else if self.charset_record_of(id).codes.dimension == 1 {
                CATEGORY_ISO_8_1
            } else {
                CATEGORY_ISO_8_2
            }
        }
    }
}
