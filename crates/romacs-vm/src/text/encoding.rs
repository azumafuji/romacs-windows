//! Lossless GNU-internal bytes and same-width stand-ins for Unicode readers.
use crate::Result;
use romacs_store::{Piece, Slice};

/// The lead byte of the placeholder for a non-Unicode internal character
/// (raw byte `C0/C1` -> `C2/C3`, lone surrogate `ED` -> `EE`, `>U+10FFFF` `F4..F7` -> `F0..F3`).
#[inline]
fn placeholder_lead(lead: u8) -> u8 {
    match lead {
        0xc0 | 0xc1 => lead + 2,
        0xed => 0xee,
        _ => lead - 4,
    }
}

/// Stand-ins of a placeholder's width (2, 3 or 4 bytes) for a reader that
/// takes text as Unicode: letters, strong left-to-right as GNU's bidi
/// classes count what placeholders stand for, never punctuation or space.
pub(crate) const LETTER_STAND_INS: [&str; 3] = ["\u{aa}", "\u{3042}", "\u{10000}"];
/// Stand-ins of a placeholder's width whose columns are the character's:
/// a raw byte's `\NNN`, four like a C1 control; one for the others.
pub(crate) const COLUMN_STAND_INS: [&str; 3] = ["\u{80}", "\u{20ac}", "\u{10000}"];

/// Format a `romacs_store::internal::Unheld` error at 1-based Lisp position AT.
pub(crate) fn unheld_message(unheld: &romacs_store::internal::Unheld, at: usize) -> String {
    match unheld {
        romacs_store::internal::Unheld::FiveByte { code, chars } => format!(
            "Cannot insert character #x{code:x} at position {}: buffers do not hold five-byte characters yet",
            at + chars
        ),
        romacs_store::internal::Unheld::Malformed => "invalid Unicode text".into(),
    }
}

/// The error a write of GNU-internal BYTES at Lisp position AT signals,
/// found before anything is written or recorded.
pub(crate) fn check_held(bytes: &[u8], at: usize) -> Result<()> {
    Piece::internal(bytes)
        .map(drop)
        .map_err(|unheld| unheld_message(&unheld, at))
}

/// Convert GNU-internal bytes into a same-length valid UTF-8 placeholder
/// string plus the sorted byte offsets of every non-Unicode character.
pub(super) fn internal_to_placeholders(bytes: &[u8]) -> (String, Vec<usize>) {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_owned(), Vec::new());
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut raw = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let Some((code, width)) = crate::lstring::decode_char(rest) else {
            break;
        };
        if char::from_u32(code).is_some() {
            out.extend_from_slice(&rest[..width]);
        } else {
            raw.push(out.len());
            out.push(placeholder_lead(rest[0]));
            out.extend_from_slice(&rest[1..width]);
        }
        rest = &rest[width..];
    }
    let text = String::from_utf8(out).unwrap_or_default();
    (text, raw)
}

/// Convert GNU-internal bytes into valid UTF-8, substituting non-Unicode
/// characters with same-width stand-ins from `STAND_INS`.
pub(super) fn internal_with_stand_ins(bytes: &[u8], stand_ins: &[&str; 3]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        let Some((code, width)) = crate::lstring::decode_char(rest) else {
            break;
        };
        if let Some(ch) = char::from_u32(code) {
            out.push(ch);
        } else {
            out.push_str(stand_ins[width - 2]);
        }
        rest = &rest[width..];
    }
    out
}

/// `copy_text` from unibyte to multibyte (`insert_from_string`, raw-text
/// decoding): every byte above 127 becomes a raw-byte character.
pub(crate) fn octets_to_multibyte(octets: &[u8]) -> Vec<u8> {
    if octets.is_ascii() { return octets.to_vec(); }
    let mut out = Vec::with_capacity(octets.len());
    append_multibyte_octets(&mut out, octets);
    out
}

/// Append unibyte octets in GNU multibyte storage. The two forms of a
/// raw byte have lead bytes C0 and C1, and its low six bits follow.
pub(crate) fn append_multibyte_octets(out: &mut Vec<u8>, octets: &[u8]) {
    let start = out.len();
    out.resize(start + octets.len() * 2, 0);
    let mut pos = start;
    for &byte in octets {
        if byte < 128 {
            out[pos] = byte;
            pos += 1;
        } else {
            out[pos] = 0xc0 | ((byte >> 6) & 1);
            out[pos + 1] = 0x80 | (byte & 0x3f);
            pos += 2;
        }
    }
    out.truncate(pos);
}

/// Unibyte OCTETS as multibyte text: valid UTF-8 sequences of scalars
/// stay, any other byte above 127 becomes a raw-byte character (a file
/// name's bytes, as utf-8 decodes them). Returns the internal bytes and
/// the octet indices that grew a byte.
pub(crate) fn octets_as_multibyte(octets: &[u8]) -> (Vec<u8>, Vec<usize>) {
    as_multibyte(octets, |code| char::from_u32(code).is_some())
}

/// GNU `str_as_multibyte` over unibyte OCTETS (string-as-multibyte,
/// set-buffer-multibyte): the internal form of a character a buffer holds
/// stays, a lone surrogate's and a code's below #x200000 too; any other
/// byte above 127 becomes a raw-byte character.
pub(crate) fn internal_as_multibyte(octets: &[u8]) -> (Vec<u8>, Vec<usize>) {
    as_multibyte(octets, |code| code <= 0x1f_ffff)
}

fn as_multibyte(octets: &[u8], kept: impl Fn(u32) -> bool) -> (Vec<u8>, Vec<usize>) {
    let mut out = Vec::with_capacity(octets.len());
    let mut grown = Vec::new();
    let mut at = 0;
    while at < octets.len() {
        let tail = &octets[at..];
        match crate::lstring::decode_char(tail) {
            Some((code, width)) if tail[0] < 0x80 || (tail[0] >= 0xc2 && kept(code)) => {
                out.extend_from_slice(&tail[..width]);
                at += width;
            }
            _ => {
                if tail[0] >= 0x80 {
                    grown.push(at);
                    let mut encoded = [0; 5];
                    let n = crate::lstring::char_string(crate::lstring::BYTE8_OFFSET + u32::from(tail[0]), &mut encoded);
                    out.extend_from_slice(&encoded[..n]);
                } else {
                    out.push(tail[0]);
                }
                at += 1;
            }
        }
    }
    (out, grown)
}

/// Collect multibyte store text as unibyte octets plus the GNU offsets of
/// every raw-byte character shrunk from 2 bytes to 1.
pub(super) fn collect_unibyte_bytes(text: &romacs_store::Text) -> (Vec<u8>, Vec<usize>) {
    let len = text.len_bytes();
    let mut bytes = Vec::with_capacity(len);
    let mut raw_bytes = Vec::new();
    if let Ok(chunks) = text.chunks(0..len) {
        for (slice, base) in chunks {
            match slice {
                Slice::Utf8(s) => bytes.extend_from_slice(s.as_bytes()),
                Slice::Raw(b) => {
                    let mut gnu = base;
                    for &byte in b {
                        bytes.push(byte);
                        if byte >= 0x80 {
                            raw_bytes.push(gnu);
                            gnu += 2;
                        } else {
                            gnu += 1;
                        }
                    }
                }
                Slice::Verbatim(b) => {
                    let mut off = 0;
                    while off < b.len() {
                        let lead = b[off];
                        if matches!(lead, 0xc0 | 0xc1) && off + 1 < b.len() {
                            bytes.push(0x80 | ((lead & 1) << 6) | (b[off + 1] & 0x3f));
                            raw_bytes.push(base + off);
                            off += 2;
                        } else {
                            bytes.push(lead);
                            off += 1;
                        }
                    }
                }
            }
        }
    }
    (bytes, raw_bytes)
}
