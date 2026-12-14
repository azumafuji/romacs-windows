//! Plain leaf sequence operations, following GNU src/fns.c.
use super::{Fault, Leaf, Out, Value};
use super::fns_equal::{for_each_tail_step, tail_poll_due};
use crate::annotations::TailWalk;

defsubr! { name = "memql", gnu = "fns.c:1933", effect = Pure,
fn memql(cx, elt: Value, list: Value) {
    search(cx, elt, list, false)
}}

defsubr! { name = "rassq", gnu = "fns.c:2049", effect = Pure,
fn rassq(cx, key: Value, alist: Value) {
    search(cx, key, alist, true)
}}

// GNU FOR_EACH_TAIL (lisp.h:5839-5904) reports the detecting tail,
// not necessarily the original list. Preserve its delayed tortoise movement.
fn search(cx: &Leaf<'_>, key: Value, list: Value, alist: bool) -> Out {
    let mut tail = list;
    let mut walk = TailWalk::new(list);
    while let Some((car, cdr)) = cx.pair(tail) {
        if alist {
            if let Some((_, value)) = cx.pair(car) && cx.eq(key, value) { return Ok(car); }
        } else if cx.eql(key, car) {
            return Ok(tail);
        }
        tail = cdr;
        if walk.cycle(tail) { return Err(Fault::Circular(tail)); }
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", list)); }
    Ok(Value::NIL)
}

defsubr! { name = "delq", gnu = "fns.c:2081", effect = MutatesArgs,
fn delq(cx, elt: Value, list: Value) {
    delete_eq(cx, elt, list)
}}

defsubr! { name = "ntake", gnu = "fns.c:1712", effect = MutatesArgs,
fn ntake(cx, n: Value, list: Value) {
    truncate(cx, n, list)
}}

// GNU Fnconc: each list but the last must be a cons, walked with
// FOR_EACH_TAIL (a cycle signals); its last cons takes the next argument,
// and a nil argument hands that cons on to the one after.
defsubr! { name = "nconc", gnu = "fns.c:3390", effect = MutatesArgs,
fn nconc(cx; rest lists) {
    nconc_values(cx, lists)
}}

// `nconc' of the elements of a list: Fmapcan's Fnconc over its results,
// which the prelude's `mapcan' collects (lisp/vm/prelude.el).
defsubr! { name = "romacs--nconc-list", gnu = "fns.c:3585", effect = MutatesArgs,
fn nconc_list(cx, lists: Value) {
    let lists = super::widen::list_elements(cx, lists)?;
    nconc_values(cx, &lists)
}}

/// The key reader also uses this splice. Check each non-final argument
/// just before linking it, so a later error leaves earlier changes intact.
pub(crate) fn nconc_values(cx: &mut Leaf<'_>, lists: &[Value]) -> Out {
    let mut args = lists.iter().copied();
    let Some(head) = args.find(|&arg| arg != Value::NIL) else { return Ok(Value::NIL) };
    let mut current = head;
    for next in args {
        let end = last_cons(cx, current)?;
        cx.setcdr(end, next)?;
        current = if next == Value::NIL { end } else { next };
    }
    Ok(head)
}

/// A dotted tail is replaced by the splice. Only a bare atom is invalid.
fn last_cons(cx: &Leaf<'_>, list: Value) -> Out {
    let mut walk = TailWalk::new(list);
    let mut tail = list;
    let mut end = Value::NIL;
    while let Some((_, cdr)) = cx.pair(tail) {
        end = tail;
        tail = cdr;
        if walk.cycle(tail) { return Err(Fault::Circular(tail)); }
    }
    if end == Value::NIL { return Err(Fault::Wrong("consp", list)); }
    Ok(end)
}

fn delete_eq(cx: &mut Leaf<'_>, elt: Value, mut list: Value) -> Out {
    let mut tail = list;
    let mut previous = Value::NIL;
    let mut tortoise = list;
    let mut steps = 0;
    while let Some((car, cdr)) = cx.pair(tail) {
        if cx.eq(elt, car) {
            if previous == Value::NIL { list = cdr; }
            else { cx.setcdr(previous, cdr)?; }
        } else { previous = tail; }
        (tail, tortoise, steps) = for_each_tail_step(cx, tail, tortoise, steps)?;
        if tail_poll_due(steps) {
            // FOR_EACH_TAIL's maybe_quit: what was deleted stays deleted.
            cx.quittable(Leaf::native_poll)?;
        }
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", list)); }
    Ok(list)
}

fn truncate(cx: &mut Leaf<'_>, n: Value, list: Value) -> Out {
    let n = n.integer_value().ok_or_else(|| Fault::Wrong("integerp", n))?;
    if n <= 0 { return Ok(Value::NIL); }
    if list != Value::NIL && cx.pair(list).is_none() {
        return Err(Fault::Wrong("listp", list));
    }
    let mut remaining = n - 1;
    let mut tail = list;
    let mut seen = std::collections::HashMap::new();
    while remaining > 0 {
        let Some((_, cdr)) = cx.pair(tail) else { break };
        // GNU's finite count can be reduced modulo a cycle without changing
        // the cons eventually truncated, even at most-positive-fixnum.
        if let Some(previous) = seen.insert(tail.0, remaining) {
            remaining %= previous - remaining;
            if remaining == 0 { break; }
            seen.clear();
        }
        tail = cdr;
        remaining -= 1;
    }
    if cx.pair(tail).is_some() { cx.setcdr(tail, Value::NIL)?; }
    else if tail != Value::NIL { return Err(Fault::Wrong("listp", list)); }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    #[test]
    fn nconc_splices_preserve_identity_and_earlier_writes() {
        let mut vm = Vm::new();
        for (form, expected) in [
            ("(let* ((head (cons 'a 'old)) (next (list 'b))
                     (joined (nconc nil head nil nil next 'end)))
                (list (eq head joined) (eq (cdr head) next) joined))",
             "(t t (a b . end))"),
            ("(let ((head (list 'a)))
                (condition-case data (nconc head 7 (list 'b))
                  (wrong-type-argument (list data head))))",
             "((wrong-type-argument consp 7) (a . 7))"),
            ("(let ((head (list 'a)))
                (condition-case data (nconc head head 'end)
                  (circular-list (eq (car (cdr data)) head))))",
             "t"),
        ] {
            assert_eq!(vm.eval_source(form).unwrap().display().unwrap(), expected, "{form}");
        }
    }
}
