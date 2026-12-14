//! Definition-time charset checks and map lookup. Keep GNU's validation
//! order and its separate publication of the identity and ordering lists.
use super::{Fault, Kind, Leaf, Value, charset_character};
use crate::charset::{CodeSpace, Record, map::Entry, offset_fast_map};
use crate::{data, prim::Out, repr::low_word};

type R<T> = Result<T, Fault>;
type Bounds = (i64, i64, [u8; 190]);

fn whole(value: Value) -> R<u64> {
    value.integer_value().and_then(|n| u64::try_from(n).ok()).ok_or_else(|| Fault::Wrong("wholenump", value))
}

fn iso_final(value: Value) -> R<Option<u8>> {
    if value == Value::NIL { return Ok(None); }
    let n = value.integer_value().ok_or_else(|| Fault::Wrong("fixnump", value))?;
    u8::try_from(n).ok().filter(|n| (48..=127).contains(n)).map(Some)
        .ok_or_else(|| Fault::Error(format!("Invalid iso-final-char: {n}")))
}

fn mule_id(value: Value) -> R<Option<u8>> {
    if value == Value::NIL { return Ok(None); }
    let n = whole(value)?;
    u8::try_from(n).ok().filter(|&n| n == 0 || n > 128).map(Some)
        .ok_or_else(|| Fault::Error(format!("Invalid emacs-mule-id: {n}")))
}

fn offset_bounds(codes: CodeSpace, offset: u32) -> R<Bounds> {
    let high = codes.code_index(codes.max);
    if i64::from(0x3f_ff_ff - offset) < i64::from(high) {
        let max = codes.max;
        return Err(Fault::Error(format!("Unsupported max char: {high} + {max}d > MAX_CHAR (4194303)")));
    }
    let max_char = i64::from(high) + i64::from(offset);
    let min_char = i64::from(codes.code_index(codes.min)) + i64::from(offset);
    Ok((min_char, max_char, offset_fast_map(min_char, max_char)))
}

impl Leaf<'_> {
    fn charset_pair(&self, value: Value) -> R<(Value, Value)> {
        if value == Value::NIL { return Ok((Value::NIL, Value::NIL)); }
        self.pair(value).ok_or_else(|| Fault::Wrong("listp", value))
    }
    /// The directory a relative charset map name expands against:
    /// `default-directory`, else the working directory.
    fn charset_map_base(&mut self) -> R<std::path::PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let default_symbol = self.intern("default-directory");
        let default = self.variable_value(default_symbol)?.unwrap_or(Value::NIL);
        if matches!(self.kind(default), Kind::String | Kind::Bytes) {
            return Ok(std::path::PathBuf::from(std::ffi::OsString::from_vec(self.string_view(default)?.bytes().to_vec())));
        }
        crate::host::current_dir().map_err(|e| Fault::Error(e.to_string()))
    }
    fn charset_map_path(&mut self) -> Value {
        let slot = self.vm.slot("charset-map-path");
        self.vm.declare_special_name("charset-map-path");
        if self.vm.var(slot) == Value::UNBOUND {
            let directory = crate::host::runtime_root().join("etc/charsets");
            let path = self.string(&directory.to_string_lossy());
            let paths = self.cons(path, Value::NIL);
            self.vm.set_var(slot, paths);
        }
        self.vm.var(slot)
    }
    fn charset_map_file(&mut self, map: Value, min: u32, max: u32) -> R<Vec<Entry>> {
        use std::os::unix::ffi::OsStringExt;
        let filename = std::ffi::OsString::from_vec(self.string_view(map)?.bytes().to_vec());
        let mut tail = self.charset_map_path();
        let mut directories = Vec::new();
        while let Some((head, rest)) = self.pair(tail) {
            if head == Value::NIL { directories.push(std::path::PathBuf::new()); }
            else { directories.push(std::path::PathBuf::from(std::ffi::OsString::from_vec(self.string_view(head)?.bytes().to_vec()))); }
            tail = rest;
        }
        if std::path::Path::new(&filename).is_absolute() { directories = vec![std::path::PathBuf::new()]; }
        for directory in directories {
            for suffix in [".map", ".txt"] {
                let mut suffixed = filename.clone();
                suffixed.push(suffix);
                let path = directory.join(suffixed);
                // openp: only a relative candidate reads the directory.
                let path = if path.is_absolute() { path } else { self.charset_map_base()?.join(path) };
                match crate::host::read_file(path) {
                    Ok(bytes) => return Ok(crate::charset::map::read_entries(&bytes, min, max)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    Err(error) => return Err(Fault::Error(format!("Loading charset map: {error}"))),
                }
            }
        }
        let condition = self.intern("file-missing");
        let operation = self.string("Loading charset map");
        let message = self.string("No such file or directory");
        let data = self.cons(map, Value::NIL);
        let data = self.cons(message, data);
        let data = self.cons(operation, data);
        Err(Fault::Signal(condition, data))
    }

    pub(super) fn charset_map_entries(&mut self, map: Value, min: u32, max: u32) -> R<Vec<Entry>> {
        if matches!(self.kind(map), Kind::String | Kind::Bytes) {
            return self.charset_map_file(map, min, max);
        }
        let Some(data::Object::Vector(values)) = self.vm.object_if(map) else {
            return Err(Fault::Wrong("vectorp", map));
        };
        let (pairs, remainder) = values.as_chunks::<2>();
        // The pinned GNU logger rejects its %V format before publication.
        if !remainder.is_empty() { return Err(Fault::Error("Invalid format operation %V".into())); }
        let mut entries = Vec::new();
        for &[code, value] in pairs {
            let (from, to) = self.pair(code).unwrap_or((code, code));
            // GNU narrows code points to unsigned int before checking the
            // range, but validates the full character first.
            let from = low_word(whole(from)?);
            let to = low_word(whole(to)?);
            let character = whole(value)?;
            if from >= min && to <= max && from <= to
                && let Ok(character @ 0..=0x3f_ff_ff) = u32::try_from(character)
            {
                entries.push(Entry { from, to, character });
            }
        }
        Ok(entries)
    }

    fn charset_range<T: TryFrom<i64>>(&self, v: Value, lo: i64, hi: i64) -> R<T> {
        if !matches!(self.kind(v), Kind::Integer | Kind::Bignum) { return Err(Fault::Wrong("integerp", v)); }
        v.integer_value().filter(|n| (lo..=hi).contains(n)).and_then(|n| T::try_from(n).ok())
            .ok_or_else(|| Fault::Range3(v, Value::expect_fixnum(lo), Value::expect_fixnum(hi)))
    }

    /// The three-part form is HI * 2^40 + MID * 2^16 + LO. For a u32
    /// result HI must vanish. An invalid LO leaves the two-part HI.MID.
    fn charset_cons_code(&self, hi: Value, tail: Value) -> Option<u32> {
        let high = u16::try_from(hi.integer_value()?).ok()?;
        let (middle, low) = self.pair(tail).unwrap_or((tail, Value::NIL));
        let middle = u16::try_from(middle.integer_value()?).ok()?;
        let (upper, lower) = match low.integer_value().and_then(|n| u16::try_from(n).ok()) {
            Some(lo) if high == 0 => (middle, lo),
            Some(_) => return None,
            None => (high, middle),
        };
        Some((u32::from(upper) << 16) | u32::from(lower))
    }

    pub(super) fn charset_unsigned(&self, v: Value) -> R<u32> {
        let value = if let Some((hi, tail)) = self.pair(v) {
            self.charset_cons_code(hi, tail)
        } else if let Some(n) = v.integer_value() {
            u32::try_from(n).ok()
        } else if let Some(data::Object::Float(n)) = self.vm.object_if(v)
            && (0.0..=f64::from(u32::MAX)).contains(n) && n.fract() == 0.0
        {
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "only integral floats in the full u32 range reach this conversion")]
            let code = *n as u32;
            Some(code)
        } else { None };
        value.ok_or_else(|| Fault::Error("Not an in-range integer, integral float, or cons of integers".into()))
    }

    fn charset_aref(&mut self, v: Value, i: usize) -> Out {
        let range = || Fault::Range(v, Value::expect_fixnum(i));
        match self.kind(v) {
            Kind::Vector | Kind::Record => match self.vm.object_if(v) {
                Some(data::Object::Vector(values) | data::Object::Record(values)) => values.get(i).copied().ok_or_else(range),
                _ => unreachable!(),
            },
            Kind::CharTable => self.char_table_element(v, i),
            Kind::String | Kind::Bytes => self.string_char(v, i)?.map(Value::expect_fixnum).ok_or_else(range),
            _ => Err(Fault::Wrong("arrayp", v)),
        }
    }

    fn charset_bound(&self, value: Value, codes: CodeSpace) -> R<u32> {
        let code = self.charset_unsigned(value)?;
        if !(codes.min..=codes.max).contains(&code) {
            return Err(Fault::Range3(Value::expect_fixnum(codes.min), Value::expect_fixnum(codes.max), value));
        }
        Ok(code)
    }

    fn charset_code_space(&mut self, a: &[Value]) -> R<CodeSpace> {
        let mut bytes = [0; 8];
        let mut dimension = 0;
        for i in 0u8..4 {
            let at = usize::from(i) * 2;
            let lo = self.charset_aref(a[2], at)?;
            let hi = self.charset_aref(a[2], at + 1)?;
            bytes[at] = self.charset_range(lo, 0, 255)?;
            bytes[at + 1] = self.charset_range(hi, i64::from(bytes[at]), 255)?;
            if bytes[at + 1] > 0 { dimension = i + 1; }
        }
        if a[1] != Value::NIL { dimension = self.charset_range(a[1], 1, 4)?; }
        let mut codes = CodeSpace::new(bytes, dimension);
        if a[3] != Value::NIL {
            codes.trim_start(self.charset_bound(a[3], codes)?);
        }
        if a[4] != Value::NIL {
            codes.max = self.charset_bound(a[4], codes)?;
        }
        Ok(codes)
    }

    fn charset_subset(&mut self, subset: Value) -> R<(Value, Bounds)> {
        let (name, tail) = self.charset_pair(subset)?;
        let index = self.charset_record(name)?;
        let id = self.vm.charsets.records[index].attrs[0];
        let (min, tail) = self.charset_pair(tail)?;
        whole(min)?;
        let (max, tail) = self.charset_pair(tail)?;
        whole(max)?;
        let (offset, _) = self.charset_pair(tail)?;
        if offset.integer_value().is_none() { return Err(Fault::Wrong("fixnump", offset)); }
        let subset = self.vector(&[id, min, max, offset]);
        let parent = self.vm.charsets.native_record(name).expect("validated parent");
        Ok((subset, (parent.min_char, parent.max_char, parent.fast_map)))
    }

    fn charset_superset(&mut self, superset: Value) -> R<(Value, Bounds)> {
        // GNU copies the whole sequence before validating any parent.
        if self.pair(superset).is_none() {
            if matches!(self.kind(superset), Kind::String | Kind::Bytes | Kind::Vector | Kind::Record | Kind::CharTable | Kind::SyntaxTable) {
                let copy = self.vm.object(superset).map_err(|_| Fault::Wrong("sequencep", superset))?.clone();
                let copy = self.vm.allocate_object(copy);
                return Err(Fault::Wrong("listp", copy));
            }
            return Err(Fault::Wrong("sequencep", superset));
        }
        let mut parents = self.coding_items(superset)?;
        let mut min_char = 0x3f_ff_ff;
        let mut max_char = 0;
        let mut fast_map = [0u8; 190];
        for entry in &mut parents {
            let (name, offset) = self.pair(*entry).unwrap_or((*entry, Value::expect_fixnum(0)));
            let index = self.charset_record(name)?;
            let offset: i32 = self.charset_range(offset, i64::from(i32::MIN), i64::from(i32::MAX))?;
            let parent_id = self.vm.charsets.records[index].attrs[0];
            let parent = self.vm.charsets.native_record(name).expect("validated parent");
            min_char = min_char.min(parent.min_char);
            max_char = max_char.max(parent.max_char);
            for (out, input) in fast_map.iter_mut().zip(parent.fast_map) { *out |= input; }
            *entry = self.cons(parent_id, Value::expect_fixnum(offset));
        }
        Ok((self.list(&parents), (min_char, max_char, fast_map)))
    }

    fn charset_definition(&mut self, a: &[Value]) -> R<Record> {
        if self.kind(a[0]) != Kind::Symbol { return Err(Fault::Wrong("symbolp", a[0])); }
        let codes = self.charset_code_space(a)?;
        let invalid = if a[10] == Value::NIL {
            if codes.min > 0 { 0 } else {
                codes.max.checked_add(1).ok_or_else(|| Fault::Error("Attribute :invalid-code must be specified".into()))?
            }
        } else { self.charset_unsigned(a[10])? };
        let iso_final = iso_final(a[5])?;
        let revision: i64 = if a[6] == Value::NIL { -1 } else { self.charset_range(a[6], -1, 63)? };
        let mule_id = mule_id(a[7])?;
        let mut attrs = [Value::NIL; 10];
        attrs[1] = a[0];
        attrs[2] = a[16];
        attrs[8] = a[15];
        let offset = if a[11] == Value::NIL { None } else {
            Some(charset_character(a[11]).ok_or_else(|| Fault::Wrong("characterp", a[11]))?)
        };
        let (min_char, max_char, fast_map) = if let Some(offset) = offset {
            offset_bounds(codes, offset)?
        } else if a[12] != Value::NIL {
            attrs[3] = a[12];
            (0, 0, [0; 190])
        } else if a[13] != Value::NIL {
            let (subset, bounds) = self.charset_subset(a[13])?;
            attrs[6] = subset;
            bounds
        } else if a[14] != Value::NIL {
            let (superset, bounds) = self.charset_superset(a[14])?;
            attrs[7] = superset;
            bounds
        } else {
            return Err(Fault::Error("None of :code-offset, :map, :parents are specified".into()));
        };
        if a[15] != Value::NIL && !matches!(self.kind(a[15]), Kind::String | Kind::Bytes | Kind::Vector) { return Err(Fault::Wrong("vectorp", a[15])); }
        if a[16] != Value::NIL && self.pair(a[16]).is_none() { return Err(Fault::Wrong("listp", a[16])); }
        Ok(Record {
            attrs, codes, offset, iso_final, iso_revision: u8::try_from(revision).ok(), mule_id, invalid,
            ascii_compatible: a[8] != Value::NIL || (offset == Some(0) && max_char >= 128),
            supplementary: a[9] != Value::NIL, min_char, max_char, fast_map, unified: false, tables: None,
        })
    }

    pub fn charset_define(&mut self, args: &[Value]) -> Out {
        let record = self.charset_definition(args)?;
        let map = record.attrs[3];
        let codes = record.codes;
        self.vm.ensure_charsets();
        // GNU publishes name/ID before opening MAP. The ordering, ISO and
        // Mule lists are only published after a successful initial read.
        let (id, new) = self.vm.charsets.install(record);
        if map != Value::NIL {
            let entries = self.charset_map_entries(map, codes.min, codes.max)?;
            let index = self.vm.charsets.ids[id];
            self.vm.charsets.records[index].initialize_map(&entries);
        }
        self.vm.publish_charset(id, new);
        Ok(Value::NIL)
    }
}
