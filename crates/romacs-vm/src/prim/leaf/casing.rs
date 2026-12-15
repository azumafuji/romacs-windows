//! Unicode defaults with a thin, buffer-local Lisp case-table override.
use super::{Fault, Kind, Leaf, Value, Vm, data};
use crate::coordinates::CharOffset;
use icu_casemap::CaseMapper;
mod batch;
mod prep;

/// Committed change span `(first, last, added)` paired with any deferred fault.
pub(crate) type CasifyOutcome = (Option<(i64, i64, i64)>, Option<Fault>);

const SIGMA: u32 = 0x3a3;
const SIGMA_UTF8: [u8; 2] = [0xce, 0xa3];

fn ascii_case(byte: u8, down: bool) -> u8 {
    if down { byte.to_ascii_lowercase() } else { byte.to_ascii_uppercase() }
}

fn simple(code: u32, down: bool) -> u32 {
    if let Ok(byte @ ..=127) = u8::try_from(code) {
        return u32::from(ascii_case(byte, down));
    }
    let Some(c) = char::from_u32(code) else {
        return code;
    };
    let mapper = CaseMapper::new();
    u32::from(if down { mapper.simple_lowercase(c) } else { mapper.simple_uppercase(c) })
}

/// Characters a casing pass reads between two polls.
pub(crate) const CASE_CHUNK: usize = super::quit_poll::POLL_STEPS as usize * 16;

#[derive(Clone)]
pub(crate) enum CaseMapping {
    One(u32),
    Expansion(Vec<u32>),
}

impl CaseMapping {
    pub(crate) fn as_slice(&self) -> &[u32] {
        match self {
            Self::One(code) => std::slice::from_ref(code),
            Self::Expansion(codes) => codes,
        }
    }
}

#[derive(Default)]
struct SpecialCase {
    codes: [u32; 6],
    chars: usize,
    bytes: usize,
}

impl std::fmt::Write for SpecialCase {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.bytes += text.len();
        if self.bytes > self.codes.len() { return Err(std::fmt::Error); }
        for c in text.chars() {
            self.codes[self.chars] = u32::from(c);
            self.chars += 1;
        }
        Ok(())
    }
}

/// GNU's unconditional special casing of CODE (uni-special-uppercase.el,
/// uni-special-lowercase.el): its full Unicode mapping when that is not
/// one character, and fits `case_character_impl`'s six-byte buffer.
fn special_inline(code: u32, down: bool) -> Option<batch::SmallCaseOut> {
    use writeable::Writeable;
    let c = char::from_u32(code)?;
    let mut bytes = [0; 4];
    let text = c.encode_utf8(&mut bytes);
    let mapper = CaseMapper::new();
    let locale = &icu_locale_core::LanguageIdentifier::UNKNOWN;
    let mut result = SpecialCase::default();
    if down { mapper.lowercase(text, locale).write_to(&mut result).ok()?; }
    else { mapper.uppercase(text, locale).write_to(&mut result).ok()?; }
    if result.chars == 1 { return None; }
    let mut out = [0u8; 6];
    let mut pos = 0usize;
    for &u in &result.codes[..result.chars] {
        let ch = char::from_u32(u)?;
        let n = ch.encode_utf8(&mut out[pos..]).len();
        pos += n;
    }
    Some(batch::SmallCaseOut {
        bytes: out,
        byte_len: u8::try_from(pos).ok()?,
        char_len: u8::try_from(result.chars).ok()?,
    })
}

fn special(code: u32, down: bool) -> Option<CaseMapping> {
    let out = special_inline(code, down)?;
    let s = std::str::from_utf8(&out.bytes[..usize::from(out.byte_len)]).ok()?;
    Some(CaseMapping::Expansion(s.chars().map(u32::from).collect()))
}

fn byte_code(code: u32, unibyte: bool) -> u32 {
    if unibyte && code >= 128 {
        code + crate::lstring::BYTE8_OFFSET
    } else {
        code
    }
}

impl Leaf<'_> {
    /// The Unicode simple mapping of CODE, the default a case table refines.
    pub(crate) fn unicode_case(code: u32, down: bool) -> u32 {
        simple(code, down)
    }

    pub(crate) fn byte_case_result(code: u32, original: u32, down: bool) -> u8 {
        if (128..crate::lstring::BYTE8_OFFSET + 128).contains(&code) {
            // A non-ASCII Unicode override cannot represent a byte. Use the
            // original unibyte text's octet, with its ordinary ASCII casing.
            ascii_case(original.to_le_bytes()[0], down)
        } else {
            // Both ASCII and byte8 carry the raw octet in their low byte.
            code.to_le_bytes()[0]
        }
    }
}

/// The event modifier bits an integer keeps through a case conversion.
const FLAGS: i64 = 0x0fc0_0000;

/// One direction of the current buffer's case tables, found for a call
/// (`Leaf::case_table`), its flat view made current.
#[derive(Clone, Copy)]
pub(crate) struct CaseTable {
    pub(super) table: Value,
    /// Whether it is Romacs's own startup table of that direction.
    pub(super) native: bool,
    pub(super) down: bool,
}

impl CaseTable {
    /// The table to read for this borrow of VM.
    #[inline]
    pub(crate) fn reader(self, vm: &Vm) -> CaseReader<'_> {
        CaseReader { table: vm.char_table_reader(self.table), native: self.native, down: self.down }
    }
}

/// A case table read one character after another (`CaseTable::reader`).
pub(crate) struct CaseReader<'a> {
    table: crate::char_table::TableReader<'a>,
    native: bool,
    down: bool,
}

impl CaseReader<'_> {
    fn entry(&self, code: u32) -> std::result::Result<Value, Fault> {
        self.table.get(code).map_err(Fault::Error)
    }

    /// The table's mapping of CODE, None for the Unicode default. A nil
    /// entry is identity (buffer.h downcase/upcase), except above ASCII
    /// in the native startup tables before GNU's Lisp enriches them
    /// (VM2-COMPLETION-CASE).
    pub(crate) fn mapped(&self, code: u32) -> std::result::Result<Option<u32>, Fault> {
        self.mapping(code, self.entry(code)?)
    }

    /// `mapped` from VALUE, the table's entry for CODE.
    fn mapping(&self, code: u32, value: Value) -> std::result::Result<Option<u32>, Fault> {
        if value == Value::NIL {
            return Ok((code < 128 || !self.native).then_some(code));
        }
        // GNU ignores non-natural-number entries, but they remain explicit
        // identity overrides rather than requests for the Unicode default.
        if value.integer_value().is_none_or(|n| n < 0) {
            return Ok(Some(code));
        }
        super::charset::character(value).map(Some)
    }

    /// What casefiddle.c's `case_character` makes of CODE in a string or
    /// buffer that is MULTIBYTE or not, final sigma aside: in multibyte
    /// text the special casing first, then the table's mapping, else the
    /// Unicode default.
    fn case_mapping(&self, code: u32, multibyte: bool, down: bool) -> std::result::Result<CaseMapping, Fault> {
        // No ASCII character cases to several (SpecialCasing has none).
        if let Some(special) = (multibyte && code >= 128).then(|| special(code, down)).flatten() {
            return Ok(special);
        }
        Ok(CaseMapping::One(self.mapped(byte_code(code, !multibyte))?
            .unwrap_or_else(|| if multibyte || code < 128 { simple(code, down) } else { code })))
    }

    /// buffer.h downcase or upcase of CODE.
    pub(crate) fn of(&self, code: u32) -> std::result::Result<u32, Fault> {
        Ok(self.mapped(code)?.unwrap_or_else(|| simple(code, self.down)))
    }

    /// casefiddle.c `do_casify_natnum` of N, a character with its event
    /// modifiers, in a buffer that is MULTIBYTE or not: below 256 in a
    /// unibyte buffer it is a byte, cased as one.
    fn natnum(&self, n: i64, multibyte: bool) -> std::result::Result<i64, Fault> {
        let code = u32::try_from(n & !FLAGS).expect("a character code below the modifier bits");
        let unibyte = code < 256 && !multibyte;
        let mapped = self.of(byte_code(code, unibyte))?;
        let mapped = if unibyte { u32::from(Leaf::byte_case_result(mapped, code, self.down)) } else { mapped };
        Ok(i64::from(mapped) | (n & FLAGS))
    }

    /// `upcase' or `downcase' of the character CODE in a buffer that is
    /// MULTIBYTE or not, as `Fcompare_strings` and completion fold one.
    pub(crate) fn character(&self, code: u32, multibyte: bool) -> std::result::Result<u32, Fault> {
        let entry = self.entry(code)?;
        if entry == Value::NIL && (code < 128 || !self.native) {
            return Ok(code);
        }
        if code < 256 && !multibyte {
            return Ok(u32::from(Leaf::byte_case_result(self.of(byte_code(code, true))?, code, self.down)));
        }
        Ok(self.mapping(code, entry)?.unwrap_or_else(|| simple(code, self.down)))
    }
}

impl Leaf<'_> {
    pub(crate) fn capitalization_readers(
        &mut self, initials: bool,
    ) -> std::result::Result<(bool, CaseReader<'_>, Option<CaseReader<'_>>), Fault> {
        let multibyte = self.buffer_multibyte()?;
        let up = self.case_table(false)?;
        let down = if initials { None } else { Some(self.case_table(true)?) };
        Ok((multibyte, up.reader(self.vm), down.map(|table| table.reader(self.vm))))
    }

    /// F over CODES a chunk at a time, its results in order, polled between
    /// chunks: what F makes of a code reads no other code.
    pub(crate) fn per_code_polled<T>(&mut self, codes: &[u32], mut f: impl FnMut(&mut Self, &[u32]) -> std::result::Result<Vec<T>, Fault>)
        -> std::result::Result<Vec<T>, Fault> {
        if codes.len() <= CASE_CHUNK { return f(self, codes); }
        let mut out = Vec::with_capacity(codes.len());
        for (k, part) in codes.chunks(CASE_CHUNK).enumerate() {
            if k > 0 { self.native_poll()?; }
            out.extend(f(self, part)?);
        }
        Ok(out)
    }

    /// Each of CODES as casefiddle.c's `case_character` cases it for upcase
    /// or downcase: in multibyte text the special casing first, then the
    /// case table's mapping, else the Unicode default, and a capital sigma
    /// changed after a word character and before none becomes final sigma.
    /// `IN_BUFFER`, a character with the syntax prefix flag starts no word.
    pub(crate) fn case_mappings(&mut self, codes: &[u32], multibyte: bool, down: bool, in_buffer: bool) -> std::result::Result<Vec<CaseMapping>, Fault> {
        let table = self.case_table(down)?;
        // Only a capital sigma reads word syntax.
        let (words, prefixes) = if multibyte && codes.contains(&SIGMA) {
            let prefixes = if in_buffer { self.per_code_polled(codes, Self::casing_prefix_flags)? } else { vec![false; codes.len()] };
            (crate::prim::prims::capitalize::word_flags(self, codes)?, prefixes)
        } else { (Vec::new(), Vec::new()) };
        let mut inword = false;
        let mut mappings = Vec::new();
        mappings.try_reserve(codes.len()).map_err(|_| Fault::Error("Memory exhausted".into()))?;
        let mut non_ascii: crate::HashMap<u32, CaseMapping> = crate::HashMap::default();
        // Nothing is changed yet: polled between chunks.
        let chunk = CASE_CHUNK;
        for start in (0..codes.len()).step_by(chunk) {
            if start > 0 { self.native_poll()?; }
            let table = table.reader(self.vm);
            for (i, &code) in codes.iter().enumerate().skip(start).take(chunk) {
                let was_inword = inword;
                inword = words.get(i).is_some_and(|&word| word && (was_inword || !prefixes[i]));
                let mapped = if code >= 128 {
                    if let Some(cached) = non_ascii.get(&code) {
                        cached.clone()
                    } else {
                        let m = table.case_mapping(code, multibyte, down)?;
                        non_ascii.insert(code, m.clone());
                        m
                    }
                } else {
                    table.case_mapping(code, multibyte, down)?
                };
                let cased = match mapped {
                    CaseMapping::One(cased) => cased,
                    expansion @ CaseMapping::Expansion(_) => { mappings.push(expansion); continue; }
                };
                let last = !words.get(i + 1).copied().unwrap_or(false);
                mappings.push(CaseMapping::One(if was_inword && code == SIGMA && cased != code && last { 0x3c2 } else { cased }));
            }
        }
        Ok(mappings)
    }

    pub fn case_convert(&mut self, value: Value, down: bool) -> super::super::Out {
        if let Some(n) = value.integer_value().filter(|n| *n >= 0) {
            // Preserve event modifiers and GNU's non-character integer domain.
            if n > FLAGS + i64::from(crate::lstring::MAX_CHAR) {
                return Ok(value);
            }
            let table = self.case_table(down)?;
            let multibyte = self.buffer_multibyte()?;
            return Value::integer(table.reader(self.vm).natnum(n, multibyte)?).map_err(Fault::Error);
        }
        if !matches!(self.kind(value), Kind::String | Kind::Bytes) {
            return Err(Fault::Wrong("char-or-string-p", value));
        }
        // A string short enough to case without a poll, and with no capital
        // sigma, whose casing reads its neighbours' word syntax, is cased
        // in one pass from where it lies into the result.
        let chunk = CASE_CHUNK;
        let table = self.case_table(down)?;
        let source = self.vm.str_view(value).ok_or_else(|| Fault::Wrong("char-or-string-p", value))?;
        let multibyte = source.multibyte;
        if source.chars == 0 {
            return Ok(value);
        }
        let bytes = if source.chars <= chunk && !(multibyte && source.bytes.windows(2).any(|pair| pair == SIGMA_UTF8)) {
            let table = table.reader(self.vm);
            let mut bytes = data::StrBytes::with_capacity(source.bytes.len());
            for code in source.chars() {
                append_case_mapping(&mut bytes, table.case_mapping(code, multibyte, down)?.as_slice(), code, multibyte, down);
            }
            bytes
        } else {
            self.case_convert_long(value, down)?
        };
        let mut result = data::LispString::from_bytes(bytes, multibyte);
        // GNU's multibyte case path constructs fresh unpropertied text; its
        // unibyte path copies the string, including all property identities.
        if !multibyte
            && let Some(data::Object::String(s) | data::Object::RawString(s)) = self.vm.object_if(value)
        {
            result.properties = s.properties.clone();
        }
        let object = self.vm.string_object(result);
        Ok(self.vm.allocate_object(object))
    }

    /// `case_convert`'s bytes for string VALUE, polled between chunks:
    /// a long string, or one whose capital sigmas read word syntax.
    fn case_convert_long(&mut self, value: Value, down: bool) -> std::result::Result<data::StrBytes, Fault> {
        let source = self.string_view(value)?;
        let chunk = CASE_CHUNK;
        let mut codes = Vec::with_capacity(source.chars);
        let mut chars = source.chars();
        loop {
            let before = codes.len();
            codes.extend(chars.by_ref().take(chunk));
            if codes.len() - before < chunk { break; }
            self.native_poll()?;
        }
        let mappings = self.case_mappings(&codes, source.multibyte, down, false)?;
        let mut bytes = data::StrBytes::with_capacity(source.bytes.len());
        let mut pairs = codes.into_iter().zip(mappings);
        while pairs.len() > 0 {
            for (code, mapped) in pairs.by_ref().take(chunk) {
                append_case_mapping(&mut bytes, mapped.as_slice(), code, source.multibyte, down);
            }
            if pairs.len() > 0 { self.native_poll()?; }
        }
        Ok(bytes)
    }
}

fn append_case_mapping(bytes: &mut data::StrBytes, mapped: &[u32], original: u32, multibyte: bool, down: bool) {
    for &code in mapped {
        if multibyte {
            let mut buf = [0; 5];
            let len = crate::lstring::char_string(code, &mut buf);
            bytes.extend_from_slice(&buf[..len]);
        } else {
            // An unrepresentable override leaves the string in its byte domain.
            bytes.push(Leaf::byte_case_result(code, original, down));
        }
    }
}

/// The `case_action` of `casify_region` this VM implements.
#[derive(Clone, Copy)]
pub(crate) enum RegionCase {
    Up,
    Down,
    Capitalize,
    InitialsUp,
}

impl Leaf<'_> {
    /// What each character of START..END of the current buffer becomes,
    /// as `casify_region` cases it: a multibyte buffer's like a multibyte
    /// string's (word starts after a syntax prefix flag aside), a unibyte
    /// buffer's byte for byte like a unibyte string's.
    fn region_casing(&mut self, start: i64, end: i64, case: RegionCase) -> std::result::Result<(bool, Vec<u32>, Vec<CaseMapping>), Fault> {
        let (multibyte, codes) = self.region_codes(char_offsets(start, end)?)?;
        let cased = match case {
            RegionCase::Up => self.case_mappings(&codes, multibyte, false, true)?,
            RegionCase::Down => self.case_mappings(&codes, multibyte, true, true)?,
            RegionCase::Capitalize | RegionCase::InitialsUp => {
                let chars: Vec<u32> = codes.iter().map(|&c| byte_code(c, !multibyte)).collect();
                let prefixes = self.per_code_polled(&chars, Self::casing_prefix_flags)?;
                let initials = matches!(case, RegionCase::InitialsUp);
                crate::prim::prims::capitalize::capitalized_chars(self, &chars, Some(&prefixes), initials)?
            }
        };
        Ok((multibyte, codes, cased))
    }

    /// Whether the current buffer is multibyte, and the characters at RANGE
    /// of it (a unibyte buffer's bytes), streamed from store chunks, polled
    /// between chunks.
    fn region_codes(&mut self, range: std::ops::Range<usize>) -> std::result::Result<(bool, Vec<u32>), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let text = self.vm.text_at(index).map_err(Fault::Error)?;
        let multibyte = text.multibyte();
        let from_byte = text.byte_of_char(CharOffset(range.start)).map_err(Fault::Error)?.0;
        let to_byte = text.byte_of_char(CharOffset(range.end)).map_err(Fault::Error)?.0;
        let mut codes = Vec::new();
        codes.try_reserve(range.len()).map_err(|_| Fault::Error("Memory exhausted".into()))?;
        if multibyte {
            self.stream_multibyte_codes(index, from_byte, to_byte, &mut codes)?;
        } else {
            for from in range.clone().step_by(CASE_CHUNK) {
                if from > range.start { self.native_poll()?; }
                let part = from..range.end.min(from + CASE_CHUNK);
                let text = self.vm.text_at(index).map_err(Fault::Error)?;
                let chars = text.store_text().chars(part).map_err(|_| Fault::Error("index out of range".into()))?;
                codes.extend(chars);
            }
        }
        Ok((multibyte, codes))
    }

    fn stream_multibyte_codes(
        &mut self,
        index: usize,
        from: usize,
        to: usize,
        codes: &mut Vec<u32>,
    ) -> std::result::Result<(), Fault> {
        let mut at = from;
        while at < to {
            if at != from { self.native_poll()?; }
            let mut cur = self.vm.text_at(index).map_err(Fault::Error)?.store_text().cursor();
            let mut taken = 0;
            while at < to && taken < CASE_CHUNK {
                if let Some((slice, off)) = cur.internal_bytes_at(at) {
                    let avail = &slice[at - off..(to - off).min(slice.len())];
                    let limit = avail.len().min(CASE_CHUNK - taken);
                    let ascii_len = avail[..limit].iter().take_while(|&&b| b < 0x80).count();
                    if ascii_len > 0 {
                        codes.extend(avail[..ascii_len].iter().map(|&byte| u32::from(byte)));
                        at += ascii_len;
                        taken += ascii_len;
                        continue;
                    }
                }
                let (code, width) = cur.char_at(at).ok_or_else(|| Fault::Error("index out of range".into()))?;
                codes.push(code);
                at += width;
                taken += 1;
            }
        }
        Ok(())
    }

    /// Fast path for unibyte upcase/downcase: stream bytes from the buffer into
    /// one `CaseSpan` so the entire region is overwritten in a single edit.
    fn region_case_unibyte_fast(&mut self, start: i64, end: i64, down: bool) -> std::result::Result<Option<CaseSpan>, Fault> {
        let range = char_offsets(start, end)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        if !matches!(&self.vm.objects[index], data::Object::ByteBuffer(_)) {
            return Ok(None);
        }
        let table = self.case_table(down)?;
        let mut span = CaseSpan::try_new(range.len())?;
        for from in range.clone().step_by(CASE_CHUNK) {
            if from > range.start { self.native_poll()?; }
            let part = from..range.end.min(from + CASE_CHUNK);
            let data::Object::ByteBuffer(b) = &self.vm.objects[index] else {
                return Err(Fault::Error("buffer required".into()));
            };
            let reader = table.reader(self.vm);
            let slice = b.slice_bytes(part).map_err(Fault::Error)?;
            for (k, &orig) in slice.iter().enumerate() {
                let code = u32::from(orig);
                let mapped = reader.of(byte_code(code, true))?;
                let byte = Self::byte_case_result(mapped, code, down);
                let at = span.out.len();
                span.out.push(byte);
                if byte != orig {
                    span.changed(from - range.start + k, at..at + 1);
                }
            }
        }
        Ok(Some(span))
    }

    /// What `casify_region` makes of START..END, read before anything of the
    /// change is made, so a quit in it leaves the buffer as it was: a single
    /// same-length `CaseSpan` or a batched `BulkPlan`.
    fn region_case_plan(&mut self, start: i64, end: i64, case: RegionCase) -> std::result::Result<CasePlan, Fault> {
        if start < end && matches!(case, RegionCase::Up | RegionCase::Down) {
            let down = matches!(case, RegionCase::Down);
            match batch::stream_utf8_bulk_plan(self, start, end, down)? {
                batch::StreamPlan::Ready(mut plan) => {
                    prep::prepare_bulk_apply(self, &mut plan)?;
                    return Ok(CasePlan::Bulk(Some(plan)));
                }
                batch::StreamPlan::NoChange => return Ok(CasePlan::Bulk(None)),
                batch::StreamPlan::Fallback => {}
            }
            if let Some(span) = self.region_case_unibyte_fast(start, end, down)? {
                return Ok(CasePlan::SameLength(span));
            }
        }
        if start >= end {
            return Ok(CasePlan::Bulk(None));
        }
        let (multibyte, codes, cased) = self.region_casing(start, end, case)?;
        if !multibyte {
            let down = matches!(case, RegionCase::Down);
            return Ok(CasePlan::SameLength(self.unibyte_case_span(&codes, &cased, down)?));
        }
        let mut plan = batch::build_bulk_plan(self, start, &codes, &cased)?;
        if let Some(bulk) = &mut plan {
            prep::prepare_bulk_apply(self, bulk)?;
        }
        Ok(CasePlan::Bulk(plan))
    }

    fn unibyte_case_span(&mut self, codes: &[u32], cased: &[CaseMapping], down: bool) -> std::result::Result<CaseSpan, Fault> {
        let mut span = CaseSpan::try_new(codes.len())?;
        for (nth, (&code, out)) in codes.iter().zip(cased).enumerate() {
            if nth > 0 && nth.is_multiple_of(CASE_CHUNK) { self.native_poll()?; }
            let byte = Self::byte_case_result(out.as_slice()[0], code, down);
            let at = span.out.len();
            span.out.push(byte);
            if u32::from(byte) != code {
                span.changed(nth, at..at + 1);
            }
        }
        Ok(span)
    }

    /// Capture a deferred fault (including `Fault::Escape` pending in
    /// `propagated_escape`) into GC-rooted `Value`s across a `Step::Call`.
    pub(crate) fn save_deferred_fault(&mut self, fault: Fault) -> Vec<Value> {
        match fault {
            Fault::Signal(cond, data) => vec![Value::expect_fixnum(1), cond, data],
            Fault::Error(msg) => vec![Value::expect_fixnum(2), self.string(&msg)],
            Fault::Escape => {
                let hooked = Value::from_bool(std::mem::take(&mut self.vm.mutator.propagated_escape_hooked));
                match self.vm.mutator.propagated_escape.take() {
                    Some(crate::threaded::Escape::Throw(t, v)) => vec![Value::expect_fixnum(3), t, v, hooked],
                    Some(crate::threaded::Escape::Signal(c, d)) => vec![Value::expect_fixnum(1), c, d],
                    Some(crate::threaded::Escape::Error { condition, object, conditions, .. }) => {
                        vec![Value::expect_fixnum(4), condition, object, conditions, hooked]
                    }
                    Some(crate::threaded::Escape::Normal(_)) | None => vec![Value::expect_fixnum(5)],
                }
            }
            other => {
                let (cond, data) = self.vm.fault(other);
                vec![Value::expect_fixnum(1), cond, data]
            }
        }
    }

    /// Restore a fault previously captured by [`Self::save_deferred_fault`].
    pub(crate) fn restore_deferred_fault(&mut self, saved: &[Value]) -> Fault {
        match saved {
            [t, cond, data] if t.integer_value() == Some(1) => Fault::Signal(*cond, *data),
            [t, msg] if t.integer_value() == Some(2) => match self.string_text(*msg) {
                Ok(text) => Fault::Error(text),
                Err(fault) => fault,
            },
            [t, tag, val, hooked] if t.integer_value() == Some(3) => {
                self.vm.mutator.propagated_escape = Some(crate::threaded::Escape::Throw(*tag, *val));
                self.vm.mutator.propagated_escape_hooked = *hooked != Value::NIL;
                Fault::Escape
            }
            [t, cond, obj, conds, hooked] if t.integer_value() == Some(4) => {
                self.vm.mutator.propagated_escape = Some(crate::threaded::Escape::Error {
                    condition: *cond, object: *obj, conditions: *conds, target: None,
                });
                self.vm.mutator.propagated_escape_hooked = *hooked != Value::NIL;
                Fault::Escape
            }
            _ => Fault::Error("region casing interrupted".into()),
        }
    }

    /// Committed change span `(first, last, added)` paired with any deferred
    /// fault (such as mid-stepwise quit or unstorable char error after a
    /// committed prefix).
    pub(crate) fn casify_region_edit(
        &mut self,
        start: i64,
        end: i64,
        case: RegionCase,
        inhibited: bool,
    ) -> std::result::Result<CasifyOutcome, Fault> {
        let (_, begv, zv) = self.point_extent()?;
        let (start, end) = (start.max(begv), end.min(zv).max(start.max(begv)));
        let plan = self.quittable(|cx| cx.region_case_plan(start, end, case))?;
        self.change_deactivates_mark(inhibited)?;
        self.modify_text_tail(start, end, false)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let buffer = self.current_buffer()?;
        let recording = self.vm.undo_list_of(index) != Value::TRUE;
        if recording {
            let text = self.vm.buffer_text(buffer, start, end)?;
            self.vm.record_delete(index, start, text, false).map_err(Fault::Error)?;
        }
        let mut committed = None;
        let deferred = match plan {
            CasePlan::SameLength(span) => {
                committed = span.overwrite(self.vm, index, start)?;
                None
            }
            CasePlan::Bulk(Some(mut bulk)) => {
                self.quittable(|cx| batch::apply_bulk_plan(cx, index, &mut bulk, &mut committed)).err()
            }
            CasePlan::Bulk(None) => None,
        };
        self.vm.display_state.version += 1;
        let added = committed.map_or(0, |(_, _, a)| a);
        if recording {
            self.vm.record_insert(index, start, end - start + added, false).map_err(Fault::Error)?;
        }
        match (committed, deferred) {
            (None, Some(fault)) => Err(fault),
            (span, deferred) => Ok((span, deferred)),
        }
    }
}

/// A region's new text, as its casing writes it in place: OUT, the whole
/// region's new bytes, and SPAN, from its first changed character to its
/// last, as a character range in the region and its bytes in OUT.
struct CaseSpan {
    out: Vec<u8>,
    span: Option<(std::ops::Range<usize>, std::ops::Range<usize>)>,
}

pub(super) fn char_offset(position: i64) -> Result<CharOffset, Fault> {
    CharOffset::from_position(position).ok_or_else(|| Fault::Error("Args out of range".into()))
}

/// START..END, buffer positions, as character offsets from the text's start.
pub(super) fn char_offsets(start: i64, end: i64) -> Result<std::ops::Range<usize>, Fault> {
    Ok(char_offset(start)?.0..char_offset(end)?.0)
}

/// `region_case_plan`'s reading of a region: either a same-length span for one
/// in-place overwrite, or a batched multibyte edit plan.
enum CasePlan {
    SameLength(CaseSpan),
    Bulk(Option<batch::BulkPlan>),
}

impl CaseSpan {
    fn overwrite(self, vm: &mut Vm, index: usize, start: i64) -> Result<Option<(i64, i64, i64)>, Fault> {
        let Some((chars, bytes)) = self.span else { return Ok(None) };
        let base = char_offset(start)?.0;
        let (from, to) = (CharOffset(base + chars.start), CharOffset(base + chars.end));
        let mut target = vm.text_at_mut(index).map_err(Fault::Error)?;
        let first = target.read().byte_of_char(from).map_err(Fault::Error)?;
        let last = target.read().byte_of_char(to).map_err(Fault::Error)?;
        target.overwrite(first..last, &self.out[bytes]).map_err(Fault::Error)?;
        Ok(Some((from.position(), to.position(), 0)))
    }

    fn try_new(capacity: usize) -> std::result::Result<Self, Fault> {
        let mut out = Vec::new();
        out.try_reserve(capacity).map_err(|_| Fault::Error("Memory exhausted".into()))?;
        Ok(CaseSpan { out, span: None })
    }

    /// The NTH character changed, its new bytes BYTES in OUT: the span
    /// grown to it.
    fn changed(&mut self, nth: usize, bytes: std::ops::Range<usize>) {
        match &mut self.span {
            Some((chars, span)) => { chars.end = nth + 1; span.end = bytes.end; }
            None => self.span = Some((nth..nth + 1, bytes)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CaseSpan, Leaf};

    #[test]
    fn unibyte_case_preserves_the_original_octet_for_unicode_overrides() {
        let map = Leaf::byte_case_result;
        assert_eq!(map(u32::from('Ā'), 0xe9, true), 0xe9);
        assert_eq!(map(u32::from('Ā'), u32::from('A'), true), b'a');
        assert_eq!(map(crate::lstring::BYTE8_OFFSET + 0xff, 0x80, false), 0xff);
        assert_eq!(map(u32::from('B'), 0x80, true), b'B');
    }

    #[test]
    fn the_changes_are_one_span_from_the_first_to_the_last() {
        // "a a a" upcased: changes at characters 0, 2 and 4.
        let Ok(mut span) = CaseSpan::try_new(5) else { panic!("allocate five case bytes") };
        for nth in [0, 2, 4] { span.changed(nth, nth..nth + 1); }
        assert_eq!(span.span, Some((0..5, 0..5)));
    }
}
