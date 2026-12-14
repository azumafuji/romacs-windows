//! GNU editfns.c compare-buffer-substrings.
use super::{Leaf, Value};

defsubr! { name = "compare-buffer-substrings", gnu = "editfns.c:1752", effect = Reads,
fn compare_buffer_substrings(cx, buffer1: Value, start1: Value, end1: Value, buffer2: Value, start2: Value, end2: Value) {
    let mut comparison = cx.substring_comparison([buffer1, start1, end1], [buffer2, start2, end2])?;
    loop {
        if let Some(value) = comparison.next_chunk(cx)? { return Ok(value); }
        cx.quittable(Leaf::native_poll)?;
    }
}}
