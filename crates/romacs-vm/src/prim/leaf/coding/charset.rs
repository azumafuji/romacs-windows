//! Byte-to-charset tables and the Shift-JIS and Big5 decoders.
#[path = "fast.rs"]
mod fast;

use super::{CHUNK, CharsetRun, CodingToken, Decoded, Fault, Kind, Leaf, Pass, R, Value, coding_safe};
use crate::prim::leaf::coding_mule::FULL_SUPPORT;
use std::sync::Arc;

/// Hoisted charset lookup state: clones `Arc<Tables>` once per conversion and
/// optionally flattens dense `MAP` decode tables into a direct `Vec<u32>`.
struct FastCharset {
    rec_idx: usize,
    dim: u8,
    tables: Option<Arc<crate::charset::Tables>>,
    flat_dec: Option<Vec<u32>>,
    slow: bool,
}

fn needs_parent(record: &crate::charset::Record) -> bool {
    record.offset.is_none() && (record.attrs[6] != Value::NIL || record.attrs[3] == Value::NIL)
}

impl FastCharset {
    fn decode_fast(&self, records: &[crate::charset::Record], code: u32) -> Option<u32> {
        let record = &records[self.rec_idx];
        if code < 128 && record.ascii_compatible {
            return Some(code);
        }
        if code < record.codes.min || code > record.codes.max {
            return None;
        }
        let index = record.codes.code_index(code);
        if index < 0 {
            return None;
        }
        let index = index.cast_unsigned();
        let Some(offset) = record.offset else {
            if let Some(flat) = &self.flat_dec {
                return flat.get(index as usize).copied().filter(|&c| c != u32::MAX);
            }
            return self.tables.as_ref()?.decoder.get(&index).copied();
        };
        let c = index + offset;
        if record.unified && (0x0011_0000..=0x003F_FF7F).contains(&c) {
            return Some(self.tables.as_ref().and_then(|t| t.decoder.get(&index).copied()).unwrap_or(c));
        }
        Some(c)
    }

    fn encode_fast(&self, records: &[crate::charset::Record], c: u32) -> Option<u32> {
        let record = &records[self.rec_idx];
        if c < 128 && record.ascii_compatible {
            return Some(c);
        }
        let mut c = c;
        if record.unified
            && let Some(offset) = record.offset
            && let Some(&index) = self.tables.as_ref().and_then(|t| t.encoder.get(&c))
        {
            c = offset + index;
        }
        let code = if !record.fast_map_has(c) || i64::from(c) < record.min_char || i64::from(c) > record.max_char {
            None
        } else if let Some(offset) = record.offset {
            Some(record.codes.code_point(c - offset))
        } else {
            self.tables.as_ref()?.encoder.get(&c).map(|&index| record.codes.code_point(index))
        };
        code.filter(|&code| code != record.invalid)
    }
}

/// Per-byte memoized decode action for `coding_decode_charset` and
/// `decode_charset_bytes_fast`.
#[derive(Clone, Copy)]
enum ByteSlot {
    Unknown,
    Raw,
    Direct { ch: u32, id: usize, enc: [u8; 5], len: usize, utf8: bool },
    Multi(usize, usize),
}

struct CharsetEncoder {
    ascii_compatible: bool,
    encoders: Vec<(usize, Option<FastCharset>)>,
    default: u8,
    cache: [(u32, u32, u8); 256],
}

struct CharsetDecodeCache {
    slots: [ByteSlot; 256],
    multi: Vec<(usize, usize, u8)>,
    decoders: Vec<(usize, Option<FastCharset>)>,
    want_flat: bool,
}

impl CharsetDecodeCache {
    fn new(want_flat: bool) -> Self {
        Self { slots: [ByteSlot::Unknown; 256], multi: Vec::new(), decoders: Vec::new(), want_flat }
    }
}

/// `ADD_CHARSET_DATA` records a non-ASCII charset until the next one.
/// Undecodable bytes stay in the run. Only Emacs Mule ends it on ASCII.
#[derive(Default)]
pub(in crate::prim::leaf) struct Runs {
    complete: Vec<CharsetRun>,
    current: Option<(usize, usize)>,
}

impl Runs {
    pub(in crate::prim::leaf) fn record(&mut self, at: usize, id: usize) {
        if self.current.is_some_and(|(_, previous)| previous == id) {
            return;
        }
        self.end(at);
        self.current = Some((at, id));
    }

    pub(in crate::prim::leaf) fn end(&mut self, end: usize) {
        if let Some((start, id)) = self.current.take() {
            self.complete.push((start, end, id));
        }
    }

    pub(in crate::prim::leaf) fn finish(mut self, end: usize) -> Vec<CharsetRun> {
        self.end(end);
        self.complete
    }
}

impl Leaf<'_> {
    pub(in crate::prim::leaf) fn coding_charset_ids(&self, attrs: Value) -> R<Vec<usize>> {
        let list = self.vector_get(attrs, Value::expect_fixnum(4))?;
        self.checked_charset_list(list)
    }

    fn checked_charset_list(&self, list: Value) -> R<Vec<usize>> {
        self.coding_items(list)?.into_iter().map(|value| self.checked_charset_id(value)).collect()
    }

    /// The leading byte's entry is one charset id or a list ordered by
    /// dimension. A single id can be tried without allocating a list.
    pub(super) fn coding_valid_charsets(&self, entry: Value) -> R<impl Iterator<Item = usize> + use<>> {
        let (single, list) = if entry.integer_value().is_some() {
            (Some(self.checked_charset_id(entry)?), Vec::new())
        } else {
            (None, self.checked_charset_list(entry)?)
        };
        Ok(single.into_iter().chain(list))
    }

    /// GNU `char_charset` over a non-nil charset list. Keep the matching
    /// code so encoders never have to repeat the lookup.
    pub(in crate::prim::leaf) fn charset_code_in_list(&mut self, list: &[usize], c: u32) -> R<Option<(usize, u32)>> {
        for &id in list {
            let index = self.vm.charsets.ids[id];
            if let Some(code) = self.charset_encode(index, c)? { return Ok(Some((id, code))); }
        }
        Ok(None)
    }

    pub(in crate::prim::leaf) fn charset_chars96(&self, id: usize) -> bool {
        self.charset_record_of(id).codes.chars96()
    }

    /// coding.c `setup_iso_safe_charsets`: the register each charset of the
    /// system's list (every ISO charset for a full-support system) is
    /// designated to, 255 where none.
    pub(in crate::prim::leaf) fn iso_safe_charsets(&mut self, attrs: Value, flags: i64) -> R<Vec<u8>> {
        let safe = self.vector_get(attrs, Value::expect_fixnum(15))?;
        if flags & FULL_SUPPORT == 0 && matches!(self.kind(safe), Kind::String | Kind::Bytes) {
            return Ok(self.string_view(safe)?.bytes().to_vec());
        }
        let ids = if flags & FULL_SUPPORT != 0 {
            self.vm.charsets.iso.iter().map(|(_, id)| *id).collect()
        } else {
            self.coding_charset_ids(attrs)?
        };
        let mut safe = vec![255u8; ids.iter().max().map_or(0, |m| m + 1)];
        let request = self.vector_get(attrs, Value::expect_fixnum(22))?;
        let usage = self.vector_get(attrs, Value::expect_fixnum(21))?;
        let (reg94, reg96) =
            self.pair(usage).map_or((4, 4), |(a, b)| (a.integer_value().unwrap_or(4), b.integer_value().unwrap_or(4)));
        for id in ids {
            let mut reg = None;
            let mut tail = request;
            while let Some((entry, rest)) = self.pair(tail) {
                if let Some((key, value)) = self.pair(entry)
                    && key.index_value() == Some(id)
                {
                    reg = value.integer_value();
                    break;
                }
                tail = rest;
            }
            let chars96 = self.charset_chars96(id);
            let reg = reg.or_else(|| {
                let r = if chars96 { reg96 } else { reg94 };
                (r < 4).then_some(r)
            });
            if let Some(reg) = reg {
                safe[id] = reg.to_le_bytes()[0];
            }
        }
        Ok(safe)
    }

    /// coding.c `emacs_mule_bytes`: 1 by default, the private leading codes,
    /// and each charset with an emacs-mule id (charset.c:1171).
    pub(in crate::prim::leaf) fn emacs_mule_bytes(&self) -> [u8; 256] {
        let mut bytes = [1u8; 256];
        bytes[0x9A] = 3;
        bytes[0x9B] = 3;
        bytes[0x9C] = 4;
        bytes[0x9D] = 4;
        // GNU retains published leads when a charset is redefined under
        // another lead. Their widths follow the same table as their IDs.
        for &(lead, _, width) in &self.vm.charsets.mule {
            bytes[usize::from(lead)] = width;
        }
        bytes
    }

    fn snapshot_fast_charset(&self, rec_idx: usize, want_flat: bool) -> Option<FastCharset> {
        let rec = &self.vm.charsets.records[rec_idx];
        let dim = rec.codes.dimension;
        let slow = needs_parent(rec);
        if slow {
            return Some(FastCharset { rec_idx, dim, tables: None, flat_dec: None, slow: true });
        }
        let needs_tables = rec.offset.is_none() || rec.unified;
        let tables = rec.tables.clone();
        if needs_tables && tables.is_none() {
            return None;
        }
        let flat_dec = if want_flat && rec.offset.is_none() {
            tables.as_deref().and_then(build_flat_decoder)
        } else {
            None
        };
        Some(FastCharset { rec_idx, dim, tables, flat_dec, slow: false })
    }

    fn decode_via_fast(&mut self, fc: &FastCharset, code: u32) -> R<Option<u32>> {
        if fc.slow {
            self.charset_decode(fc.rec_idx, code)
        } else {
            Ok(fc.decode_fast(&self.vm.charsets.records, code))
        }
    }

    fn encode_via_fast(&mut self, fc: &FastCharset, c: u32) -> R<Option<u32>> {
        if fc.slow {
            self.charset_encode(fc.rec_idx, c)
        } else {
            Ok(fc.encode_fast(&self.vm.charsets.records, c))
        }
    }

    fn decode_lazy_slot(
        &mut self,
        slot: &mut Option<FastCharset>,
        rec_idx: usize,
        want_flat: bool,
        code: u32,
    ) -> R<Option<u32>> {
        if let Some(fc) = slot.as_ref() {
            return self.decode_via_fast(fc, code);
        }
        let decoded = self.charset_decode(rec_idx, code)?;
        if decoded.is_some() {
            *slot = self.snapshot_fast_charset(rec_idx, want_flat);
        }
        Ok(decoded)
    }

    fn is_plain_ascii_charset(&self, rec_idx: usize) -> bool {
        let rec = &self.vm.charsets.records[rec_idx];
        rec.ascii_compatible && !needs_parent(rec)
    }

    fn probe_byte_slot(&mut self, valids: Value, byte: u8, cache: &mut CharsetDecodeCache) -> R<ByteSlot> {
        let entry = self.vector_get(valids, Value::expect_fixnum(byte))?;
        let start = cache.multi.len();
        for id in self.coding_valid_charsets(entry)? {
            let rec_idx = self.vm.charsets.ids[id];
            let dim = self.vm.charsets.records[rec_idx].codes.dimension;
            if dim == 0 { continue; } // A redefinition can remove every byte range.
            if dim == 1 && cache.multi.len() == start {
                if let Some(ch) = self.charset_decode(rec_idx, u32::from(byte))? {
                    let mut enc = [0u8; 5];
                    let len = crate::lstring::char_string(ch, &mut enc);
                    return Ok(ByteSlot::Direct { ch, id, enc, len, utf8: char::from_u32(ch).is_some() });
                }
                continue;
            }
            let dec_idx = if let Some(idx) = cache.decoders.iter().position(|(r, _)| *r == rec_idx) {
                idx
            } else {
                cache.decoders.push((rec_idx, None));
                cache.decoders.len() - 1
            };
            cache.multi.push((id, dec_idx, dim));
        }
        Ok(if cache.multi.len() == start {
            ByteSlot::Raw
        } else {
            ByteSlot::Multi(start, cache.multi.len())
        })
    }

    fn byte_slot(&mut self, valids: Value, byte: u8, cache: &mut CharsetDecodeCache) -> R<ByteSlot> {
        let slot = cache.slots[usize::from(byte)];
        if !matches!(slot, ByteSlot::Unknown) { return Ok(slot); }
        let slot = self.probe_byte_slot(valids, byte, cache)?;
        cache.slots[usize::from(byte)] = slot;
        Ok(slot)
    }

    fn decode_multi_at(
        &mut self,
        tokens: &[CodingToken],
        at: usize,
        span: (usize, usize),
        cache: &mut CharsetDecodeCache,
    ) -> R<Option<(u32, usize, usize)>> {
        let want_flat = cache.want_flat;
        for idx in span.0..span.1 {
            let (id, dec_idx, dim) = cache.multi[idx];
            let width = usize::from(dim);
            let Some(code) = tokens.get(at..at + width).and_then(|slice| {
                slice.iter().try_fold(0u32, |code, token| match token {
                    CodingToken::Byte(b) => Some(code << 8 | u32::from(*b)),
                    CodingToken::Character(_) => None,
                })
            }) else {
                continue;
            };
            let (rec_idx, slot) = &mut cache.decoders[dec_idx];
            if let Some(c) = self.decode_lazy_slot(slot, *rec_idx, want_flat, code)? {
                return Ok(Some((c, width, id)));
            }
        }
        Ok(None)
    }

    /// coding.c `decode_coding_charset`: each byte's charset-valids entry
    /// names the charsets (smallest dimension first) that may start a code
    /// there; the first that decodes the code's bytes wins, and a byte none
    /// decodes stays a raw byte.
    /// Also returns `ADD_CHARSET_DATA`'s runs: (from, to, charset id) over
    /// output characters, a run continuing across undecodable bytes.
    pub(super) fn coding_decode_charset(&mut self, attrs: Value, tokens: &[CodingToken], pass: &mut Pass) -> R<Decoded> {
        let valids = self.vector_get(attrs, Value::expect_fixnum(16))?;
        let ascii = self.named_charset_id("ascii")?;
        let mut cache = CharsetDecodeCache::new(tokens.len() >= 256);
        let mut runs = Runs::default();
        let mut out = Vec::new();
        out.try_reserve(tokens.len()).map_err(|_| Fault::Error("memory exhausted".into()))?;
        let (mut at, mut next_poll) = (0usize, CHUNK);
        while at < tokens.len() {
            if at >= next_poll {
                next_poll = at + CHUNK;
                if !pass.check() { return Ok((out, Vec::new())); }
            }
            let CodingToken::Byte(byte) = tokens[at] else {
                out.push(tokens[at]);
                at += 1;
                continue;
            };
            match self.byte_slot(valids, byte, &mut cache)? {
                ByteSlot::Direct { ch, id, .. } => {
                    if id != ascii { runs.record(out.len(), id); }
                    out.push(CodingToken::Character(ch));
                    at += 1;
                }
                ByteSlot::Raw | ByteSlot::Unknown => {
                    out.push(CodingToken::Byte(byte));
                    at += 1;
                }
                ByteSlot::Multi(s, e) => {
                    if let Some((c, width, id)) = self.decode_multi_at(tokens, at, (s, e), &mut cache)? {
                        if id != ascii { runs.record(out.len(), id); }
                        out.push(CodingToken::Character(c));
                        at += width;
                    } else {
                        out.push(CodingToken::Byte(byte));
                        at += 1;
                    }
                }
            }
        }
        let runs = runs.finish(out.len());
        Ok((out, runs))
    }

    /// coding.c `decode_coding_sjis` (SJIS) or `decode_coding_big5` over the
    /// EOL-decoded bytes: the charset list is (ROMAN KANA KANJI [KANJI2]) or
    /// (ROMAN BIG5); a byte that starts no valid code is a raw byte. Each
    /// run of one non-ASCII charset is recorded for its `charset` property.
    pub(super) fn coding_decode_double(
        &mut self,
        attrs: Value,
        tokens: &[CodingToken],
        sjis: bool,
        pass: &mut Pass,
    ) -> R<Decoded> {
        let list = self.coding_charset_ids(attrs)?;
        let ascii = self.named_charset_id("ascii")?;
        let want_flat = tokens.len() >= 256;
        let mut decoders: Vec<Option<FastCharset>> = (0..list.len()).map(|_| None).collect();
        let mut runs = Runs::default();
        let mut out = Vec::new();
        out.try_reserve(tokens.len()).map_err(|_| Fault::Error("memory exhausted".into()))?;
        let (mut at, mut next_poll) = (0usize, CHUNK);
        while at < tokens.len() {
            if at >= next_poll {
                next_poll = at + CHUNK;
                if !pass.check() { return Ok((out, Vec::new())); }
            }
            let CodingToken::Byte(c) = tokens[at] else {
                out.push(tokens[at]);
                at += 1;
                continue;
            };
            if at + 1 == tokens.len() && coding_safe::is_double_lead(c, sjis, list.len() > 3) {
                if let Some(s) = pass.stream.as_mut().filter(|s| !s.last) {
                    s.carryover = 1;
                    break;
                }
                runs.end(out.len());
            }
            if let Some((slot, id, code, width)) = double_code(c, tokens.get(at + 1), sjis, &list)
                && let Some(ch) = self.decode_lazy_slot(&mut decoders[slot], self.vm.charsets.ids[id], want_flat, code)?
            {
                if id != ascii { runs.record(out.len(), id); }
                out.push(CodingToken::decoded(ch));
                at += width;
            } else {
                out.push(CodingToken::Byte(c));
                at += 1;
            }
        }
        let runs = runs.finish(out.len());
        Ok((out, runs))
    }

    fn charset_encoder(&self, attrs: Value) -> R<CharsetEncoder> {
        let ascii_compatible = self.vector_get(attrs, Value::expect_fixnum(5))? != Value::NIL;
        let encoders = self.coding_charset_ids(attrs)?.into_iter().map(|id| (self.vm.charsets.ids[id], None)).collect();
        let default = self.coding_replacement(attrs)?.to_le_bytes()[0];
        Ok(CharsetEncoder { ascii_compatible, encoders, default, cache: [(u32::MAX, 0, 0); 256] })
    }

    fn emit_cached_char(
        &mut self,
        c: u32,
        encoder: &mut CharsetEncoder,
        bytes: &mut Vec<u8>,
    ) -> R<()> {
        let entry = &mut encoder.cache[usize::from(crate::lstring::low_byte(c))];
        let (code, dim) = if entry.0 == c {
            (entry.1, entry.2)
        } else {
            let mut found = (u32::from(encoder.default), 1);
            for (rec_idx, slot) in &mut encoder.encoders {
                let (code, width) = if let Some(enc) = slot.as_ref() {
                    (self.encode_via_fast(enc, c)?, enc.dim)
                } else {
                    let code = self.charset_encode(*rec_idx, c)?;
                    *slot = self.snapshot_fast_charset(*rec_idx, false);
                    (code, self.vm.charsets.records[*rec_idx].codes.dimension)
                };
                if let Some(code) = code {
                    // A redefined charset can still match code zero with no
                    // bytes to emit. Cache the default for that match too.
                    if width != 0 { found = (code, width); }
                    break;
                }
            }
            *entry = (c, found.0, found.1);
            found
        };
        bytes.extend_from_slice(&code.to_be_bytes()[4 - usize::from(dim)..]);
        Ok(())
    }

    /// coding.c `encode_coding_charset`: ASCII as itself when the coding
    /// system is ASCII compatible, raw bytes as themselves, other characters
    /// by the first charset of the charset list that encodes them, else the
    /// default character.
    pub(super) fn coding_encode_charset(
        &mut self,
        attrs: Value,
        tokens: &[CodingToken],
        bytes: &mut Vec<u8>,
        pass: &mut Pass,
    ) -> R<()> {
        let mut encoder = self.charset_encoder(attrs)?;
        bytes.try_reserve(tokens.len()).map_err(|_| Fault::Error("memory exhausted".into()))?;
        for (idx, &token) in tokens.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(CHUNK) && !pass.check() {
                return Ok(());
            }
            let c = match token {
                CodingToken::Byte(byte) if byte >= 128 || encoder.ascii_compatible => {
                    bytes.push(byte);
                    continue;
                }
                CodingToken::Byte(byte) => u32::from(byte),
                CodingToken::Character(c) => c,
            };
            self.emit_cached_char(c, &mut encoder, bytes)?;
        }
        Ok(())
    }
}

/// Materialize a flat index->char lookup table for dense `MAP` charsets (< 64K entries).
fn build_flat_decoder(tables: &crate::charset::Tables) -> Option<Vec<u32>> {
    let (&max_idx, _) = tables.decoder.last_key_value()?;
    let len = usize::try_from(max_idx).ok()?.checked_add(1)?;
    if len > 65_536 {
        return None;
    }
    let mut flat = Vec::new();
    flat.try_reserve_exact(len).ok()?;
    flat.resize(len, u32::MAX);
    for (&idx, &ch) in &tables.decoder {
        flat[idx as usize] = ch;
    }
    Some(flat)
}

/// A decoded `(list slot, charset id, character code, width)`, before table lookup.
fn double_code(c: u8, next: Option<&CodingToken>, sjis: bool, list: &[usize]) -> Option<(usize, usize, u32, usize)> {
    let trail = match next {
        Some(&CodingToken::Byte(b)) => Some(b),
        _ => None,
    };
    double_code_byte(c, trail, sjis, list)
}

fn double_code_byte(c: u8, trail: Option<u8>, sjis: bool, list: &[usize]) -> Option<(usize, usize, u32, usize)> {
    if c < 0x80 {
        return Some((0, *list.first()?, u32::from(c), 1));
    }
    if sjis && (0xA1..=0xDF).contains(&c) {
        return Some((1, *list.get(1)?, u32::from(c & 0x7F), 1));
    }
    let trail = trail?;
    let code = u32::from(c) << 8 | u32::from(trail);
    if sjis {
        if trail < 0x40 || trail == 0x7F || trail > 0xFC {
            return None;
        }
        match c {
            0x81..=0x9F | 0xE0..=0xEF => Some((2, *list.get(2)?, sjis_to_jis(code, false), 2)),
            0xF0..=0xFC => Some((3, *list.get(3)?, sjis_to_jis(code, true), 2)),
            _ => None,
        }
    } else if (0xA1..=0xFE).contains(&c) && matches!(trail, 0x40..=0x7E | 0xA1..=0xFE) {
        Some((1, *list.get(1)?, code, 2))
    } else {
        None
    }
}

/// coding.h `SJIS_TO_JIS`, or `SJIS_TO_JIS2` for JIS X 0213 plane 2.
fn sjis_to_jis(code: u32, plane2: bool) -> u32 {
    let (s1, s2) = (code >> 8, code & 0xFF);
    let j1 = if !plane2 {
        if s2 >= 0x9F {
            s1 * 2 - if s1 >= 0xE0 { 0x160 } else { 0xE0 }
        } else {
            s1 * 2 - if s1 >= 0xE0 { 0x161 } else { 0xE1 }
        }
    } else if s2 >= 0x9F {
        match s1 {
            0xF0 => 0x28,
            0xF1 => 0x24,
            0xF2 => 0x2C,
            0xF3 => 0x2E,
            _ => 0x6E + (s1 - 0xF4) * 2,
        }
    } else if s1 <= 0xF2 {
        0x21 + (s1 - 0xF0) * 2
    } else if s1 <= 0xF4 {
        0x2D + (s1 - 0xF3) * 2
    } else {
        0x6F + (s1 - 0xF5) * 2
    };
    let j2 = if s2 >= 0x9F { s2 - 0x7E } else { s2 - if s2 >= 0x7F { 0x20 } else { 0x1F } };
    j1 << 8 | j2
}

#[cfg(test)]
mod tests {
    use crate::{Value, Vm};

    #[test]
    fn charset_decode_encode_and_bulk_runs_survive_gc() {
        let mut vm = Vm::new();
        vm.eval_source_raw(
            r"(progn
                (define-charset-internal 'test-cs-a 1 [128 191 0 0 0 0 0 0] 128 191 nil nil nil nil nil nil 256 nil nil nil nil nil)
                (define-charset-internal 'test-cs-b 1 [192 250 0 0 0 0 0 0] 192 250 nil nil nil nil nil nil 512 nil nil nil nil nil)
                (define-coding-system-internal 'test-mixed ?m 'charset '(ascii test-cs-a test-cs-b) t nil nil nil nil ?? nil nil 'unix)
                (setq raw-src (unibyte-string 97 128 192 255 98 129 193 99))
                (setq dec (decode-coding-string raw-src 'test-mixed))
                (garbage-collect)
                (setq enc (encode-coding-string dec 'test-mixed)))",
        )
        .unwrap();
        // Undecodable byte 255 stays inside test-cs-b run; ASCII 97 before first non-ASCII has nil charset.
        assert_eq!(
            vm.eval_source_raw(
                "(equal
                   (list (vconcat dec)
                         (get-text-property 0 'charset dec)
                         (get-text-property 1 'charset dec)
                         (get-text-property 2 'charset dec)
                         (get-text-property 3 'charset dec)
                         (get-text-property 4 'charset dec)
                         (get-text-property 5 'charset dec)
                         (get-text-property 6 'charset dec)
                         (get-text-property 7 'charset dec)
                         (vconcat enc))
                   '([97 256 512 4194303 98 257 513 99]
                     nil test-cs-a test-cs-b test-cs-b test-cs-b test-cs-a test-cs-b test-cs-b
                     [97 128 192 255 98 129 193 99]))",
            )
            .unwrap(),
            Value::TRUE,
        );
    }

    #[test]
    fn redefined_zero_width_charset_emits_the_default_even_on_cache_hits() {
        let mut vm = Vm::new();
        // Code zero encodes A as NUL until the width disappears. RAW uses
        // tokens. WIDE takes the direct path and U+0141 evicts A's cache slot.
        let result = vm.eval_source_raw(
            r#"(progn
                (define-charset-internal 'single 1 [0 255 0 0 0 0 0 0] nil nil nil nil nil nil nil nil ?A nil nil nil nil nil)
                (define-coding-system-internal 'probe-single ?S 'charset '(single) nil nil nil nil nil ?X nil nil 'unix)
                (let* ((raw (unibyte-string ?A ?A))
                       (wide (string ?A ?A #x141 ?A ?A))
                       (before (encode-coding-string raw 'probe-single)))
                  (define-charset-internal 'single nil [0 0 0 0 0 0 0 0] nil nil nil nil nil nil nil nil ?A nil nil nil nil nil)
                  (equal (list (vconcat before)
                               (encode-coding-string raw 'probe-single)
                               (encode-coding-string wide 'probe-single))
                         '([0 0] "XX" "XXXXX"))))"#,
        );
        assert_eq!(result.unwrap(), Value::TRUE);
    }

    #[test]
    fn lazy_charset_decode_skips_unused_unify_map() {
        let mut vm = Vm::new();
        vm.eval_source_raw(
            r#"(progn
                (define-charset-internal 'unused 2 [64 254 161 254 0 0 0 0] 41280 65278 nil nil nil nil nil nil #x110000 nil nil nil nil nil)
                (unify-charset 'unused "romacs-no-such-map")
                (define-charset-internal 'test-lat1 1 [128 255 0 0 0 0 0 0] 128 255 nil nil nil nil nil nil 128 nil nil nil nil nil)
                (define-coding-system-internal 'probe-big5 ?B 'big5 '(ascii unused) t nil nil nil nil ?? nil nil 'unix)
                (define-coding-system-internal 'probe-cs ?C 'charset '(ascii unused) t nil nil nil nil ?? nil nil 'unix)
                (define-coding-system-internal 'probe-enc ?E 'charset '(ascii test-lat1 unused) t nil nil nil nil ?? nil nil 'unix))"#,
        )
        .unwrap();
        // Raw byte #x80 never invokes 'unused -> must not attempt to load "romacs-no-such-map".
        assert_eq!(
            vm.eval_source_raw("(equal (vconcat (decode-coding-string (unibyte-string #x80) 'probe-big5)) [4194176])").unwrap(),
            Value::TRUE,
        );
        // Out-of-range 2-byte sequence (#xa1 #x20 < #xa140) returns None from charset_decode without loading 'unused's unify map.
        assert_eq!(
            vm.eval_source_raw("(equal (vconcat (decode-coding-string (unibyte-string #xa1 #x20) 'probe-cs)) [4194209 32])").unwrap(),
            Value::TRUE,
        );
        // Non-ASCII encode bypasses coding_ascii_copy, exercises lazy encoder init on 'test-lat1, and never loads 'unused.
        assert_eq!(
            vm.eval_source_raw("(equal (vconcat (encode-coding-string (string ?a 233) 'probe-enc)) [97 233])").unwrap(),
            Value::TRUE,
        );
    }

    #[test]
    fn double_byte_eof_incomplete_lead_closes_charset_run() {
        let mut vm = Vm::new();
        vm.eval_source_raw(
            "(progn
                (define-charset-internal 'test-kana 1 [33 95 0 0 0 0 0 0] 33 95 nil nil nil nil nil nil 65377 nil nil nil nil nil)
                (define-charset-internal 'test-kanji 2 [33 126 33 126 0 0 0 0] 8481 32382 nil nil nil nil nil nil 19968 nil nil nil nil nil)
                (define-charset-internal 'test-big5 2 [64 254 161 254 0 0 0 0] 41280 65278 nil nil nil nil nil nil 12288 nil nil nil nil nil)
                (define-coding-system-internal 'test-sjis ?S 'shift-jis '(ascii test-kana test-kanji) t nil nil nil nil ?? nil nil 'unix)
                (define-coding-system-internal 'test-b5 ?B 'big5 '(ascii test-big5) t nil nil nil nil ?? nil nil 'unix))",
        )
        .unwrap();
        // Incomplete SJIS lead #x81 at EOF ends active run (p1 = nil); non-lead #xff stays in run (p1 = test-kana).
        assert_eq!(
            vm.eval_source_raw(
                "(let ((eof (decode-coding-string (unibyte-string #xa1 #x81) 'test-sjis))
                       (inv (decode-coding-string (unibyte-string #xa1 #xff) 'test-sjis)))
                   (and (eq (get-text-property 0 'charset eof) 'test-kana)
                        (eq (get-text-property 1 'charset eof) nil)
                        (eq (get-text-property 0 'charset inv) 'test-kana)
                        (eq (get-text-property 1 'charset inv) 'test-kana)))",
            )
            .unwrap(),
            Value::TRUE,
        );
        // Incomplete Big5 lead #xa1 at EOF ends active run (p1 = nil); non-lead #x80 stays in run (p1 = test-big5).
        assert_eq!(
            vm.eval_source_raw(
                "(let ((eof (decode-coding-string (unibyte-string #xa1 #x40 #xa1) 'test-b5))
                       (inv (decode-coding-string (unibyte-string #xa1 #x40 #x80) 'test-b5)))
                   (and (eq (get-text-property 0 'charset eof) 'test-big5)
                        (eq (get-text-property 1 'charset eof) nil)
                        (eq (get-text-property 0 'charset inv) 'test-big5)
                        (eq (get-text-property 1 'charset inv) 'test-big5)))",
            )
            .unwrap(),
            Value::TRUE,
        );
    }
}
