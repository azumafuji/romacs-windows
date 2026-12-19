//! Decoded string and buffer input. A chunk's byte offset advances only
//! over consumed characters. The reader counts Lisp characters separately.
use crate::coordinates::ByteOffset;
use crate::lstring::{BYTE8_OFFSET, StrView};
use crate::text_access::TextRef;
use crate::Result;

pub(super) type Chars = Vec<(u32, u8)>;

pub(super) struct Chunk {
    pub(super) byte: usize,
    chars: Chars,
    taken: usize,
    pub(super) want: usize,
}

/// The first refill's size and the largest. Small under test, so the suites
/// cross a refill at every character.
pub(super) const CHUNK_FIRST: usize = if cfg!(test) { 1 } else { 32 };
const CHUNK_MAX: usize = if cfg!(test) { 3 } else { 8192 };
/// A string stream's first characters, read one at a time as before chunks:
/// most reads from a string are this short. One under test, so the suites
/// cross from one path to the other.
pub(super) const DIRECT_FIRST: usize = if cfg!(test) { 1 } else { 8 };

impl Chunk {
    pub(super) fn at(byte: usize) -> Self {
        Self { byte, chars: Vec::new(), taken: 0, want: CHUNK_FIRST }
    }

    pub(super) fn next(&mut self) -> Option<u32> {
        let &(c, width) = self.chars.get(self.taken)?;
        self.taken += 1;
        self.byte += usize::from(width);
        Some(c)
    }

    /// Give back the last character, if it is still in the chunk.
    pub(super) fn back(&mut self) -> bool {
        let Some(last) = self.taken.checked_sub(1) else { return false };
        self.taken = last;
        self.byte -= usize::from(self.chars[last].1);
        true
    }

    pub(super) fn run(&mut self, keep: &impl Fn(u32) -> bool, take: &mut impl FnMut(u32)) -> usize {
        let start = self.taken;
        while let Some(&(c, width)) = self.chars.get(self.taken) {
            if !keep(c) { break; }
            self.taken += 1;
            self.byte += usize::from(width);
            take(c);
        }
        self.taken - start
    }

    pub(super) fn codes(&self) -> impl Iterator<Item = u32> {
        self.chars[self.taken..].iter().map(|&(c, _)| c)
    }

    pub(super) fn advance_ascii(&mut self, n: usize) {
        self.taken += n;
        self.byte += n;
    }

    pub(super) fn refilled(&mut self, chars: Chars, requested: usize) {
        self.want = (requested * 2).clamp(CHUNK_FIRST, CHUNK_MAX);
        self.chars = chars;
        self.taken = 0;
    }
}

/// A character's width in bytes, as the reader's chunks keep it: at most
/// 5, so it always fits.
fn width_u8(width: usize) -> u8 {
    u8::try_from(width).unwrap_or(u8::MAX)
}
/// The ASCII run at the start of BYTES, at most N of it, pushed onto OUT as
/// a chunk holds characters (each its own code, one byte wide), in one
/// pass: how many.
fn push_ascii(out: &mut Chars, bytes: &[u8], n: usize) -> usize {
    let start = out.len();
    for &c in &bytes[..bytes.len().min(n)] {
        if !c.is_ascii() {
            break;
        }
        out.push((u32::from(c), 1));
    }
    out.len() - start
}

fn unibyte_code(c: u32) -> u32 {
    if c < 128 { c } else { c + BYTE8_OFFSET }
}

/// A Lisp string may have shrunk or changed representation in a callback.
pub(super) fn string_char(view: StrView<'_>, byte: usize) -> Result<(u32, usize)> {
    let bytes = view.bytes().get(byte..).filter(|b| !b.is_empty()).ok_or("string stream changed length")?;
    if !view.is_multibyte() {
        return Ok((unibyte_code(u32::from(bytes[0])), 1));
    }
    let width = match bytes[0] {
        0..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        0xf8 => 5,
        _ => return Err("invalid string character".into()),
    };
    let bytes = bytes.get(..width).ok_or("truncated string character")?;
    Ok(crate::lstring::string_char(bytes))
}

/// Return any complete prefix. Fail only when the reader actually needs
/// a character that the string no longer holds.
pub(super) fn string_chars(view: StrView<'_>, mut byte: usize, n: usize) -> Result<Chars> {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let remaining = n - out.len();
        let ascii = push_ascii(&mut out, view.bytes().get(byte..).unwrap_or_default(), remaining);
        if ascii > 0 {
            byte += ascii;
            continue;
        }
        match string_char(view, byte) {
            Ok((c, width)) => {
                out.push((c, width_u8(width)));
                byte += width;
            }
            Err(e) if out.is_empty() => return Err(e),
            Err(_) => break,
        }
    }
    Ok(out)
}

/// Take at most N characters from AT, respecting buffer narrowing.
pub(super) fn buffer_chars(text: TextRef<'_>, mut at: usize, n: usize) -> Result<Chars> {
    let mut out = Vec::with_capacity(n);
    let end = text.accessible().end.0;
    let multibyte = text.multibyte();
    while out.len() < n && at < end {
        // An ASCII run is taken from the text where it lies; ASCII
        // is never a raw byte's placeholder, so it is its own code.
        let remaining = (end - at).min(n - out.len());
        let ascii = push_ascii(&mut out, text.chunk_from(at), remaining);
        if ascii > 0 {
            at += ascii;
            continue;
        }
        let c = text
            .char_at(ByteOffset(at))?
            .and_then(|code| u32::try_from(code).ok())
            .ok_or("invalid buffer reader point")?;
        if multibyte {
            let width = crate::lstring::char_string(c, &mut [0; 5]);
            out.push((c, width_u8(width)));
            at += width;
        } else {
            out.push((unibyte_code(c), 1));
            at += 1;
        }
    }
    Ok(out)
}
