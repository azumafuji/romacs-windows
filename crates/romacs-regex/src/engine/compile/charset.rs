//! Bracket expressions (`[...]`) compiled to `charset` / `charset_not`.
//!
//! GNU: `regex_compile`'s `case '['` and the range-table work area
//! (`SETUP_ASCII_RANGE`, `SETUP_MULTIBYTE_RANGE`) in regex-emacs.c.  Romacs
//! keeps the multibyte ranges and class bits in side tables keyed by the
//! charset's opcode position instead of inline.

use crate::emacs_char;
use crate::engine::class::{
    PosixCharClassKind, class_bits_widen_ascii_bitmap, parse_posix_char_class,
    regex_char_to_unibyte,
};
use crate::engine::compile::RegexCompileError;
use crate::engine::opcode::{CHARSET_ASCII_CLASSES, RegexOp};
use crate::engine::pattern::CompiledPattern;
use crate::engine::translate::CaseTranslation;

/// Compile a bracket expression `[...]` into charset bytecode.
pub(super) fn compile_charset(
    pattern: &[u8],
    pos: &mut usize,
    buf: &mut CompiledPattern,
) -> Result<(), RegexCompileError> {
    let op = if pattern.get(*pos) == Some(&b'^') {
        *pos += 1;
        RegexOp::CharsetNot
    } else {
        RegexOp::Charset
    };
    let mut set = Charset {
        bitmap: [0; 32],
        ranges: Vec::new(),
        classes: 0,
        multibyte: buf.multibyte(),
        translate: buf.translate.as_ref(),
    };
    set.parse(pattern, pos)?;
    let pc = buf.buffer.len();
    buf.buffer.extend_from_slice(&[op as u8, 32]);
    buf.buffer.extend_from_slice(&set.bitmap);
    if !set.ranges.is_empty() {
        buf.multibyte_charsets.insert(pc, set.ranges);
    }
    let bits = set.classes;
    if bits != 0 {
        buf.note_classes(bits);
        buf.charset_class_bits.insert(pc, bits);
    }
    Ok(())
}

struct Charset<'a> {
    bitmap: [u8; 32],
    ranges: Vec<(u32, u32)>,
    classes: u32,
    multibyte: bool,
    translate: Option<&'a CaseTranslation>,
}

impl Charset<'_> {
    fn parse(&mut self, pattern: &[u8], pos: &mut usize) -> Result<(), RegexCompileError> {
        let start = *pos;
        let mut pending = None;
        while *pos < pattern.len() {
            if let Some((class, len)) = parse_posix_char_class(&pattern[*pos..])? {
                self.flush(pending.take());
                self.add_class(class);
                *pos += len;
                continue;
            }
            // Backslash is ordinary inside a bracket expression. A closing
            // bracket is literal only as the first member (after any ^).
            if pattern[*pos] == b']' && *pos != start {
                *pos += 1;
                self.flush(pending);
                return Ok(());
            }
            let ch = self.read(pattern, pos);
            if ch == u32::from(b'-')
                && pattern.get(*pos) != Some(&b']')
                && let Some(lo) = pending.take()
            {
                if *pos == pattern.len() {
                    return Err(RegexCompileError::new(
                        "Premature end of regular expression",
                    ));
                }
                let hi = self.read(pattern, pos);
                self.add_range(lo, hi);
            } else {
                self.flush(pending.replace(ch));
            }
        }
        Err(RegexCompileError::new("Unmatched [ or [^"))
    }

    fn read(&self, pattern: &[u8], pos: &mut usize) -> u32 {
        let (ch, len) = if self.multibyte {
            emacs_char::string_char(&pattern[*pos..])
        } else {
            (u32::from(pattern[*pos]), 1)
        };
        *pos += len;
        ch
    }

    fn flush(&mut self, pending: Option<u32>) {
        if let Some(ch) = pending {
            self.add_range(ch, ch);
        }
    }

    fn set(&mut self, byte: u8) {
        self.bitmap[usize::from(byte / 8)] |= 1 << (byte % 8);
    }

    fn translated_byte(&mut self, byte: u8) {
        self.set(
            self.translate
                .map_or(byte, |table| table.translate_byte(byte)),
        );
    }

    fn add_range(&mut self, mut lo: u32, hi: u32) {
        if lo > hi || (emacs_char::char_byte8_p(hi) && lo >= 0x80 && !emacs_char::char_byte8_p(lo))
        {
            return;
        }
        if lo < 0x80 {
            let last = hi.min(0x7F);
            for ch in lo..=last {
                self.translated_byte(emacs_char::char_to_byte8(ch));
            }
            lo = if emacs_char::char_byte8_p(hi) {
                emacs_char::unibyte_to_char(0x80)
            } else {
                last + 1
            };
        }
        if lo > hi {
            return;
        }
        if emacs_char::char_byte8_p(lo) {
            for byte in emacs_char::char_to_byte8(lo)..=emacs_char::char_to_byte8(hi) {
                self.set(byte);
            }
        } else if self.multibyte {
            self.add_multibyte_range(lo, hi);
        } else if let (Ok(first), Ok(last)) = (u8::try_from(lo), u8::try_from(hi)) {
            // The ASCII part was consumed above. Unibyte high bytes
            // denote raw byte8 characters, never case-folded letters.
            for byte in first..=last {
                self.set(byte);
            }
        }
    }

    // GNU SETUP_MULTIBYTE_RANGE includes the original range and its
    // case-canonical image. A byte translation belongs in the bitmap.
    fn add_multibyte_range(&mut self, lo: u32, hi: u32) {
        self.ranges.push((lo, hi));
        let Some(table) = self.translate else { return };
        for code in lo..=hi {
            let translated = table.translate(code);
            if let Some(byte) = regex_char_to_unibyte(translated) {
                self.set(byte);
            }
            if !(lo..=hi).contains(&translated) {
                push_or_merge_multibyte_range(&mut self.ranges, translated);
            }
        }
    }

    // GNU sets both raw and translated bitmap bits, for ASCII only.
    // Other codes are tested against the class bits at match time.
    fn add_class(&mut self, class: PosixCharClassKind) {
        use PosixCharClassKind as Class;
        self.classes |= class as u32;
        let add = |b| {
            self.set(b);
            if self.translate.is_some() {
                self.translated_byte(b);
            }
        };
        let letters = (b'A'..=b'Z').chain(b'a'..=b'z');
        match class {
            Class::Alpha => letters.for_each(add),
            Class::Digit => (b'0'..=b'9').for_each(add),
            Class::Alnum | Class::Word => letters.chain(b'0'..=b'9').for_each(add),
            Class::Blank => [b' ', b'\t'].into_iter().for_each(add),
            Class::Upper => (b'A'..=b'Z').for_each(add),
            Class::Lower => (b'a'..=b'z').for_each(add),
            Class::Punct => (0u8..=127).filter(u8::is_ascii_punctuation).for_each(add),
            Class::Print => (0x20..=0x7E).for_each(add),
            Class::Graph => (0x21..=0x7E).for_each(add),
            // GNU ISCNTRL excludes DEL.
            Class::Cntrl => (0..=0x1F).for_each(add),
            Class::Xdigit => (b'0'..=b'9')
                .chain(b'A'..=b'F')
                .chain(b'a'..=b'f')
                .for_each(add),
            Class::Ascii | Class::Unibyte => (0..=0x7F).for_each(add),
            Class::NonAscii | Class::Multibyte => self.ranges.push((0x80, emacs_char::MAX_CHAR)),
            // A buffer may classify newline as comment-end. Never bake
            // standard whitespace into a table-dependent class.
            Class::Space => {}
        }
    }
}

/// Set [`CHARSET_ASCII_CLASSES`] on every charset whose classes may admit an
/// ASCII character its bitmap lacks.  Runs once the bytecode is final, so
/// the flags follow the class-bit table through every splice and rewrite.
pub(crate) fn flag_ascii_class_charsets(buf: &mut CompiledPattern) {
    let folded = buf.translate.is_some();
    for (&pos, &bits) in &buf.charset_class_bits {
        if class_bits_widen_ascii_bitmap(bits, folded)
            && let Some(header) = buf.buffer.get_mut(pos + 1)
        {
            *header |= CHARSET_ASCII_CLASSES;
        }
    }
}

fn push_or_merge_multibyte_range(ranges: &mut Vec<(u32, u32)>, code: u32) {
    for (lo, hi) in ranges.iter_mut().rev() {
        if code >= lo.saturating_sub(1) && code <= hi.saturating_add(1) {
            if code < *lo {
                *lo = code;
            } else if code > *hi {
                *hi = code;
            }
            return;
        }
    }
    ranges.push((code, code));
}
