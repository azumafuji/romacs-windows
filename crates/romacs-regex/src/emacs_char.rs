//! The Emacs internal character representation the matcher reads.
//!
//! `string_char` decodes a raw-byte lead leniently, as the matcher needs.
//!
//! GNU reference: `src/character.h`, `src/character.c`.

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maximum valid Emacs character code (0x3FFFFF).
pub const MAX_CHAR: u32 = 0x3F_FFFF;

/// Maximum 1-byte (ASCII) Emacs character code (0x7F).
pub const MAX_1_BYTE_CHAR: u32 = 0x7F;

/// Maximum 2-byte Emacs character code (0x7FF).
pub const MAX_2_BYTE_CHAR: u32 = 0x7FF;

/// Maximum 3-byte Emacs character code (0xFFFF).
pub const MAX_3_BYTE_CHAR: u32 = 0xFFFF;

/// Maximum 4-byte Emacs character code (0x1FFFFF).
pub const MAX_4_BYTE_CHAR: u32 = 0x1F_FFFF;

/// Maximum 5-byte encoded character (0x3FFF7F).
/// Characters above this (0x3FFF80..0x3FFFFF) are raw-byte ("eight-bit") characters.
pub const MAX_5_BYTE_CHAR: u32 = 0x3F_FF7F;

/// Maximum bytes needed to encode any Emacs character in multibyte form.
pub const MAX_MULTIBYTE_LENGTH: usize = 5;

/// Maximum leading byte of a multibyte Emacs character form (0xF8).
/// Note: this must be updated if `MAX_CHAR` is ever increased.
pub const MAX_MULTIBYTE_LEADING_CODE: u8 = 0xF8;

/// A validated Emacs character code in the 22-bit range `0..=MAX_CHAR`.
///
/// Issue #131: the historical bug class was treating an Emacs character code as
/// a Rust [`char`] (e.g. `char::from_u32(code)`) or packing it into a Rust
/// `String`. That silently succeeds for codes in the in-Unicode Private-Use
/// area — colliding a real nerd-font glyph with an eight-bit raw byte — and
/// fails outright for eight-bit (`0x3FFF80..`) and non-Unicode (`>0x10FFFF`)
/// codes, which are NOT Unicode scalar values.
///
/// `EmacsChar` makes that mistake un-writable: it is a distinct type from both
/// `char` and a bare `u32`, and the only conversions to/from a Rust `char` or a
/// raw byte are the explicit, correct ones below. The canonical serialisation
/// is the internal multibyte byte form via [`char_string`] (GNU
/// `CHAR_STRING`), never an in-Unicode sentinel.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct EmacsChar(u32);

impl EmacsChar {
    /// Largest valid code (`MAX_CHAR`, 22-bit).
    pub const MAX: u32 = MAX_CHAR;

    /// Wrap a code, returning `None` if it exceeds `MAX_CHAR`.
    #[inline]
    pub fn from_code(code: u32) -> Option<Self> {
        (code <= MAX_CHAR).then_some(Self(code))
    }

    /// Wrap a code without range checking (debug-asserts validity).
    #[inline]
    pub fn from_code_unchecked(code: u32) -> Self {
        debug_assert!(code <= MAX_CHAR, "EmacsChar out of range: {code:#x}");
        Self(code)
    }



    /// A Rust scalar value as an Emacs character (always in range).
    #[inline]
    pub fn from_char(c: char) -> Self {
        Self(c as u32)
    }

    /// The raw 22-bit code.
    #[inline]
    pub fn code(self) -> u32 {
        self.0
    }




    /// As a Rust `char`, or `None` for eight-bit/non-Unicode codes.
    #[inline]
    pub fn as_rust_char(self) -> Option<char> {
        char::from_u32(self.0)
    }


}

/// Start of the raw-byte character range.
pub const BYTE8_OFFSET: u32 = 0x3F_FF00;

// ---------------------------------------------------------------------------
// Raw-byte predicates and converters
// ---------------------------------------------------------------------------

/// Return `true` if `c` is a raw-byte ("eight-bit") character,
/// i.e. in the range 0x3FFF00..0x3FFFFF.
#[inline]
pub fn char_byte8_p(c: u32) -> bool {
    c > MAX_5_BYTE_CHAR
}

/// Strict conversion of a raw byte to its eight-bit Emacs character code.
///
/// Always returns `byte + 0x3FFF00`, even for ASCII bytes 0x00..0x7F (the
/// result is then in the eight-bit range, *not* an ASCII char). This mirrors
/// GNU `BYTE8_TO_CHAR` exactly.
///
/// For "make this byte a character, treating ASCII as ASCII", use
/// [`unibyte_to_char`] instead.
#[inline]
pub fn byte8_to_char(byte: u8) -> u32 {
    u32::from(byte) + BYTE8_OFFSET
}

/// Convert a unibyte byte (0x00..0xFF) to its multibyte character code.
///
/// For ASCII bytes (0x00..0x7F) the result is the byte itself; for high
/// bytes (0x80..0xFF) the result is the corresponding eight-bit raw-byte
/// character (`byte + 0x3FFF00`). This mirrors GNU `UNIBYTE_TO_CHAR`.
#[inline]
pub fn unibyte_to_char(byte: u8) -> u32 {
    if byte < 0x80 {
        u32::from(byte)
    } else {
        byte8_to_char(byte)
    }
}

/// If `c` is not ASCII, make it multibyte. Assumes `c < 256`.
///
/// Mirrors GNU `make_char_multibyte` (`character.h`). This is identical to
/// [`unibyte_to_char`] but documents the intent (turning a unibyte char
/// stored in a multibyte buffer into its raw-byte representation).
#[inline]
pub fn make_char_multibyte(c: i32) -> u32 {
    debug_assert!((0..0x100).contains(&c));
    unibyte_to_char(c as u8)
}

/// Convert a raw-byte character code back to its byte value.
///
/// The caller must ensure `c` is a raw-byte character (i.e. `char_byte8_p(c)`
/// is true). For ASCII-range characters this also works (returns low byte).
/// In debug builds, asserts that `c` is either ASCII or a byte8 character to
/// catch silent low-byte truncation of unrelated multibyte characters.
#[inline]
pub fn char_to_byte8(c: u32) -> u8 {
    if char_byte8_p(c) {
        (c - BYTE8_OFFSET) as u8
    } else {
        debug_assert!(
            c < 0x80,
            "char_to_byte8 called on non-byte8 non-ASCII char {:#x}",
            c
        );
        c as u8
    }
}

/// Return the leading code of the multibyte form of `c`.
///
/// Mirrors GNU `CHAR_LEADING_CODE`.
#[inline]
pub fn char_leading_code(c: u32) -> u8 {
    if c <= MAX_1_BYTE_CHAR {
        c as u8
    } else if c <= MAX_2_BYTE_CHAR {
        0xC0 | (c >> 6) as u8
    } else if c <= MAX_3_BYTE_CHAR {
        0xE0 | (c >> 12) as u8
    } else if c <= MAX_4_BYTE_CHAR {
        0xF0 | (c >> 18) as u8
    } else if c <= MAX_5_BYTE_CHAR {
        0xF8
    } else {
        // Raw byte: overlong 2-byte lead (0xC0 or 0xC1).
        0xC0 | ((c >> 6) & 0x01) as u8
    }
}

/// Encode character `c` into `buf` and return the number of bytes written.
///
/// `buf` must be at least [`MAX_MULTIBYTE_LENGTH`] bytes long.
/// This mirrors GNU `char_string` (character.c:101) for the text a pattern
/// holds, which never carries keyboard modifier bits.  `c` must be in
/// `0..=MAX_CHAR`; out-of-range values panic in debug builds.
pub fn char_string(c: u32, buf: &mut [u8]) -> usize {
    debug_assert!(c <= MAX_CHAR, "char_string: invalid character 0x{:X}", c);
    if c < 0x80 {
        // ASCII
        buf[0] = c as u8;
        1
    } else if c < 0x800 {
        // 2-byte standard UTF-8
        buf[0] = 0xC0 | (c >> 6) as u8;
        buf[1] = 0x80 | (c & 0x3F) as u8;
        2
    } else if c < 0x1_0000 {
        // 3-byte
        buf[0] = 0xE0 | (c >> 12) as u8;
        buf[1] = 0x80 | ((c >> 6) & 0x3F) as u8;
        buf[2] = 0x80 | (c & 0x3F) as u8;
        3
    } else if c < 0x20_0000 {
        // 4-byte
        buf[0] = 0xF0 | (c >> 18) as u8;
        buf[1] = 0x80 | ((c >> 12) & 0x3F) as u8;
        buf[2] = 0x80 | ((c >> 6) & 0x3F) as u8;
        buf[3] = 0x80 | (c & 0x3F) as u8;
        4
    } else if c <= MAX_5_BYTE_CHAR {
        // 5-byte (extended Emacs range, not raw byte)
        buf[0] = 0xF8;
        buf[1] = 0x80 | ((c >> 18) & 0x3F) as u8;
        buf[2] = 0x80 | ((c >> 12) & 0x3F) as u8;
        buf[3] = 0x80 | ((c >> 6) & 0x3F) as u8;
        buf[4] = 0x80 | (c & 0x3F) as u8;
        5
    } else {
        // Raw byte (0x3FFF80..0x3FFFFF) → overlong 2-byte.
        // Raw bytes 0x80..0xFF are encoded as if they were 0x00..0x7F in
        // overlong form:  byte 0x80 → [C0,80], byte 0xBF → [C0,BF],
        //                 byte 0xC0 → [C1,80], byte 0xFF → [C1,BF].
        let val = char_to_byte8(c).wrapping_sub(0x80);
        buf[0] = 0xC0 | (val >> 6);
        buf[1] = 0x80 | (val & 0x3F);
        2
    }
}

/// Return `true` if `lead` is the start of a raw-byte overlong sequence.
///
/// Raw bytes are encoded as `[0xC0, 0x80..0xBF]` or `[0xC1, 0x80..0xBF]`,
/// which are the overlong representations of U+0000..U+007F and U+0040..U+007F
/// respectively. In Emacs encoding these represent raw bytes 0x80..0xFF.
#[inline]
pub fn is_raw_byte_lead(lead: u8) -> bool {
    lead == 0xC0 || lead == 0xC1
}

/// Decode one character from `bytes`, returning `(char_code, bytes_consumed)`.
///
/// This mirrors GNU `STRING_CHAR_AND_LENGTH`. The input must be a valid Emacs
/// multibyte sequence (no bounds checking on continuation bytes beyond what the
/// lead byte promises).
pub fn string_char(bytes: &[u8]) -> (u32, usize) {
    debug_assert!(!bytes.is_empty());
    let b0 = bytes[0];

    if b0 < 0x80 {
        // ASCII
        (u32::from(b0), 1)
    } else if is_raw_byte_lead(b0) && bytes.len() >= 2 && (bytes[1] & 0xC0) == 0x80 {
        // Raw-byte overlong: 2 bytes → eight-bit character.
        let raw = ((b0 & 0x01) << 6) | (bytes[1] & 0x3F);
        (byte8_to_char(raw | 0x80), 2)
    } else if b0 < 0xE0 && bytes.len() >= 2 && (bytes[1] & 0xC0) == 0x80 {
        // 2-byte standard UTF-8
        let c = ((u32::from(b0) & 0x1F) << 6) | (u32::from(bytes[1]) & 0x3F);
        (c, 2)
    } else if b0 < 0xF0
        && bytes.len() >= 3
        && (bytes[1] & 0xC0) == 0x80
        && (bytes[2] & 0xC0) == 0x80
    {
        // 3-byte
        let c =
            ((u32::from(b0) & 0x0F) << 12) | ((u32::from(bytes[1]) & 0x3F) << 6) | (u32::from(bytes[2]) & 0x3F);
        (c, 3)
    } else if b0 < 0xF8
        && bytes.len() >= 4
        && (bytes[1] & 0xC0) == 0x80
        && (bytes[2] & 0xC0) == 0x80
        && (bytes[3] & 0xC0) == 0x80
    {
        // 4-byte
        let c = ((u32::from(b0) & 0x07) << 18)
            | ((u32::from(bytes[1]) & 0x3F) << 12)
            | ((u32::from(bytes[2]) & 0x3F) << 6)
            | (u32::from(bytes[3]) & 0x3F);
        (c, 4)
    } else if b0 == 0xF8
        && bytes.len() >= 5
        && (bytes[1] & 0xC0) == 0x80
        && (bytes[2] & 0xC0) == 0x80
        && (bytes[3] & 0xC0) == 0x80
        && (bytes[4] & 0xC0) == 0x80
    {
        // 5-byte (F8 lead, Emacs extension)
        let c = ((u32::from(bytes[1]) & 0x3F) << 18)
            | ((u32::from(bytes[2]) & 0x3F) << 12)
            | ((u32::from(bytes[3]) & 0x3F) << 6)
            | (u32::from(bytes[4]) & 0x3F);
        (c, 5)
    } else {
        // Invalid or truncated sequence — treat lead byte as raw byte
        (byte8_to_char(b0), 1)
    }
}
