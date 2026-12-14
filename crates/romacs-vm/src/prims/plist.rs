//! GNU fns.c property-list mutation. Symbol `put` additionally owns its
//! symbol slot and image-copy policy; here the caller's cons identity is kept.
use super::{Fault, Leaf, Next, Step, Value};
use super::fns_equal::{for_each_tail_step, next_tail};

defsubr! { name = "plist-put", gnu = "fns.c:2667", effect = Global,
fn plist_put(cx, plist: Value, prop: Value, val: Value; optional predicate: Value) -> Next {
    scan(cx, &[plist, prop, val, predicate, plist, Value::NIL, plist, Value::expect_fixnum(0)])
}}

// All cursor state lives in traced continuation registers across PREDICATE.
// GNU reads the cursor's cdr again AFTER calling the predicate, so a callback
// can change the cell that is written or traversed.
fn scan(cx: &mut Leaf<'_>, state: &[Value]) -> Next {
    let [plist, prop, val, predicate, mut tail, mut prev, mut tortoise, count] =
        *<&[Value; 8]>::try_from(state).expect("plist-put saves eight registers");
    let mut steps = count.integer_value().expect("saved walk count");
    while let Some((key, rest)) = cx.pair(tail) {
        if cx.pair(rest).is_none() { break; }
        if predicate != Value::NIL {
            return Ok(Step::Call {
                f: predicate,
                args: vec![key, prop],
                then: tested,
                saved: vec![plist, prop, val, predicate, tail, prev, tortoise,
                            Value::expect_fixnum(steps)],
            });
        }
        if cx.eq(key, prop) {
            cx.setcar(rest, val)?;
            return Ok(Step::Done(plist));
        }
        prev = tail;
        (tail, tortoise, steps) = for_each_tail_step(cx, rest, tortoise, steps)?;
    }
    if tail != Value::NIL { return Err(Fault::Wrong("plistp", plist)); }
    let pair = cx.cons(val, Value::NIL);
    let pair = cx.cons(prop, pair);
    if prev == Value::NIL { return Ok(Step::Done(pair)); }
    let rest = cx.pair(prev).ok_or_else(|| Fault::Wrong("listp", prev))?.1;
    cx.setcdr(rest, pair)?;
    Ok(Step::Done(plist))
}

fn tested(cx: &mut Leaf<'_>, matched: Value, saved: &[Value]) -> Next {
    let mut state = <[Value; 8]>::try_from(saved).expect("plist-put saves eight registers");
    let rest = cx.pair(state[4]).ok_or_else(|| Fault::Wrong("listp", state[4]))?.1;
    if matched != Value::NIL {
        cx.setcar(rest, state[2])?;
        return Ok(Step::Done(state[0]));
    }
    // A predicate can destroy the pair GNU subsequently accesses unchecked.
    // Refuse that malformed state rather than panic in the cons-only walker.
    if cx.pair(rest).is_none() { return Err(Fault::Wrong("plistp", state[0])); }
    let (tail, tortoise, steps) = for_each_tail_step(
        cx, rest, state[6], state[7].integer_value().expect("saved walk count"))?;
    state[5] = state[4];
    state[4] = tail;
    state[6] = tortoise;
    state[7] = Value::expect_fixnum(steps);
    scan(cx, &state)
}

defsubr! { name = "plist-get", gnu = "fns.c:2609", effect = Global,
fn plist_get(cx, plist: Value, prop: Value; optional predicate: Value) -> Step {
    get_scan(cx, prop, predicate, plist, plist, 0)
}}

// GNU Fplist_get: FOR_EACH_TAIL_SAFE over PROP VALUE pairs, so a dotted
// or circular PLIST ends the walk with nil instead of signalling. A
// predicate's cursor lives in traced continuation registers.
fn get_scan(cx: &Leaf<'_>, prop: Value, predicate: Value,
            mut tail: Value, mut tortoise: Value, mut steps: i64) -> Step {
    while let Some((key, rest)) = cx.pair(tail) {
        let Some((value, cdr)) = cx.pair(rest) else { break };
        if predicate != Value::NIL {
            return Step::Call {
                f: predicate,
                args: vec![key, prop],
                then: get_tested,
                saved: vec![prop, predicate, tail, tortoise, Value::expect_fixnum(steps)],
            };
        }
        if cx.eq(key, prop) { return Step::Done(value); }
        let Some(next) = next_tail(cdr, tortoise, steps) else { break };
        (tail, tortoise, steps) = next;
    }
    Step::Done(Value::NIL)
}

fn get_tested(cx: &mut Leaf<'_>, matched: Value, saved: &[Value]) -> Next {
    let &[prop, predicate, tail, tortoise, count] = saved else {
        unreachable!("plist-get saves five registers")
    };
    // GNU reads XCDR (tail) again after the call; a predicate that broke
    // that pair leaves a malformed list, refused rather than read.
    let rest = cx.pair(tail).ok_or_else(|| Fault::Wrong("plistp", tail))?.1;
    let (value, cdr) = cx.pair(rest).ok_or_else(|| Fault::Wrong("plistp", rest))?;
    if matched != Value::NIL { return Ok(Step::Done(value)); }
    let steps = count.integer_value().expect("saved walk count");
    let Some((tail, tortoise, steps)) = next_tail(cdr, tortoise, steps) else {
        return Ok(Step::Done(Value::NIL));
    };
    Ok(get_scan(cx, prop, predicate, tail, tortoise, steps))
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn plist_get_uses_the_cdr_left_by_each_predicate() {
        let mut vm = Vm::new();
        vm.set_gc_moving(true);
        let form = "(let ((p (list 'a 1 'b 2)))
                      (plist-get p 'b
                        (lambda (key wanted)
                          (if (eq key 'a)
                              (setcdr p (list 3 'b 4))
                            (setcdr (cdr (cdr p)) (list 5)))
                          (garbage-collect)
                          (eq key wanted))))";
        assert_eq!(vm.eval_source(form).unwrap().as_integer().unwrap(), 5);
        assert!(vm.heap_stats().collections > 0);
    }
}
