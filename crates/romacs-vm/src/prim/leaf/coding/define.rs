//! define-coding-system-internal validates common arguments, fills the
//! codec-specific slots and publishes one spec with its EOL subsidiaries.
use super::category::{
    CATEGORIES, CATEGORY_BIG5, CATEGORY_CHARSET, CATEGORY_EMACS_MULE, CATEGORY_RAW_TEXT, CATEGORY_SJIS,
    CATEGORY_SYSTEMS, CATEGORY_UNDECIDED, CATEGORY_UTF_8_AUTO, CATEGORY_UTF_8_NOSIG, CATEGORY_UTF_8_SIG,
    CATEGORY_UTF_16_AUTO, CATEGORY_UTF_16_BE, CATEGORY_UTF_16_BE_NOSIG, CATEGORY_UTF_16_LE, CATEGORY_UTF_16_LE_NOSIG,
};
use super::{Fault, Kind, Leaf, Out, R, Value};

mod ccl;
mod iso;

// coding.c's coding_attrs vector. The slot numbers are part of the Lisp representation.
type Attributes = [Value; 30];

impl Leaf<'_> {
    fn coding_charset(&mut self, name: Value) -> R<usize> {
        self.vm.ensure_charsets();
        self.vm.charsets.lookup(name).ok_or_else(|| Fault::Wrong("charsetp", name))
    }

    fn coding_short(&mut self, args: &[Value], min: usize) -> R<()> {
        if args.len() < min {
            let symbol = self.intern("define-coding-system-internal");
            let condition = self.intern("wrong-number-of-arguments");
            let data = self.cons(symbol, Value::expect_fixnum(args.len()));
            Err(Fault::Signal(condition, data))
        } else {
            Ok(())
        }
    }

    pub(crate) fn coding_define(&mut self, args: &[Value]) -> Out {
        self.coding_define_inner(args, false)
    }

    pub(crate) fn coding_validate_prefix(&mut self, args: &[Value]) -> Out {
        self.coding_define_inner(args, true)
    }
    // A lazy BOM pair can run Lisp. Validate everything before it in GNU
    // order, then resume with the complete definition after realization.
    fn coding_define_inner(&mut self, args: &[Value], prefix_only: bool) -> Out {
        self.coding_init()?;
        self.coding_short(args, 13)?;
        let mut attrs = [Value::NIL; 30];
        self.check_symbol(args[0])?;
        attrs[0] = args[0];
        attrs[2] = self.coding_character(args[1], true)?;
        self.check_symbol(args[2])?;
        attrs[3] = args[2];
        let kind_name = self.symbol_name(args[2])?;
        let kind = if args[2] == self.intern(&kind_name) { kind_name.as_str() } else { "" };
        let ids = self.definition_charsets(args, kind, &mut attrs)?;
        self.definition_properties(args, &mut attrs)?;
        let category = match kind {
            "charset" => self.define_charset_coding(ids, &mut attrs),
            "raw-text" => {
                attrs[5] = Value::TRUE;
                CATEGORY_RAW_TEXT
            }
            "emacs-mule" => {
                attrs[5] = Value::TRUE;
                if self.kind(args[3]) == Kind::Symbol && args[3] == self.intern("emacs-mule") {
                    attrs[26] = Value::TRUE;
                }
                CATEGORY_EMACS_MULE
            }
            "undecided" => {
                self.coding_short(args, 16)?;
                attrs[27..30].copy_from_slice(&args[13..16]);
                CATEGORY_UNDECIDED
            }
            "utf-8" | "utf-16" => {
                self.coding_short(args, if kind == "utf-8" { 14 } else { 15 })?;
                if prefix_only {
                    return Ok(Value::NIL);
                }
                self.define_unicode_coding(args, &mut attrs, kind == "utf-8")?
            }
            "shift-jis" | "big5" => self.define_double_coding(&ids, &mut attrs, kind == "shift-jis")?,
            "iso-2022" => self.define_iso_coding(args, &mut attrs)?,
            "ccl" => self.define_ccl_coding(args, &mut attrs)?,
            _ => return Err(Fault::Error(format!("Invalid coding system type: {kind_name}"))),
        };
        self.publish_definition(args[0], args[12], attrs, category)
    }

    fn definition_charsets(&mut self, args: &[Value], kind: &str, attrs: &mut Attributes) -> R<Vec<usize>> {
        let list = args[3];
        let mut ids = Vec::new();
        if self.kind(list) == Kind::Symbol {
            let iso = self.intern("iso-2022");
            let mule = self.intern("emacs-mule");
            if list == iso || list == mule {
                if list != args[2] {
                    return Err(Fault::Error("Invalid charset-list".into()));
                }
                self.vm.ensure_charsets();
                let source = if list == iso { &self.vm.charsets.iso_list } else { &self.vm.charsets.mule_list };
                ids.clone_from(source);
                attrs[4] = self.charset_id_list(&ids);
            } else {
                attrs[4] = list;
            }
        } else if self.pair(list).is_none() {
            // GNU copies sequences but converts charset names only in conses.
            attrs[4] = self.coding_copy_sequence(list)?;
        } else {
            for name in self.coding_items(list)? {
                let record = self.coding_charset(name)?;
                let r = &self.vm.charsets.records[record];
                if (kind == "iso-2022" && r.iso_final < 0) || (kind == "emacs-mule" && r.mule_id < 0) {
                    return Err(Fault::Error(format!("Can't handle charset `{}`", self.symbol_name(name)?)));
                }
                ids.push(r.attrs[0].integer_value().unwrap() as usize);
            }
            attrs[4] = self.charset_id_list(&ids);
        }
        let mut safe = vec![255; ids.iter().max().copied().unwrap_or(0) + 1];
        for &id in &ids {
            safe[id] = 0;
        }
        attrs[15] = self.byte_string(&safe);
        Ok(ids)
    }

    fn charset_id_list(&mut self, ids: &[usize]) -> Value {
        let values: Vec<_> = ids.iter().map(|&id| Value::expect_fixnum(id)).collect();
        self.list(&values)
    }

    fn definition_properties(&self, args: &[Value], attrs: &mut Attributes) -> R<()> {
        attrs[5] = args[4];
        self.coding_translation(args[5])?;
        attrs[6] = args[5];
        self.coding_translation(args[6])?;
        attrs[7] = args[6];
        self.check_symbol(args[7])?;
        attrs[9] = args[7];
        self.check_symbol(args[8])?;
        attrs[10] = args[8];
        attrs[11] = self.coding_default_char(args[9])?;
        attrs[12] = if args[10] == Value::NIL { Value::NIL } else { Value::TRUE };
        if args[11] != Value::NIL && self.pair(args[11]).is_none() {
            return Err(Fault::Wrong("listp", args[11]));
        }
        attrs[13] = args[11];
        Ok(())
    }

    fn define_charset_coding(&mut self, mut ids: Vec<usize>, attrs: &mut Attributes) -> usize {
        // Each leading byte tries the smallest dimension first. Preserve the
        // definition order for ties, including repeated ids.
        ids.sort_by_key(|&id| self.charset_record_of(id).dimension);
        let mut valid = vec![Vec::new(); 256];
        for id in ids {
            let r = self.charset_record_of(id);
            if r.ascii_compatible {
                attrs[5] = Value::TRUE;
            }
            let start = (r.dimension as usize - 1) * 2;
            for byte in r.space[start]..=r.space[start + 1] {
                valid[byte as usize].push(Value::expect_fixnum(id));
            }
        }
        let mut values = Vec::with_capacity(256);
        for entry in valid {
            values.push(if entry.len() == 1 { entry[0] } else { self.list(&entry) });
        }
        attrs[16] = self.vector(&values);
        CATEGORY_CHARSET
    }

    fn define_unicode_coding(&mut self, args: &[Value], attrs: &mut Attributes, utf8: bool) -> R<usize> {
        let bom = args[13];
        if bom != Value::NIL && bom != Value::TRUE {
            let (a, b) = self.pair(bom).ok_or_else(|| Fault::Wrong("consp", bom))?;
            for name in [a, b] {
                self.coding_check(name)?;
                if name == Value::NIL && self.coding_spec(name)? == Value::NIL {
                    return Err(Fault::Wrong("coding-system-p", name));
                }
            }
        }
        attrs[24] = bom;
        if utf8 {
            if bom == Value::NIL {
                attrs[5] = Value::TRUE;
            }
            return Ok(if self.pair(bom).is_some() {
                CATEGORY_UTF_8_AUTO
            } else if bom == Value::NIL {
                CATEGORY_UTF_8_NOSIG
            } else {
                CATEGORY_UTF_8_SIG
            });
        }
        attrs[5] = Value::NIL;
        self.check_symbol(args[14])?;
        let endian = if args[14] == Value::NIL { self.intern("big") } else { args[14] };
        let little = self.intern("little");
        let big = self.intern("big");
        if endian != little && endian != big {
            return Err(Fault::Error(format!("Invalid endian: {}", self.symbol_name(endian)?)));
        }
        attrs[25] = endian;
        Ok(if self.pair(bom).is_some() {
            CATEGORY_UTF_16_AUTO
        } else if bom == Value::NIL {
            if endian == big { CATEGORY_UTF_16_BE_NOSIG } else { CATEGORY_UTF_16_LE_NOSIG }
        } else if endian == big {
            CATEGORY_UTF_16_BE
        } else {
            CATEGORY_UTF_16_LE
        })
    }

    fn define_double_coding(&self, ids: &[usize], attrs: &mut Attributes, sjis: bool) -> R<usize> {
        if sjis && !matches!(ids.len(), 3 | 4) {
            return Err(Fault::Error("There should be three or four charsets".into()));
        }
        if !sjis && ids.len() != 2 {
            return Err(Fault::Error("There should be just two charsets".into()));
        }
        for (i, &id) in ids.iter().enumerate() {
            let r = self.charset_record_of(id);
            let dim = if i == 0 || (sjis && i == 1) { 1 } else { 2 };
            if r.dimension != dim {
                return Err(Fault::Error(format!(
                    "Dimension of charset {} is not {}",
                    self.symbol_name(r.attrs[1])?,
                    if dim == 1 { "one" } else { "two" }
                )));
            }
            if i == 0 && r.ascii_compatible {
                attrs[5] = Value::TRUE;
            }
        }
        Ok(if sjis { CATEGORY_SJIS } else { CATEGORY_BIG5 })
    }

    fn publish_definition(&mut self, name: Value, eol: Value, mut attrs: Attributes, category: usize) -> Out {
        let category_id = Value::expect_fixnum(category);
        attrs[14] = category_id;
        let cat = self.intern(&format!("coding-category-{}", CATEGORIES[category]));
        let prop = self.intern(":category");
        let pair = self.cons(cat, attrs[13]);
        attrs[13] = self.cons(prop, pair);
        let prop = self.intern(":ascii-compatible-p");
        let pair = self.cons(attrs[5], attrs[13]);
        attrs[13] = self.cons(prop, pair);
        if eol != Value::NIL && !["unix", "dos", "mac"].iter().any(|s| eol == self.intern(s)) {
            return Err(Fault::Error("Invalid eol-type".into()));
        }
        let attrs = self.vector(&attrs);
        self.coding_publish(name, attrs, eol)?;
        // Fdefine_coding_system_internal: the first definition in a category,
        // or a redefinition of that same system, sets the category up.
        let systems = self.coding_category_state(CATEGORY_SYSTEMS)?;
        let current = self.vector_get(systems, category_id)?;
        if current == Value::NIL || current == name {
            self.vector_set(systems, category_id, name)?;
        }
        Ok(Value::NIL)
    }

    fn coding_copy_sequence(&mut self, value: Value) -> Out {
        match self.kind(value) {
            Kind::Vector => Ok(self.vector(&self.vector_values(value)?)),
            Kind::String | Kind::Bytes => self.propertized_copy(value, &[]),
            Kind::Cons => {
                let values = self.coding_items(value)?;
                Ok(self.list(&values))
            }
            _ if value == Value::NIL => Ok(Value::NIL),
            _ => Err(Fault::Wrong("sequencep", value)),
        }
    }
}
