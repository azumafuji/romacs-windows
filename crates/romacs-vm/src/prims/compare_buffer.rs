//! GNU editfns.c compare-buffer-substrings.
use super::*;
use crate::coordinates::CharOffset;

/// Bytes or characters compared between two quit polls.
const CHUNK: usize = 1 << 12;

struct Span {
    buffer: Value,
    from: usize,
    to: usize,
    start_char: usize,
    chars: usize,
    multibyte: bool,
}

#[derive(Clone, Copy)]
struct CanonFold {
    table: Value,
    native: bool,
}

enum Batch {
    Continue(usize, usize),
    NeedCanon(usize, usize),
    Diff(i64),
    Done,
}

fn fix_position(cx: &Leaf<'_>, v: Value) -> std::result::Result<i64, Fault> {
    if let Some(n) = v.integer_value() { return Ok(n); }
    match cx.marker_position(v) {
        Some(Some(n)) => return Ok(n),
        Some(None) => return Err(Fault::Error("Marker does not point anywhere".into())),
        None => {}
    }
    match cx.bigint_value(v) {
        Some(n) if n.sign() == num_bigint::Sign::Minus => Ok(Value::MIN_FIXNUM),
        Some(_) => Ok(Value::MAX_FIXNUM),
        None => Err(Fault::Wrong("integer-or-marker-p", v)),
    }
}

fn resolve_span(cx: &mut Leaf<'_>, buffer: Value, start: Value, end: Value) -> std::result::Result<Span, Fault> {
    let buffer = if buffer == Value::NIL {
        cx.current_buffer()?
    } else {
        let found = cx.lifecycle_get(buffer)?;
        if found == Value::NIL {
            return Err(Fault::Error(match cx.vm_mut().str_view(buffer) {
                Some(_) => format!("No buffer named {}", cx.string_text(buffer)?),
                None => "Invalid buffer argument".into(),
            }));
        }
        if !cx.lifecycle_live_p(found) {
            return Err(Fault::Error("Selecting deleted buffer".into()));
        }
        found
    };
    let pos = |cx: &Leaf<'_>, v: Value, default: i64| if v == Value::NIL { Ok(default) } else { fix_position(cx, v) };
    let (begv, zv, multibyte) = {
        let text = cx.vm_mut().text(buffer).map_err(Fault::Error)?;
        let (b, z) = text.bounds().map_err(Fault::Error)?;
        (b, z, text.multibyte())
    };
    let (s, e) = (pos(cx, start, begv)?, pos(cx, end, zv)?);
    let (s, e) = (s.min(e), s.max(e));
    if !(begv <= s && e <= zv) {
        return Err(Fault::Range(start, end));
    }
    let text = cx.vm_mut().text(buffer).map_err(Fault::Error)?;
    let start_char = (s - 1) as usize;
    let from = text.byte_of_char(CharOffset(start_char)).map_err(Fault::Error)?.0;
    let to = text.byte_of_char(CharOffset((e - 1) as usize)).map_err(Fault::Error)?.0;
    Ok(Span { buffer, from, to, start_char, chars: (e - s) as usize, multibyte })
}

#[inline]
fn next_code(cursor: &mut romacs_store::text::Cursor<'_>, pos: &mut usize, multibyte: bool) -> Option<u32> {
    let (code, width) = cursor.char_at(*pos)?;
    *pos += width;
    Some(if !multibyte && code >= 0x80 { code + crate::lstring::BYTE8_OFFSET } else { code })
}

#[inline]
fn canon_code(reader: &crate::char_table::TableReader<'_>, native: bool, code: u32) -> std::result::Result<u32, Fault> {
    let value = reader.get(code).map_err(Fault::Error)?;
    if native && value == Value::NIL {
        return Ok(if code < 128 { code } else { romacs_regex::CaseTranslation::canonicalize_char(code) });
    }
    Ok(value.integer_value().filter(|&n| n >= 0).map_or(code, |n| n as u32))
}

#[inline]
fn diff_at(a: u32, b: u32, char_offset: usize) -> i64 {
    if a < b { -1 - char_offset as i64 } else { char_offset as i64 + 1 }
}

fn ensure_canon(cx: &mut Leaf<'_>, canon: &mut Option<CanonFold>) -> std::result::Result<CanonFold, Fault> {
    if let Some(c) = *canon {
        return Ok(c);
    }
    let table = cx.completion_case_canon()?;
    let native = cx.native_case_mapping(table, 2);
    cx.vm_mut().flatten_table(table);
    let built = CanonFold { table, native };
    *canon = Some(built);
    Ok(built)
}

fn compare_char_step(
    t1: &romacs_store::Text,
    (cur1, cur2): (&mut romacs_store::text::Cursor<'_>, &mut romacs_store::text::Cursor<'_>),
    (s1, s2): (&Span, &Span),
    (p1, p2): (&mut usize, &mut usize),
    fold: bool,
    canon: Option<(&crate::char_table::TableReader<'_>, bool)>,
) -> std::result::Result<Option<Batch>, Fault> {
    let (prev1, prev2) = (*p1, *p2);
    let Some(a) = next_code(cur1, p1, s1.multibyte) else { return Ok(Some(Batch::Done)); };
    let Some(b) = next_code(cur2, p2, s2.multibyte) else { return Ok(Some(Batch::Done)); };
    if a == b {
        return Ok(None);
    }
    let (a, b) = if fold {
        let Some((reader, native)) = canon else {
            return Ok(Some(Batch::NeedCanon(prev1, prev2)));
        };
        (canon_code(reader, native, a)?, canon_code(reader, native, b)?)
    } else {
        (a, b)
    };
    if a != b {
        return Ok(Some(Batch::Diff(diff_at(a, b, t1.char_of_byte(prev1) - s1.start_char))));
    }
    Ok(None)
}

fn compare_same_mode_batch(
    (t1, t2): (&romacs_store::Text, &romacs_store::Text),
    (s1, s2): (&Span, &Span),
    (mut p1, mut p2): (usize, usize),
    fold: bool,
    canon: Option<(&crate::char_table::TableReader<'_>, bool)>,
) -> std::result::Result<Batch, Fault> {
    let (mut cur1, mut cur2, mut budget) = (t1.cursor(), t2.cursor(), CHUNK);
    while p1 < s1.to && p2 < s2.to && budget > 0 {
        let (Some((b1, off1)), Some((b2, off2))) = (cur1.internal_bytes_at(p1), cur2.internal_bytes_at(p2)) else {
            if let Some(stop) = compare_char_step(t1, (&mut cur1, &mut cur2), (s1, s2), (&mut p1, &mut p2), fold, canon)? {
                return Ok(stop);
            }
            budget = budget.saturating_sub(1);
            continue;
        };
        let a = &b1[p1 - off1..(s1.to - off1).min(b1.len())];
        let b = &b2[p2 - off2..(s2.to - off2).min(b2.len())];
        let max_n = a.len().min(b.len());
        let mut n = max_n.min(budget);
        if s1.multibyte && n < max_n {
            while n > 0 && (a[n] & 0xC0) == 0x80 { n -= 1; }
            if n == 0 { break; }
        }
        if a[..n] == b[..n] {
            p1 += n;
            p2 += n;
            budget -= n;
            continue;
        }
        let Some(mut cs) = a[..n].iter().zip(&b[..n]).position(|(x, y)| x != y) else { continue };
        if s1.multibyte {
            while cs > 0 && (a[cs] & 0xC0) == 0x80 { cs -= 1; }
        }
        p1 += cs;
        p2 += cs;
        if let Some(stop) = compare_char_step(t1, (&mut cur1, &mut cur2), (s1, s2), (&mut p1, &mut p2), fold, canon)? {
            return Ok(stop);
        }
        budget = budget.saturating_sub(cs.max(1));
    }
    Ok(if p1 >= s1.to || p2 >= s2.to { Batch::Done } else { Batch::Continue(p1, p2) })
}

fn compare_mixed_batch(
    (t1, t2): (&romacs_store::Text, &romacs_store::Text),
    (s1, s2): (&Span, &Span),
    (mut p1, mut p2): (usize, usize),
    fold: bool,
    canon: Option<(&crate::char_table::TableReader<'_>, bool)>,
) -> std::result::Result<Batch, Fault> {
    let (mut cur1, mut cur2) = (t1.cursor(), t2.cursor());
    for _ in 0..CHUNK {
        if p1 >= s1.to || p2 >= s2.to {
            return Ok(Batch::Done);
        }
        if let Some(stop) = compare_char_step(t1, (&mut cur1, &mut cur2), (s1, s2), (&mut p1, &mut p2), fold, canon)? {
            return Ok(stop);
        }
    }
    Ok(if p1 >= s1.to || p2 >= s2.to { Batch::Done } else { Batch::Continue(p1, p2) })
}

defsubr! { name = "compare-buffer-substrings", gnu = "editfns.c:1752", effect = Reads,
fn compare_buffer_substrings(cx, buffer1: Value, start1: Value, end1: Value, buffer2: Value, start2: Value, end2: Value) {
    let fold = cx.intern("case-fold-search");
    let fold = cx.variable_value(fold)?.is_some_and(|v| v != Value::NIL);
    let s1 = resolve_span(cx, buffer1, start1, end1)?;
    let s2 = resolve_span(cx, buffer2, start2, end2)?;
    let (mut p1, mut p2, mut canon, mut polled) = (s1.from, s2.from, None::<CanonFold>, false);
    while p1 < s1.to && p2 < s2.to {
        if polled { cx.quittable(Leaf::native_poll)?; }
        polled = true;
        let step = {
            let vm = &*cx.vm_mut();
            let t1 = vm.text(s1.buffer).map_err(Fault::Error)?.store_text();
            let t2 = vm.text(s2.buffer).map_err(Fault::Error)?.store_text();
            let reader = canon.map(|c| (vm.char_table_reader(c.table), c.native));
            let reader_ref = reader.as_ref().map(|(r, n)| (r, *n));
            if s1.multibyte == s2.multibyte {
                compare_same_mode_batch((t1, t2), (&s1, &s2), (p1, p2), fold, reader_ref)?
            } else {
                compare_mixed_batch((t1, t2), (&s1, &s2), (p1, p2), fold, reader_ref)?
            }
        };
        match step {
            Batch::Continue(n1, n2) => { p1 = n1; p2 = n2; }
            Batch::NeedCanon(n1, n2) => { p1 = n1; p2 = n2; ensure_canon(cx, &mut canon)?; polled = false; }
            Batch::Diff(d) => return Value::integer(d).map_err(Fault::Error),
            Batch::Done => break,
        }
    }
    let n = s1.chars.min(s2.chars) as i64;
    Value::integer(match s1.chars.cmp(&s2.chars) {
        std::cmp::Ordering::Greater => n + 1,
        std::cmp::Ordering::Less => -n - 1,
        std::cmp::Ordering::Equal => 0,
    }).map_err(Fault::Error)
}}
