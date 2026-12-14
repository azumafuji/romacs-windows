//! Scan incoming file chunks and encode line endings without a Lisp heap.
//! The caller decides which coding system and conversion flags apply.

/// Bitflag returned by [`scan_ascii_special`]: NUL (`0x00`) seen.
pub const SPECIAL_NUL: u8 = 1;
/// Bitflag returned by [`scan_ascii_special`]: CR (`0x0D`) seen.
pub const SPECIAL_CR: u8 = 2;
/// Bitflag returned by [`scan_ascii_special`]: ISO-2022 escape (`0x1B`, `0x0E`, `0x0F`) seen.
pub const SPECIAL_ISO: u8 = 4;

/// End-of-line conversion mode for streaming `write-region`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EolMode {
    Unix,
    Dos,
    Mac,
}

/// Auto-vectorized single-pass scan of `bytes` for NUL, CR, and ISO-2022
/// escape bytes (`0x1B`, `0x0E`, `0x0F`). Stops early once every bit in
/// `stop_mask` has been observed.
#[inline]
#[must_use]
pub fn scan_ascii_special(bytes: &[u8], stop_mask: u8) -> u8 {
    let mut flags = 0u8;
    let (chunks, rem) = bytes.as_chunks::<64>();
    for group in chunks.chunks(256) {
        let mut acc = [0u8; 64];
        for lane in group {
            for i in 0..64 {
                let b = lane[i];
                acc[i] |= u8::from(b == 0)
                    | (u8::from(b == b'\r') << 1)
                    | (u8::from(b == 0x1B || b == 0x0E || b == 0x0F) << 2);
            }
        }
        for f in acc {
            flags |= f;
        }
        if stop_mask != 0 && (flags & stop_mask) != 0 {
            return flags;
        }
    }
    for &b in rem {
        flags |= u8::from(b == 0)
            | (u8::from(b == b'\r') << 1)
            | (u8::from(b == 0x1B || b == 0x0E || b == 0x0F) << 2);
    }
    flags
}

/// Expected UTF-8 width for a valid lead byte, or `0` otherwise.
#[inline]
fn utf8_lead_width(b: u8) -> usize {
    if (0xC2..=0xDF).contains(&b) {
        2
    } else if (0xE0..=0xEF).contains(&b) {
        3
    } else if (0xF0..=0xF4).contains(&b) {
        4
    } else {
        0
    }
}

/// Length of an incomplete UTF-8 lead/continuation prefix at the end of `bytes`.
fn trailing_incomplete_utf8(bytes: &[u8]) -> usize {
    let len = bytes.len();
    let mut cont = 0usize;
    while cont < 3 && cont < len && (bytes[len - 1 - cont] & 0xC0) == 0x80 {
        cont += 1;
    }
    if cont >= len {
        return 0;
    }
    let width = utf8_lead_width(bytes[len - 1 - cont]);
    if width > cont + 1 { cont + 1 } else { 0 }
}

/// Streaming validator for non-ASCII UTF-8 under `undecided`: checks strict
/// UTF-8 across chunk boundaries, rejects a leading UTF-8 BOM, and rejects any
/// control byte in `forbid_mask` (`SPECIAL_NUL | SPECIAL_CR | SPECIAL_ISO`).
pub struct Utf8StreamScan {
    forbid_mask: u8,
    head: [u8; 3],
    head_len: usize,
    carry: [u8; 4],
    carry_len: usize,
}

impl Utf8StreamScan {
    #[must_use]
    pub fn new(forbid_mask: u8) -> Self {
        Self {
            forbid_mask,
            head: [0; 3],
            head_len: 0,
            carry: [0; 4],
            carry_len: 0,
        }
    }

    /// Feed one chunk; returns `false` as soon as the input disqualifies from
    /// the zero-copy UTF-8 streaming path.
    pub fn feed(&mut self, mut slice: &[u8]) -> bool {
        if slice.is_empty() {
            return true;
        }
        if self.head_len < 3 {
            let take = (3 - self.head_len).min(slice.len());
            self.head[self.head_len..self.head_len + take].copy_from_slice(&slice[..take]);
            self.head_len += take;
            if self.head_len == 3 && self.head == [0xEF, 0xBB, 0xBF] {
                return false;
            }
        }
        if self.forbid_mask != 0 && (scan_ascii_special(slice, self.forbid_mask) & self.forbid_mask) != 0 {
            return false;
        }
        if self.carry_len > 0 {
            let need = utf8_lead_width(self.carry[0]).saturating_sub(self.carry_len);
            let take = need.min(slice.len());
            self.carry[self.carry_len..self.carry_len + take].copy_from_slice(&slice[..take]);
            self.carry_len += take;
            slice = &slice[take..];
            if self.carry_len < utf8_lead_width(self.carry[0]) {
                return true;
            }
            if std::str::from_utf8(&self.carry[..self.carry_len]).is_err() {
                return false;
            }
            self.carry_len = 0;
        }
        if slice.is_empty() {
            return true;
        }
        let tail = trailing_incomplete_utf8(slice);
        let body = &slice[..slice.len() - tail];
        if std::str::from_utf8(body).is_err() {
            return false;
        }
        if tail > 0 {
            self.carry[..tail].copy_from_slice(&slice[slice.len() - tail..]);
            self.carry_len = tail;
        }
        true
    }

    /// Finish scanning; returns `false` if a truncated UTF-8 sequence remains.
    #[must_use]
    pub fn finish(self) -> bool {
        self.carry_len == 0
    }
}

/// Append `bytes` to `out`, converting `\n` according to `mode` (`Dos` -> `\r\n`,
/// `Mac` -> `\r`, `Unix` -> identity).
pub fn encode_eol_slice(mut bytes: &[u8], mode: EolMode, out: &mut Vec<u8>) {
    if mode == EolMode::Unix {
        out.extend_from_slice(bytes);
        return;
    }
    let repl: &[u8] = if mode == EolMode::Dos { b"\r\n" } else { b"\r" };
    while let Some(at) = memchr::memchr(b'\n', bytes) {
        out.extend_from_slice(&bytes[..at]);
        out.extend_from_slice(repl);
        bytes = &bytes[at + 1..];
    }
    out.extend_from_slice(bytes);
}

/// Encode a GNU-internal multibyte slice (never splitting a 2-byte `0xC0`/`0xC1`
/// raw-byte character) into `out` under `utf-8`/`raw-text`/`undecided` and `mode`.
pub fn encode_internal_slice(mut internal: &[u8], mode: EolMode, out: &mut Vec<u8>) {
    loop {
        let next = match mode {
            EolMode::Unix => memchr::memchr2(0xC0, 0xC1, internal),
            EolMode::Dos | EolMode::Mac => memchr::memchr3(b'\n', 0xC0, 0xC1, internal),
        };
        let Some(at) = next else {
            out.extend_from_slice(internal);
            return;
        };
        out.extend_from_slice(&internal[..at]);
        if internal[at] == b'\n' {
            out.extend_from_slice(if mode == EolMode::Dos { b"\r\n" } else { b"\r" });
            internal = &internal[at + 1..];
        } else if let Some(&follow) = internal.get(at + 1) {
            out.push(0x80 | ((internal[at] & 1) << 6) | (follow & 0x3F));
            internal = &internal[at + 2..];
        } else {
            out.push(internal[at]);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_special_scan_detects_each_flag() {
        assert_eq!(scan_ascii_special(b"plain ascii\n\ttext", 7), 0);
        assert_eq!(scan_ascii_special(b"has\0nul", 0) & SPECIAL_NUL, SPECIAL_NUL);
        assert_eq!(scan_ascii_special(b"line\r\n", 0) & SPECIAL_CR, SPECIAL_CR);
        assert_eq!(scan_ascii_special(b"esc\x1b(B", 0) & SPECIAL_ISO, SPECIAL_ISO);
        assert_eq!(scan_ascii_special(b"so\x0e", 0) & SPECIAL_ISO, SPECIAL_ISO);
        assert_eq!(scan_ascii_special(b"si\x0f", 0) & SPECIAL_ISO, SPECIAL_ISO);
        let mut big = vec![b'a'; 20_000];
        big[19_999] = b'\r';
        assert_eq!(scan_ascii_special(&big, SPECIAL_CR), SPECIAL_CR);
    }

    #[test]
    fn utf8_stream_scan_handles_split_chars_bom_and_invalid() {
        // Split 2-, 3-, and 4-byte UTF-8 across chunk boundaries.
        let mut s = Utf8StreamScan::new(SPECIAL_NUL | SPECIAL_CR | SPECIAL_ISO);
        assert!(s.feed(b"hello \xC3"));
        assert!(s.feed(b"\xA9 \xE6\x97"));
        assert!(s.feed(b"\xA5 \xF0\x9F"));
        assert!(s.feed(b"\x98\x80\n"));
        assert!(s.finish());

        // UTF-8 BOM split across chunks is rejected for fallback handling.
        let mut bom = Utf8StreamScan::new(0);
        assert!(bom.feed(b"\xEF\xBB"));
        assert!(!bom.feed(b"\xBFhello"));

        // Truncated UTF-8 at EOF fails finish.
        let mut trunc = Utf8StreamScan::new(0);
        assert!(trunc.feed(b"abc\xE6\x97"));
        assert!(!trunc.finish());

        // Emacs extended UTF-8 (> U+10FFFF) is rejected.
        let mut ext = Utf8StreamScan::new(0);
        assert!(!ext.feed(b"a\xF4\x90\x80\x80\n"));
    }

    #[test]
    fn encode_helpers_handle_eol_and_raw_bytes() {
        let mut out = Vec::new();
        encode_eol_slice(b"a\nb\n", EolMode::Dos, &mut out);
        assert_eq!(out, b"a\r\nb\r\n");
        out.clear();
        encode_eol_slice(b"a\nb\n", EolMode::Mac, &mut out);
        assert_eq!(out, b"a\rb\r");
        out.clear();
        // Raw byte 0xFF is encoded in GNU internal form as 0xC1 0xBF.
        encode_internal_slice(b"x\xC1\xBF\ny", EolMode::Dos, &mut out);
        assert_eq!(out, b"x\xFF\r\ny");
    }
}
