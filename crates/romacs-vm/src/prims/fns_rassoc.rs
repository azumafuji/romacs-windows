//! GNU fns.c:2062, reverse association using structural equality.
use super::{Fault, Value};
use crate::annotations::TailWalk;

defsubr! { name = "rassoc", gnu = "fns.c:2062", effect = Pure,
fn rassoc(cx, key: Value, alist: Value) {
    let mut tail = alist;
    let mut walk = TailWalk::new(alist);
    while let Some((entry, cdr)) = cx.pair(tail) {
        if let Some((_, value)) = cx.pair(entry) && super::fns_equal::equal(cx, value, key)? {
            return Ok(entry);
        }
        tail = cdr;
        if walk.cycle(tail) { return Err(Fault::Circular(tail)); }
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", alist)); }
    Ok(Value::NIL)
}}
