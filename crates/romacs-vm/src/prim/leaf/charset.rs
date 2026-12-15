use super::{Fault, HashSet, Kind, Leaf, Value};
use crate::repr::low_word;

#[path = "charset_define.rs"]
mod definition;

pub(super) fn charset_character(value: Value) -> Option<u32> {
    u32::try_from(value.integer_value()?).ok().filter(|&c| c <= crate::lstring::MAX_CHAR)
}

pub(super) fn character(value: Value) -> Result<u32, Fault> {
    charset_character(value).ok_or_else(|| Fault::Wrong("characterp", value))
}


/// One FUNCTION call of `map-charset-chars`: its character range and the
/// walk whose cons it shares, if any.
pub(crate) struct Run { pub start: i64, pub end: i64, pub walk: Option<usize> }

#[derive(Clone, Copy)]
struct BuiltinCharsetIds {
    ascii: usize,
    unicode: usize,
    emacs: usize,
    eight_bit: usize,
}

#[derive(Clone, Copy)]
enum CharsetSource {
    String(Value),
    Buffer { from: usize, to: usize },
}

struct MultibyteSeen {
    has_ascii: bool,
    ascii_mask: u128,
    recent: [u32; 64],
    non_ascii: HashSet<u32>,
    track_ascii: bool,
}

impl MultibyteSeen {
    fn new(track_ascii: bool) -> Self {
        Self {
            has_ascii: false,
            ascii_mask: 0,
            recent: [0; 64],
            non_ascii: HashSet::default(),
            track_ascii,
        }
    }
    #[inline]
    fn record_non_ascii(&mut self, c: u32) {
        let slot = &mut self.recent[(c as usize) & 63];
        if *slot != c {
            *slot = c;
            self.non_ascii.insert(c);
        }
    }
    fn record_internal(&mut self, bytes: &[u8]) {
        if !self.track_ascii && bytes.is_ascii() {
            if !bytes.is_empty() { self.has_ascii = true; }
            return;
        }
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 {
                if self.track_ascii { self.ascii_mask |= 1u128 << b; } else { self.has_ascii = true; }
                i += 1;
            } else {
                let (c, w) = crate::lstring::string_char(&bytes[i..]);
                self.record_non_ascii(c);
                i += w.max(1);
            }
        }
    }
    fn record_raw(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b < 0x80 {
                if self.track_ascii { self.ascii_mask |= 1u128 << b; } else { self.has_ascii = true; }
            } else {
                self.record_non_ascii(crate::lstring::BYTE8_OFFSET + u32::from(b));
            }
        }
    }
}

impl Leaf<'_> {
    /// NAME's charset record, when NAME names one; builds no error.
    fn charset_index(&mut self, name: Value) -> Option<usize> {
        self.vm.ensure_charsets();
        if self.kind(name) != Kind::Symbol {
            return None;
        }
        self.vm.charsets.lookup(name)
    }
    pub(super) fn charset_record(&mut self, name: Value) -> std::result::Result<usize, Fault> {
        self.charset_index(name).ok_or_else(|| Fault::Wrong("charsetp", name))
    }
    pub fn is_charset(&mut self, object: Value) -> bool {
        self.charset_index(object).is_some()
    }
    pub fn charset_plist(&mut self, name: Value) -> super::super::Out {
        let i = self.charset_record(name)?;
        Ok(self.vm.charsets.records[i].attrs[2])
    }
    pub fn set_charset_plist(&mut self, name: Value, plist: Value) -> super::super::Out {
        let i = self.charset_record(name)?;
        self.vm.charsets.records[i].attrs[2] = plist;
        Ok(plist)
    }
    /// charset.c `Funify_charset`. De-unifying a unified charset needs its
    /// decoder (`DECODE_CHAR`) and is refused until decoders exist.
    pub fn unify_charset(&mut self, name: Value, unify_map: Value, deunify: Value) -> super::super::Out {
        let i = self.charset_record(name)?;
        let id = self.vm.charsets.records[i].id();
        let record = &self.vm.charsets.records[i];
        let unified = record.unified;
        if if deunify == Value::NIL { unified && record.attrs[9] != Value::NIL } else { !unified } {
            return Ok(Value::NIL);
        }
        if deunify != Value::NIL {
            return Err(Fault::Error("VM2 unify-charset DEUNIFY of a unified charset is unsupported".into()));
        }
        self.vm.charsets.records[i].unified = false;
        let record = &self.vm.charsets.records[i];
        if record.offset.is_none_or(|offset| offset < 0x11_00_00) {
            let symbol = self.symbol_name(name)?;
            return Err(Fault::Error(format!("Can\u{2019}t unify charset: {symbol}")));
        }
        if unify_map != Value::NIL {
            if !matches!(self.kind(unify_map), Kind::String | Kind::Bytes | Kind::Vector) {
                let message = self.string("Bad unify-map");
                let tail = self.cons(unify_map, Value::NIL);
                let data = self.cons(message, tail);
                return Err(Fault::Signal(self.intern("error"), data));
            }
            self.vm.charsets.records[i].attrs[8] = unify_map;
        }
        let (min, max) = (self.vm.charsets.records[i].min_char, self.vm.charsets.records[i].max_char);
        let ranges = &mut self.vm.charsets.unify_ranges;
        ranges.retain(|&(_, _, owner)| owner != id);
        ranges.push((min, max, id));
        self.vm.charsets.records[i].unified = true;
        self.vm.charsets.records[i].tables = None;
        Ok(Value::NIL)
    }
    /// charset.c `Fdecode_char`.
    pub fn decode_char(&mut self, name: Value, code: Value) -> super::super::Out {
        let i = self.charset_record(name)?;
        let code = self.cons_to_u32(code)?;
        Ok(self.charset_decode(i, code)?.map_or(Value::NIL, Value::expect_fixnum))
    }
    /// charset.c `Fencode_char`.
    pub fn encode_char(&mut self, ch: Value, name: Value) -> super::super::Out {
        let i = self.charset_record(name)?;
        let c = character(ch)?;
        Ok(self.charset_encode(i, c)?.map_or(Value::NIL, Value::expect_fixnum))
    }
    pub(super) fn named_charset_id(&mut self, name: &str) -> std::result::Result<usize, Fault> {
        let symbol = self.intern(name);
        let i = self.charset_record(symbol)?;
        Ok(self.vm.charsets.records[i].id())
    }
    /// charset.h `CHAR_CHARSET` with charset.c `char_charset`: the first charset
    /// in priority order that encodes C; for a Unicode character past the
    /// prioritized head, `unicode`; else `emacs` or `eight-bit`.
    pub fn char_charset_id(&mut self, c: u32) -> std::result::Result<usize, Fault> {
        let builtins = self.builtin_charset_ids();
        self.char_charset_id_with(c, builtins)
    }
    /// Fixed IDs of the pre-Lisp built-in charsets (`ensure_charsets`),
    /// independent of obarray mutations such as `(unintern "emacs" nil)`.
    fn builtin_charset_ids(&mut self) -> BuiltinCharsetIds {
        self.vm.ensure_charsets();
        BuiltinCharsetIds { ascii: 0, unicode: 2, emacs: 3, eight_bit: 4 }
    }
    fn char_charset_id_with(&mut self, c: u32, builtins: BuiltinCharsetIds) -> std::result::Result<usize, Fault> {
        if c < 0x80 { return Ok(builtins.ascii); }
        let len = self.vm.charsets.ordered.len();
        let head = self.vm.charsets.non_preferred_head;
        for at in 0..len {
            let id = self.vm.charsets.ordered[at];
            let i = self.vm.charsets.ids[id];
            if self.charset_encode(i, c)?.is_some() { return Ok(id); }
            if c <= 0x0010_ffff && self.vm.charsets.ordered.get(at + 1).copied() == head {
                return Ok(builtins.unicode);
            }
        }
        Ok(if c <= crate::lstring::MAX_5_BYTE_CHAR { builtins.emacs } else { builtins.eight_bit })
    }
    /// charset.c `Fsplit_char`: CH's charset by priority (`CHAR_CHARSET`), then
    /// `ENCODE_CHAR`'s code as one byte per dimension, most significant first.
    pub fn split_char(&mut self, ch: Value) -> super::super::Out {
        let c = character(ch)?;
        let id = self.char_charset_id(c)?;
        let i = self.vm.charsets.ids[id];
        let mut code = self.charset_encode(i, c)?.ok_or_else(|| Fault::Error("split-char: CH has no code in its charset".into()))?;
        let mut list = Value::NIL;
        for _ in 0..self.vm.charsets.records[i].codes.dimension {
            list = self.cons(Value::expect_fixnum(code & 0xff), list);
            code >>= 8;
        }
        let name = self.charset_id_name(id);
        Ok(self.cons(name, list))
    }
    pub(super) fn charset_record_of(&self, id: usize) -> &crate::charset::Record {
        &self.vm.charsets.records[self.vm.charsets.ids[id]]
    }
    pub(super) fn charset_id_name(&self, id: usize) -> Value {
        self.charset_record_of(id).attrs[1]
    }
    /// charset.c `Fchar_charset`.
    pub fn char_charset(&mut self, ch: Value, restriction: Value) -> super::super::Out {
        let c = character(ch)?;
        if restriction == Value::NIL {
            let id = self.char_charset_id(c)?;
            return Ok(self.charset_id_name(id));
        }
        if self.pair(restriction).is_none() {
            return Err(Fault::Error("VM2 char-charset with a coding-system RESTRICTION is not implemented".into()));
        }
        let mut tail = restriction;
        while let Some((name, rest)) = self.pair(tail) {
            let i = self.charset_record(name)?;
            if self.charset_encode(i, c)?.is_some() { return Ok(name); }
            tail = rest;
        }
        Ok(Value::NIL)
    }
    /// charset.c `find_charsets_in_text` over a string START or the region
    /// START..END: the names of the charsets of its characters after
    /// TABLE's translation, in charset id order.  Multibyte ASCII text is
    /// `ascii` alone; unibyte text is `ascii` and `eight-bit`.
    pub fn find_charsets(&mut self, start: Value, end: Value, table: Value) -> super::super::Out {
        let (source, multibyte, is_ascii) = self.charset_source(start, end)?;
        if multibyte && is_ascii {
            let ascii = self.builtin_charset_ids().ascii;
            return Ok(self.list(&[self.charset_id_name(ascii)]));
        }
        let dag = self.quittable(|cx| cx.translation_dag(table))?;
        let found = self.quittable(|cx| cx.scan_charsets(source, multibyte, &dag))?;
        let names: Vec<Value> = found.into_iter().map(|id| self.charset_id_name(id)).collect();
        Ok(self.list(&names))
    }
    fn charset_source(&mut self, start: Value, end: Value) -> std::result::Result<(CharsetSource, bool, bool), Fault> {
        if let Some(view) = self.vm.str_view(start) {
            let is_ascii = view.multibyte && view.chars == view.bytes.len();
            return Ok((CharsetSource::String(start), view.multibyte, is_ascii));
        }
        let (s, e) = self.validate_region(start, end)?;
        let (Ok(s_off), Ok(e_off)) = (usize::try_from(s - 1), usize::try_from(e - 1)) else {
            return Err(Fault::Error("Args out of range".into()));
        };
        let text = self.vm.current_text().map_err(Fault::Error)?;
        let from = text.byte_of_char(crate::coordinates::CharOffset(s_off)).map_err(Fault::Error)?.0;
        let to = text.byte_of_char(crate::coordinates::CharOffset(e_off)).map_err(Fault::Error)?.0;
        let multibyte = text.multibyte();
        let is_ascii = multibyte && (to - from) == (e_off - s_off);
        Ok((CharsetSource::Buffer { from, to }, multibyte, is_ascii))
    }
    fn scan_charsets(
        &mut self,
        source: CharsetSource,
        multibyte: bool,
        dag: &super::coding_safe::TranslationDag,
    ) -> std::result::Result<std::collections::BTreeSet<usize>, Fault> {
        let builtins = self.builtin_charset_ids();
        if multibyte {
            self.scan_multibyte_charsets(source, dag, builtins)
        } else {
            self.scan_unibyte_charsets(source, dag, builtins)
        }
    }
    fn scan_unibyte_charsets(
        &mut self,
        source: CharsetSource,
        dag: &super::coding_safe::TranslationDag,
        builtins: BuiltinCharsetIds,
    ) -> std::result::Result<std::collections::BTreeSet<usize>, Fault> {
        let mut found = std::collections::BTreeSet::new();
        if dag.is_empty() {
            let (mut has_ascii, mut has_eight_bit) = (false, false);
            self.visit_charset_bytes(source, false, |slice| {
                if !has_ascii && slice.iter().any(|&b| b < 0x80) { has_ascii = true; }
                if !has_eight_bit && !slice.is_ascii() { has_eight_bit = true; }
                !(has_ascii && has_eight_bit)
            })?;
            if has_ascii { found.insert(builtins.ascii); }
            if has_eight_bit { found.insert(builtins.eight_bit); }
            return Ok(found);
        }
        let mut mask = [0u64; 4];
        self.visit_charset_bytes(source, false, |slice| {
            for &b in slice {
                mask[usize::from(b >> 6)] |= 1u64 << (b & 63);
            }
            true
        })?;
        let mut memo = crate::HashMap::default();
        for (word_idx, mut bits) in (0u32..4).zip(mask) {
            while bits != 0 {
                let bit = bits.trailing_zeros();
                bits &= bits - 1;
                let c = self.apply_translation_dag(dag, &mut memo, word_idx * 64 + bit)?;
                found.insert(if c < 0x80 { builtins.ascii } else { builtins.eight_bit });
                if found.len() == 2 { return Ok(found); }
            }
        }
        Ok(found)
    }
    fn scan_multibyte_charsets(
        &mut self,
        source: CharsetSource,
        dag: &super::coding_safe::TranslationDag,
        builtins: BuiltinCharsetIds,
    ) -> std::result::Result<std::collections::BTreeSet<usize>, Fault> {
        let mut seen = MultibyteSeen::new(!dag.is_empty());
        match source {
            CharsetSource::String(val) => self.collect_string_multibyte(val, &mut seen)?,
            CharsetSource::Buffer { from, to } => self.collect_buffer_multibyte(from, to, &mut seen)?,
        }
        let mut found = std::collections::BTreeSet::new();
        if dag.is_empty() {
            if seen.has_ascii { found.insert(builtins.ascii); }
            for (idx, c) in seen.non_ascii.into_iter().enumerate() {
                if idx > 0 && idx.is_multiple_of(256) { self.native_poll()?; }
                found.insert(self.char_charset_id_with(c, builtins)?);
            }
            return Ok(found);
        }
        let mut memo = crate::HashMap::default();
        let mut ascii_bits = seen.ascii_mask;
        while ascii_bits != 0 {
            let b = ascii_bits.trailing_zeros();
            ascii_bits &= ascii_bits - 1;
            let c = self.apply_translation_dag(dag, &mut memo, b)?;
            found.insert(self.char_charset_id_with(c, builtins)?);
        }
        for (idx, c) in seen.non_ascii.into_iter().enumerate() {
            if idx > 0 && idx.is_multiple_of(256) { self.native_poll()?; }
            let c = self.apply_translation_dag(dag, &mut memo, c)?;
            found.insert(self.char_charset_id_with(c, builtins)?);
        }
        Ok(found)
    }
    fn visit_charset_bytes(
        &mut self,
        source: CharsetSource,
        multibyte: bool,
        mut visit: impl FnMut(&[u8]) -> bool,
    ) -> std::result::Result<(), Fault> {
        const POLL_BYTES: usize = 64 * 1024;
        match source {
            CharsetSource::String(val) => {
                let mut at = 0usize;
                loop {
                    let (done, next) = {
                        let view = self.vm.str_view(val).ok_or_else(|| Fault::Wrong("stringp", val))?;
                        if at >= view.bytes.len() { break; }
                        let mut end = (at + POLL_BYTES).min(view.bytes.len());
                        while multibyte && end < view.bytes.len() && (view.bytes[end] & 0xc0 == 0x80) { end += 1; }
                        (!visit(&view.bytes[at..end]), end)
                    };
                    if done { break; }
                    at = next;
                    self.native_poll()?;
                }
            }
            CharsetSource::Buffer { from, to } => {
                let mut at = from;
                while at < to {
                    let mut scanned = 0usize;
                    let mut keep = true;
                    let text = self.vm.current_text().map_err(Fault::Error)?;
                    text.for_each_chunk(at..to, |slice, _| -> std::result::Result<bool, Fault> {
                        keep = visit(slice);
                        at += slice.len();
                        scanned += slice.len();
                        Ok(keep && scanned < POLL_BYTES)
                    })?;
                    if !keep || at >= to { break; }
                    self.native_poll()?;
                }
            }
        }
        Ok(())
    }
    fn collect_string_multibyte(&mut self, val: Value, seen: &mut MultibyteSeen) -> std::result::Result<(), Fault> {
        self.visit_charset_bytes(CharsetSource::String(val), true, |slice| {
            seen.record_internal(slice);
            true
        })
    }
    fn collect_buffer_multibyte(
        &mut self,
        from: usize,
        to: usize,
        seen: &mut MultibyteSeen,
    ) -> std::result::Result<(), Fault> {
        const POLL_BYTES: usize = 64 * 1024;
        let mut at = from;
        while at < to {
            let mut next_at = at;
            let mut scanned = 0usize;
            {
                let text = self.vm.current_text().map_err(Fault::Error)?;
                let chunks = text.store_text().chunks(at..to).map_err(|e| Fault::Error(format!("{e:?}")))?;
                for (slice, pos) in chunks {
                    let gnu_len = match slice {
                        romacs_store::Slice::Utf8(s) => { seen.record_internal(s.as_bytes()); s.len() }
                        romacs_store::Slice::Verbatim(b) => { seen.record_internal(b); b.len() }
                        romacs_store::Slice::Raw(b) => { seen.record_raw(b); b.len() + b.iter().filter(|&&x| x >= 0x80).count() }
                    };
                    next_at = pos + gnu_len;
                    scanned += gnu_len;
                    if scanned >= POLL_BYTES { break; }
                }
            }
            if next_at <= at { break; }
            at = next_at;
            if at < to { self.native_poll()?; }
        }
        Ok(())
    }
    /// charset.c `Fmap_charset_chars`'s argument handling: the clamped code
    /// range, then `map_charset_chars`'s calls in order.
    pub fn charset_map_calls(&mut self, name: Value, from: Value, to: Value) -> std::result::Result<Vec<Run>, Fault> {
        let i = self.charset_record(name)?;
        let (min, max) = (self.vm.charsets.records[i].codes.min, self.vm.charsets.records[i].codes.max);
        let code = |v: Value, default: u32| -> std::result::Result<u32, Fault> {
            if v == Value::NIL { return Ok(default); }
            v.integer_value().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| Fault::Wrong("wholenump", v))
        };
        let (from, to) = (code(from, min)?.max(min), code(to, max)?.min(max));
        let mut calls = Vec::new();
        self.charset_map_into(i, from, to, &mut calls)?;
        Ok(calls)
    }
    /// `load_charset`: the record's tables, read from its map (MAP) or
    /// unify map (OFFSET) once and kept until unify-charset changes it.
    fn charset_tables(&mut self, i: usize) -> std::result::Result<std::sync::Arc<crate::charset::Tables>, Fault> {
        if let Some(tables) = &self.vm.charsets.records[i].tables { return Ok(tables.clone()); }
        let record = &self.vm.charsets.records[i];
        let (map, min, max) = (if record.offset.is_some() { record.attrs[8] } else { record.attrs[3] }, record.codes.min, record.codes.max);
        let entries = if map == Value::NIL { Vec::new() } else { self.charset_map_entries(map, min, max)? };
        let tables = std::sync::Arc::new(self.vm.charsets.records[i].tables(&entries));
        self.vm.charsets.records[i].tables = Some(tables.clone());
        Ok(tables)
    }
    fn subset_info(&self, info: Value) -> std::result::Result<(usize, u32, u32, u32), Fault> {
        let info = self.vector_values(info)?;
        let [parent, low, high, offset] = info[..] else { unreachable!("subset info has four slots") };
        let field = |v: Value| low_word(v.integer_value().unwrap().cast_unsigned());
        Ok((self.charset_by_id(parent)?, field(low), field(high), field(offset)))
    }
    /// The (charset id . code offset) parents of a SUPERSET charset.
    fn superset_parents(&self, mut parents: Value) -> std::result::Result<Vec<(usize, u32)>, Fault> {
        let mut out = Vec::new();
        while let Some((head, rest)) = self.pair(parents) {
            let (id, offset) = self.pair(head).expect("superset parent is a cons");
            out.push((self.charset_by_id(id)?, low_word(offset.integer_value().unwrap().cast_unsigned())));
            parents = rest;
        }
        Ok(out)
    }
    /// charset.h `DECODE_CHAR` with charset.c `decode_char`.
    pub fn charset_decode(&mut self, i: usize, code: u32) -> std::result::Result<Option<u32>, Fault> {
        let record = &self.vm.charsets.records[i];
        if code < 128 && record.ascii_compatible { return Ok(Some(code)); }
        if code < record.codes.min || code > record.codes.max { return Ok(None); }
        if record.attrs[6] != Value::NIL && record.offset.is_none() {
            let (parent, low, high, offset) = self.subset_info(record.attrs[6])?;
            let code = code.wrapping_sub(offset);
            return if code < low || code > high { Ok(None) } else { self.charset_decode(parent, code) };
        }
        if record.offset.is_none() && record.attrs[3] == Value::NIL {
            for (parent, offset) in self.superset_parents(record.attrs[7])? {
                if let Some(c) = self.charset_decode(parent, code.wrapping_sub(offset))? { return Ok(Some(c)); }
            }
            return Ok(None);
        }
        let index = record.codes.code_index(code);
        if index < 0 { return Ok(None); }
        let index = index.cast_unsigned();
        let Some(offset) = record.offset else {
            return Ok(self.charset_tables(i)?.decoder.get(&index).copied());
        };
        let c = index + offset;
        // Vchar_unify_table maps the upper code space to Unicode.
        if record.unified && (0x11_00_00..=0x3F_FF_7F).contains(&c) {
            return Ok(Some(self.charset_tables(i)?.decoder.get(&index).copied().unwrap_or(c)));
        }
        Ok(Some(c))
    }
    /// charset.h `ENCODE_CHAR` with charset.c `encode_char`; None is the
    /// invalid code.
    pub fn charset_encode(&mut self, i: usize, c: u32) -> std::result::Result<Option<u32>, Fault> {
        let record = &self.vm.charsets.records[i];
        if c < 128 && record.ascii_compatible { return Ok(Some(c)); }
        let invalid = record.invalid;
        let mut c = c;
        if record.unified {
            let offset = record.offset.expect("only OFFSET charsets unify");
            if let Some(&index) = self.charset_tables(i)?.encoder.get(&c) { c = offset + index; }
        }
        let record = &self.vm.charsets.records[i];
        let code = if record.attrs[6] != Value::NIL && record.offset.is_none() {
            let (parent, low, high, offset) = self.subset_info(record.attrs[6])?;
            self.charset_encode(parent, c)?.filter(|&code| low <= code && code <= high).map(|code| code.wrapping_add(offset))
        } else if record.offset.is_none() && record.attrs[3] == Value::NIL {
            let mut found = None;
            for (parent, offset) in self.superset_parents(record.attrs[7])? {
                if let Some(code) = self.charset_encode(parent, c)? { found = Some(code.wrapping_add(offset)); break; }
            }
            found
        } else if !record.fast_map_has(c) || i64::from(c) < record.min_char || i64::from(c) > record.max_char {
            None
        } else if let Some(offset) = record.offset {
            Some(record.codes.code_point(c - offset))
        } else {
            let tables = self.charset_tables(i)?;
            tables.encoder.get(&c).map(|&index| self.vm.charsets.records[i].codes.code_point(index))
        };
        Ok(code.filter(|&code| code != invalid))
    }
    /// charset.c `map_charset_chars`. Each encoder or deunifier walk passes one
    /// reused cons (WALK names it); an OFFSET range is a fresh cons.
    fn charset_map_into(&mut self, i: usize, from: u32, to: u32, calls: &mut Vec<Run>) -> std::result::Result<(), Fault> {
        let record = &self.vm.charsets.records[i];
        let partial = from > record.codes.min || to < record.codes.max;
        let walk = |leaf: &mut Self, calls: &mut Vec<Run>| -> std::result::Result<(), Fault> {
            let tables = leaf.charset_tables(i)?;
            let mut codes = std::collections::HashMap::new();
            if partial { for &c in tables.encoder.keys() { codes.insert(c, leaf.charset_encode(i, c)?); } }
            let id = calls.len();
            let runs = crate::charset::char_runs(tables.encoder.keys().copied(), partial, from, to, |c| codes[&c]);
            calls.extend(runs.into_iter().map(|(start, end)| Run { start: start.into(), end: end.into(), walk: Some(id) }));
            Ok(())
        };
        if let Some(offset) = record.offset {
            let unified = record.unified;
            let (start, end) = (i64::from(record.codes.code_index(from)) + i64::from(offset), i64::from(record.codes.code_index(to)) + i64::from(offset));
            if unified { walk(self, calls)?; }
            calls.push(Run { start, end, walk: None });
        } else if record.attrs[3] != Value::NIL {
            walk(self, calls)?;
        } else if record.attrs[6] != Value::NIL {
            let (parent, low, high, offset) = self.subset_info(record.attrs[6])?;
            self.charset_map_into(parent, from.wrapping_sub(offset).max(low), to.wrapping_sub(offset).min(high), calls)?;
        } else {
            for (parent, offset) in self.superset_parents(record.attrs[7])? {
                let (min, max) = (self.vm.charsets.records[parent].codes.min, self.vm.charsets.records[parent].codes.max);
                let this_from = from.saturating_sub(offset).max(min);
                let this_to = to.saturating_sub(offset).min(max);
                self.charset_map_into(parent, this_from, this_to, calls)?;
            }
        }
        Ok(())
    }
    /// Check Lisp data before treating it as an index in the native registry.
    pub(super) fn checked_charset_id(&self, value: Value) -> Result<usize, Fault> {
        value.index_value().filter(|&id| id < self.vm.charsets.ids.len()).ok_or_else(|| {
            match value.integer_value() {
                Some(id) => Fault::Error(format!("Invalid charset id: {id}")),
                None => Fault::Wrong("integerp", value),
            }
        })
    }

    fn charset_by_id(&self, id: Value) -> Result<usize, Fault> {
        Ok(self.vm.charsets.ids[self.checked_charset_id(id)?])
    }
    /// charset.c `Fset_charset_priority`: move CHARSETS, in order, to the
    /// front of `Vcharset_ordered_list` and refilter the ISO/emacs-mule lists.
    pub fn set_charset_priority(&mut self, charsets: &[Value]) -> super::super::Out {
        // Fset_charset_priority works on a copy: a bad argument changes nothing.
        self.vm.ensure_charsets();
        let mut rest = self.vm.charsets.ordered.clone();
        let mut head = Vec::new();
        for &charset in charsets {
            let i = self.charset_record(charset)?;
            let id = self.vm.charsets.records[i].id();
            if let Some(at) = rest.iter().position(|&o| o == id) {
                rest.remove(at);
                head.push(id);
            }
        }
        let registry = &mut self.vm.charsets;
        registry.non_preferred_head = rest.first().copied();
        registry.ordered = head.into_iter().chain(rest).collect();
        registry.ordered_tick += 1;
        let ordered = registry.ordered.clone();
        registry.iso_list = ordered.iter().copied().filter(|id| registry.iso_list.contains(id)).collect();
        registry.mule_list = ordered.iter().copied().filter(|id| registry.mule_list.contains(id)).collect();
        Ok(Value::NIL)
    }
    /// charset.c `CHAR_CHARSET_P` for the charset ID.
    pub fn char_in_charset_id(&mut self, id: usize, c: u32) -> std::result::Result<bool, Fault> {
        self.vm.ensure_charsets();
        let i = self.vm.charsets.ids[id];
        Ok(self.charset_encode(i, c)?.is_some())
    }
    /// `CHARSET_ASCII_COMPATIBLE_P`.
    pub fn charset_ascii_compatible(&mut self, charset: Value) -> std::result::Result<bool, Fault> {
        let i = self.charset_record(charset)?;
        Ok(self.vm.charsets.records[i].ascii_compatible)
    }
    /// charset.c `Fcharset_id_internal`.
    pub fn charset_id_internal(&mut self, charset: Value) -> super::super::Out {
        let i = self.charset_record(charset)?;
        Ok(self.vm.charsets.records[i].attrs[0])
    }
    /// charset.c `Fsort_charsets`: CHARSETS reordered in place by priority.
    pub fn sort_charsets(&mut self, charsets: Value) -> super::super::Out {
        let mut cells = Vec::new();
        let mut tail = charsets;
        while let Some((name, rest)) = self.pair(tail) {
            cells.push((tail, name));
            tail = rest;
        }
        if tail != Value::NIL { return Err(Fault::Wrong("listp", tail)); }
        if cells.is_empty() { return Ok(Value::NIL); }
        let rank: std::collections::HashMap<usize, usize> =
            { self.vm.ensure_charsets(); self.vm.charsets.ordered.iter().enumerate().map(|(rank, &id)| (id, rank)).collect() };
        let mut sorted = Vec::with_capacity(cells.len());
        for &(_, name) in &cells {
            let i = self.charset_record(name)?;
            let id = self.vm.charsets.records[i].id();
            sorted.push((rank.get(&id).copied().unwrap_or(usize::MAX), name));
        }
        sorted.sort_by_key(|&(rank, _)| rank);
        for (&(cell, _), &(_, name)) in cells.iter().zip(&sorted) { self.setcar(cell, name)?; }
        Ok(charsets)
    }
    /// charset.c `Fcharset_priority_list`.
    pub fn charset_priority_list(&mut self, highestp: Value) -> Value {
        self.vm.ensure_charsets();
        let mut names = self.vm.charsets.ordered.iter().map(|&id| self.charset_id_name(id));
        if highestp != Value::NIL { return names.next().unwrap_or(Value::NIL); }
        self.list(&names.collect::<Vec<_>>())
    }
    pub fn charset_alias(&mut self, alias: Value, name: Value) -> super::super::Out {
        let i = self.charset_record(name)?;
        self.vm.charsets.bind(alias, i);
        self.vm.prepend_charset_name(alias);
        Ok(Value::NIL)
    }
}

impl Leaf<'_> {
    /// charset.c `Fmake_char`: CODE1 is the most significant position code;
    /// a missing one is its dimension's minimum.
    pub fn make_char(&mut self, name: Value, codes: [Value; 4]) -> super::super::Out {
        let i = self.charset_record(name)?;
        let record = &self.vm.charsets.records[i];
        let (dimension, space, iso, ascii) = (usize::from(record.codes.dimension), record.codes.bytes, record.iso_final.is_some(), record.ascii_compatible);
        let position = |cx: &mut Self, v: Value| -> std::result::Result<u32, Fault> {
            let n = v.integer_value().filter(|&n| n >= 0).ok_or_else(|| Fault::Wrong("wholenump", v))?;
            let Ok(byte) = u8::try_from(n) else {
                let data = cx.cons(v, Value::NIL);
                let data = cx.cons(Value::expect_fixnum(0xFF), data);
                let condition = cx.intern("args-out-of-range");
                return Err(Fault::Signal(condition, data));
            };
            Ok(u32::from(byte))
        };
        let mut code = if codes[0] == Value::NIL {
            if ascii { 0 } else { self.vm.charsets.records[i].codes.min }
        } else {
            let mut code = position(self, codes[0])?;
            for k in 1..dimension.min(4) {
                code <<= 8;
                code |= if codes[k] == Value::NIL { u32::from(space[(dimension - 1 - k) * 2]) } else { position(self, codes[k])? };
            }
            code
        };
        if iso { code &= 0x7F7F_7F7F; }
        let c = self.charset_decode(i, code)?.ok_or_else(|| Fault::Error("Invalid code(s)".into()))?;
        Ok(Value::expect_fixnum(c))
    }
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn find_charsets_multibyte_unibyte_translation_and_priority() {
        let mut vm = Vm::new();
        let got = vm.eval_source_raw(
            "(let ((tbl (make-char-table 'translation-table)))
               (aset tbl ?a ?λ)
               (set-charset-priority 'iso-8859-1)
               (list
                 (find-charset-string \"\")
                 (find-charset-string (string-to-multibyte \"\"))
                 (find-charset-string \"abc\")
                 (find-charset-string \"abc\" tbl)
                 (find-charset-string (unibyte-string 200))
                 (find-charset-string (unibyte-string ?a 200))
                 (find-charset-string (string-to-multibyte \"abc\") tbl)
                 (find-charset-string (string-to-multibyte \"abcé\") tbl)
                 (find-charset-string (string-to-multibyte \"abcé\"))
                 (with-temp-buffer
                   (insert \"abcé\")
                   (list (find-charset-region 1 5 tbl)
                         (find-charset-region 5 1)
                         (find-charset-region 1 1)))
                 (with-temp-buffer
                   (set-buffer-multibyte nil)
                   (insert (unibyte-string ?a 200))
                   (list (find-charset-region 1 1)
                         (find-charset-region 1 3)
                         (find-charset-region 1 2 tbl)))))",
        ).unwrap();
        assert_eq!(
            vm.display(got).unwrap(),
            "(nil (ascii) (ascii) (ascii eight-bit) (eight-bit) (ascii eight-bit) (ascii) (ascii iso-8859-1 unicode) (ascii iso-8859-1) ((ascii iso-8859-1 unicode) (ascii iso-8859-1) (ascii)) (nil (ascii eight-bit) (eight-bit)))"
        );
    }

    #[test]
    fn find_charsets_narrowed_uninterned_builtin_and_dag_tables() {
        let mut vm = Vm::new();
        let got = vm.eval_source_raw(
            "(list
               ;; Narrowed buffer rejects inaccessible positions
               (with-temp-buffer
                 (insert \"abc\")
                 (narrow-to-region 2 3)
                 (condition-case e (find-charset-region 1 2) (args-out-of-range (car e))))
               ;; Shared DAG translation table applies sublist twice, while true cycle errors
               (let* ((t1 (make-char-table 'translation-table))
                      (_ (aset t1 ?a ?b))
                      (_ (aset t1 ?b ?é))
                      (xs (list t1))
                      (cyc (list t1)))
                 (setcdr cyc cyc)
                 (set-charset-priority 'iso-8859-1)
                 (list (find-charset-string (string-to-multibyte \"aλ\") (list xs xs))
                       (condition-case e (find-charset-string \"a\" cyc) (circular-list (car e)))))
               ;; 26-deep shared DAG (67M logical entries) stays O(26) memory & time
               (let* ((t1 (make-char-table 'translation-table))
                      (_ (aset t1 ?a ?b))
                      (_ (aset t1 ?b ?é))
                      (xs (list t1))
                      (i 0))
                 (while (< i 26)
                   (setq xs (list xs xs) i (1+ i)))
                 (set-charset-priority 'iso-8859-1)
                 (list (find-charset-string (string-to-multibyte \"a\") xs)
                       (find-charset-string (string-to-multibyte \"aλ\") xs)))
               ;; Uninterning builtin charset names does not break find-charset / char-charset
               (progn
                 (unintern \"emacs\" nil)
                 (unintern \"unicode\" nil)
                 (list (symbolp (char-charset ?λ))
                       (length (find-charset-string (string-to-multibyte \"aλ\"))))))",
        ).unwrap();
        assert_eq!(
            vm.display(got).unwrap(),
            "(args-out-of-range ((iso-8859-1 unicode) circular-list) ((ascii) (iso-8859-1 unicode)) (t 2))"
        );
    }
}
