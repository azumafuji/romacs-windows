//! The native twin of syntax.el's `syntax-ppss-flush-cache` as a
//! before-change member (`hook_walk::twin`): the same state, written the
//! same way, decided before anything is written. It declines, for the Lisp,
//! on any value that Lisp would signal on or compare as other than fixnums,
//! and while `syntax-propertize--done` has a watcher.
use super::{Fault, Leaf, Value};
use crate::known::Known;

type Answer<T> = std::result::Result<T, Fault>;

fn value_of(cx: &mut Leaf<'_>, name: Known) -> Answer<Option<Value>> {
    let symbol = cx.known_symbol(name);
    cx.variable_value(symbol)
}

/// What the flush will do: decided, with nothing written.
struct Planned { beg: i64, done: i64, cells: [Flush; 2] }

fn planned(cx: &mut Leaf<'_>, args: &[Value]) -> Answer<Option<Planned>> {
    let Some(beg) = args.first().and_then(|v| v.integer_value()) else { return Ok(None) };
    let Some(done) = value_of(cx, Known::SyntaxPropertizeDone)?.and_then(Value::integer_value) else { return Ok(None) };
    let (Some(wide), Some(narrow)) = (value_of(cx, Known::SyntaxPpssWide)?, value_of(cx, Known::SyntaxPpssNarrow)?) else {
        return Ok(None);
    };
    if !cx.plain_variable(Known::SyntaxPropertizeDone) { return Ok(None); }
    let (Some(wide_plan), Some(narrow_plan)) = (plan(cx, wide, beg), plan(cx, narrow, beg)) else { return Ok(None) };
    Ok(Some(Planned { beg, done, cells: [wide_plan, narrow_plan] }))
}

/// Whether the flush with ARGS runs here, decided with nothing written.
pub(super) fn ready(cx: &mut Leaf<'_>, args: &[Value]) -> Answer<bool> {
    Ok(planned(cx, args)?.is_some())
}

/// `(syntax-ppss-flush-cache BEG)`: `syntax-propertize--done` down to BEG
/// unless `syntax-propertize` is running, then each cache's entries past
/// BEG dropped and its last answer forgotten when BEG precedes it.
pub(super) fn flush(cx: &mut Leaf<'_>, args: &[Value]) -> Answer<bool> {
    let Some(Planned { beg, done, cells }) = planned(cx, args)? else { return Ok(false) };
    // `syntax-propertize--in-process-p'. A `setq' of the value the
    // buffer's own binding has, which no watcher hears, changes nothing.
    let symbol = cx.known_symbol(Known::SyntaxPropertizeDone);
    if done != Value::MAX_FIXNUM && (beg < done || { let buffer = cx.current_buffer()?; !cx.has_buffer_local(symbol, buffer)? }) {
        cx.variable_set(symbol, Value::expect_fixnum(done.min(beg)))?;
    }
    for plan in cells {
        let Flush::Write { cell, last, cache, forget } = plan else { continue };
        if forget { cx.setcar(last, Value::NIL)?; }
        cx.setcar(cell, last)?;
        cx.setcdr(cell, cache)?;
    }
    Ok(true)
}

/// The `pcase` arm skips a non-cons cell. Otherwise install (LAST . CACHE),
/// clearing the position in LAST first if it survives without its position.
enum Flush {
    Skip,
    Write { cell: Value, last: Value, cache: Value, forget: bool },
}

/// None when the Lisp would signal or compare other than fixnums.
fn plan(cx: &Leaf<'_>, cell: Value, beg: i64) -> Option<Flush> {
    let Some((last, mut cache)) = cx.pair(cell) else { return Some(Flush::Skip) };
    let mut walked = 0;
    while cache != Value::NIL {
        let (entry, rest) = cx.pair(cache)?;
        if cx.pair(entry)?.0.integer_value()? <= beg { break; }
        cache = rest;
        walked += 1;
        if walked > 1 << 20 { return None; }
    }
    let (head, ppss) = nth_pair(cx, 0, last)?;
    if beg >= or_zero(head)? { return Some(Flush::Write { cell, last, cache, forget: false }); }
    // `(syntax-ppss-toplevel-pos (cdr last))', then `(nth 3 last)'.
    let (inner, rest) = nth_pair(cx, 8, ppss)?;
    let (opens, _) = nth_pair(cx, 0, rest)?;
    let (outer, _) = nth_pair(cx, 0, opens)?;
    let mut bound = if outer == Value::NIL { inner } else { outer };
    if bound == Value::NIL { bound = nth_pair(cx, 3, last)?.0; }
    Some(if beg <= or_zero(bound)? {
        Flush::Write { cell, last: Value::NIL, cache, forget: false }
    } else {
        Flush::Write { cell, last, cache, forget: true }
    })
}

/// The car and cdr after N tails. Both are nil past the end of a proper
/// list. An atom other than nil would signal, so leave it to Lisp.
fn nth_pair(cx: &Leaf<'_>, n: usize, mut list: Value) -> Option<(Value, Value)> {
    for _ in 0..n {
        if list == Value::NIL { break; }
        list = cx.pair(list)?.1;
    }
    if list == Value::NIL { Some((Value::NIL, Value::NIL)) } else { cx.pair(list) }
}

/// `(or V 0)` as a fixnum: None for anything else.
fn or_zero(v: Value) -> Option<i64> {
    if v == Value::NIL { Some(0) } else { v.integer_value() }
}

#[cfg(test)]
mod tests {
    use super::{Leaf, Value, flush, ready};

    #[test]
    fn flush_checks_both_caches_before_editing_either() -> crate::Result<()> {
        let mut vm = crate::Vm::new();
        let args = [Value::expect_fixnum(5)];
        for (wide, narrow, runs, expected) in [
            ("((10 nil nil 4) (9) (5) (2))", "nil", true, "(5 ((nil nil nil 4) (5) (2)) nil)"),
            ("((10 nil nil 5) (9) (5) (2))", "skipped", true, "(5 (nil (5) (2)) skipped)"),
            ("((10 0 0 4 nil nil nil nil nil 5 (3)) (5))", "nil", true,
                "(5 ((nil 0 0 4 nil nil nil nil nil 5 (3)) (5)) nil)"),
            ("((10 0 0 4 nil nil nil nil nil 5 nil) (5))", "nil", true, "(5 (nil (5)) nil)"),
            ("((5 . dotted) (9) (2))", "nil", true, "(5 ((5 . dotted) (2)) nil)"),
            ("((10) (9))", "(nil . dotted)", false, "(12 ((10) (9)) (nil . dotted))"),
            ("((10) (9))", "(nil nil)", false, "(12 ((10) (9)) (nil nil))"),
        ] {
            vm.eval_source_raw(&format!("(setq syntax-propertize--done 12 syntax-ppss-wide '{wide} syntax-ppss-narrow '{narrow})"))?;
            let mut cx = Leaf::new(&mut vm);
            assert!(matches!(ready(&mut cx, &args), Ok(can) if can == runs), "{wide}, {narrow}");
            assert!(matches!(flush(&mut cx, &args), Ok(did) if did == runs), "{wide}, {narrow}");
            let result = vm.eval_source_raw("(list syntax-propertize--done syntax-ppss-wide syntax-ppss-narrow)")?;
            assert_eq!(vm.display(result)?, expected, "{wide}, {narrow}");
        }
        Ok(())
    }
}
