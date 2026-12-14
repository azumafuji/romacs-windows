//! coding.c's charset-switching codecs over the coding owner's tokens
//! (prim/leaf/coding.rs): ISO-2022 (`decode_coding_iso_2022`,
//! `encode_coding_iso_2022`), emacs-mule (`decode_coding_emacs_mule`,
//! `encode_coding_emacs_mule`), and the SJIS and Big5 encoders. Line ends
//! are converted around them by the owner, as GNU's `decode_eol` and
//! `consume_chars` do. Composition sequences signal (ledger/divergences
//! VM2-CODING-COMPOSITION).
use super::{Fault, Leaf, Value};
use super::coding::{CodingToken, Decoded, Runs};

// coding.c CODING_ISO_FLAG_*.
const LONG_FORM: i64 = 0x1;
const RESET_AT_EOL: i64 = 0x2;
const RESET_AT_CNTL: i64 = 0x4;
pub(super) const SEVEN_BITS: i64 = 0x8;
pub(super) const LOCKING_SHIFT: i64 = 0x10;
pub(super) const SINGLE_SHIFT: i64 = 0x20;
const DESIGNATION: i64 = 0x40;
const REVISION: i64 = 0x80;
const DIRECTION: i64 = 0x100;
const INIT_AT_BOL: i64 = 0x200;
const DESIGNATE_AT_BOL: i64 = 0x400;
const SAFE: i64 = 0x800;
const COMPOSITION: i64 = 0x2000;
const USE_ROMAN: i64 = 0x8000;
const USE_OLDJIS: i64 = 0x10000;
const LEVEL_4: i64 = 0x20000;
pub(super) const FULL_SUPPORT: i64 = 0x10_0000;
const ESC: i32 = 0x1B;

fn composition_refusal(what: &str) -> Fault {
    Fault::Error(format!("VM2 {what} composition sequences are not implemented"))
}

/// An incomplete sequence leaves the entire tail untouched. For an invalid
/// sequence the decoder emits only the first token and retries the rest.
enum SequenceError {
    Incomplete,
    Invalid,
    Composition,
}
use SequenceError::{Composition, Incomplete, Invalid};
type Sequence<T> = std::result::Result<T, SequenceError>;

/// The bytes of a token stream, as `ONE_MORE_BYTE` reads them: a byte, or a
/// multibyte source character negated.
struct Source<'a> {
    tokens: &'a [CodingToken],
    at: usize,
}

impl Source<'_> {
    fn next(&mut self) -> Option<i32> {
        let token = *self.tokens.get(self.at)?;
        self.at += 1;
        Some(match token {
            CodingToken::Byte(b) => i32::from(b),
            CodingToken::Character(c) => -c.cast_signed(),
        })
    }

    fn read(&mut self) -> Sequence<i32> {
        self.next().ok_or(Incomplete)
    }

    fn read_iso_payload(&mut self, first: i32, dimension: i64) -> Sequence<u32> {
        let mut continuation = || {
            let byte = self.read()?;
            if byte < 0x20 || (0x80..0xA0).contains(&byte) || (first & 0x80) != (byte & 0x80) {
                return Err(Invalid);
            }
            Ok(byte)
        };
        let code = if dimension <= 1 {
            first
        } else {
            let second = continuation()?;
            if dimension == 2 {
                (first << 8) | second
            } else {
                // GNU validates the third byte but repeats the second in its place.
                continuation()?;
                (first << 16) | (second << 8) | second
            }
        };
        Ok((code & 0x7F_7F_7F).cast_unsigned())
    }

    /// `emacs_mule_char`, with an explicit charset byte in the private forms.
    fn mule_code(
        &mut self,
        first: i32,
        ascii: usize,
        eight_bit: usize,
        bytes: &[u8; 256],
        charsets: &[Option<usize>; 256],
    ) -> Sequence<(usize, u32)> {
        if first < 0x80 {
            return Ok((ascii, first.cast_unsigned()));
        }
        if first == 0x80 {
            return match self.read()? {
                0xF2..=0xF5 | 0xA0..=0xBF | 0xFF => Err(Composition),
                _ => Err(Invalid),
            };
        }
        if first >= 0xA0 {
            return Err(Invalid);
        }
        let (lead, width) = match bytes[first as usize] {
            2 => (first, 1),
            3 if matches!(first, 0x9A | 0x9B) => {
                let lead = self.read()?;
                if lead < 0xA0 {
                    return Err(Invalid);
                }
                (lead, 1)
            }
            3 => (first, 2),
            4 => (self.read()?, 2),
            _ => return Ok((eight_bit, first.cast_unsigned())),
        };
        let index = usize::try_from(lead).map_err(|_| Invalid)?;
        let id = charsets[index].ok_or(Invalid)?;
        let mut code = 0;
        for _ in 0..width {
            let byte = self.read()?;
            if byte < 0xA0 {
                return Err(Invalid);
            }
            code = (code << 8) | (byte.cast_unsigned() & 0x7F);
        }
        Ok((id, code))
    }
}

/// The invocation and designation state of `coding_system.spec.iso_2022`.
struct IsoState {
    flags: i64,
    initial: [i32; 4],
    designation: [i32; 4],
    invocation: [i32; 2],
    single_shifting: bool,
    /// `CODING_ISO_REQUEST` gives the register each charset id requests, 255 for none.
    safe: Vec<u8>,
}

impl IsoState {
    /// `CODING_ISO_INVOKED_CHARSET`.
    fn invoked(&self, plane: usize) -> i32 {
        match self.invocation[plane] { r if r < 0 => -1, r => self.designation[r as usize] }
    }
    fn request(&self, id: usize) -> Option<usize> {
        self.safe.get(id).copied().filter(|&r| r != 255).map(usize::from)
    }

    fn lock_shift(&mut self, reg: usize) -> Sequence<()> {
        // SI can return to G0 even when it has no designation.
        if self.flags & LOCKING_SHIFT == 0 || (reg != 0 && self.designation[reg] < 0) {
            return Err(Invalid);
        }
        self.invocation[0] = reg as i32;
        Ok(())
    }
}

/// CTEXT extended segments and `XFree86` embedded UTF-8 pass through unchanged.
enum Segment {
    Text,
    Extended(usize),
    Utf8,
}

struct IsoDecoder<'a> {
    iso: IsoState,
    ascii: i32,
    src: Source<'a>,
    segment: Segment,
    out: Vec<CodingToken>,
    runs: Runs,
}

impl IsoDecoder<'_> {
    fn pass_through(&mut self, c: i32) -> Sequence<bool> {
        match self.segment {
            Segment::Text => return Ok(false),
            Segment::Extended(left) => {
                self.segment = if left == 1 { Segment::Text } else { Segment::Extended(left - 1) };
            }
            Segment::Utf8 if c == ESC => {
                let end = self.src.at + 2;
                let next = self.src.tokens.get(self.src.at..end).ok_or(Incomplete)?;
                if matches!(next, [CodingToken::Byte(b'%'), CodingToken::Byte(b'@')]) {
                    self.src.at = end;
                    self.out.extend([b'\x1b', b'%', b'@'].map(CodingToken::Byte));
                    self.segment = Segment::Text;
                    return Ok(true);
                }
            }
            Segment::Utf8 => {}
        }
        self.out.push(CodingToken::Byte(c as u8));
        Ok(true)
    }

    fn start_segment(&mut self) -> Sequence<()> {
        match u8::try_from(self.src.read()?).unwrap_or(0) {
            b'/' => {
                let dim = self.src.read()?;
                if !(0x30..=0x34).contains(&dim) {
                    return Err(Invalid);
                }
                let high = self.src.read()?;
                if high < 128 {
                    return Err(Invalid);
                }
                let low = self.src.read()?;
                if low < 128 {
                    return Err(Invalid);
                }
                self.out.extend([b'\x1b', b'%', b'/'].map(CodingToken::Byte));
                self.out.extend([dim, high, low].map(|b| CodingToken::Byte(b as u8)));
                let length = ((high - 128) * 128 + (low - 128)) as usize;
                if length != 0 {
                    self.segment = Segment::Extended(length);
                }
            }
            b'G' => {
                self.out.extend([b'\x1b', b'%', b'G'].map(CodingToken::Byte));
                self.segment = Segment::Utf8;
            }
            _ => return Err(Invalid),
        }
        Ok(())
    }

    /// `DECODE_DESIGNATION`. A rejected designation also makes the next
    /// ASCII designation on that register invalid after installing it.
    fn designate(&mut self, first: i32, charsets: &crate::charset::Registry) -> Sequence<()> {
        if self.iso.flags & DESIGNATION == 0 {
            return Err(Invalid);
        }
        let (dim, lead) = if first == i32::from(b'$') {
            (2, self.src.read()?)
        } else {
            (1, first)
        };
        let (reg, chars96, last) = match lead {
            0x40..=0x42 if dim == 2 => (0, false, lead),
            0x28..=0x2B => ((lead - 0x28) as usize, false, self.src.read()?),
            0x2C..=0x2F => ((lead - 0x2C) as usize, true, self.src.read()?),
            _ => return Err(Invalid),
        };
        let key = (dim, chars96, i64::from(last));
        let found = (0x30..128).contains(&last)
            .then(|| charsets.iso.iter().find(|(k, _)| *k == key).map(|(_, id)| *id))
            .flatten()
            .filter(|&id| self.iso.request(id).is_some());
        let Some(mut id) = found else {
            self.iso.designation[reg] = -2;
            return Err(Invalid);
        };
        if Some(id) == charsets.jis_roman && self.iso.flags & USE_ROMAN != 0 {
            id = self.ascii as usize;
        } else if Some(id) == charsets.jis_1978 && self.iso.flags & USE_OLDJIS != 0 {
            id = charsets.jis_0208.unwrap_or(id);
        }
        let previous = self.iso.designation[reg];
        self.iso.designation[reg] = id as i32;
        if previous == -2 && id == self.ascii as usize {
            return Err(Invalid);
        }
        Ok(())
    }

    fn single_shift(&mut self, reg: usize) -> Sequence<(i32, i32)> {
        let id = self.iso.designation[reg];
        if self.iso.flags & SINGLE_SHIFT == 0 || id < 0 {
            return Err(Invalid);
        }
        let c = self.src.read()?;
        if c < 0x20 || (0x80..0xA0).contains(&c) {
            return Err(Invalid);
        }
        if self.iso.flags & SEVEN_BITS == 0 {
            let high_required = self.iso.flags & LEVEL_4 == 0;
            if (c >= 0x80) != high_required {
                return Err(Invalid);
            }
        }
        Ok((id, c))
    }

    /// Direction changes no character. Nested direction is unsupported.
    fn direction(&mut self) -> Sequence<()> {
        if self.iso.flags & DIRECTION == 0 {
            return Err(Invalid);
        }
        match u8::try_from(self.src.read()?).unwrap_or(0) {
            b']' => Ok(()),
            b'0'..=b'2' if self.src.read()? == i32::from(b']') => Ok(()),
            _ => Err(Invalid),
        }
    }

    /// An escape consumes a control sequence or starts one shifted character.
    fn escape(&mut self, first: i32, charsets: &crate::charset::Registry) -> Sequence<Option<(i32, i32)>> {
        let flags = self.iso.flags;
        let mut c = match first {
            0x19 if flags & SEVEN_BITS == 0 => return Err(Invalid),
            0x19 | 0x8E => i32::from(b'N'),
            0x8F => i32::from(b'O'),
            0x9B => i32::from(b'['),
            _ => self.src.read()?,
        };
        while c == i32::from(b'&') {
            if !(0x40..=0x7E).contains(&self.src.read()?) || self.src.read()? != ESC {
                return Err(Invalid);
            }
            c = self.src.read()?;
        }
        match u8::try_from(c).unwrap_or(0) {
            b'n' => self.iso.lock_shift(2)?,
            b'o' => self.iso.lock_shift(3)?,
            b'N' => return self.single_shift(2).map(Some),
            b'O' => return self.single_shift(3).map(Some),
            b'0' | b'2'..=b'4' if flags & COMPOSITION != 0 => return Err(Composition),
            b'[' => self.direction()?,
            b'%' => self.start_segment()?,
            _ => self.designate(c, charsets)?,
        }
        Ok(None)
    }
}

impl Leaf<'_> {
    /// `setup_coding_system`'s ISO-2022 state for ATTRS.
    fn iso_state(&mut self, attrs: Value) -> std::result::Result<IsoState, Fault> {
        let flags = self.vector_get(attrs, Value::expect_fixnum(23))?.integer_value().unwrap_or(0);
        let initial_vector = self.vector_get(attrs, Value::expect_fixnum(20))?;
        let mut initial = [-1; 4];
        for (reg, slot) in initial.iter_mut().enumerate() {
            *slot = self.vector_get(initial_vector, Value::expect_fixnum(reg))?.integer_value().unwrap_or(-1) as i32;
        }
        let safe = self.iso_safe_charsets(attrs, flags)?;
        Ok(IsoState {
            flags,
            initial,
            designation: initial,
            invocation: [0, if flags & SEVEN_BITS != 0 { -1 } else { 1 }],
            single_shifting: false,
            safe,
        })
    }

    /// coding.c `decode_coding_iso_2022` over EOL-decoded TOKENS.
    pub(super) fn coding_decode_iso_2022(&mut self, attrs: Value, tokens: &[CodingToken]) -> std::result::Result<Decoded, Fault> {
        let mut decoder = IsoDecoder {
            iso: self.iso_state(attrs)?,
            ascii: self.named_charset_id("ascii")? as i32,
            src: Source { tokens, at: 0 },
            segment: Segment::Text,
            out: Vec::with_capacity(tokens.len()),
            runs: Runs::default(),
        };
        loop {
            let base = decoder.src.at;
            let Some(first) = decoder.src.next() else { break };
            match self.iso_code(&mut decoder, first) {
                Ok(None) => {}
                Ok(Some((id, code))) => {
                    let i = self.vm.charsets.ids[id];
                    match self.charset_decode(i, code)? {
                        Some(c) => decoder.out.push(CodingToken::decoded(c)),
                        None => decoder.out.extend_from_slice(&tokens[base..decoder.src.at]),
                    }
                }
                Err(Invalid) => {
                    decoder.src.at = base + 1;
                    decoder.out.push(tokens[base]);
                    decoder.iso.invocation[0] = 0;
                    decoder.iso.designation[0] = decoder.ascii;
                }
                Err(Incomplete) => {
                    decoder.src.at = base;
                    break;
                }
                Err(Composition) => return Err(composition_refusal("ISO-2022")),
            }
        }
        let runs = decoder.runs.finish(decoder.out.len());
        decoder.out.extend_from_slice(&tokens[decoder.src.at..]);
        Ok((decoder.out, runs))
    }

    /// Resolve a byte against the invoked charset, then validate its continuation.
    fn iso_code(&self, decoder: &mut IsoDecoder<'_>, first: i32) -> Sequence<Option<(usize, u32)>> {
        if first < 0 {
            return Err(Invalid);
        }
        if decoder.pass_through(first)? {
            return Ok(None);
        }
        let iso = &mut decoder.iso;
        let (id0, id1) = (iso.invoked(0), iso.invoked(1));
        let (charset, c) = match first {
            0x20 | 0x7F if id0 < 0 || !self.charset_chars96(id0 as usize) => (decoder.ascii, first),
            0x20..=0x7F => (if id0 < 0 { decoder.ascii } else { id0 }, first),
            0xA0..=0xFF => {
                if id1 < 0 {
                    return Err(Invalid);
                }
                if matches!(first, 0xA0 | 0xFF)
                    && (!self.charset_chars96(id1 as usize) || iso.flags & SEVEN_BITS != 0)
                {
                    return Err(Invalid);
                }
                (id1, first)
            }
            0x0E | 0x0F => {
                let reg = usize::from(first == 0x0E);
                iso.lock_shift(reg)?;
                return Ok(None);
            }
            0x00..=0x1F if !matches!(first, 0x19 | ESC) => (decoder.ascii, first),
            0x80..=0x9F if !matches!(first, 0x8E | 0x8F | 0x9B) => return Err(Invalid),
            _ => {
                let Some(shifted) = decoder.escape(first, &self.vm.charsets)? else {
                    return Ok(None);
                };
                shifted
            }
        };
        let id = charset as usize;
        // ISO runs start even if a later byte is invalid or missing.
        if charset != decoder.ascii {
            decoder.runs.record(decoder.out.len(), id);
        }
        let code = decoder.src.read_iso_payload(c, self.charset_record_of(id).dimension)?;
        Ok(Some((id, code)))
    }

    /// coding.c `encode_coding_iso_2022` over TOKENS whose line ends
    /// `consume_chars` already converted (MAC: CR ends a line).
    pub(super) fn coding_encode_iso_2022(&mut self, attrs: Value, tokens: &[CodingToken], mac: bool) -> std::result::Result<Vec<u8>, Fault> {
        let mut iso = self.iso_state(attrs)?;
        let flags = iso.flags;
        let ascii = self.named_charset_id("ascii")?;
        let list: Vec<usize> = if flags & FULL_SUPPORT != 0 {
            self.vm.charsets.iso_list.clone()
        } else {
            self.coding_charset_ids(attrs)?
        };
        let ascii_compatible = self.vector_get(attrs, Value::expect_fixnum(5))? != Value::NIL && flags & (DESIGNATION | LOCKING_SHIFT) == 0;
        let default = self.vector_get(attrs, Value::expect_fixnum(11))?.integer_value().unwrap_or(32) as u32;
        let mut out = Vec::with_capacity(tokens.len());
        let mut bol_designation = flags & DESIGNATE_AT_BOL != 0;
        for (at, &token) in tokens.iter().enumerate() {
            if bol_designation {
                self.iso_designate_at_bol(&mut iso, &list, &tokens[at..], &mut out)?;
                bol_designation = false;
            }
            let c = match token {
                CodingToken::Byte(b) if b >= 128 => { out.push(b); continue }
                CodingToken::Byte(b) => u32::from(b),
                CodingToken::Character(c) => c,
            };
            if c < 0x20 || c == 0x7F {
                if c == u32::from(b'\n') || (c == u32::from(b'\r') && mac) {
                    if flags & RESET_AT_EOL != 0 { self.iso_reset(&mut iso, &mut out); }
                    if flags & INIT_AT_BOL != 0 { iso.designation = iso.initial; }
                    bol_designation = flags & DESIGNATE_AT_BOL != 0;
                } else if flags & RESET_AT_CNTL != 0 {
                    self.iso_reset(&mut iso, &mut out);
                }
                out.push(c as u8);
            } else if c < 128 {
                if ascii_compatible { out.push(c as u8); } else { self.iso_encode_char(&mut iso, ascii, c, &mut out)?; }
            } else {
                let (id, c) = match self.charset_in_list(&list, c)? {
                    Some(id) => (id, c),
                    None if flags & SAFE != 0 => (ascii, u32::from(b'?')),
                    None => (self.charset_in_list(&list, default)?.unwrap_or(ascii), default),
                };
                self.iso_encode_char(&mut iso, id, c, &mut out)?;
            }
        }
        if flags & RESET_AT_EOL != 0 { self.iso_reset(&mut iso, &mut out); }
        Ok(out)
    }

    /// charset.c `char_charset` over a non-nil charset LIST: the first that
    /// encodes C.
    fn charset_in_list(&mut self, list: &[usize], c: u32) -> std::result::Result<Option<usize>, Fault> {
        for &id in list {
            if self.charset_encode(self.vm.charsets.ids[id], c)?.is_some() { return Ok(Some(id)); }
        }
        Ok(None)
    }

    /// `ENCODE_ISO_CHARACTER`: C of charset ID, designated and invoked first
    /// when it must be.
    fn iso_encode_char(&mut self, iso: &mut IsoState, id: usize, c: u32, out: &mut Vec<u8>) -> std::result::Result<(), Fault> {
        let code = self.charset_encode(self.vm.charsets.ids[id], c)?.unwrap_or(0);
        let mut id = id;
        let ascii = self.named_charset_id("ascii")?;
        let dimension = self.charset_record_of(id).dimension;
        if dimension == 1 && iso.flags & USE_ROMAN != 0 && id == ascii {
            id = self.vm.charsets.jis_roman.unwrap_or(id);
        } else if dimension != 1 && iso.flags & USE_OLDJIS != 0 && Some(id) == self.vm.charsets.jis_0208 {
            id = self.vm.charsets.jis_1978.unwrap_or(id);
        }
        let bytes: Vec<u8> = if dimension == 1 { vec![code as u8] } else { vec![(code >> 8) as u8, code as u8] };
        // Designation and invocation take at most two rounds.
        for _ in 0..3 {
            if iso.single_shifting {
                let seven = iso.flags & SEVEN_BITS != 0;
                out.extend(bytes.iter().map(|&b| if seven { b & 0x7F } else { b | 0x80 }));
                iso.single_shifting = false;
                return Ok(());
            } else if id as i32 == iso.invoked(0) {
                out.extend(bytes.iter().map(|&b| b & 0x7F));
                return Ok(());
            } else if id as i32 == iso.invoked(1) {
                out.extend(bytes.iter().map(|&b| b | 0x80));
                return Ok(());
            }
            self.iso_invoke_designate(iso, id, out);
        }
        Err(Fault::Error("VM2 ISO-2022 encoding could not invoke the character's charset".into()))
    }

    /// `encode_invocation_designation`.
    fn iso_invoke_designate(&mut self, iso: &mut IsoState, id: usize, out: &mut Vec<u8>) {
        let reg = match iso.designation.iter().position(|&d| d == id as i32) {
            Some(reg) => reg,
            None => {
                let reg = iso.request(id).unwrap_or(0);
                self.iso_designate(iso, id, reg, out);
                reg
            }
        };
        if iso.invocation[0] != reg as i32 && iso.invocation[1] != reg as i32 {
            let seven = iso.flags & SEVEN_BITS != 0;
            match reg {
                0 => { out.push(0x0F); iso.invocation[0] = 0; }
                1 => { out.push(0x0E); iso.invocation[0] = 1; }
                2 | 3 if iso.flags & SINGLE_SHIFT != 0 => {
                    let (escape, byte) = if reg == 2 { (b'N', 0x8E) } else { (b'O', 0x8F) };
                    if seven { out.extend([0x1B, escape]); } else { out.push(byte); }
                    iso.single_shifting = true;
                }
                // GNU's locking-shift-3 also writes ESC n.
                _ => { out.extend([0x1B, b'n']); iso.invocation[0] = reg as i32; }
            }
        }
    }

    /// `ENCODE_DESIGNATION` of charset ID to register REG.
    fn iso_designate(&mut self, iso: &mut IsoState, id: usize, reg: usize, out: &mut Vec<u8>) {
        let chars96 = self.charset_chars96(id);
        let record = self.charset_record_of(id);
        let (final_char, revision, dimension) = (record.iso_final as u8, record.iso_revision, record.dimension);
        if iso.flags & REVISION != 0 && revision >= 0 {
            out.extend([0x1B, b'&', b'@' + revision as u8]);
        }
        out.push(0x1B);
        let (i94, i96) = (b"()*+"[reg], b",-./"[reg]);
        if dimension == 1 {
            out.push(if chars96 { i96 } else { i94 });
        } else {
            out.push(b'$');
            if chars96 {
                out.push(i96);
            } else if iso.flags & LONG_FORM != 0 || reg != 0 || !(b'@'..=b'B').contains(&final_char) {
                out.push(i94);
            }
        }
        out.push(final_char);
        iso.designation[reg] = id as i32;
    }

    /// `ENCODE_RESET_PLANE_AND_REGISTER`.
    fn iso_reset(&mut self, iso: &mut IsoState, out: &mut Vec<u8>) {
        if iso.invocation[0] != 0 { out.push(0x0F); iso.invocation[0] = 0; }
        for reg in 0..4 {
            let initial = iso.initial[reg];
            if initial >= 0 && iso.designation[reg] != initial {
                self.iso_designate(iso, initial as usize, reg, out);
            }
        }
    }

    /// `encode_designation_at_bol`: the designations the line starting at
    /// TOKENS requests, before its first character.
    fn iso_designate_at_bol(&mut self, iso: &mut IsoState, list: &[usize], tokens: &[CodingToken], out: &mut Vec<u8>) -> std::result::Result<(), Fault> {
        let mut r = [None; 4];
        let mut found = 0;
        for &token in tokens {
            if found >= 4 { break }
            let c = match token { CodingToken::Byte(b) if b >= 128 => crate::lstring::BYTE8_OFFSET + u32::from(b), CodingToken::Byte(b) => u32::from(b), CodingToken::Character(c) => c };
            if c == u32::from(b'\n') { break }
            let Some(id) = self.charset_in_list(list, c)? else { continue };
            if let Some(reg) = iso.request(id) && r[reg].is_none() {
                r[reg] = Some(id);
                found += 1;
            }
        }
        for (reg, id) in r.into_iter().enumerate() {
            if let Some(id) = id && iso.designation[reg] != id as i32 { self.iso_designate(iso, id, reg, out); }
        }
        Ok(())
    }

    /// coding.c `decode_coding_emacs_mule` over EOL-decoded TOKENS.
    pub(super) fn coding_decode_emacs_mule(&mut self, tokens: &[CodingToken]) -> std::result::Result<Decoded, Fault> {
        let ascii = self.named_charset_id("ascii")?;
        let eight_bit = self.named_charset_id("eight-bit")?;
        let bytes = self.emacs_mule_bytes();
        let mut charsets = [None; 256];
        for &(mule_id, id, _) in &self.vm.charsets.mule {
            if (0..256).contains(&mule_id) { charsets[mule_id as usize] = Some(id); }
        }
        let mut src = Source { tokens, at: 0 };
        let mut out = Vec::with_capacity(tokens.len());
        let mut runs = Runs::default();
        loop {
            let base = src.at;
            let Some(first) = src.next() else { break };
            if first < 0 {
                out.push(tokens[base]);
                continue;
            }
            let decoded = match src.mule_code(first, ascii, eight_bit, &bytes, &charsets) {
                Ok((id, code)) => self.charset_decode(self.vm.charsets.ids[id], code)?.map(|ch| (id, ch)),
                Err(Invalid) => None,
                Err(Incomplete) => {
                    src.at = base;
                    break;
                }
                Err(Composition) => return Err(composition_refusal("emacs-mule")),
            };
            let Some((id, ch)) = decoded else {
                src.at = base + 1;
                out.push(CodingToken::Byte(first as u8));
                continue;
            };
            if id == ascii {
                runs.end(out.len());
            } else {
                runs.record(out.len(), id);
            }
            out.push(CodingToken::decoded(ch));
        }
        let runs = runs.finish(out.len());
        out.extend_from_slice(&tokens[src.at..]);
        Ok((out, runs))
    }

    /// coding.c `encode_coding_emacs_mule` over line-converted TOKENS.
    pub(super) fn coding_encode_emacs_mule(&mut self, attrs: Value, tokens: &[CodingToken]) -> std::result::Result<Vec<u8>, Fault> {
        let list = self.vm.charsets.mule_list.clone();
        let default = self.vector_get(attrs, Value::expect_fixnum(11))?.integer_value().unwrap_or(32) as u32;
        let mut out = Vec::with_capacity(tokens.len());
        for &token in tokens {
            let c = match token {
                CodingToken::Byte(b) => { out.push(b); continue }
                CodingToken::Character(c) => c,
            };
            let (id, code) = match self.charset_in_list(&list, c)? {
                Some(id) => (id, c),
                None if default < 128 => { out.push(default as u8); continue }
                None => match self.charset_in_list(&list, default)? {
                    Some(id) => (id, default),
                    None => { out.push(b'?'); continue }
                },
            };
            let code = self.charset_encode(self.vm.charsets.ids[id], code)?.unwrap_or(0);
            let record = self.charset_record_of(id);
            let (mule_id, dimension) = (record.mule_id, record.dimension);
            // EMACS_MULE_LEADING_CODES.
            match mule_id {
                ..0xA0 => out.push(mule_id as u8),
                0xA0..0xE0 => out.extend([0x9A, mule_id as u8]),
                0xE0..0xF0 => out.extend([0x9B, mule_id as u8]),
                0xF0..0xF5 => out.extend([0x9C, mule_id as u8]),
                _ => out.extend([0x9D, mule_id as u8]),
            }
            if dimension == 1 { out.push((code | 0x80) as u8); }
            else { let code = code | 0x8080; out.extend([(code >> 8) as u8, code as u8]); }
        }
        Ok(out)
    }

    /// coding.c `encode_coding_sjis` (SJIS) or `encode_coding_big5` over
    /// line-converted TOKENS; the charset list is (ROMAN KANA KANJI
    /// [KANJI2]) or (ROMAN BIG5).
    pub(super) fn coding_encode_double(&mut self, attrs: Value, tokens: &[CodingToken], sjis: bool) -> std::result::Result<Vec<u8>, Fault> {
        let list = self.coding_charset_ids(attrs)?;
        let ascii_compatible = self.vector_get(attrs, Value::expect_fixnum(5))? != Value::NIL;
        let default = self.vector_get(attrs, Value::expect_fixnum(11))?.integer_value().unwrap_or(32) as u32;
        let mut out = Vec::with_capacity(tokens.len());
        for &token in tokens {
            let c = match token {
                CodingToken::Byte(b) if b < 128 && ascii_compatible => { out.push(b); continue }
                CodingToken::Byte(b) if b >= 128 => { out.push(b); continue }
                CodingToken::Byte(b) => u32::from(b),
                CodingToken::Character(c) => c,
            };
            let (id, c) = match self.charset_in_list(&list, c)? {
                Some(id) => (id, c),
                None => match self.charset_in_list(&list, default)? {
                    Some(id) => (id, default),
                    None => { out.push(b'?'); continue }
                },
            };
            let code = self.charset_encode(self.vm.charsets.ids[id], c)?.unwrap_or(0);
            if sjis && Some(&id) == list.get(2) {
                out.extend(jis_to_sjis(code, false));
            } else if sjis && Some(&id) == list.get(1) {
                out.push((code | 0x80) as u8);
            } else if sjis && Some(&id) == list.get(3) {
                let c1 = code >> 8;
                if c1 == 0x21 || (0x23..=0x25).contains(&c1) || c1 == 0x28 || (0x2C..=0x2F).contains(&c1) || c1 >= 0x6E {
                    out.extend(jis_to_sjis(code, true));
                } else {
                    out.push((code & 0x7F) as u8);
                }
            } else if !sjis && Some(&id) == list.get(1) {
                out.extend([(code >> 8) as u8, code as u8]);
            } else {
                out.push((code & 0x7F) as u8);
            }
        }
        Ok(out)
    }
}

/// coding.h `JIS_TO_SJIS`, or `JIS_TO_SJIS2` for JIS X 0213 plane 2.
fn jis_to_sjis(code: u32, plane2: bool) -> [u8; 2] {
    let (j1, j2) = (code >> 8, code & 0xFF);
    let (s1, s2) = if j1 & 1 != 0 {
        let s1 = if !plane2 { j1 / 2 + if j1 < 0x5F { 0x71 } else { 0xB1 } }
            else if j1 <= 0x25 { 0xF0 + (j1 - 0x21) / 2 }
            else if j1 <= 0x2F { 0xF3 + (j1 - 0x2D) / 2 }
            else { 0xF5 + (j1 - 0x6F) / 2 };
        (s1, j2 + if j2 >= 0x60 { 0x20 } else { 0x1F })
    } else {
        let s1 = if !plane2 { j1 / 2 + if j1 < 0x5F { 0x70 } else { 0xB0 } }
            else { match j1 { 0x28 => 0xF0, 0x24 => 0xF1, 0x2C => 0xF2, 0x2E => 0xF3, _ => 0xF4 + (j1.wrapping_sub(0x6E)) / 2 } };
        (s1, j2 + 0x7E)
    };
    [s1 as u8, s2 as u8]
}
