//! coding.c's charset-switching codecs over the coding owner's tokens
//! (prim/leaf/coding.rs): ISO-2022 (`decode_coding_iso_2022`,
//! `encode_coding_iso_2022`), emacs-mule (`decode_coding_emacs_mule`,
//! `encode_coding_emacs_mule`), and the SJIS and Big5 encoders. Line ends
//! are converted around them by the owner, as GNU's `decode_eol` and
//! `consume_chars` do. Composition sequences signal (ledger/divergences
//! VM2-CODING-COMPOSITION).
use super::{Fault, Leaf, Value};
use super::coding::{CodingToken, Decoded, Runs};

mod encode;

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
const ESC: u8 = 0x1B;

fn composition_refusal(what: &str) -> Fault {
    Fault::Error(format!("Romacs VM {what} composition sequences are not implemented"))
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

/// GNU's `ONE_MORE_BYTE` uses negative numbers for multibyte source
/// characters. No such character is a valid continuation or escape byte.
struct Source<'a> {
    tokens: &'a [CodingToken],
    at: usize,
}

impl Source<'_> {
    fn read(&mut self) -> Sequence<u8> {
        let token = *self.tokens.get(self.at).ok_or(Incomplete)?;
        self.at += 1;
        match token {
            CodingToken::Byte(byte) => Ok(byte),
            CodingToken::Character(_) => Err(Invalid),
        }
    }

    fn read_iso_payload(&mut self, first: u8, dimension: u8) -> Sequence<u32> {
        let mut continuation = || {
            let byte = self.read()?;
            if byte < 0x20 || (0x80..0xA0).contains(&byte) || (first & 0x80) != (byte & 0x80) {
                return Err(Invalid);
            }
            Ok(u32::from(byte))
        };
        let lead = u32::from(first);
        let code = if dimension <= 1 {
            lead
        } else {
            let second = continuation()?;
            if dimension == 2 {
                (lead << 8) | second
            } else {
                // GNU validates the third byte but repeats the second in its place.
                continuation()?;
                (lead << 16) | (second << 8) | second
            }
        };
        Ok(code & 0x7F_7F_7F)
    }

    /// `emacs_mule_char`, with an explicit charset byte in the private forms.
    fn mule_code(
        &mut self,
        first: u8,
        ascii: usize,
        eight_bit: usize,
        bytes: &[u8; 256],
        charsets: &[Option<usize>; 256],
    ) -> Sequence<(usize, u32)> {
        if first < 0x80 {
            return Ok((ascii, u32::from(first)));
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
        let (lead, width) = match bytes[usize::from(first)] {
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
            _ => return Ok((eight_bit, u32::from(first))),
        };
        let id = charsets[usize::from(lead)].ok_or(Invalid)?;
        let mut code = 0;
        for _ in 0..width {
            let byte = self.read()?;
            if byte < 0xA0 {
                return Err(Invalid);
            }
            code = (code << 8) | u32::from(byte & 0x7F);
        }
        Ok((id, code))
    }
}

/// A rejected designation also invalidates the next ASCII designation,
/// even though that designation takes effect.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Designation {
    Empty,
    Rejected,
    Charset(usize),
}

impl Designation {
    fn id(self) -> Option<usize> {
        if let Self::Charset(id) = self { Some(id) } else { None }
    }
}

/// The invocation and designation state of `coding_system.spec.iso_2022`.
struct IsoState {
    flags: i64,
    initial: [Designation; 4],
    designation: [Designation; 4],
    invocation: [Option<usize>; 2],
    single_shifting: bool,
    /// `CODING_ISO_REQUEST` gives the register each charset id requests, 255 for none.
    safe: Vec<u8>,
}

impl IsoState {
    /// `CODING_ISO_INVOKED_CHARSET`.
    fn invoked(&self, plane: usize) -> Option<usize> {
        self.designation[self.invocation[plane]?].id()
    }
    fn request(&self, id: usize) -> Option<usize> {
        self.safe.get(id).copied().filter(|&r| r < 4).map(usize::from)
    }

    fn lock_shift(&mut self, reg: usize) -> Sequence<()> {
        // SI can return to G0 even when it has no designation.
        if self.flags & LOCKING_SHIFT == 0 || (reg != 0 && self.designation[reg].id().is_none()) {
            return Err(Invalid);
        }
        self.invocation[0] = Some(reg);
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
    ascii: usize,
    src: Source<'a>,
    segment: Segment,
    out: Vec<CodingToken>,
    runs: Runs,
}

impl IsoDecoder<'_> {
    fn pass_through(&mut self, c: u8) -> Sequence<bool> {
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
        self.out.push(CodingToken::Byte(c));
        Ok(true)
    }

    fn start_segment(&mut self) -> Sequence<()> {
        match self.src.read()? {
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
                self.out.extend([dim, high, low].map(CodingToken::Byte));
                let length = usize::from(high - 128) * 128 + usize::from(low - 128);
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
    fn designate(&mut self, first: u8, charsets: &crate::charset::Registry) -> Sequence<()> {
        if self.iso.flags & DESIGNATION == 0 {
            return Err(Invalid);
        }
        let (dim, lead) = if first == b'$' {
            (2, self.src.read()?)
        } else {
            (1, first)
        };
        let (reg, chars96, last) = match lead {
            0x40..=0x42 if dim == 2 => (0, false, Ok(lead)),
            0x28..=0x2B => (usize::from(lead - 0x28), false, self.src.read()),
            0x2C..=0x2F => (usize::from(lead - 0x2C), true, self.src.read()),
            _ => return Err(Invalid),
        };
        let last = last.inspect_err(|error| {
            if matches!(error, Invalid) { self.iso.designation[reg] = Designation::Rejected; }
        })?;
        let key = (dim, chars96, i64::from(last));
        let found = (0x30..128).contains(&last)
            .then(|| charsets.iso.iter().find(|(k, _)| *k == key).map(|(_, id)| *id))
            .flatten()
            .filter(|&id| self.iso.request(id).is_some());
        let Some(mut id) = found else {
            self.iso.designation[reg] = Designation::Rejected;
            return Err(Invalid);
        };
        if Some(id) == charsets.jis_roman && self.iso.flags & USE_ROMAN != 0 {
            id = self.ascii;
        } else if Some(id) == charsets.jis_1978 && self.iso.flags & USE_OLDJIS != 0 {
            id = charsets.jis_0208.unwrap_or(id);
        }
        let previous = self.iso.designation[reg];
        self.iso.designation[reg] = Designation::Charset(id);
        if previous == Designation::Rejected && id == self.ascii {
            return Err(Invalid);
        }
        Ok(())
    }

    fn single_shift(&mut self, reg: usize) -> Sequence<(usize, u8)> {
        let id = self.iso.designation[reg].id().ok_or(Invalid)?;
        if self.iso.flags & SINGLE_SHIFT == 0 {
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
        match self.src.read()? {
            b']' => Ok(()),
            b'0'..=b'2' if self.src.read()? == b']' => Ok(()),
            _ => Err(Invalid),
        }
    }

    /// An escape consumes a control sequence or starts one shifted character.
    fn escape(&mut self, first: u8, charsets: &crate::charset::Registry) -> Sequence<Option<(usize, u8)>> {
        let flags = self.iso.flags;
        let mut c = match first {
            0x19 if flags & SEVEN_BITS == 0 => return Err(Invalid),
            0x19 | 0x8E => b'N',
            0x8F => b'O',
            0x9B => b'[',
            _ => self.src.read()?,
        };
        while c == b'&' {
            if !(0x40..=0x7E).contains(&self.src.read()?) || self.src.read()? != ESC {
                return Err(Invalid);
            }
            c = self.src.read()?;
        }
        match c {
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
        let mut initial = [Designation::Empty; 4];
        for (reg, slot) in initial.iter_mut().enumerate() {
            let id = self.vector_get(initial_vector, Value::expect_fixnum(reg))?;
            if let Some(id) = id.index_value().filter(|&id| id < self.vm.charsets.ids.len()) {
                *slot = Designation::Charset(id);
            }
        }
        let safe = self.iso_safe_charsets(attrs, flags)?;
        Ok(IsoState {
            flags,
            initial,
            designation: initial,
            invocation: [Some(0), (flags & SEVEN_BITS == 0).then_some(1)],
            single_shifting: false,
            safe,
        })
    }

    /// coding.c `decode_coding_iso_2022` over EOL-decoded TOKENS.
    pub(super) fn coding_decode_iso_2022(&mut self, attrs: Value, tokens: &[CodingToken]) -> std::result::Result<Decoded, Fault> {
        let mut decoder = IsoDecoder {
            iso: self.iso_state(attrs)?,
            ascii: self.named_charset_id("ascii")?,
            src: Source { tokens, at: 0 },
            segment: Segment::Text,
            out: Vec::with_capacity(tokens.len()),
            runs: Runs::default(),
        };
        while decoder.src.at < tokens.len() {
            let base = decoder.src.at;
            let step = decoder.src.read().and_then(|first| self.iso_code(&mut decoder, first));
            match step {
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
                    decoder.iso.invocation[0] = Some(0);
                    decoder.iso.designation[0] = Designation::Charset(decoder.ascii);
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
    fn iso_code(&self, decoder: &mut IsoDecoder<'_>, first: u8) -> Sequence<Option<(usize, u32)>> {
        if decoder.pass_through(first)? {
            return Ok(None);
        }
        let iso = &mut decoder.iso;
        let (id0, id1) = (iso.invoked(0), iso.invoked(1));
        let (id, c) = match first {
            0x20 | 0x7F if id0.is_none_or(|id| !self.charset_chars96(id)) => (decoder.ascii, first),
            0x20..=0x7F => (id0.unwrap_or(decoder.ascii), first),
            0xA0..=0xFF => {
                let id = id1.ok_or(Invalid)?;
                if matches!(first, 0xA0 | 0xFF)
                    && (!self.charset_chars96(id) || iso.flags & SEVEN_BITS != 0)
                {
                    return Err(Invalid);
                }
                (id, first)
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
        // ISO runs start even if a later byte is invalid or missing.
        if id != decoder.ascii {
            decoder.runs.record(decoder.out.len(), id);
        }
        let code = decoder.src.read_iso_payload(c, self.charset_record_of(id).codes.dimension)?;
        Ok(Some((id, code)))
    }

    /// coding.c `decode_coding_emacs_mule` over EOL-decoded TOKENS.
    pub(super) fn coding_decode_emacs_mule(&mut self, tokens: &[CodingToken]) -> std::result::Result<Decoded, Fault> {
        let ascii = self.named_charset_id("ascii")?;
        let eight_bit = self.named_charset_id("eight-bit")?;
        let bytes = self.emacs_mule_bytes();
        let mut charsets = [None; 256];
        for &(mule_id, id, _) in &self.vm.charsets.mule {
            charsets[usize::from(mule_id)] = Some(id);
        }
        let mut src = Source { tokens, at: 0 };
        let mut out = Vec::with_capacity(tokens.len());
        let mut runs = Runs::default();
        while src.at < tokens.len() {
            let base = src.at;
            src.at += 1;
            let CodingToken::Byte(first) = tokens[base] else {
                out.push(tokens[base]);
                continue;
            };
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
                out.push(CodingToken::Byte(first));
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
}

#[cfg(test)]
mod tests {
    use super::{DESIGNATION, Designation, Incomplete, Invalid, IsoDecoder, IsoState, Runs, Segment, Source};
    use super::CodingToken::{Byte, Character};

    #[test]
    fn iso_payload_checks_plane_and_consumes_but_does_not_use_the_third_byte() {
        let tokens = [Byte(0xBE), Byte(0xCB), Byte(0xE2), Character(0x100), Byte(0x22)];
        let mut source = Source { tokens: &tokens, at: 0 };
        assert!(matches!(source.read_iso_payload(0xA1, 3), Ok(0x21_3E_3E)));
        assert_eq!(source.at, 2);
        assert!(matches!(source.read_iso_payload(0x21, 2), Err(Invalid)));
        assert!(matches!(source.read_iso_payload(0x21, 2), Err(Invalid)));
        assert!(matches!(source.read_iso_payload(0x21, 3), Err(Incomplete)));
    }

    #[test]
    fn redefining_a_mule_lead_keeps_the_old_lead_decodable() {
        let mut vm = crate::Vm::new();
        for (lead, offset) in [(129, 300), (130, 400)] {
            let form = format!("(define-charset-internal 'probe-mule nil [33 126 0 0 0 0 0 0]
                                 nil nil nil nil {lead} nil nil nil {offset} nil nil nil nil nil)");
            vm.eval_source(&form).unwrap();
        }
        let mut leaf = super::Leaf::new(&mut vm);
        let tokens = [129, 161, 130, 161].map(Byte);
        let result = leaf.coding_decode_emacs_mule(&tokens);
        assert!(matches!(result, Ok((codes, _)) if matches!(codes.as_slice(), [Character(400), Character(400)])));
    }

    #[test]
    fn rejected_designation_is_remembered_until_ascii_is_installed() {
        let mut charsets = crate::charset::Registry::default();
        charsets.publish_iso((1, false, 66), 0);
        let tokens = [Character(0x100), Byte(b'B'), Byte(b'B')];
        let mut decoder = IsoDecoder {
            iso: IsoState {
                flags: DESIGNATION,
                initial: [Designation::Empty; 4],
                designation: [Designation::Empty; 4],
                invocation: [Some(0), Some(1)],
                single_shifting: false,
                safe: vec![0],
            },
            ascii: 0,
            src: Source { tokens: &tokens, at: 0 },
            segment: Segment::Text,
            out: Vec::new(),
            runs: Runs::default(),
        };
        assert!(matches!(decoder.designate(b')', &charsets), Err(Invalid)));
        assert!(matches!(decoder.iso.designation[1], Designation::Rejected));
        assert!(matches!(decoder.designate(b')', &charsets), Err(Invalid)));
        assert_eq!(decoder.iso.invoked(1), Some(0));
        assert!(decoder.designate(b')', &charsets).is_ok());
        assert!(matches!(decoder.designate(b')', &charsets), Err(Incomplete)));
        assert_eq!(decoder.iso.invoked(1), Some(0));
    }
}
