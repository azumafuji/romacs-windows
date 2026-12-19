//! Character positions that one or more coding systems cannot encode.
use super::{Leaf, Next, Step, Value};

// Fcheck_coding_system first defines a coding system declared lazily.
defsubr! { name = "unencodable-char-position", gnu = "coding.c:9209", effect = Global,
fn unencodable_char_position(cx, start: Value, end: Value, coding: Value; optional count: Value, string: Value) -> Next {
    let saved = vec![start, end, coding, count, string];
    if coding != Value::NIL && cx.coding_spec(coding)? == Value::NIL {
        return super::coding::realize(cx, coding, saved, checked);
    }
    checked(cx, Value::NIL, &saved)
}}

fn checked(cx: &mut Leaf<'_>, _: Value, saved: &[Value]) -> Next {
    cx.quittable(|cx| cx.unencodable_char_position(saved[0], saved[1], saved[2], saved[3], saved[4])).map(Step::Done)
}

defsubr! { name = "check-coding-systems-region", gnu = "coding.c:9322", effect = Reads,
fn check_coding_systems_region(cx, start: Value, end: Value, coding_system_list: Value) {
    cx.quittable(|cx| cx.check_coding_systems_region(start, end, coding_system_list))
}}
