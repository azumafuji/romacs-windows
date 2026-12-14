//! Symbol names, intern tables, properties and function cells.
use super::{Fault, HashSet, Kind, Leaf, Value, data, obarray};
use crate::prim::Out;

impl Leaf<'_> {
    pub(super) fn check_symbol(&self, v: Value) -> std::result::Result<(), Fault> {
        if self.kind(v) == Kind::Symbol { Ok(()) } else { Err(Fault::Wrong("symbolp", v)) }
    }
    /// V's slot when it is a symbol other than nil and t, or one with
    /// position while `symbols-with-pos-enabled` is set; builds no error.
    #[inline]
    pub(super) fn symbol_index(&self, v: Value) -> Option<usize> {
        v.index_if(7).or_else(|| self.vm.sympos_bare(v).index_if(7))
            .and_then(|i| i.checked_sub(1))
            .filter(|&i| i < self.vm.slots.len())
    }
    #[inline]
    pub(super) fn symbol_slot(&self, v: Value) -> std::result::Result<usize, Fault> {
        self.symbol_index(v).ok_or_else(|| Fault::Wrong("symbolp", v))
    }
    pub(crate) fn symbol_name_ref(&self, v: Value) -> std::result::Result<&str, Fault> {
        let v = self.vm.sympos_bare(v);
        if v == Value::NIL || v == Value::TRUE { return Ok(if v == Value::NIL { "nil" } else { "t" }); }
        Ok(&self.vm.symbol_names[self.symbol_slot(v)?])
    }
    pub fn symbol_name(&self, v: Value) -> std::result::Result<String, Fault> {
        self.symbol_name_ref(v).map(str::to_owned)
    }

    /// V's key when it is a symbol (`nil` and `t` too): its name, escaped
    /// where it is not Unicode text (`symkey`), so read through
    /// `read_symbol_name` wherever it is compared as text.
    pub(crate) fn symbol_key(&self, v: Value) -> Option<&str> {
        if v == Value::NIL { Some("nil") } else if v == Value::TRUE { Some("t") }
            else { self.symbol_index(v).map(|slot| self.vm.symbol_names[slot].as_str()) }
    }
    /// F of symbol V's name, KEY its key, as `symbol-name` gives it: an
    /// ASCII key as itself; else the string an obarray or `make-symbol`
    /// kept, else the name KEY stands for (`symkey::with_name`).  The one place a symbol's
    /// name is read as text to compare it: string=, string-lessp,
    /// string-version-lessp and string-collate-equalp reach it through
    /// `with_text`, assoc-string and `Fcompare_strings`' other callers
    /// through `with_compared`, and value< directly.
    pub(crate) fn read_symbol_name<R>(&self, v: Value, key: &str, f: impl FnOnce(crate::lstring::StrView<'_>) -> R) -> R {
        if key.is_ascii() {
            return f(crate::lstring::StrView { bytes: key.as_bytes(), chars: key.len(), multibyte: true });
        }
        let saved = self.vm.kept_symbol_name(v);
        if let Some(view) = saved.and_then(|name| self.vm.str_view(name)) { return f(view); }
        crate::symkey::with_name(key, f)
    }

    /// The symbol K names, interned once per VM.
    pub(crate) fn known_symbol(&mut self, k: crate::known::Known) -> Value { self.vm.known_symbol(k) }

    pub fn intern(&mut self, name: &str) -> Value {
        #[cfg(test)]
        crate::prim::NAME_LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
        self.vm.intern(name)
    }

    /// Fresh symbol whose name is the caller's Lisp string (GNU `Fmake_symbol`).
    pub fn make_named_symbol(&mut self, name: Value) -> Out {
        let view = self.vm.str_view(name).ok_or_else(|| Fault::Wrong("stringp", name))?;
        let key = crate::symkey::from_name(view).into_owned();
        Ok(self.vm.uninterned_named(key, name))
    }

    pub fn is_obarray(&self, value: Value) -> bool {
        matches!(self.vm.object_if(value), Some(data::Object::Obarray(_)))
    }
    pub fn make_obarray(&mut self, size: Value) -> Out {
        let bits = if size == Value::NIL { obarray::DEFAULT_BITS } else {
            let n = size.integer_value().filter(|&n| n >= 0).ok_or_else(|| Fault::Wrong("wholenump", size))?.cast_unsigned();
            let bits = 64 - n.leading_zeros();
            if bits > 31 { return Err(Fault::Range1(size)); }
            bits
        };
        Ok(self.vm.allocate_object(data::Object::Obarray(Box::new(obarray::Obarray::new(bits, false)))))
    }
    pub fn resolve_obarray(&mut self, value: Value) -> Out { self.vm.resolve_obarray(value) }
    /// `Vm::initial_name_lookup`: NAME in the initial obarray, when
    /// OBARRAY names it and NAME is a string.
    #[inline]
    pub fn initial_name_lookup(&self, name: Value, obarray: Value) -> Option<Option<Value>> {
        self.vm.initial_name_lookup(name, obarray)
    }
    pub fn intern_in(&mut self, table: Value, name: Value) -> Out { self.vm.obarray_intern(table, name) }
    /// The Lisp name NAME looks a symbol up by: a string itself, or a
    /// symbol's `symbol-name` (decoded from its key, symkey.rs).
    fn lookup_name(&mut self, name: Value) -> std::result::Result<Value, Fault> {
        if self.kind(name) == Kind::Symbol { self.symbol_name_value(name) }
        else if self.vm.str_view(name).is_some() { Ok(name) }
        else { Err(Fault::Wrong("stringp", name)) }
    }
    pub fn lookup_in(&mut self, table: Value, name: Value) -> Out {
        let symbol = self.kind(name) == Kind::Symbol;
        let text = self.lookup_name(name)?;
        let view = self.vm.str_view(text).expect("lookup name is a string");
        let found = self.vm.obarray_lookup_value(table, view.bytes, view.chars, view.multibyte);
        Ok(found.filter(|&v| !symbol || v == name).unwrap_or(Value::NIL))
    }
    pub fn unintern_in(&mut self, table: Value, name: Value) -> Out {
        let found = self.lookup_in(table, name)?;
        // nil is both a legitimate interned symbol and the missing sentinel.
        if found == Value::NIL {
            let text = self.lookup_name(name)?;
            let is_nil = self.vm.str_view(text).is_some_and(|view| view.bytes == b"nil");
            if !is_nil || self.vm.obarray_lookup_value(table, b"nil", 3, false) != Some(Value::NIL) { return Ok(Value::NIL); }
        }
        Ok(if self.vm.obarray_unintern(table, found) { Value::TRUE } else { Value::NIL })
    }
    pub fn clear_obarray(&mut self, table: Value) -> std::result::Result<(), Fault> { self.vm.obarray_clear(table) }
    pub fn obarray_next(&self, table: Value, bucket: usize, current: Value) -> Option<(usize, Value)> {
        self.vm.obarray_next(table, bucket, current)
    }
    pub fn symbol_name_value(&mut self, symbol: Value) -> Out {
        if let Some(name) = self.vm.kept_symbol_name(symbol) { return Ok(name); }
        let name = self.symbol_name(symbol)?;
        let value = if name.is_ascii() {
            self.byte_string(name.as_bytes())
        } else {
            crate::symkey::with_name(&name, |view| self.make_string(view.bytes.to_vec(), view.multibyte))
        };
        self.vm.keep_symbol_name(symbol, value);
        Ok(value)
    }

    pub fn obarray_lookup(&self, name: &str) -> Option<Value> {
        match name {
            "nil" => Some(Value::NIL),
            "t" => Some(Value::TRUE),
            _ => self.vm.names.get(name).map(|&i| Value::reference(i + 1, 7)),
        }
    }
    /// Snapshot of the default obarray; excludes uninterned/generated slots.
    #[cfg(test)]
    pub fn obarray_symbols(&self) -> Vec<Value> {
        let mut symbols = vec![Value::NIL, Value::TRUE];
        symbols.extend(
            self.vm
                .names
                .slots()
                .filter(|&i| !matches!(self.vm.symbol_names[i].as_str(), "nil" | "t"))
                .map(|i| Value::reference(i + 1, 7)),
        );
        symbols.sort_unstable_by_key(|v| v.0);
        symbols
    }

    /// More links than an alias chain of distinct symbols can have.
    pub fn symbol_limit(&self) -> usize {
        self.vm.slots.len()
    }

    /// Fget: SYMBOL's KEY property, read as `symbol-plist` reads it.
    pub(crate) fn symbol_property(&mut self, symbol: Value, key: Value) -> std::result::Result<Value, Fault> {
        let plist = self.observed_symbol_plist(symbol)?;
        Ok(self.vm.plist_lookup(plist, key))
    }
    pub(crate) fn put_symbol_property(&mut self, symbol: Value, key: Value, value: Value) -> std::result::Result<(), Fault> {
        self.vm.put_symbol_property(symbol, key, value).map(|_| ()).map_err(Fault::Error)
    }

    pub fn symbol_written_p(&self, symbol: Value) -> Out {
        let slot = self.vm.plist_owner(symbol).map_err(|_| Fault::Wrong("symbolp", symbol))?;
        Ok(if slot.is_some_and(|i| self.vm.slots[i].written_since_restore) { Value::TRUE } else { Value::NIL })
    }
    /// GNU `XSYMBOL (SYMBOL)->u.s.plist` (data.c:818): the plist owned by
    /// the symbol object itself; uninterned twins never share it.
    pub fn symbol_plist(&self, symbol: Value) -> std::result::Result<Value, Fault> {
        self.vm.symbol_plist(symbol).map_err(|_| Fault::Wrong("symbolp", symbol))
    }
    /// GNU `set_symbol_plist` (lisp.h): install PLIST exactly as given.
    pub fn set_symbol_plist(&mut self, symbol: Value, plist: Value) -> std::result::Result<Value, Fault> {
        self.vm.set_symbol_plist(symbol, plist).map_err(|_| Fault::Wrong("symbolp", symbol))
    }

    /// The slot whose function cell symbol V names: `nil` and `t`, which
    /// are not slot references, by their names, None if not yet made. The
    /// one lookup for reading and writing a cell and its macro flag.
    fn cell_slot(&self, v: Value) -> std::result::Result<Option<usize>, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            let name = if v == Value::NIL { "nil" } else { "t" };
            return Ok(self.vm.names.get(name).copied());
        }
        self.symbol_slot(v).map(Some)
    }
    /// The function cell itself; aliases are not followed and void is nil.
    pub fn symbol_function(&self, v: Value) -> std::result::Result<Value, Fault> {
        let Some(slot) = self.cell_slot(v)? else { return Ok(Value::NIL) };
        let value = self.vm.slots[slot].function;
        Ok(if value == Value::UNBOUND {
            Value::NIL
        } else {
            value
        })
    }
    /// GNU `Ffboundp`: the function cell is not void.
    pub fn fboundp(&self, symbol: Value) -> bool {
        self.symbol_function(symbol).is_ok_and(|f| f != Value::NIL)
    }

    /// Reconstruct the Lisp macro descriptor from the versioned slot flag.
    /// Leaf allocation cannot compact, so RAW stays valid until returned.
    pub fn symbol_definition(&mut self, v: Value) -> std::result::Result<Value, Fault> {
        let raw = self.symbol_function(v)?;
        // A macro's cell is the `(macro . EXPANDER)` cons it was defined with.
        match self.cell_slot(v)? {
            Some(slot) if self.vm.is_macro(slot) => Ok(self.vm.slots[slot].macro_cell),
            _ => Ok(raw),
        }
    }
    /// Writes a function cell without executing or validating a callable descriptor.
    pub fn set_symbol_function(
        &mut self,
        v: Value,
        value: Value,
    ) -> std::result::Result<Value, Fault> {
        if v == Value::NIL {
            return if value == Value::NIL {
                Ok(value)
            } else {
                Err(Fault::SettingConstant(v))
            };
        }
        let slot = match self.cell_slot(v)? {
            Some(slot) => slot,
            None => self.vm.slot("t"),
        };
        let (definition, is_macro) = if let Some((head, body)) = self.pair(value) {
            if head == self.intern("macro") {
                (body, true)
            } else {
                (value, false)
            }
        } else {
            (value, false)
        };
        let mut target = self.vm.sympos_bare(definition);
        let mut seen = HashSet::default();
        while !is_macro && target != Value::NIL && self.kind(target) == Kind::Symbol {
            if target == self.vm.sympos_bare(v) || !seen.insert(target.0) {
                return Err(Fault::CyclicFunctionIndirection(v));
            }
            target = self.vm.sympos_bare(self.symbol_function(target)?);
        }
        // Keep compiler/dispatch cache invalidation identical to defalias.
        let cell = if is_macro { crate::symbols::MacroCell::Given(value) } else { crate::symbols::MacroCell::No };
        self.vm
            .define_function(slot, definition, cell)
            .expect("function version exhausted");
        Ok(value)
    }
    /// `defalias`'s cell write (data.c:971): the autoload-queue record of
    /// a non-nil old definition (autoload.rs), then `set_symbol_function`.
    pub fn defalias_function(&mut self, v: Value, value: Value) -> std::result::Result<Value, Fault> {
        if v != Value::NIL && v != Value::TRUE && let Ok(slot) = self.symbol_slot(v) {
            self.vm.autoload_note_defalias(slot);
        }
        self.set_symbol_function(v, value)
    }
}
