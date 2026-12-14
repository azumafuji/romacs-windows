//! GNU lread.c obarrays, with callback state held in traced T2 registers.
use super::{Fault, Leaf, Step, Value};
use crate::obarray::InitialName;

defsubr! { name = "obarrayp", gnu = "lread.c:5072", effect = Pure,
fn obarrayp(cx, object: Value) -> Value {
    if cx.is_obarray(object) { Value::TRUE } else { Value::NIL }
}}
defsubr! { name = "obarray-make", gnu = "lread.c:5052", effect = Pure,
fn obarray_make(cx; optional size: Value) { cx.make_obarray(size) }}
defsubr! { name = "intern-soft", gnu = "lread.c:4790", effect = Global,
fn intern_soft(cx, name: Value; optional obarray: Value) {
    // A symbol with position, a symbol while the flag is set, answers itself.
    let bare = cx.sympos_bare(name);
    let found = match cx.initial_name_lookup(bare, obarray) {
        InitialName::Found(symbol) => symbol,
        InitialName::Missing => Value::NIL,
        InitialName::General => {
            let table = cx.resolve_obarray(obarray)?;
            cx.lookup_in(table, bare)?
        }
    };
    Ok(if found == bare { name } else { found })
}}
defsubr! { name = "unintern", gnu = "lread.c:4828", effect = Global,
fn unintern(cx, name: Value, obarray: Value) {
    let table = cx.resolve_obarray(obarray)?;
    cx.unintern_in(table, name)
}}
defsubr! { name = "mapatoms", gnu = "lread.c:5119", effect = Global,
fn mapatoms(cx, function: Value; optional obarray: Value) -> Next {
    let table = cx.resolve_obarray(obarray)?;
    Ok(walk(cx, function, table, 0, Value::UNBOUND))
}}
fn walk(cx: &Leaf<'_>, function: Value, table: Value, bucket: usize, current: Value) -> Step {
    let Some((bucket, symbol)) = cx.obarray_next(table, bucket, current) else {
        return Step::Done(Value::NIL);
    };
    Step::Call {
        f: function,
        args: vec![symbol],
        then: |cx, _, saved| Ok(walk(cx, saved[0], saved[1], saved[2].saved_index(), saved[3])),
        saved: vec![function, table, Value::expect_fixnum(bucket), symbol],
    }
}
defsubr! { name = "obarray-clear", gnu = "lread.c:5079", effect = Global,
fn obarray_clear(cx, obarray: Value) {
    if !cx.is_obarray(obarray) { return Err(Fault::Wrong("obarrayp", obarray)); }
    cx.clear_obarray(obarray)?;
    Ok(Value::NIL)
}}

#[cfg(test)]
mod tests {
    #[test]
    fn mapatoms_keeps_its_place_when_a_callback_collects() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        vm.set_gc_moving(true);
        let source = r#"(let* ((ob (obarray-make 1))
                               (a (intern "aa" ob))
                               (b (intern "bb" ob))
                               (c (intern "cc" ob))
                               (seen nil))
                          (list (mapatoms (lambda (s) (garbage-collect) (setq seen (cons s seen))) ob)
                                (length seen)
                                (and (memq a seen) (memq b seen) (memq c seen) t)))"#;
        let value = vm.eval_source_raw(source)?;
        assert_eq!(vm.display(value)?, "(nil 3 t)");
        Ok(())
    }
}
