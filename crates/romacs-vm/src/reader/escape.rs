//! GNU character and string escapes share a modifier grammar.
use super::{Reader, Result, build};
use crate::lstring::{BYTE8_OFFSET, MAX_5_BYTE_CHAR, MAX_CHAR};

const MODIFIERS: u32 = 0x0fc0_0000;

impl Reader<'_, '_, '_, '_, '_> {
    pub(super) fn escape(&mut self) -> Result<u32> {
        // GNU lread.c:read_char_escape: modifiers accumulate, but Control
        // applies once per prefix after the base has been decoded.
        let mut modifiers = 0;
        let mut controls = 0;
        let mut c = self.next()?;
        let mut base;
        loop {
            let bit = match c {
                65 => 1 << 22,
                115 if self.peek() == Some(45) => 1 << 23,
                72 => 1 << 24,
                83 => 1 << 25,
                77 => 1 << 27,
                67 | 94 => 0,
                _ => {
                    base = self.escape_base(c)?;
                    break;
                }
            };
            if c != 94 && self.next()? != 45 {
                return Err(format!(
                    "Invalid escape char syntax: \\{c} not followed by -"
                ));
            }
            if matches!(c, 67 | 94) {
                controls += 1;
            } else {
                modifiers |= bit;
            }
            c = self.next()?;
            if c != 92 {
                base = c;
                break;
            }
            c = self.next()?;
        }
        modifiers |= base & MODIFIERS;
        base &= !MODIFIERS;
        for _ in 0..controls {
            if (64..=95).contains(&base) || (97..=122).contains(&base) {
                base &= 31;
            } else if base == 63 {
                base = 127;
            } else {
                modifiers |= 1 << 26;
            }
        }
        Ok(base | modifiers)
    }

    fn escape_base(&mut self, c: u32) -> Result<u32> {
        Ok(match c {
            10 => return Err("Invalid escape char syntax: backslash-newline".into()),
            97 => 7,
            98 => 8,
            116 => 9,
            110 => 10,
            118 => 11,
            102 => 12,
            114 => 13,
            101 => 27,
            115 => 32,
            100 => 127,
            48..=55 => {
                let mut n = c - 48;
                for _ in 0..2 {
                    let Some(d) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(8)) else { break };
                    self.next()?;
                    n = n * 8 + d;
                }
                if (128..=255).contains(&n) { n + BYTE8_OFFSET } else { n }
            }
            117 | 85 | 120 => self.hex_escape(c)?,
            78 => self.character_name()?,
            // Unsupported modifier syntax must not silently become a different character.
            67 | 77 | 83 | 72 | 65 | 94 => return Err("unsupported character modifier/name escape".into()),
            _ => c,
        })
    }

    /// lread.c `read_char_escape`'s `\N{NAME}`, NAME read as GNU does
    /// (whitespace runs fold to one space, no non-ASCII). `U+XXXX` is
    /// decoded here; any other NAME is GNU's Lisp `char-from-name` with
    /// IGNORE-CASE, called as a function stream is.
    fn character_name(&mut self) -> Result<u32> {
        if self.next()? != 123 {
            return Err("Expected opening brace after \\N".into());
        }
        let mut name = String::new();
        loop {
            let c = self.next()?;
            if c == 125 { break; }
            let Some(c) = char::from_u32(c).filter(char::is_ascii) else {
                return Err(format!("Invalid character U+{c:04X} in character name"));
            };
            if c.is_ascii_whitespace() {
                if name.ends_with(' ') { continue; }
                name.push(' ');
            } else {
                name.push(c);
            }
            if name.len() >= 200 { return Err("Character name too long".into()); }
        }
        if name.is_empty() { return Err("Empty character name".into()); }
        let code = if let Some(hex) = name.strip_prefix("U+") {
            u32::from_str_radix(hex, 16).ok().filter(|_| !hex.starts_with('+'))
        } else {
            let frame = self.m.leaf(name.as_str(), build::name_call);
            self.call(frame)?
        };
        code.filter(|&code| char::from_u32(code).is_some()).ok_or_else(|| format!("\\N{{{name}}}"))
    }

    fn hex_escape(&mut self, kind: u32) -> Result<u32> {
        let count = match kind {
            117 => 4,
            85 => 8,
            _ => usize::MAX,
        };
        let mut code = 0u32;
        let mut digits = 0;
        for _ in 0..count {
            let Some(digit) = self.peek().and_then(char::from_u32).and_then(|c| c.to_digit(16)) else { break };
            self.next()?;
            code = code.checked_mul(16).and_then(|n| n.checked_add(digit)).ok_or("character escape overflow")?;
            digits += 1;
        }
        if digits == 0 || (kind != 120 && digits != count) {
            return Err("invalid Unicode escape".into());
        }
        if kind == 120 {
            if code > 0x0fff_ffff {
                return Err("Hex character out of range".into());
            }
            if digits < 3 && (128..=255).contains(&code) {
                code += BYTE8_OFFSET;
            }
        } else if code > MAX_CHAR {
            return Err("unsupported non-Unicode character".into());
        }
        Ok(code)
    }
}

/// A character literal exposes byte8 as the byte, with modifiers intact.
pub(super) fn character(code: u32) -> u32 {
    if code & !MODIFIERS > MAX_5_BYTE_CHAR { code - BYTE8_OFFSET } else { code }
}

/// In a string only Shift on ASCII letters, Control-space, and Meta on
/// ASCII can be represented. Meta makes a raw byte, even in a mixed string.
pub(super) fn string(code: u32) -> Result<u32> {
    let mut modifiers = code & MODIFIERS;
    let mut ch = code & !MODIFIERS;
    if modifiers == 1 << 26 && ch == 32 {
        return Ok(0);
    }
    if modifiers & (1 << 25) != 0 && matches!(ch, 65..=90 | 97..=122) {
        ch &= !32;
        modifiers &= !(1 << 25);
    }
    if modifiers & (1 << 27) != 0 && ch < 128 {
        ch |= BYTE8_OFFSET | 128;
        modifiers &= !(1 << 27);
    }
    if modifiers != 0 {
        return Err("Invalid modifier in string".into());
    }
    if ch > MAX_CHAR {
        return Err("Invalid character in string".into());
    }
    Ok(ch)
}
