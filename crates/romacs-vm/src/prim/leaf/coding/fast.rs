//! One-pass direct byte streaming codecs for `Codec::Charset`, `ShiftJis`, and
//! `Big5`, bypassing intermediate `Vec<CodingToken>` passes on common inputs.
use super::{ByteSlot, CharsetDecodeCache, FastCharset, Runs, double_code_byte};
use super::super::{CHUNK, CharsetRun, Fault, Leaf, Pass, R, Value, coding_emit, coding_safe, num};

#[inline]
fn emit_decoded_char(ch: u32, out: &mut Vec<u8>, utf8: &mut bool) {
    if let Ok(b) = u8::try_from(ch) && b < 128 {
        out.push(b);
    } else {
        coding_emit(ch, out);
        *utf8 &= char::from_u32(ch).is_some();
    }
}

#[inline]
fn emit_raw_byte(byte: u8, out: &mut Vec<u8>, utf8: &mut bool) {
    if byte < 128 {
        out.push(byte);
    } else {
        coding_emit(crate::lstring::BYTE8_OFFSET + u32::from(byte), out);
        *utf8 = false;
    }
}

impl Leaf<'_> {
    /// One-pass unibyte -> multibyte `Codec::Charset` decode directly into
    /// internal UTF-8 bytes and byte-indexed charset runs (zero `CodingToken` alloc).
    pub(in super::super) fn decode_charset_bytes_fast(
        &mut self,
        attrs: Value,
        src: &[u8],
        pass: &mut Pass,
    ) -> R<(Vec<u8>, Vec<CharsetRun>, usize, bool)> {
        let valids = self.vector_get(attrs, num(16))?;
        let ascii = self.named_charset_id("ascii")?;
        let mut cache = CharsetDecodeCache::new(src.len() >= 256);
        let mut runs = Runs::default();
        let mut out = Vec::new();
        out.try_reserve(src.len()).map_err(|_| Fault::Error("memory exhausted".into()))?;
        let (mut at, mut next_poll, mut chars, mut utf8) = (0usize, CHUNK, 0usize, true);
        while at < src.len() {
            if at >= next_poll {
                next_poll = at + CHUNK;
                if !pass.check() { return Ok((out, Vec::new(), chars, utf8)); }
            }
            let byte = src[at];
            let mut slot = cache.slots[usize::from(byte)];
            if matches!(slot, ByteSlot::Unknown) {
                slot = self.probe_byte_slot(valids, byte, &mut cache)?;
                cache.slots[usize::from(byte)] = slot;
            }
            match slot {
                ByteSlot::Direct { id, enc, len, utf8: ok, .. } => {
                    if id as usize != ascii { runs.record(out.len(), id as usize); }
                    out.extend_from_slice(&enc[..usize::from(len)]);
                    utf8 &= ok;
                    at += 1;
                }
                ByteSlot::Raw | ByteSlot::Unknown => {
                    emit_raw_byte(byte, &mut out, &mut utf8);
                    at += 1;
                }
                ByteSlot::Multi(s, e) => {
                    if let Some((ch, width, id)) = self.decode_multi_bytes_at(src, at, (s, e), &mut cache)? {
                        if id != ascii { runs.record(out.len(), id); }
                        coding_emit(ch, &mut out);
                        utf8 &= char::from_u32(ch).is_some();
                        at += width;
                    } else {
                        emit_raw_byte(byte, &mut out, &mut utf8);
                        at += 1;
                    }
                }
            }
            chars += 1;
        }
        let runs = runs.finish(out.len());
        Ok((out, runs, chars, utf8))
    }

    fn decode_multi_bytes_at(
        &mut self,
        src: &[u8],
        at: usize,
        span: (u32, u32),
        cache: &mut CharsetDecodeCache,
    ) -> R<Option<(u32, usize, usize)>> {
        let want_flat = cache.want_flat;
        for idx in span.0 as usize..span.1 as usize {
            let (id, dec_idx, dim) = cache.multi[idx];
            let width = usize::from(dim);
            let Some(slice) = src.get(at..at + width) else { continue; };
            let code = slice.iter().fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
            let (rec_idx, slot) = &mut cache.decoders[dec_idx];
            if let Some(c) = self.decode_lazy_slot(slot, *rec_idx, want_flat, code)? {
                return Ok(Some((c, width, id)));
            }
        }
        Ok(None)
    }

    /// One-pass unibyte -> multibyte Shift-JIS / Big5 decode directly into
    /// internal UTF-8 bytes and byte-indexed charset runs (zero `CodingToken` alloc).
    pub(in super::super) fn decode_double_bytes_fast(
        &mut self,
        attrs: Value,
        src: &[u8],
        sjis: bool,
        pass: &mut Pass,
    ) -> R<(Vec<u8>, Vec<CharsetRun>, usize, bool)> {
        let list = self.coding_charset_ids(attrs)?;
        let ascii = self.named_charset_id("ascii")?;
        let want_flat = src.len() >= 256;
        let mut decoders: Vec<Option<FastCharset>> = (0..list.len()).map(|_| None).collect();
        let roman_ascii = list.first() == Some(&ascii) && self.is_plain_ascii_charset(self.vm.charsets.ids[ascii]);
        let mut runs = Runs::default();
        let mut out = Vec::new();
        out.try_reserve(src.len()).map_err(|_| Fault::Error("memory exhausted".into()))?;
        let (mut at, mut next_poll, mut chars, mut utf8) = (0usize, CHUNK, 0usize, true);
        while at < src.len() {
            if at >= next_poll {
                next_poll = at + CHUNK;
                if !pass.check() { return Ok((out, Vec::new(), chars, utf8)); }
            }
            let c = src[at];
            if c < 0x80 && roman_ascii {
                out.push(c);
                chars += 1;
                at += 1;
                continue;
            }
            if at + 1 == src.len() && coding_safe::is_double_lead(c, sjis, list.len() > 3) {
                if let Some(s) = pass.stream.as_mut().filter(|s| !s.last) {
                    s.carryover = 1;
                    break;
                }
                runs.end(out.len());
            }
            if let Some((slot, id, code, width)) = double_code_byte(c, src.get(at + 1).copied(), sjis, &list)
                && let Some(ch) = self.decode_lazy_slot(&mut decoders[slot], self.vm.charsets.ids[id], want_flat, code)?
            {
                if id != ascii { runs.record(out.len(), id); }
                emit_decoded_char(ch, &mut out, &mut utf8);
                at += width;
            } else {
                emit_raw_byte(c, &mut out, &mut utf8);
                at += 1;
            }
            chars += 1;
        }
        let runs = runs.finish(out.len());
        Ok((out, runs, chars, utf8))
    }

    /// One-pass multibyte -> unibyte `Codec::Charset` encode directly from
    /// GNU internal bytes (zero `CodingToken` alloc).
    pub(in super::super) fn encode_charset_multibyte_fast(
        &mut self,
        attrs: Value,
        src: &[u8],
        mode: usize,
        bytes: &mut Vec<u8>,
        pass: &mut Pass,
    ) -> R<()> {
        let ascii_compatible = self.vector_get(attrs, num(5))? != Value::NIL;
        let list = self.vector_get(attrs, num(4))?;
        let mut encoders: Vec<(usize, Option<FastCharset>)> = Vec::new();
        for id in self.coding_items(list)? {
            let Some(id) = id.integer_value().and_then(|n| usize::try_from(n).ok()) else { continue; };
            encoders.push((self.vm.charsets.ids[id], None));
        }
        let default = u8::try_from(self.vector_get(attrs, num(11))?.integer_value().unwrap_or(32) & 0xFF).unwrap_or(32);
        bytes.try_reserve(src.len()).map_err(|_| Fault::Error("memory exhausted".into()))?;
        let mut cache = [(u32::MAX, 0u32, 0u8); 256];
        let (mut at, mut next_poll) = (0usize, CHUNK);
        while at < src.len() {
            if at >= next_poll {
                next_poll = at + CHUNK;
                if !pass.check() { return Ok(()); }
            }
            let b = src[at];
            if b < 0x80 {
                if b == b'\n' && mode != 0 {
                    if ascii_compatible {
                        bytes.push(b'\r');
                        if mode == 1 { bytes.push(b'\n'); }
                    } else {
                        self.emit_cached_char(u32::from(b'\r'), &mut encoders, &mut cache, default, bytes)?;
                        if mode == 1 { self.emit_cached_char(u32::from(b'\n'), &mut encoders, &mut cache, default, bytes)?; }
                    }
                } else if ascii_compatible {
                    bytes.push(b);
                } else {
                    self.emit_cached_char(u32::from(b), &mut encoders, &mut cache, default, bytes)?;
                }
                at += 1;
            } else if matches!(b, 0xC0 | 0xC1) && let Some(&b1) = src.get(at + 1) {
                bytes.push(0x80 | ((b & 1) << 6) | (b1 & 0x3F));
                at += 2;
            } else {
                let (ch, width) = crate::lstring::string_char(&src[at..]);
                self.emit_cached_char(ch, &mut encoders, &mut cache, default, bytes)?;
                at += width;
            }
        }
        Ok(())
    }
}
