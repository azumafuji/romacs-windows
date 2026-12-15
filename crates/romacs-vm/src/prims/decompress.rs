//! GNU decompress.c: zlib-available-p and zlib-decompress-region. zlib's
//! inflate with `MAX_WBITS` + 32 (gzip or zlib framing, detected) is the
//! framing parsed here around flate2's raw DEFLATE, so consumption and
//! partial output follow zlib's: a truncated stream keeps what it decoded
//! and leaves no input unread; a bad header stops where zlib stops.
use super::change::position;
use super::{Fault, Leaf, Next, Step, Value};

defsubr! { name = "zlib-available-p", gnu = "decompress.c:202", effect = Pure,
fn zlib_available_p(_cx) -> Value { Value::TRUE }}

// decompress.c:223. The decompressed bytes go in after the region and the
// region is then deleted, one change for the hooks (romacs--decompressed in
// lisp/vm/insdel.el); point returns to where it was, clipped to the new
// end, however the hooks exit. On failure the region stays and the value
// is nil, or with ALLOW-PARTIAL the decoded part replaces it and the value
// is the count of unread bytes.
defsubr! { name = "zlib-decompress-region", gnu = "decompress.c:223", effect = Global,
fn zlib_decompress_region(cx, start: Value, end: Value; optional allow_partial: Value) -> Next {
    let (from, to) = cx.validate_region(start, end)?;
    if cx.buffer_multibyte()? {
        return Err(Fault::Error("This function can be called only in unibyte buffers".into()));
    }
    let text = cx.region_text(from, to)?;
    let view = cx.string_ref(text).ok_or_else(|| Fault::Wrong("stringp", text))?;
    let input = view.bytes();
    let inflated = inflate(input);
    let (result, replacement) = if inflated.complete { (Value::TRUE, cx.make_string(inflated.out, false)) }
        else if allow_partial != Value::NIL {
            (super::checked_fixnum(input.len() - inflated.consumed)?, cx.make_string(inflated.out, false))
        } else { (Value::NIL, Value::NIL) };
    let args = vec![Value::expect_fixnum(from), Value::expect_fixnum(to), replacement, result];
    if super::insdel::half_missing(cx)? {
        return super::insdel::install_half(cx, |cx, _, saved| Ok(decompressed(cx, saved.to_vec())), args);
    }
    Ok(decompressed(cx, args))
}}

fn decompressed(cx: &mut Leaf<'_>, args: Vec<Value>) -> Step {
    Step::Call { f: cx.intern("romacs--decompressed"), args, then: super::RETURNED, saved: vec![] }
}

// zlib-decompress-region's modify_text of FROM..TO: the before hooks, the
// deactivated mark, then the modification bookkeeping, which GNU does even
// when decompression fails. The value is (INHIBITED . OVERLAYS) for
// `romacs--decompress-change'.
defsubr! { name = "romacs--decompress-prepare", gnu = "decompress.c:263", effect = Global,
fn decompress_prepare(cx, from: Value, to: Value) -> Next {
    let (start, end) = (position(from)?, position(to)?);
    let prepared = cx.prepare_change(start, end)?;
    let saved = vec![from, to, Value::from_bool(prepared.inhibited)];
    if !prepared.runs_before() { return modified(cx, Value::NIL, &saved); }
    let buffer = cx.current_buffer()?;
    let hooks = cx.list(&prepared.modification_hooks);
    let undoable = Value::from_bool(prepared.undo_notice_due());
    let args = vec![buffer, from, to, hooks, undoable, from];
    Ok(Step::Call { f: cx.intern("romacs--before-change"), args, then: modified, saved })
}}

fn modified(cx: &mut Leaf<'_>, before: Value, saved: &[Value]) -> Next {
    let overlays = super::insdel::found_overlays(cx, before);
    cx.change_deactivates_mark(saved[2] != Value::NIL)?;
    cx.modify_text(position(saved[0])?, position(saved[1])?)?;
    Ok(Step::Done(cx.cons(saved[2], overlays)))
}

// Then, with point at TO, the bytes TEXT inserted there (markers at TO
// stay before them unless they advance) and FROM..TO deleted, and
// signal_after_change. A nil TEXT changes nothing, but the after hooks
// still balance the before hooks, as GNU's unwind's do. PREPARED is
// `romacs--decompress-prepare''s value.
defsubr! { name = "romacs--decompress-change", gnu = "decompress.c:263", effect = Global,
fn decompress_change(cx, from: Value, to: Value, text: Value, prepared: Value) -> Next {
    let (from, to) = (position(from)?, position(to)?);
    let overlays = cx.pair(prepared).map_or(Value::NIL, |(_, overlays)| overlays);
    cx.goto_char_position(to)?;
    let changed_end = if text == Value::NIL { to } else {
        let inserted = if cx.string_chars(text) == Some(0) { 0 } else { cx.insert_change(text, false, false)? };
        cx.goto_char_position(to)?;
        cx.delete_change(from, to, false)?;
        from + inserted
    };
    if !cx.after_change_runs(overlays != Value::NIL, false)? { return Ok(Step::Done(Value::NIL)); }
    let buffer = cx.current_buffer()?;
    let args = vec![buffer, Value::expect_fixnum(from), Value::expect_fixnum(changed_end),
        Value::expect_fixnum(to - from), Value::NIL, Value::NIL, overlays];
    Ok(Step::Call { f: cx.intern("romacs--after-change"), args, then: super::RETURNED, saved: vec![] })
}}

/// inflate's work on one input: the bytes it produced, the input bytes it
/// read, and whether it reached `Z_STREAM_END`.
struct Inflated { out: Vec<u8>, consumed: usize, complete: bool }

/// Where a framing header leaves inflate.
enum Header {
    /// The DEFLATE data starts here.
    Body(usize),
    /// The input ends inside the header: zlib read it all and waits.
    Short,
    /// zlib refuses the header after reading this many bytes.
    Bad(usize),
}

fn inflate(input: &[u8]) -> Inflated {
    let gzip = input.starts_with(&[0x1f, 0x8b]);
    let stop = |out: Vec<u8>, consumed: usize| Inflated { out, consumed, complete: false };
    let start = match if gzip { gzip_header(input) } else { zlib_header(input) } {
        Header::Body(at) => at,
        Header::Short => return stop(Vec::new(), input.len()),
        Header::Bad(at) => return stop(Vec::new(), at),
    };
    let mut raw = flate2::Decompress::new(false);
    let mut out = Vec::new();
    let body = &input[start..];
    let mut read = 0;
    let mut at = loop {
        out.reserve(16 * 1024);
        let wrote = out.len();
        let status = raw.decompress_vec(&body[read..], &mut out, flate2::FlushDecompress::None);
        // The decoder consumes only this member's input slice.
        let Ok(next) = usize::try_from(raw.total_in()) else { return stop(out, input.len()) };
        match status {
            Ok(flate2::Status::StreamEnd) => break start + next,
            Ok(_) if next == read && out.len() == wrote => return stop(out, input.len()),
            Ok(_) => read = next,
            Err(_) => return stop(out, start + next),
        }
    };
    // A trailer field is checked only after it has been consumed in full.
    let (checksum, size) = if gzip {
        let mut crc = flate2::Crc::new();
        crc.update(&out);
        // RFC 1952 ISIZE is the uncompressed length modulo 2^32.
        (crc.sum().to_le_bytes(), Some(crc.amount().to_le_bytes()))
    } else {
        (adler32(&out).to_be_bytes(), None)
    };
    for check in std::iter::once(checksum).chain(size) {
        let Some(field) = input.get(at..at + 4) else { return stop(out, input.len()) };
        at += 4;
        if field != check { return stop(out, at); }
    }
    Inflated { out, consumed: at, complete: true }
}

/// RFC 1950's two header bytes, then a preset dictionary's id, which zlib
/// asks for (`Z_NEED_DICT`) instead of inflating.
fn zlib_header(input: &[u8]) -> Header {
    let [cmf, flg, ..] = *input else { return Header::Short };
    if (u16::from(cmf) << 8 | u16::from(flg)) % 31 != 0 || cmf & 0x0f != 8 || (cmf >> 4) + 8 > 15 {
        return Header::Bad(2);
    }
    if flg & 0x20 == 0 { return Header::Body(2); }
    if input.len() < 6 { Header::Short } else { Header::Bad(6) }
}

/// RFC 1952's member header: magic, method and flags, then the optional
/// extra field, name, comment and header CRC.
fn gzip_header(input: &[u8]) -> Header {
    let [_, _, method, flags, ..] = *input else { return Header::Short };
    if method != 8 || flags & 0xe0 != 0 { return Header::Bad(4); }
    let mut at = 10;
    if input.len() < at { return Header::Short; }
    if flags & 0x04 != 0 {
        let Some(len) = input.get(at..at + 2) else { return Header::Short };
        at += 2 + usize::from(u16::from_le_bytes([len[0], len[1]]));
        if input.len() < at { return Header::Short; }
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            let Some(nul) = input[at..].iter().position(|&b| b == 0) else { return Header::Short };
            at += nul + 1;
        }
    }
    if flags & 0x02 != 0 {
        let Some(field) = input.get(at..at + 2) else { return Header::Short };
        let mut crc = flate2::Crc::new();
        crc.update(&input[..at]);
        if u16::from_le_bytes([field[0], field[1]]) != (crc.sum() & 0xffff) as u16 { return Header::Bad(at + 2); }
        at += 2;
    }
    Header::Body(at)
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in bytes.chunks(5552) {
        for &byte in chunk { a += u32::from(byte); b += a; }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

#[test]
fn inflate_accounts_for_partial_and_corrupt_trailers() {
    // zlib and gzip members containing "abc", each followed by "nxt".
    for member in [
        &b"\x78\x9cKLJ\x06\0\x02M\x01\x27nxt"[..],
        &b"\x1f\x8b\x08\0\0\0\0\0\x02\xffKLJ\x06\0\xc2A$5\x03\0\0\0nxt"[..],
    ] {
        let end = member.len() - 3;
        let full = inflate(member);
        assert!(full.complete);
        assert_eq!(full.out, b"abc");
        assert_eq!(full.consumed, end);

        let truncated = inflate(&member[..end - 1]);
        assert!(!truncated.complete);
        assert_eq!(truncated.out, b"abc");
        assert_eq!(truncated.consumed, end - 1);

        let mut damaged = member.to_vec();
        damaged[end - 1] ^= 1;
        let bad = inflate(&damaged);
        assert!(!bad.complete);
        assert_eq!(bad.out, b"abc");
        assert_eq!(bad.consumed, end);
    }
}
