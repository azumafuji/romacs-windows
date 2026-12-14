//! GNU internal text, raw bytes and line endings in the token pipeline.
use super::{CHUNK, CodingToken, Pass, coding_emit};

/// A lone LF wins over CRLF, and CRLF wins over a lone CR. Raw bytes
/// and tokens use this same rule before line-ending conversion.
pub(super) fn coding_eol(tokens: impl Iterator<Item = CodingToken>, pass: &mut Pass) -> Option<usize> {
    let mut ending = None;
    let mut after_cr = false;
    for (at, token) in tokens.enumerate() {
        if at != 0 && at.is_multiple_of(CHUNK) && !pass.check() {
            return None;
        }
        match token {
            CodingToken::Byte(b'\n') if !after_cr => return Some(0),
            CodingToken::Byte(b'\n') => ending = Some(1),
            CodingToken::Byte(b'\r') if ending.is_none() => ending = Some(2),
            _ => {}
        }
        after_cr = matches!(token, CodingToken::Byte(b'\r'));
    }
    ending
}

/// `consume_chars`'s line ends: LF becomes CRLF (MODE 1) or CR (MODE 2).
pub(super) fn coding_encode_eol(tokens: Vec<CodingToken>, mode: usize, pass: &mut Pass) -> Vec<CodingToken> {
    if mode == 0 {
        return tokens;
    }
    let mut result = Vec::with_capacity(tokens.len());
    for chunk in tokens.chunks(CHUNK) {
        for &token in chunk {
            if matches!(token, CodingToken::Byte(b'\n')) {
                result.push(CodingToken::Byte(b'\r'));
                if mode == 2 {
                    continue;
                }
            }
            result.push(token);
        }
        if !pass.check() {
            break;
        }
    }
    result
}

/// Decoding can only shorten the text, so retain the token allocation.
pub(super) fn coding_decode_eol(mut tokens: Vec<CodingToken>, mode: usize, pass: &mut Pass) -> Vec<CodingToken> {
    let (mut at, mut written, mut next) = (0, 0, CHUNK);
    while at < tokens.len() {
        if at >= next {
            next = at + CHUNK;
            if !pass.check() {
                break;
            }
        }
        let token = tokens[at];
        at += 1;
        tokens[written] = match token {
            CodingToken::Byte(b'\r') if mode == 2 => CodingToken::Byte(b'\n'),
            CodingToken::Byte(b'\r') if mode == 1 && matches!(tokens.get(at), Some(CodingToken::Byte(b'\n'))) => {
                at += 1;
                CodingToken::Byte(b'\n')
            }
            _ => token,
        };
        written += 1;
    }
    tokens.truncate(written);
    tokens
}

pub(super) fn coding_source_tokens(source: crate::lstring::StrView<'_>, pass: &mut Pass) -> Vec<CodingToken> {
    let multibyte = source.is_multibyte();
    let token = |code: u32| {
        if !multibyte || code < 128 {
            CodingToken::Byte(code as u8)
        } else if code >= crate::lstring::BYTE8_OFFSET + 128 {
            CodingToken::Byte((code - crate::lstring::BYTE8_OFFSET) as u8)
        } else {
            CodingToken::Character(code)
        }
    };
    let mut tokens = Vec::with_capacity(source.chars);
    for part in source.char_parts(CHUNK) {
        tokens.extend(part.map(token));
        if !pass.check() {
            break;
        }
    }
    tokens
}

pub(super) fn coding_decoded_bytes(tokens: &[CodingToken], for_unibyte: bool, pass: &mut Pass) -> Vec<u8> {
    let code = |token: CodingToken| match token {
        CodingToken::Character(code) if for_unibyte => 0u32.wrapping_sub(code) & 255,
        CodingToken::Character(code) => code,
        CodingToken::Byte(byte) if for_unibyte || byte < 128 => u32::from(byte),
        CodingToken::Byte(byte) => crate::lstring::BYTE8_OFFSET + u32::from(byte),
    };
    let mut bytes = Vec::with_capacity(tokens.len());
    for chunk in tokens.chunks(CHUNK) {
        for &token in chunk {
            let code = code(token);
            if for_unibyte {
                bytes.push(code as u8);
            } else {
                coding_emit(code, &mut bytes);
            }
        }
        if !pass.check() {
            break;
        }
    }
    bytes
}
