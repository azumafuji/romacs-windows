//! GNU fns.c base64 coding of strings and buffer regions (RFC 4648, with
//! the URL variant).
use super::{Fault, Leaf, Next, Step, Value};

/// `MIME_LINE_LENGTH`: base64-encode-string breaks lines at 76 characters.
const LINE_GROUPS: usize = 76 / 4;

/// fns.c `base64_char_to_value`: -1 ignorable whitespace, 0 invalid, else
/// one more than the digit's value.
#[inline]
fn digit(c: u8, url: bool) -> i32 {
    match c {
        b'\t' | b'\n' | 0x0c | b'\r' | b' ' => -1,
        b'A'..=b'Z' => i32::from(c - b'A') + 1,
        b'a'..=b'z' => i32::from(c - b'a') + 27,
        b'0'..=b'9' => i32::from(c - b'0') + 53,
        b'+' if !url => 63,
        b'/' if !url => 64,
        b'-' if url => 63,
        b'_' if url => 64,
        _ => 0,
    }
}

fn alphabet(url: bool) -> &'static [u8; 64] {
    if url { b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_" }
    else { b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/" }
}

/// Input octets encoded between two polls: whole lines of 57 octets, so a
/// slice's text, a line break before each slice but the first, concatenates
/// into exactly the whole input's.
const SLICE: usize = LINE_GROUPS * 3 * 216;

/// OCTETS encoded: a slice or less whole and unpolled, in the caller's
/// body; a longer input by `encoded_sliced`.
#[expect(clippy::inline_always, reason = "base64-encode-string's short call runs it: out of line it took 22 instructions:u a call (perf record against the unsliced encoder)")]
#[inline(always)]
fn encoded(cx: &mut Leaf<'_>, octets: &[u8], line_break: bool, pad: bool, url: bool) -> std::result::Result<Vec<u8>, Fault> {
    if octets.len() <= SLICE {
        return Ok(encode(octets, line_break, pad, url));
    }
    encoded_sliced(cx, octets, line_break, pad, url)
}

/// OCTETS encoded, inside the caller's own scope, a slice at a time,
/// polled between slices. Nothing is made before it ends.
#[cold]
#[inline(never)]
fn encoded_sliced(cx: &mut Leaf<'_>, octets: &[u8], line_break: bool, pad: bool, url: bool) -> std::result::Result<Vec<u8>, Fault> {
    cx.quittable(|cx| {
        let mut out = encode_buffer(octets.len(), line_break);
        for (n, part) in octets.chunks(SLICE).enumerate() {
            if n > 0 {
                cx.native_poll()?;
                if line_break { out.push(b'\n'); }
            }
            encode_into(&mut out, part, line_break, pad, url);
        }
        Ok(out)
    })
}

fn encode(octets: &[u8], line_break: bool, pad: bool, url: bool) -> Vec<u8> {
    let mut out = encode_buffer(octets.len(), line_break);
    encode_into(&mut out, octets, line_break, pad, url);
    out
}

/// Reserve for padded groups and, when wrapping, one newline for each line after the first.
fn encode_buffer(len: usize, line_break: bool) -> Vec<u8> {
    let breaks = if line_break { len.saturating_sub(1) / (LINE_GROUPS * 3) } else { 0 };
    Vec::with_capacity(len.div_ceil(3) * 4 + breaks)
}

/// fns.c `base64_encode_1` over OCTETS, appended to OUT.
fn encode_into(out: &mut Vec<u8>, octets: &[u8], line_break: bool, pad: bool, url: bool) {
    let table = alphabet(url);
    for (group, chunk) in octets.chunks(3).enumerate() {
        if line_break && group > 0 && group % LINE_GROUPS == 0 { out.push(b'\n'); }
        let value = chunk.iter().enumerate().fold(0u32, |v, (i, &b)| v | u32::from(b) << (16 - 8 * i));
        let digits = chunk.len() + 1;
        for i in 0..4 {
            if i < digits { out.push(table[(value >> (18 - 6 * i) & 63) as usize]); }
            else if pad { out.push(b'='); }
        }
    }
}

/// The input a chunk at a time: when a chunk's bytes run out, the quit
/// probe is asked (out of line), then the next chunk follows. The decoder's
/// hot path is the slice iterator's own end test.
struct Input<'a> {
    all: &'a [u8],
    end: usize,
    bytes: std::iter::Copied<std::slice::Iter<'a, u8>>,
    stop: &'a crate::quit::NativeStop,
    stopped: bool,
}

impl Iterator for Input<'_> {
    type Item = u8;

    #[inline]
    fn next(&mut self) -> Option<u8> {
        match self.bytes.next() {
            Some(c) => Some(c),
            None => self.refill(),
        }
    }
}

impl<'a> Input<'a> {
    fn new(all: &'a [u8], stop: &'a crate::quit::NativeStop) -> Self {
        let end = CHECK.min(all.len());
        Self { all, end, bytes: all[..end].iter().copied(), stop, stopped: false }
    }
    #[cold]
    #[inline(never)]
    fn refill(&mut self) -> Option<u8> {
        if self.end == self.all.len() || self.stopped { return None; }
        if self.stop.due() { self.stopped = true; return None; }
        let from = self.end;
        self.end = (from + CHECK).min(self.all.len());
        self.bytes = self.all[from..self.end].iter().copied();
        self.bytes.next()
    }
}

/// fns.c `base64_decode_1` (unibyte result), None for invalid data, or for
/// a stop: STOP is asked once each 16 KB read, and a stop sets STOPPED.
fn decode(input: &[u8], url: bool, ignore_invalid: bool, stop: &crate::quit::NativeStop, stopped: &mut bool) -> Option<Vec<u8>> {
    let mut bytes = Input::new(input, stop);
    let decoded = decode_from(&mut bytes, input.len(), url, ignore_invalid);
    *stopped = bytes.stopped;
    decoded
}

/// fns.c `base64_decode_1` over BYTES, LENGTH of them.
fn decode_from<B: Iterator<Item = u8>>(bytes: &mut B, length: usize, url: bool, ignore_invalid: bool) -> Option<Vec<u8>> {
    // The next significant byte: whitespace, and with IGNORE-INVALID any
    // invalid byte, is skipped.
    let next = |bytes: &mut B| loop {
        let c = bytes.next()?;
        let v = digit(c, url);
        if !(v < 0 || (v == 0 && ignore_invalid)) { return Some((c, v)); }
    };
    let mut out = Vec::with_capacity(length / 4 * 3 + 3);
    let short = |out: Vec<u8>| if url || ignore_invalid { Some(out) } else { None };
    loop {
        let Some((_, v)) = next(bytes) else { return Some(out) };
        if v == 0 { return None; }
        let mut value = (v - 1).cast_unsigned() << 18;
        let (_, v) = next(bytes)?;
        if v == 0 { return None; }
        value += (v - 1).cast_unsigned() << 12;
        out.push(value.to_be_bytes()[1]);
        let Some((c, v)) = next(bytes) else { return short(out) };
        if c == b'=' {
            // "==": the second pad must follow, past whitespace only.
            loop {
                let c = bytes.next()?;
                if digit(c, url) >= 0 { if c != b'=' { return None; } break; }
            }
            continue;
        }
        if v == 0 { return None; }
        value += (v - 1).cast_unsigned() << 6;
        out.push(value.to_be_bytes()[2]);
        let Some((c, v)) = next(bytes) else { return short(out) };
        if c == b'=' { continue; }
        if v == 0 { return None; }
        value += (v - 1).cast_unsigned();
        out.push(value.to_be_bytes()[3]);
    }
}

/// Input bytes read between two asks of the quit probe.
const CHECK: usize = 1 << 14;

/// BYTES decoded: one check's worth or less whole, asking no quit probe,
/// in the caller's body; a longer input by `decoded_probed`.
#[inline]
fn decoded(cx: &mut Leaf<'_>, bytes: &[u8], url: bool, ignore_invalid: bool) -> std::result::Result<Vec<u8>, Fault> {
    if bytes.len() <= CHECK {
        return decode_from(&mut bytes.iter().copied(), bytes.len(), url, ignore_invalid)
            .ok_or_else(|| Fault::Error("Invalid base64 data".into()));
    }
    decoded_probed(cx, bytes, url, ignore_invalid)
}

/// BYTES decoded, inside the caller's own scope: the decode stops for the
/// quit probe, and the poll quits or, nothing to quit for after all, the
/// bytes are decoded again unpolled. Nothing is made before it ends.
#[cold]
#[inline(never)]
fn decoded_probed(cx: &mut Leaf<'_>, bytes: &[u8], url: bool, ignore_invalid: bool) -> std::result::Result<Vec<u8>, Fault> {
    cx.quittable(|cx| {
        let (stop, mut stopped) = (cx.native_stop(), false);
        let mut result = decode(bytes, url, ignore_invalid, &stop, &mut stopped);
        if stopped {
            cx.native_poll()?;
            result = decode_from(&mut bytes.iter().copied(), bytes.len(), url, ignore_invalid);
        }
        result.ok_or_else(|| Fault::Error("Invalid base64 data".into()))
    })
}

/// The octets of STRING: raw bytes as themselves, a multibyte non-ASCII
/// character refused.
fn octets(cx: &Leaf<'_>, string: Value) -> std::result::Result<Vec<u8>, Fault> {
    let view = cx.string_ref(string).ok_or_else(|| Fault::Wrong("stringp", string))?;
    if !view.is_multibyte() { return Ok(view.bytes.to_vec()); }
    view.chars().map(|code| {
        if (128..=crate::lstring::MAX_5_BYTE_CHAR).contains(&code) {
            Err(Fault::Error("Multibyte character in data for base64 encoding".into()))
        } else {
            Ok(crate::lstring::low_byte(code))
        }
    }).collect()
}

defsubr! { name = "base64-encode-string", gnu = "fns.c:4168", effect = Pure,
fn base64_encode_string(cx, string: Value; optional no_line_break: Value) {
    let octets = octets(cx, string)?;
    let text = encoded(cx, &octets, no_line_break == Value::NIL, true, false)?;
    Ok(cx.make_string(text, false))
}}

defsubr! { name = "base64url-encode-string", gnu = "fns.c:4179", effect = Pure,
fn base64url_encode_string(cx, string: Value; optional no_pad: Value) {
    let octets = octets(cx, string)?;
    let text = encoded(cx, &octets, false, no_pad == Value::NIL, true)?;
    Ok(cx.make_string(text, false))
}}

defsubr! { name = "base64-decode-string", gnu = "fns.c:4409", effect = Pure,
fn base64_decode_string(cx, string: Value; optional base64url: Value, ignore_invalid: Value) {
    let bytes = cx.string_bytes(string)?;
    let decoded = decoded(cx, &bytes, base64url != Value::NIL, ignore_invalid != Value::NIL)?;
    Ok(cx.make_string(decoded, false))
}}

// The region coders replace the text as fns.c does: the result is inserted
// at BEG and the old text deleted after it, each an ordinary change with its
// hooks (insertion first keeps the markers at BEG), then point is restored.
// Registers between the steps: [BEG, END, OLD-POINT, LENGTH].

fn position(v: Value) -> i64 { v.integer_value().expect("saved buffer position") }

/// Insert TEXT, the coded region BEG..END, at BEG, then delete the old text.
/// With SIGNALS, an empty TEXT still gets its after-change, which `insert`
/// skips: the decoder signals its insertion itself (fns.c:4391).
fn replace_region(cx: &mut Leaf<'_>, from: i64, to: i64, text: Value, length: i64, signals: bool) -> Next {
    let saved = vec![Value::expect_fixnum(from), Value::expect_fixnum(to), Value::expect_fixnum(cx.point_char()?), Value::expect_fixnum(length)];
    cx.goto_char_position(from)?;
    if length == 0 && signals && cx.after_change_runs(false, false)? {
        if super::insdel::half_missing(cx)? { return super::insdel::install_half(cx, signal_empty, saved); }
        return signal_empty(cx, Value::NIL, &saved);
    }
    let insert = crate::prim::subr_named("insert").expect("insert subr");
    Ok(Step::Call { f: insert, args: vec![text], then: inserted, saved })
}

fn signal_empty(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let args = vec![cx.current_buffer()?, saved[0], saved[0], Value::expect_fixnum(0)];
    Ok(Step::Call { f: cx.intern("romacs--after-change"), args, then: inserted, saved: saved.to_vec() })
}

fn inserted(_: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let (from, to, length) = (position(saved[0]), position(saved[1]), position(saved[3]));
    let delete = crate::prim::subr_named("delete-region").expect("delete-region subr");
    let args = vec![super::checked_fixnum(from + length)?, super::checked_fixnum(to + length)?];
    Ok(Step::Call { f: delete, args, then: deleted, saved: saved.to_vec() })
}

/// Point outside the region is restored exactly, inside it goes to BEG.
fn deleted(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    let (from, to, old, length) = (position(saved[0]), position(saved[1]), position(saved[2]), position(saved[3]));
    let point = if old >= to { old + length - (to - from) } else if old > from { from } else { old };
    let (_, begv, zv) = cx.point_extent()?;
    cx.goto_char_position(point.clamp(begv, zv))?;
    Ok(Step::Done(saved[3]))
}

fn encode_region(cx: &mut Leaf<'_>, beg: Value, end: Value, line_break: bool, pad: bool, url: bool) -> Next {
    let (from, to) = cx.validate_region(beg, end)?;
    let text = cx.region_text(from, to)?;
    // Encoded before the region changes.
    let octets = octets(cx, text)?;
    let encoded = encoded(cx, &octets, line_break, pad, url)?;
    let length = crate::coordinates::text_count(encoded.len());
    let text = cx.make_string(encoded, false);
    replace_region(cx, from, to, text, length, false)
}

defsubr! { name = "base64-encode-region", gnu = "fns.c:4081", effect = Global,
fn base64_encode_region(cx, beg: Value, end: Value; optional no_line_break: Value) -> Next {
    encode_region(cx, beg, end, no_line_break == Value::NIL, true, false)
}}

defsubr! { name = "base64url-encode-region", gnu = "fns.c:4099", effect = Global,
fn base64url_encode_region(cx, beg: Value, end: Value; optional no_pad: Value) -> Next {
    encode_region(cx, beg, end, false, no_pad == Value::NIL, true)
}}

// The decoded octets go in as a unibyte string: a multibyte buffer takes
// each octet above 127 as a raw-byte character, as GNU does.
defsubr! { name = "base64-decode-region", gnu = "fns.c:4334", effect = Global,
fn base64_decode_region(cx, beg: Value, end: Value; optional base64url: Value, ignore_invalid: Value) -> Next {
    let (from, to) = cx.validate_region(beg, end)?;
    let text = cx.region_text(from, to)?;
    let bytes = cx.string_bytes(text)?;
    // Decoded before the region changes.
    let decoded = decoded(cx, &bytes, base64url != Value::NIL, ignore_invalid != Value::NIL)?;
    let length = crate::coordinates::text_count(decoded.len());
    let text = cx.make_string(decoded, false);
    replace_region(cx, from, to, text, length, true)
}}

#[cfg(test)]
mod tests {
    use super::{decode_from, encode};

    #[test]
    fn decode_all_octets_and_both_short_groups() {
        let bytes: Vec<_> = (u8::MIN..=u8::MAX).collect();
        for length in 254..=256 {
            let input = &bytes[..length];
            for (url, pad) in [(false, true), (true, true), (true, false)] {
                let text = encode(input, true, pad, url);
                let decoded = decode_from(&mut text.iter().copied(), text.len(), url, false);
                assert_eq!(decoded.as_deref(), Some(input));
            }
        }
    }

    #[test]
    fn raw_bytes_encode_but_non_ascii_multibyte_text_does_not() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let result = vm.eval_source_raw(r#"(list
            (base64-encode-string (unibyte-string 0 128 255))
            (base64-encode-string (string #x3fff80 #x3fffff))
            (base64url-encode-string (unibyte-string 255 254) t)
            (condition-case e (base64-encode-string "é") (error e)))"#)?;
        assert_eq!(vm.display(result)?,
            r#"("AID/" "gP8=" "__4" (error "Multibyte character in data for base64 encoding"))"#);
        Ok(())
    }

    #[test]
    fn coded_regions_restore_point_across_insert_and_delete() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        vm.set_collection_floor(1);
        let result = vm.eval_source_raw(r#"(with-temp-buffer
            (insert "afooZ") (goto-char 3)
            (list (base64-encode-region 2 5) (point) (buffer-string)
                  (base64-decode-region 2 6) (point) (buffer-string)))"#)?;
        assert_eq!(vm.display(result)?, r#"(4 2 "aZm9vZ" 3 2 "afooZ")"#);
        Ok(())
    }
}
