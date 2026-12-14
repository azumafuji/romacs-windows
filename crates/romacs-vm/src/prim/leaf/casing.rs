//! Unicode defaults with a thin, buffer-local Lisp case-table override.
use super::{Fault, Kind, Leaf, Value, Vm, data};
use crate::coordinates::{ByteOffset, CharOffset, text_count};
use crate::text_access::TextRef;
use icu_casemap::CaseMapper;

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
fn special(code: u32, down: bool) -> Option<CaseMapping> {
    use writeable::Writeable;
    let c = char::from_u32(code)?;
    let mut bytes = [0; 4];
    let text = c.encode_utf8(&mut bytes);
    let mapper = CaseMapper::new();
    let locale = &icu_locale_core::LanguageIdentifier::UNKNOWN;
    let mut result = SpecialCase::default();
    if down { mapper.lowercase(text, locale).write_to(&mut result).ok()?; }
    else { mapper.uppercase(text, locale).write_to(&mut result).ok()?; }
    (result.chars != 1).then(|| CaseMapping::Expansion(result.codes[..result.chars].to_vec()))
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
        let mut mappings = Vec::with_capacity(codes.len());
        // Nothing is changed yet: polled between chunks.
        let chunk = CASE_CHUNK;
        for start in (0..codes.len()).step_by(chunk) {
            if start > 0 { self.native_poll()?; }
            let table = table.reader(self.vm);
            for (i, &code) in codes.iter().enumerate().skip(start).take(chunk) {
                let was_inword = inword;
                inword = words.get(i).is_some_and(|&word| word && (was_inword || !prefixes[i]));
                let cased = match table.case_mapping(code, multibyte, down)? {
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
    /// of it (a unibyte buffer's bytes), read a chunk at a time, polled
    /// between chunks.
    fn region_codes(&mut self, range: std::ops::Range<usize>) -> std::result::Result<(bool, Vec<u32>), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let multibyte = self.vm.text_at(index).map_err(Fault::Error)?.multibyte();
        let mut codes = Vec::with_capacity(range.len());
        for from in range.clone().step_by(CASE_CHUNK) {
            if from > range.start { self.native_poll()?; }
            let part = from..range.end.min(from + CASE_CHUNK);
            let text = self.vm.text_at(index).map_err(Fault::Error)?;
            match text {
                TextRef::Multibyte(_) => {
                    let start = text.byte_of_char(CharOffset(part.start)).map_err(Fault::Error)?;
                    let end = text.byte_of_char(CharOffset(part.end)).map_err(Fault::Error)?;
                    codes.extend(text.char_codes(start..end).map_err(Fault::Error)?);
                }
                TextRef::Unibyte(b) => {
                    codes.extend(b.slice_bytes(part).map_err(Fault::Error)?.iter().map(|&b| u32::from(b)));
                }
            }
        }
        Ok((multibyte, codes))
    }

    /// The new text of START..END of a multibyte current buffer, upcased or
    /// DOWN cased, read where it lies, a chunk at a time, polled between
    /// chunks, each character mapped as `case_mappings` maps it, with its
    /// changed span (`CaseSpan`). None, for the general path, where a
    /// character changes its byte length or cases to several, a capital
    /// sigma changes (its form reads word context, in either direction), or
    /// the region holds a raw byte.
    fn region_case_fast(&mut self, start: i64, end: i64, down: bool) -> std::result::Result<Option<CaseSpan>, Fault> {
        let chars = char_offsets(start, end)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let data::Object::Buffer(b) = &self.vm.objects[index] else { return Ok(None) };
        let byte = |at: usize| b.byte_of_char(CharOffset(at)).map_err(Fault::Error);
        let (from, to) = (byte(chars.start)?.0, byte(chars.end)?.0);
        if b.has_non_utf8_in(from..to) { return Ok(None); }
        let mut span = CaseSpan::new(to - from);
        // Whether a character cases to several, asked of ICU once each.
        let mut several: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
        let (mut at, mut byte_at) = (chars.start, from);
        loop {
            let end = chars.end.min(at + CASE_CHUNK);
            let byte_end = if end == chars.end { to } else { self.region_byte(index, end)? };
            if !self.case_fast_part(index, byte_at..byte_end, at - chars.start, down, &mut span, &mut several)? { return Ok(None); }
            if end == chars.end { return Ok(Some(span)); }
            (at, byte_at) = (end, byte_end);
            self.native_poll()?;
        }
    }

    /// The byte offset of character offset AT of buffer INDEX.
    fn region_byte(&self, index: usize, at: usize) -> std::result::Result<usize, Fault> {
        match &self.vm.objects[index] {
            data::Object::Buffer(b) => Ok(b.byte_of_char(CharOffset(at)).map_err(Fault::Error)?.0),
            _ => Err(Fault::Error("buffer required".into())),
        }
    }

    /// `region_case_fast` of the characters at BYTES of buffer INDEX, the
    /// first of them the region's character FIRST, into SPAN: false where
    /// the general path cases the region.
    fn case_fast_part(&mut self, index: usize, bytes: std::ops::Range<usize>, first: usize, down: bool, span: &mut CaseSpan,
                      several: &mut std::collections::HashMap<u32, bool>) -> std::result::Result<bool, Fault> {
        let table = self.case_table(down)?;
        let data::Object::Buffer(b) = &self.vm.objects[index] else { return Ok(false) };
        let (from, to) = (bytes.start, bytes.end);
        let table = table.reader(self.vm);
        let mut nth = first;
        let Ok(chunks) = b.store_text().chunks(from..to) else { return Ok(false) };
        for (slice, _) in chunks {
            let romacs_store::Slice::Utf8(text) = slice else { return Ok(false) };
            for c in text.chars() {
                let code = u32::from(c);
                if code >= 128 && *several.entry(code).or_insert_with(|| special(code, down).is_some()) { return Ok(false); }
                let cased = match table.mapped(code)? { Some(cased) => cased, None => simple(code, down) };
                if code == SIGMA && cased != code { return Ok(false); }
                let Some(cased) = char::from_u32(cased) else { return Ok(false) };
                if cased.len_utf8() != c.len_utf8() { return Ok(false); }
                let at = span.out.len();
                span.out.extend_from_slice(cased.encode_utf8(&mut [0; 4]).as_bytes());
                if cased != c { span.changed(nth, at..span.out.len()); }
                nth += 1;
            }
        }
        Ok(true)
    }

    /// What `casify_region` makes of START..END, read before anything of the
    /// change is made, so a quit in it leaves the buffer as it was: the
    /// fast path's span, or each character's mapping and, where every
    /// change keeps its length, their span.
    fn region_case_plan(&mut self, start: i64, end: i64, case: RegionCase) -> std::result::Result<CasePlan, Fault> {
        // upcase-region and downcase-region read the region where it lies,
        // when they can (`region_case_fast`); the general path otherwise.
        // An empty range (a hook may have shortened the buffer past START)
        // takes the general path, which edits nothing and keeps the
        // modification's bookkeeping.
        let fast = match case {
            RegionCase::Up | RegionCase::Down if start < end => self.region_case_fast(start, end, matches!(case, RegionCase::Down))?,
            _ => None,
        };
        if fast.is_some() { return Ok(CasePlan { multibyte: true, codes: Vec::new(), cased: Vec::new(), span: fast }); }
        let (multibyte, codes, cased) = self.region_casing(start, end, case)?;
        let span = if multibyte { self.same_length_span(&codes, &cased)? } else { None };
        Ok(CasePlan { multibyte, codes, cased, span })
    }

    /// `casify_region`'s change of START..END of the current buffer once
    /// `modify_text`'s hooks ran: the region's undo records, then each
    /// character cased in place. The mark is deactivated, unless INHIBITED,
    /// once the planning a quit can end is done. Returns the first and last changed
    /// positions and the characters added, or None when none changed.
    pub(crate) fn casify_region_edit(&mut self, start: i64, end: i64, case: RegionCase, inhibited: bool) -> std::result::Result<Option<(i64, i64, i64)>, Fault> {
        let (_, begv, zv) = self.point_extent()?;
        let (start, end) = (start.max(begv), end.min(zv).max(start.max(begv)));
        let CasePlan { multibyte, codes, cased, span } = self.quittable(|cx| cx.region_case_plan(start, end, case))?;
        self.change_deactivates_mark(inhibited)?;
        self.modify_text_tail(start, end, false)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let buffer = self.current_buffer()?;
        let recording = self.vm.undo_list_of(index) != Value::TRUE;
        if recording {
            let text = self.vm.buffer_text(buffer, start, end)?;
            self.vm.record_delete(index, start, text, false).map_err(Fault::Error)?;
            if !multibyte { self.vm.record_insert(index, start, end - start, false).map_err(Fault::Error)?; }
        }
        // The common case, every changed character as many bytes long as it
        // was: no position moves, so markers and text properties stay put.
        // One overwrite from the first change to the last, which tree-sitter
        // parsers take as one edit.
        if let Some(CaseSpan { out, span }) = span {
            let edited = match span {
                Some((chars, bytes)) => {
                    let base = char_offset(start)?.0;
                    let (from, to) = (CharOffset(base + chars.start), CharOffset(base + chars.end));
                    let mut target = self.vm.text_at_mut(index).map_err(Fault::Error)?;
                    let first = target.read().byte_of_char(from).map_err(Fault::Error)?;
                    let last = target.read().byte_of_char(to).map_err(Fault::Error)?;
                    target.overwrite(first..last, &out[bytes]).map_err(Fault::Error)?;
                    Some((from.position(), to.position(), 0))
                }
                None => None,
            };
            self.vm.display_state.version += 1;
            if recording {
                self.vm.record_insert(index, start, end - start, false).map_err(Fault::Error)?;
            }
            return Ok(edited);
        }
        let (first, last, added) = self.casify_characters(index, start, &codes, &cased, case)?;
        self.vm.display_state.version += 1;
        if recording && multibyte {
            self.vm.record_insert(index, start, end - start + added, false).map_err(Fault::Error)?;
        }
        Ok(first.map(|first| (first, last, added)))
    }

    /// CODES as CASED cases them, with their changed span (`CaseSpan`), when
    /// every changed character becomes one of as many bytes that the buffer
    /// can hold: a Unicode scalar or a raw byte. None otherwise, for the edit
    /// loop. Polled between chunks.
    fn same_length_span(&mut self, codes: &[u32], cased: &[CaseMapping]) -> std::result::Result<Option<CaseSpan>, Fault> {
        let width = |c: u32| crate::lstring::char_string(c, &mut [0; 5]);
        let storable = |c: u32| char::from_u32(c).is_some() || (0x3f_ff80..=0x3f_ffff).contains(&c);
        let mut span = CaseSpan::new(codes.len());
        for (nth, (&code, out)) in codes.iter().zip(cased).enumerate() {
            if nth > 0 && nth % CASE_CHUNK == 0 { self.native_poll()?; }
            let out = out.as_slice();
            let at = span.out.len();
            let mut encoded = [0; 5];
            if out == [code] {
                let n = crate::lstring::char_string(code, &mut encoded);
                span.out.extend_from_slice(&encoded[..n]);
                continue;
            }
            if out.len() != 1 || width(out[0]) != width(code) || !storable(out[0]) { return Ok(None); }
            let n = crate::lstring::char_string(out[0], &mut encoded);
            span.out.extend_from_slice(&encoded[..n]);
            span.changed(nth, at..span.out.len());
        }
        Ok(Some(span))
    }

    fn casify_characters(&mut self, index: usize, start: i64, codes: &[u32], cased: &[CaseMapping], case: RegionCase)
        -> std::result::Result<(Option<i64>, i64, i64), Fault> {
        let mut cursor = char_offset(start)?.0;
        let (mut first, mut last, mut added) = (None, 0, 0);
        let multibyte = self.vm.text_at(index).map_err(Fault::Error)?.multibyte();
        // NOPOLL: these edits are inside modify_text's bracket and between
        // its two undo records, which a quit would leave unpaired.
        for (&code, out) in codes.iter().zip(cased) {
            let at = cursor;
            let out = out.as_slice();
            if multibyte {
                cursor += out.len();
                if out == [code] { continue; }
                self.rewrite_cased_character(index, at, out)?;
                added += text_count(out.len()) - 1;
            } else {
                cursor += 1;
                let byte = Self::byte_case_result(out[0], code, matches!(case, RegionCase::Down));
                if u32::from(byte) == code { continue; }
                self.vm.text_at_mut(index)
                    .and_then(|mut t| t.overwrite(ByteOffset(at)..ByteOffset(cursor), &[byte]))
                    .map_err(Fault::Error)?;
            }
            first.get_or_insert(CharOffset(at).position());
            last = CharOffset(cursor).position();
        }
        Ok((first, last, added))
    }

    fn rewrite_cased_character(&mut self, index: usize, at: usize, out: &[u32]) -> std::result::Result<(), Fault> {
        let mut scalar = [0; 5];
        let expanded;
        let text = if let [one] = out {
            let n = crate::lstring::char_string(*one, &mut scalar);
            &scalar[..n]
        } else {
            expanded = internal_bytes(out);
            &expanded
        };
        let mut target = self.vm.text_at_mut(index).map_err(Fault::Error)?;
        let from = target.read().byte_of_char(CharOffset(at)).map_err(Fault::Error)?;
        let to = target.read().byte_of_char(CharOffset(at + 1)).map_err(Fault::Error)?;
        if out.len() == 1 && text.len() == to.0 - from.0 {
            return target.overwrite(from..to, text).map_err(Fault::Error);
        }
        // replace_range_2: one character for others, keeping its text properties.
        let marks = self.vm.family_record(index);
        let edited = self.vm.text_at_mut(index).and_then(|mut t| t.rewrite_character(from..to, text));
        self.vm.family_fetch(marks);
        edited.map_err(Fault::Error)?;
        self.vm.text_at_mut(index).map_err(Fault::Error)?.state_mut().record_text_change(out.len() + 1);
        Ok(())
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

/// `region_case_plan`'s reading of a region: whether its buffer is
/// multibyte, its characters and what each becomes (none on the fast path),
/// and the new text as one span where every change keeps its length.
struct CasePlan {
    multibyte: bool,
    codes: Vec<u32>,
    cased: Vec<CaseMapping>,
    span: Option<CaseSpan>,
}

impl CaseSpan {
    fn new(capacity: usize) -> Self {
        CaseSpan { out: Vec::with_capacity(capacity), span: None }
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

/// CODES in GNU's internal form (raw bytes as C0/C1 forms).
fn internal_bytes(codes: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(codes.len());
    for &c in codes {
        let mut encoded = [0; 5];
        let n = crate::lstring::char_string(c, &mut encoded);
        bytes.extend_from_slice(&encoded[..n]);
    }
    bytes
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
        let mut span = CaseSpan::new(5);
        for nth in [0, 2, 4] { span.changed(nth, nth..nth + 1); }
        assert_eq!(span.span, Some((0..5, 0..5)));
    }
}
