//! GNU editfns.c compare-buffer-substrings.
use super::{Leaf, Value};
use crate::coordinates::CharOffset;
use std::cmp::Ordering;

/// Characters compared whole at a time, and between two polls.
const CHUNK: usize = 1 << 12;

/// GNU signs the one-based position of the first mismatch by the ordering.
fn comparison(order: Ordering, offset: usize) -> Value {
    Value::expect_fixnum(match order {
        Ordering::Less => -CharOffset(offset).position(),
        Ordering::Greater => CharOffset(offset).position(),
        Ordering::Equal => 0,
    })
}

defsubr! { name = "compare-buffer-substrings", gnu = "editfns.c:1752", effect = Reads,
fn compare_buffer_substrings(cx, buffer1: Value, start1: Value, end1: Value, buffer2: Value, start2: Value, end2: Value) {
    let fold = cx.intern("case-fold-search");
    let fold = cx.variable_value(fold)?.is_some_and(|v| v != Value::NIL);
    let first = cx.buffer_substring_codes(buffer1, start1, end1)?;
    let second = cx.buffer_substring_codes(buffer2, start2, end2)?;
    // GNU translates both through the current buffer's case_canon_table
    // when folding; equal characters need no translation.
    let mut canon = None;
    // Equal runs are compared whole; only a run that differs is walked. A
    // read: it stops anywhere, polled a chunk at a time.
    let common = first.len().min(second.len());
    for start in (0..common).step_by(CHUNK) {
        if start != 0 { cx.quittable(Leaf::native_poll)?; }
        let end = (start + CHUNK).min(common);
        if first[start..end] == second[start..end] { continue; }
        for n in start..end {
            let (a, b) = (first[n], second[n]);
            if a == b { continue; }
            let (a, b) = if fold {
                let table = match &canon {
                    Some(table) => table,
                    None => canon.insert(cx.case_canon_translation()?),
                };
                (table.translate(a), table.translate(b))
            } else { (a, b) };
            if a != b { return Ok(comparison(a.cmp(&b), n)); }
        }
    }
    Ok(comparison(first.len().cmp(&second.len()), common))
}}
