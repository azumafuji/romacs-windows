//! UTF-8 conversion, including GNU's five-byte external characters and raw bytes.
use super::{CHUNK, CodingToken, Pass, coding_emit};

/// Validate and copy CR-free UTF-8 in [`CHUNK`] windows, polling `pass`
/// between windows so `C-g` interrupts large decodes promptly.
pub(super) fn decode_utf8_plain_fast(bytes: &[u8], check_lf: bool, pass: &mut Pass) -> Option<(Vec<u8>, bool)> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut has_lf = false;
    let mut at = 0;
    while at < bytes.len() {
        let mut end = (at + CHUNK).min(bytes.len());
        let mut back = 0;
        while back < 3 && end > at && end < bytes.len() && (bytes[end] & 0xC0) == 0x80 {
            end -= 1;
            back += 1;
        }
        let slice = &bytes[at..end];
        if memchr::memchr(b'\r', slice).is_some() || std::str::from_utf8(slice).is_err() {
            return None;
        }
        if check_lf && !has_lf && memchr::memchr(b'\n', slice).is_some() {
            has_lf = true;
        }
        out.extend_from_slice(slice);
        at = end;
        if !pass.check() {
            return None;
        }
    }
    Some((out, has_lf))
}

pub(super) fn coding_utf8_tokens(tokens: &[CodingToken], bom: bool, dos: bool, pass: &mut Pass) -> Vec<CodingToken> {
    let codes = coding_decode_utf8(tokens, bom, dos, pass);
    let mut tokens = Vec::with_capacity(codes.len());
    for part in codes.chunks(CHUNK) {
        tokens.extend(part.iter().copied().map(CodingToken::decoded));
        if !pass.check() { break; }
    }
    tokens
}

// GNU consume_chars validates internal byte8 forms even in unibyte input.
pub(super) fn coding_encode_unibyte(mut bytes: &[u8]) -> Vec<CodingToken> {
    let mut tokens = Vec::new();
    while !bytes.is_empty() {
        let (code, width) = crate::lstring::decode_char(bytes).unwrap_or((u32::from(bytes[0]), 1));
        tokens.push(if code >= crate::lstring::BYTE8_OFFSET + 128 {
            CodingToken::Byte((code - crate::lstring::BYTE8_OFFSET) as u8)
        } else if width == 1 { CodingToken::Byte(code as u8) }
        else { CodingToken::Character(code) });
        bytes = &bytes[width..];
    }
    tokens
}

fn coding_decode_utf8(tokens: &[CodingToken], bom: bool, dos: bool, pass: &mut Pass) -> Vec<u32> {
    let mut chars = Vec::<i32>::new();
    let mut at = if bom && matches!(tokens.get(..3), Some([CodingToken::Byte(239), CodingToken::Byte(187), CodingToken::Byte(191)])) { 3 } else { 0 };
    let mut after_cr = None;
    // A stop leaves what it decoded, which the caller drops (`Pass`).
    let mut next = CHUNK;
    loop {
        if at >= next {
            next = at + CHUNK;
            if !pass.check() { break; }
        }
        // GNU saves src_base after the CR lookahead, including on retry/EOF.
        let base = at;
        let Some(token) = after_cr.take().or_else(|| {
            let token = tokens.get(at).copied()?;
            at += 1;
            Some(token)
        }) else { break; };
        let byte = match token {
            CodingToken::Character(code) => { chars.push(code.cast_signed()); continue; }
            CodingToken::Byte(byte) => byte,
        };
        if byte < 128 {
            if dos && byte == b'\r' {
                let Some(token) = tokens.get(at).copied() else {
                    coding_flush_utf8(&tokens[base..], &mut chars);
                    break;
                };
                at += 1;
                // ONE_MORE_BYTE represents ordinary multibyte chars negatively;
                // byte_after_cr only reuses its nonnegative byte values.
                if matches!(token, CodingToken::Byte(_)) { after_cr = Some(token); }
            }
            chars.push(i32::from(byte));
            // The ASCII run that follows, to the chunk's end, unless a CR's
            // lookahead comes first: the chunk check above runs once a run.
            if after_cr.is_none() {
                let end = next.min(tokens.len());
                while at < end && let CodingToken::Byte(ascii) = tokens[at] && ascii < 128 && !(dos && ascii == b'\r') {
                    chars.push(i32::from(ascii));
                    at += 1;
                }
            }
            continue;
        }
        let Some(next_at) = decode_multibyte(tokens, byte, base, at, &mut chars) else { break };
        at = next_at;
    }
    coding_charbuf(&chars, pass)
}

/// Decode one non-ASCII sequence, resuming at the saved input on error.
/// An incomplete tail is flushed as raw bytes and ends the pass.
fn decode_multibyte(tokens: &[CodingToken], byte: u8, base: usize, mut at: usize, chars: &mut Vec<i32>) -> Option<usize> {
    let mut bytes = [0; 5];
    bytes[0] = byte;
    let width = if byte & 0xe0 == 0xc0 { 2 } else if byte & 0xf0 == 0xe0 { 3 }
        else if byte & 0xf8 == 0xf0 { 4 } else { 5 };
    for byte in &mut bytes[1..width] {
        let Some(token) = tokens.get(at).copied() else {
            coding_flush_utf8(&tokens[base..], chars);
            return None;
        };
        at += 1;
        if let CodingToken::Byte(next) = token && next & 0xc0 == 0x80 { *byte = next; }
        else { return Some(coding_invalid_utf8(tokens, base, chars)); }
    }
    if let Some(code) = coding_external_utf8(&bytes[..width]) {
        chars.push(code.cast_signed());
        Some(at)
    } else {
        Some(coding_invalid_utf8(tokens, base, chars))
    }
}

// Retry from the saved input position, which can be at EOF after a DOS CR.
fn coding_invalid_utf8(tokens: &[CodingToken], base: usize, chars: &mut Vec<i32>) -> usize {
    let Some(&token) = tokens.get(base) else { return base };
    chars.push(match token {
        CodingToken::Byte(byte) if byte < 128 => i32::from(byte),
        CodingToken::Byte(byte) => crate::lstring::BYTE8_OFFSET.cast_signed() + i32::from(byte),
        CodingToken::Character(code) => crate::lstring::BYTE8_OFFSET.cast_signed() - code.cast_signed(),
    });
    base + 1
}

// External UTF-8 admits five-byte forms of byte8 character codes; the
// canonical internal string decoder correctly requires their two-byte forms.
fn coding_external_utf8(bytes: &[u8]) -> Option<u32> {
    let (minimum, mask) = match bytes {
        [0xc0..=0xdf, _] => (0x80, 0x1f),
        [0xe0..=0xef, _, _] => (0x800, 0x0f),
        [0xf0..=0xf7, _, _, _] => (0x10000, 0x07),
        [0xf8..=0xfb, _, _, _, _] => (0x20_00_00, 0x03),
        _ => return None,
    };
    let mut code = u32::from(bytes[0] & mask);
    for &byte in &bytes[1..] {
        if byte & 0xc0 != 0x80 { return None; }
        code = (code << 6) | u32::from(byte & 0x3f);
    }
    (code >= minimum && code <= crate::lstring::MAX_CHAR && !(0xd800..=0xdfff).contains(&code)).then_some(code)
}

fn coding_flush_utf8(tokens: &[CodingToken], chars: &mut Vec<i32>) {
    for &token in tokens {
        match token {
            CodingToken::Byte(byte) if byte < 128 => chars.push(i32::from(byte)),
            CodingToken::Byte(byte) => chars.push(crate::lstring::BYTE8_OFFSET.cast_signed() + i32::from(byte)),
            CodingToken::Character(code) => {
                let mut bytes = Vec::new();
                coding_emit(code, &mut bytes);
                chars.extend(bytes.into_iter().map(|byte| crate::lstring::BYTE8_OFFSET.cast_signed() + i32::from(byte)));
            }
        }
    }
}

fn coding_charbuf(chars: &[i32], pass: &mut Pass) -> Vec<u32> {
    let mut result = Vec::with_capacity(chars.len());
    let mut at = 0;
    // A chunk at a time, PASS asked between: one without annotations taken
    // whole, as a slice.
    while at < chars.len() {
        let end = (at + CHUNK).min(chars.len());
        if chars[at..end].iter().all(|&code| code >= 0) {
            result.extend(chars[at..end].iter().map(|&code| code.cast_unsigned()));
            at = end;
        } else {
            while at < end {
                let code = chars[at];
                if code >= 0 { result.push(code.cast_unsigned()); at += 1; }
                // GNU produce_chars treats negative charbuf entries as annotation spans.
                else { at += (-code) as usize; }
            }
        }
        if !pass.check() { break; }
    }
    result
}

#[cfg(test)]
#[test]
fn external_utf8_byte8_forms_preserve_internal_canonical_validation() {
    for code in crate::lstring::MAX_5_BYTE_CHAR + 1..=crate::lstring::MAX_CHAR {
        let bytes = [0xf8, (0x80 | ((code >> 18) & 0x3f)) as u8, (0x80 | ((code >> 12) & 0x3f)) as u8,
            (0x80 | ((code >> 6) & 0x3f)) as u8, (0x80 | (code & 0x3f)) as u8];
        assert_eq!(coding_external_utf8(&bytes), Some(code));
        assert_eq!(crate::lstring::decode_char(&bytes), None);
    }
}
