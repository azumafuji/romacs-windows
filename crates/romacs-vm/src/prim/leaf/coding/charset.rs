//! Byte-to-charset tables and the Shift-JIS and Big5 decoders.
use super::{CharsetRun, CodingToken, Decoded, Kind, Leaf, R, Value, coding_safe};
use crate::prim::leaf::coding_mule::FULL_SUPPORT;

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

    /// coding.c `decode_coding_charset`: each byte's charset-valids entry
    /// names the charsets (smallest dimension first) that may start a code
    /// there; the first that decodes the code's bytes wins, and a byte none
    /// decodes stays a raw byte.
    /// Also returns `ADD_CHARSET_DATA`'s runs: (from, to, charset id) over
    /// output characters, a run continuing across undecodable bytes.
    pub(super) fn coding_decode_charset(&mut self, attrs: Value, tokens: &[CodingToken]) -> R<Decoded> {
        let valids = self.vector_get(attrs, Value::expect_fixnum(16))?;
        let ascii = self.named_charset_id("ascii")?;
        let mut runs = Runs::default();
        let mut out = Vec::with_capacity(tokens.len());
        let mut at = 0;
        while at < tokens.len() {
            let CodingToken::Byte(byte) = tokens[at] else {
                out.push(tokens[at]);
                at += 1;
                continue;
            };
            let entry = self.vector_get(valids, Value::expect_fixnum(byte))?;
            let mut decoded = None;
            for id in self.coding_valid_charsets(entry)? {
                let i = self.vm.charsets.ids[id];
                let dim = usize::from(self.vm.charsets.records[i].codes.dimension);
                if dim == 0 { continue; } // A redefinition can remove every byte range.
                let Some(code) = tokens.get(at..at + dim).and_then(|bytes| {
                    bytes.iter().try_fold(0u32, |code, token| match token {
                        CodingToken::Byte(b) => Some(code << 8 | u32::from(*b)),
                        CodingToken::Character(_) => None,
                    })
                }) else {
                    continue;
                };
                if let Some(c) = self.charset_decode(i, code)? {
                    decoded = Some((c, dim, id));
                    break;
                }
            }
            if let Some((c, dim, id)) = decoded {
                if id != ascii {
                    runs.record(out.len(), id);
                }
                out.push(CodingToken::Character(c));
                at += dim;
            } else {
                out.push(CodingToken::Byte(byte));
                at += 1;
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
        stream: &mut Option<coding_safe::StreamPass>,
    ) -> R<Decoded> {
        let list = self.coding_charset_ids(attrs)?;
        let ascii = self.named_charset_id("ascii")?;
        let mut runs = Runs::default();
        let mut out = Vec::with_capacity(tokens.len());
        let mut at = 0;
        while at < tokens.len() {
            let CodingToken::Byte(c) = tokens[at] else {
                out.push(tokens[at]);
                at += 1;
                continue;
            };
            if at + 1 == tokens.len()
                && coding_safe::is_double_lead(c, sjis, list.len() > 3)
                && let Some(s) = stream.as_mut().filter(|s| !s.last)
            {
                s.carryover = 1;
                break;
            }
            if let Some((id, code, width)) = double_code(c, tokens.get(at + 1), sjis, &list)
                && let Some(ch) = self.charset_decode(self.vm.charsets.ids[id], code)?
            {
                if id != ascii {
                    runs.record(out.len(), id);
                }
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

    /// coding.c `encode_coding_charset`: ASCII as itself when the coding
    /// system is ASCII compatible, raw bytes as themselves, other characters
    /// by the first charset of the charset list that encodes them, else the
    /// default character.
    pub(super) fn coding_encode_charset(&mut self, attrs: Value, tokens: &[CodingToken], bytes: &mut Vec<u8>) -> R<()> {
        let ascii_compatible = self.vector_get(attrs, Value::expect_fixnum(5))? != Value::NIL;
        let charsets = self.coding_charset_ids(attrs)?;
        let default = self.coding_replacement(attrs)?.to_le_bytes()[0];
        for &token in tokens {
            let c = match token {
                CodingToken::Byte(byte) if byte >= 128 || ascii_compatible => {
                    bytes.push(byte);
                    continue;
                }
                CodingToken::Byte(byte) => u32::from(byte),
                CodingToken::Character(c) => c,
            };
            if let Some((id, code)) = self.charset_code_in_list(&charsets, c)? {
                let width = usize::from(self.charset_record_of(id).codes.dimension);
                bytes.extend_from_slice(&code.to_be_bytes()[4 - width..]);
            } else {
                bytes.push(default);
            }
        }
        Ok(())
    }
}

/// A decoded charset id, character code and width, before the charset table lookup.
fn double_code(c: u8, next: Option<&CodingToken>, sjis: bool, list: &[usize]) -> Option<(usize, u32, usize)> {
    if c < 0x80 {
        return Some((*list.first()?, u32::from(c), 1));
    }
    if sjis && (0xA1..=0xDF).contains(&c) {
        return Some((*list.get(1)?, u32::from(c & 0x7F), 1));
    }
    let Some(&CodingToken::Byte(trail)) = next else {
        return None;
    };
    let code = u32::from(c) << 8 | u32::from(trail);
    if sjis {
        if trail < 0x40 || trail == 0x7F || trail > 0xFC {
            return None;
        }
        match c {
            0x81..=0x9F | 0xE0..=0xEF => Some((*list.get(2)?, sjis_to_jis(code, false), 2)),
            0xF0..=0xFC => Some((*list.get(3)?, sjis_to_jis(code, true), 2)),
            _ => None,
        }
    } else if (0xA1..=0xFE).contains(&c) && matches!(trail, 0x40..=0x7E | 0xA1..=0xFE) {
        Some((*list.get(1)?, code, 2))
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
