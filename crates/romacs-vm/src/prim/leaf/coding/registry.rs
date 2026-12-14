//! Registry bootstrap, aliases, lazy definitions and property access.
use super::category::CATEGORIES;
use crate::prim::leaf::charset::charset_character;
use super::{Fault, Kind, Leaf, Out, R, Value};
use crate::{HashSet, data, hash};

const ROOT: &str = "#:vm2-coding-system-registry";

impl Leaf<'_> {
    /// Materialize coding variables at first observation so VM construction stays heap-free.
    pub(crate) fn initialize_coding_slot(&mut self, name: &str) {
        if matches!(name, "coding-system-list" | "coding-system-alist" | "coding-category-list")
            || name.starts_with("coding-category-")
        {
            assert!(self.coding_init().is_ok(), "coding seed initialization failed");
        }
    }

    pub(in crate::prim::leaf) fn coding_items(&self, mut list: Value) -> R<Vec<Value>> {
        let original = list;
        let mut seen = HashSet::default();
        let mut result = Vec::new();
        while let Some((car, cdr)) = self.pair(list) {
            if !seen.insert(list.0) {
                return Err(Fault::Circular(original));
            }
            result.push(car);
            list = cdr;
        }
        if list != Value::NIL {
            return Err(Fault::Wrong("listp", list));
        }
        Ok(result)
    }

    pub(super) fn coding_plist_get(&self, mut plist: Value, prop: Value) -> Out {
        let mut seen = HashSet::default();
        while let Some((key, rest)) = self.pair(plist) {
            if !seen.insert(plist.0) {
                return Err(Fault::Circular(plist));
            }
            let Some((value, tail)) = self.pair(rest) else {
                break;
            };
            if key == prop {
                return Ok(value);
            }
            plist = tail;
        }
        Ok(Value::NIL)
    }

    fn coding_plist_put(&mut self, plist: Value, prop: Value, value: Value) -> Out {
        let mut tail = plist;
        let mut last = None;
        let mut seen = HashSet::default();
        while let Some((key, rest)) = self.pair(tail) {
            if !seen.insert(tail.0) {
                return Err(Fault::Circular(plist));
            }
            let Some((_, next)) = self.pair(rest) else {
                return Err(Fault::Wrong("plistp", plist));
            };
            if key == prop {
                self.setcar(rest, value)?;
                return Ok(plist);
            }
            last = Some(rest);
            tail = next;
        }
        if tail != Value::NIL {
            return Err(Fault::Wrong("plistp", plist));
        }
        let new = self.list(&[prop, value]);
        if let Some(last) = last {
            self.setcdr(last, new)?;
            Ok(plist)
        } else {
            Ok(new)
        }
    }

    pub(crate) fn coding_define_form(&mut self, symbol: Value, clear: bool) -> Out {
        let prop = self.intern("coding-system-define-form");
        let plist = self.symbol_plist(symbol)?;
        let value = self.coding_plist_get(plist, prop)?;
        if clear && value != Value::NIL {
            let plist = self.coding_plist_put(plist, prop, Value::NIL)?;
            self.set_symbol_plist(symbol, plist)?;
        }
        Ok(value)
    }

    fn coding_store(&mut self, name: Value, spec: Value) -> R<()> {
        let slot = self.vm.slot(ROOT);
        let table = self.vm.var(slot);
        self.vm.declaration_hash_put(table, name, spec).map_err(Fault::Error)?;
        let slot = self.vm.slot("coding-system-list");
        let old = self.vm.var(slot);
        let cell_value = self.cons(name, old);
        self.vm.set_var(slot, cell_value);
        let slot = self.vm.slot("coding-system-alist");
        let old = self.vm.var(slot);
        let text = self.symbol_name(name)?;
        let mut tail = old;
        let mut found = false;
        let mut seen = HashSet::default();
        while let Some((item, rest)) = self.pair(tail) {
            if !seen.insert(tail.0) {
                return Err(Fault::Circular(old));
            }
            if let Some((key, _)) = self.pair(item)
                && self.string_text(key).ok().as_deref() == Some(&text)
            {
                found = true;
                break;
            }
            tail = rest;
        }
        if !found {
            if tail != Value::NIL {
                return Err(Fault::Wrong("listp", old));
            }
            let text = self.symbol_name_value(name)?;
            let entry = self.cons(text, Value::NIL);
            let cell_value = self.cons(entry, old);
            self.vm.set_var(slot, cell_value);
        }
        Ok(())
    }

    fn coding_subsidiaries(&mut self, name: Value) -> Out {
        let text = self.symbol_name(name)?;
        let values = ["unix", "dos", "mac"].map(|suffix| self.intern(&format!("{text}-{suffix}")));
        Ok(self.vector(&values))
    }

    pub(super) fn coding_publish(&mut self, name: Value, attrs: Value, mut eol: Value) -> R<()> {
        if eol == Value::NIL {
            eol = self.coding_subsidiaries(name)?;
            for (i, suffix) in ["unix", "dos", "mac"].iter().enumerate() {
                let child = self.vector_get(eol, Value::expect_fixnum(i))?;
                let aliases = self.cons(child, Value::NIL);
                let kind = self.intern(suffix);
                let spec = self.vector(&[attrs, aliases, kind]);
                self.coding_store(child, spec)?;
            }
        }
        let aliases = self.cons(name, Value::NIL);
        let spec = self.vector(&[attrs, aliases, eol]);
        self.coding_store(name, spec)
    }

    pub(crate) fn coding_init(&mut self) -> R<()> {
        let slot = self.vm.slot(ROOT);
        if self.vm.var(slot) != Value::UNBOUND {
            return Ok(());
        }
        self.vm.declare_special_name("inhibit-redisplay");
        let table = hash::HashTable::new(hash::Test::Eq, hash::Weakness::None, 65);
        let cell_value = self.vm.allocate_object(data::Object::HashTable(Box::new(table)));
        self.vm.set_var(slot, cell_value);
        for name in ["coding-system-list", "coding-system-alist"] {
            let slot = self.vm.slot(name);
            self.vm.set_var(slot, Value::NIL);
            self.vm.declare_special_slot(slot, true);
        }
        // The existing native condition catalog owns coding-system-error.
        // Do not overwrite user changes to its property list here.
        self.vm.ensure_charsets();
        let no_conversion = self.intern("no-conversion");
        let mut categories = Vec::new();
        for category in CATEGORIES {
            let name = format!("coding-category-{category}");
            categories.push(self.intern(&name));
            let slot = self.vm.slot(&name);
            self.vm.set_var(slot, no_conversion);
        }
        // syms_of_coding: which argument of each operation names its target.
        let target_idx = self.intern("target-idx");
        for (operation, index) in [
            ("insert-file-contents", 0),
            ("write-region", 2),
            ("call-process", 0),
            ("call-process-region", 2),
            ("start-process", 2),
            ("open-network-stream", 3),
        ] {
            let operation = self.intern(operation);
            self.put_symbol_property(operation, target_idx, Value::expect_fixnum(index))?;
        }
        let list = self.list(&categories);
        let slot = self.vm.slot("coding-category-list");
        self.vm.set_var(slot, list);
        self.vm.declare_special_name("coding-category-list");
        self.coding_seed_systems(no_conversion)
    }

    // Exactly the two syms_of_coding definitions, before mule-conf.el.
    fn coding_seed_systems(&mut self, no_conversion: Value) -> R<()> {
        let mut args = [Value::NIL; 16];
        args[0] = no_conversion;
        args[1] = Value::expect_fixnum(61);
        args[2] = self.intern("raw-text");
        args[4] = Value::TRUE;
        args[9] = Value::expect_fixnum(0);
        args[10] = Value::TRUE;
        args[12] = self.intern("unix");
        let mut plist = Vec::new();
        for (key, value) in [
            (":name", args[0]),
            (":mnemonic", args[1]),
            (":coding-type", args[2]),
            (":ascii-compatible-p", args[4]),
            (":default-char", args[9]),
            (":for-unibyte", args[10]),
            (":docstring", Value::NIL),
            (":eol-type", args[12]),
        ] {
            plist.push(self.intern(key));
            plist.push(value);
        }
        plist[13] = self.string("Do no conversion.\n\nWhen you visit a file with this coding, the file is read into a\nunibyte buffer as is, thus each byte of a file is treated as a\ncharacter.");
        args[11] = self.list(&plist);
        self.coding_define(&args[..13])?;
        args[0] = self.intern("undecided");
        args[1] = Value::expect_fixnum(45);
        args[2] = args[0];
        let ascii = self.intern("ascii");
        args[3] = self.cons(ascii, Value::NIL);
        args[10] = Value::NIL;
        args[12] = Value::NIL;
        args[13] = Value::expect_fixnum(0);
        args[14] = Value::expect_fixnum(0);
        plist[1] = args[0];
        plist[3] = args[1];
        plist[5] = args[2];
        plist[8] = self.intern(":charset-list");
        plist[9] = args[3];
        plist[11] = Value::NIL;
        plist[13] = self.string("No conversion on encoding, automatic conversion on decoding.");
        plist[15] = Value::NIL;
        args[11] = self.list(&plist);
        self.coding_define(&args)?;
        Ok(())
    }

    pub(crate) fn coding_spec(&mut self, name: Value) -> Out {
        self.coding_init()?;
        let slot = self.vm.slot(ROOT);
        self.vm.declaration_hash_get(self.vm.var(slot), name).map(|v| v.unwrap_or(Value::NIL)).map_err(Fault::Error)
    }

    /// The character for this coding system in a mode line, if defined.
    pub(crate) fn coding_mnemonic(&mut self, coding: Value) -> crate::Result<Option<char>> {
        if coding == Value::NIL { return Ok(None); }
        let spec = self.coding_spec(coding).unwrap_or(Value::NIL);
        if spec == Value::NIL { return Ok(None); }
        let attrs = self.vector_get(spec, Value::expect_fixnum(0)).map_err(|_| "coding spec")?;
        Ok(self.vector_get(attrs, Value::expect_fixnum(2)).ok().and_then(charset_character).and_then(char::from_u32))
    }

    pub(crate) fn coding_p(&mut self, name: Value) -> Out {
        if name == Value::NIL || self.coding_spec(name)? != Value::NIL {
            return Ok(Value::TRUE);
        }
        if self.kind(name) == Kind::Symbol && self.coding_define_form(name, false)? != Value::NIL {
            return Ok(Value::TRUE);
        }
        Ok(Value::NIL)
    }

    pub(crate) fn coding_check(&mut self, name: Value) -> Out {
        if self.coding_p(name)? == Value::NIL {
            let condition = self.intern("coding-system-error");
            let data = self.cons(name, Value::NIL);
            return Err(Fault::Signal(condition, data));
        }
        Ok(name)
    }

    pub(in crate::prim::leaf) fn coding_required(&mut self, name: Value) -> Out {
        let spec = self.coding_spec(name)?;
        if spec != Value::NIL {
            return Ok(spec);
        }
        self.coding_check(name)?;
        Err(Fault::Wrong("coding-system-p", name))
    }

    pub(crate) fn coding_access(&mut self, name: Value, operation: i64) -> Out {
        if name == Value::NIL && operation == 0 {
            return Ok(self.intern("no-conversion"));
        }
        let name = if name == Value::NIL { self.intern("no-conversion") } else { name };
        if operation == 3 {
            let spec = self.coding_spec(name)?;
            // Unlike GNU's unchecked access to lazy forms, missing specs never crash.
            if spec == Value::NIL {
                return Ok(Value::NIL);
            }
            let eol = self.vector_get(spec, Value::expect_fixnum(2))?;
            if self.kind(eol) == Kind::Vector {
                return Ok(self.vector(&self.vector_values(eol)?));
            }
            return Ok(Value::expect_fixnum(if eol == self.intern("unix") {
                0
            } else if eol == self.intern("dos") {
                1
            } else {
                2
            }));
        }
        let spec = self.coding_required(name)?;
        if operation == 2 {
            return self.vector_get(spec, Value::expect_fixnum(1));
        }
        let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
        self.vector_get(attrs, Value::expect_fixnum(if operation == 0 { 0 } else { 13 }))
    }

    pub(crate) fn coding_alias(&mut self, alias: Value, name: Value) -> Out {
        self.check_symbol(alias)?;
        let spec = self.coding_required(name)?;
        let mut aliases = self.vector_get(spec, Value::expect_fixnum(1))?;
        let mut seen = HashSet::default();
        loop {
            if !seen.insert(aliases.0) {
                return Err(Fault::Circular(aliases));
            }
            let (_, next) = self.pair(aliases).ok_or_else(|| Fault::Wrong("listp", aliases))?;
            if next == Value::NIL {
                break;
            }
            aliases = next;
        }
        let new = self.cons(alias, Value::NIL);
        self.setcdr(aliases, new)?;
        let eol = self.vector_get(spec, Value::expect_fixnum(2))?;
        if self.kind(eol) == Kind::Vector {
            let children = self.coding_subsidiaries(alias)?;
            for i in 0..3 {
                self.coding_alias(self.vector_get(children, Value::expect_fixnum(i))?, self.vector_get(eol, Value::expect_fixnum(i))?)?;
            }
        }
        self.coding_store(alias, spec)?;
        Ok(Value::NIL)
    }

    pub(super) fn coding_character(&self, value: Value, mnemonic: bool) -> Out {
        if mnemonic && matches!(self.kind(value), Kind::String | Kind::Bytes) {
            return Ok(Value::expect_fixnum(self.string_char_at(value, 0).map_or(0, |(c, _)| i64::from(c))));
        }
        if charset_character(value).is_some() {
            Ok(value)
        } else {
            Err(Fault::Wrong("characterp", value))
        }
    }

    pub(super) fn coding_default_char(&self, value: Value) -> Out {
        if value == Value::NIL { Ok(Value::expect_fixnum(32)) } else { self.coding_character(value, false) }
    }

    pub(in crate::prim::leaf) fn coding_replacement(&self, attrs: Value) -> R<u32> {
        let value = self.vector_get(attrs, Value::expect_fixnum(11))?;
        Ok(charset_character(value).unwrap_or(32))
    }

    pub(super) fn coding_translation(&self, value: Value) -> R<()> {
        if self.kind(value) == Kind::CharTable || self.pair(value).is_some() {
            Ok(())
        } else {
            self.check_symbol(value)
        }
    }

    pub(crate) fn coding_put(&mut self, name: Value, prop: Value, mut value: Value) -> Out {
        let spec = self.coding_required(name)?;
        let attrs = self.vector_get(spec, Value::expect_fixnum(0))?;
        let key_name = self.symbol_name(prop).unwrap_or_default();
        let key = if prop == self.intern(&key_name) { key_name.as_str() } else { "" };
        let index = match key {
            ":mnemonic" => {
                value = self.coding_character(value, true)?;
                Some(2)
            }
            ":default-char" => {
                value = self.coding_default_char(value)?;
                Some(11)
            }
            ":decode-translation-table" | ":encode-translation-table" => {
                self.coding_translation(value)?;
                Some(if key == ":decode-translation-table" { 6 } else { 7 })
            }
            ":post-read-conversion" | ":pre-write-conversion" => {
                self.check_symbol(value)?;
                Some(if key == ":post-read-conversion" { 9 } else { 10 })
            }
            ":ascii-compatible-p" => Some(5),
            _ => None,
        };
        if let Some(index) = index {
            self.vector_set(attrs, Value::expect_fixnum(index), value)?;
        }
        let plist = self.vector_get(attrs, Value::expect_fixnum(13))?;
        let plist = self.coding_plist_put(plist, prop, value)?;
        self.vector_set(attrs, Value::expect_fixnum(13), plist)?;
        Ok(value)
    }
}
