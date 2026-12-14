//! Byte scans for EOL, UTF-8/16, Shift-JIS, Big5 and Emacs Mule.
use super::{CHUNK, DetectInfo, IsoContext, MASK_ISO_7_ELSE, MASK_ISO_ESCAPE, MASK_UTF_16, MASK_UTF_8, Pass};
use super::super::category::{
    CATEGORY_BIG5, CATEGORY_EMACS_MULE, CATEGORY_SJIS, CATEGORY_UTF_16_AUTO, CATEGORY_UTF_16_BE,
    CATEGORY_UTF_16_BE_NOSIG, CATEGORY_UTF_16_LE, CATEGORY_UTF_16_LE_NOSIG, CATEGORY_UTF_8_AUTO,
    CATEGORY_UTF_8_NOSIG, CATEGORY_UTF_8_SIG,
};
use super::iso::detect_iso_2022;

/// Line endings encountered during the initial scan.
pub(super) const EOL_SEEN_LF: u8 = 1;
const EOL_SEEN_CR: u8 = 2;
const EOL_SEEN_CRLF: u8 = 4;

/// coding.c `detect_eol` over BYTES: the first line end's type, a mixture
/// of CR and CRLF counting as CRLF and any other mixture as LF, looking at
/// most at `MAX_EOL_CHECK_COUNT` line ends. UTF16 reads 16-bit units, whose
/// high byte GNU always takes first (its byte-order test never holds).
pub(super) fn detect_eol(bytes: &[u8], utf16: bool) -> u8 {
    let (mut seen, mut total, mut at) = (0u8, 0, 0);
    let step = if utf16 { 2 } else { 1 };
    while at + step <= bytes.len() {
        let (high, c) = if utf16 { (bytes[at], bytes[at + 1]) } else { (0, bytes[at]) };
        at += step;
        if high != 0 || (c != b'\n' && c != b'\r') { continue }
        let this = if c == b'\n' { EOL_SEEN_LF }
            else if (utf16 && (at + 1 >= bytes.len() || bytes[at] != 0 || bytes[at + 1] != b'\n'))
                || (!utf16 && bytes.get(at) != Some(&b'\n')) { EOL_SEEN_CR }
            else { at += step; EOL_SEEN_CRLF };
        if seen == 0 {
            seen = this;
        } else if seen != this {
            if matches!((seen, this), (EOL_SEEN_CR, EOL_SEEN_CRLF) | (EOL_SEEN_CRLF, EOL_SEEN_CR)) { seen = EOL_SEEN_CRLF; }
            else { seen = EOL_SEEN_LF; break }
        }
        total += 1;
        if total == 3 { break }
    }
    seen
}

/// `adjust_coding_eol_type`'s choice for the EOL bits seen: the index of the
/// unix, dos or mac subsidiary, LF winning over CRLF over CR.
pub(super) fn eol_index(seen: u8) -> Option<usize> {
    if seen & EOL_SEEN_LF != 0 { Some(0) } else if seen & EOL_SEEN_CRLF != 0 { Some(1) }
    else if seen & EOL_SEEN_CR != 0 { Some(2) } else { None }
}

/// coding.c `detect_coding_utf_16` (the decoder's detection, without
/// `CODING_MODE_LAST_BLOCK`): a BOM finds a signature category; otherwise
/// the even and odd byte dispersion rejects the no-signature ones.
pub(super) fn detect_utf_16(bytes: &[u8], info: &mut DetectInfo, pass: &mut Pass) -> bool {
    info.checked |= MASK_UTF_16;
    let mut pairs = bytes.chunks_exact(2).map(|p| (p[0], p[1]));
    let Some((c1, c2)) = pairs.next() else { return true };
    let (le, be) = (1 << CATEGORY_UTF_16_LE, 1 << CATEGORY_UTF_16_BE);
    let (be_nosig, le_nosig) = (1 << CATEGORY_UTF_16_BE_NOSIG, 1 << CATEGORY_UTF_16_LE_NOSIG);
    if (c1, c2) == (0xFF, 0xFE) {
        info.found |= le | 1 << CATEGORY_UTF_16_AUTO;
        info.rejected |= be | be_nosig | le_nosig;
        return true;
    }
    if (c1, c2) == (0xFE, 0xFF) {
        info.found |= be | 1 << CATEGORY_UTF_16_AUTO;
        info.rejected |= le | be_nosig | le_nosig;
        return true;
    }
    let (mut e, mut o) = ([false; 256], [false; 256]);
    let (mut e_num, mut o_num) = (1, 1);
    e[usize::from(c1)] = true;
    o[usize::from(c2)] = true;
    info.rejected |= 1 << CATEGORY_UTF_16_AUTO | be | le;
    let mut seen = 1usize;
    while info.rejected & MASK_UTF_16 != MASK_UTF_16 {
        if seen.is_multiple_of(CHUNK / 2) && !pass.check() { return false; }
        let Some((c1, c2)) = pairs.next() else { return true };
        seen += 1;
        if !e[usize::from(c1)] {
            e[usize::from(c1)] = true;
            e_num += 1;
            if e_num >= 128 { info.rejected |= be_nosig }
        }
        if !o[usize::from(c2)] {
            o[usize::from(c2)] = true;
            o_num += 1;
            if o_num >= 128 { info.rejected |= le_nosig }
        }
    }
    false
}

/// coding.c `detect_coding_sjis`; `MAX_FIRST` is 0xEF for a system of at most
/// three charsets, else 0xFC.
pub(super) fn detect_sjis(bytes: &[u8], head_ascii: usize, max_first: u8, info: &mut DetectInfo) -> bool {
    info.checked |= 1 << CATEGORY_SJIS;
    let mut found = 0;
    let mut at = head_ascii;
    while let Some(&c) = bytes.get(at) {
        at += 1;
        if c < 0x80 { continue }
        if (0x81..=0x9F).contains(&c) || (0xE0..=max_first).contains(&c) {
            let Some(&c) = bytes.get(at) else { break };
            at += 1;
            if c < 0x40 || c == 0x7F || c > 0xFC { info.rejected |= 1 << CATEGORY_SJIS; return false }
            found = 1 << CATEGORY_SJIS;
        } else if (0xA0..0xE0).contains(&c) {
            found = 1 << CATEGORY_SJIS;
        } else {
            info.rejected |= 1 << CATEGORY_SJIS;
            return false;
        }
    }
    info.found |= found;
    true
}

/// coding.c `detect_coding_big5`. As GNU's, a bad second byte returns
/// without rejecting the category.
pub(super) fn detect_big5(bytes: &[u8], head_ascii: usize, info: &mut DetectInfo) -> bool {
    info.checked |= 1 << CATEGORY_BIG5;
    let mut found = 0;
    let mut at = head_ascii;
    while let Some(&c) = bytes.get(at) {
        at += 1;
        if c < 0x80 { continue }
        if c >= 0xA1 {
            let Some(&c) = bytes.get(at) else { break };
            at += 1;
            if c < 0x40 || (0x7F..=0xA0).contains(&c) { return false }
            found = 1 << CATEGORY_BIG5;
        } else {
            info.rejected |= 1 << CATEGORY_BIG5;
            return false;
        }
    }
    info.found |= found;
    true
}

/// coding.c `detect_coding_emacs_mule`; `MULE_BYTES` is `emacs_mule_bytes`.
pub(super) fn detect_emacs_mule(bytes: &[u8], head_ascii: usize, mule_bytes: &[u8; 256], info: &mut DetectInfo) -> bool {
    info.checked |= 1 << CATEGORY_EMACS_MULE;
    let mut found = 0;
    let mut at = head_ascii;
    let reject = |info: &mut DetectInfo| { info.rejected |= 1 << CATEGORY_EMACS_MULE; false };
    'scan: while let Some(&c) = bytes.get(at) {
        at += 1;
        let mut c = c;
        if c == 0x80 {
            // A composite character: skip its 0xA0.. bytes, needing more than 4.
            loop {
                let start = at;
                loop {
                    let Some(&b) = bytes.get(at) else { break 'scan };
                    at += 1;
                    c = b;
                    if c < 0xA0 { break }
                }
                if at - start <= 4 { return reject(info) }
                found = 1 << CATEGORY_EMACS_MULE;
                if c != 0x80 { break }
            }
        }
        if c < 0x80 {
            if c < 0x20 && matches!(c, 0x1B | 0x0E | 0x0F) { return reject(info) }
        } else {
            let mut more = i32::from(mule_bytes[usize::from(c)]) - 1;
            while more > 0 {
                let Some(&b) = bytes.get(at) else { break 'scan };
                at += 1;
                if b < 0xA0 { at -= 1; break }
                more -= 1;
            }
            if more != 0 { return reject(info) }
            found = 1 << CATEGORY_EMACS_MULE;
        }
    }
    info.found |= found;
    true
}

/// Leading ASCII byte count in BYTES, checking `pass` every [`CHUNK`] bytes.
pub(super) fn detect_head_ascii(bytes: &[u8], pass: &mut Pass) -> usize {
    let mut head = 0;
    for chunk in bytes.chunks(CHUNK) {
        let n = chunk.iter().take_while(|&&b| b < 0x80).count();
        head += n;
        if n < chunk.len() || !pass.check() {
            break;
        }
    }
    head
}

/// Initial scan of BYTES for `detect_scan`: finds leading ASCII count, null
/// bytes, 8-bit bytes, ISO-2022 escapes, and EOL bits, polling `pass`.
pub(super) fn detect_head_scan(
    bytes: &[u8],
    inhibit_nbd: bool,
    inhibit_ied: bool,
    scan_eol: bool,
    iso: &IsoContext,
    info: &mut DetectInfo,
    pass: &mut Pass,
) -> (usize, bool, bool, u8) {
    let (mut head_ascii, mut null_byte, mut eight_bit, mut eol_seen) = (0, false, false, 0u8);
    let (mut at, mut next) = (0, CHUNK);
    while at < bytes.len() {
        if at >= next {
            next = at + CHUNK;
            if !pass.check() { break; }
        }
        let c = bytes[at];
        if c & 0x80 != 0 {
            eight_bit = true;
            if null_byte { break }
        } else if c < 0x20 {
            if matches!(c, 0x1B | 0x0E | 0x0F) && !inhibit_ied && info.checked == 0 {
                if detect_iso_2022(bytes, head_ascii, iso, info) {
                    if info.rejected & MASK_ISO_7_ELSE == 0 { head_ascii = bytes.len(); }
                    info.rejected |= !MASK_ISO_ESCAPE;
                    break;
                }
            } else if c == 0 && !inhibit_nbd {
                null_byte = true;
                if eight_bit { break }
            } else if scan_eol {
                if c == b'\r' {
                    if bytes.get(at + 1) == Some(&b'\n') {
                        eol_seen |= EOL_SEEN_CRLF;
                        at += 1;
                        if !eight_bit { head_ascii += 1; }
                    } else {
                        eol_seen |= EOL_SEEN_CR;
                    }
                } else if c == b'\n' {
                    eol_seen |= EOL_SEEN_LF;
                }
            }
            if !eight_bit { head_ascii += 1; }
        } else if !eight_bit {
            head_ascii += 1;
        }
        at += 1;
    }
    (head_ascii, null_byte, eight_bit, eol_seen)
}

/// coding.c `detect_coding_utf_8` over BYTES, of which the first `HEAD_ASCII`
/// are ASCII. GNU detects before `CODING_MODE_LAST_BLOCK` is set, so a
/// sequence cut short by the end of the text does not reject.
pub(super) fn detect_utf_8(bytes: &[u8], head_ascii: usize, info: &mut DetectInfo, pass: &mut Pass) -> bool {
    info.checked |= MASK_UTF_8;
    let mut at = head_ascii;
    let mut nchars = head_ascii;
    let mut bom = false;
    if at == 0 && bytes.len() > 3 && bytes[..3] == [0xEF, 0xBB, 0xBF] {
        bom = true;
        at = 3;
        nchars += 1;
    }
    let mut next = at + CHUNK;
    'chars: loop {
        if at >= next {
            next = at + CHUNK;
            if !pass.check() { return false; }
        }
        let Some(&c) = bytes.get(at) else { break };
        at += 1;
        if c < 0x80 {
            nchars += 1;
            if c == b'\r' && bytes.get(at) == Some(&b'\n') { at += 1; nchars += 1; }
            continue;
        }
        // Each continuation octet, then the lead forms of 2..5 octets; GNU's
        // 5-octet test also requires c < MAX_MULTIBYTE_LEADING_CODE (0xF8),
        // so no 5-octet form is accepted.
        for leading in [0xE0u8 & c == 0xC0, 0xF0 & c == 0xE0, 0xF8 & c == 0xF0, 0xFC & c == 0xF8 && c < 0xF8] {
            let Some(&next) = bytes.get(at) else { break 'chars };
            at += 1;
            if next & 0xC0 != 0x80 {
                info.rejected |= MASK_UTF_8;
                return false;
            }
            if leading { nchars += 1; continue 'chars; }
        }
        info.rejected |= MASK_UTF_8;
        return false;
    }
    if bom {
        info.found |= MASK_UTF_8;
    } else {
        info.rejected |= 1 << CATEGORY_UTF_8_SIG;
        if nchars < bytes.len() { info.found |= 1 << CATEGORY_UTF_8_AUTO | 1 << CATEGORY_UTF_8_NOSIG; }
    }
    true
}
