//! Control forms the bare VM can lower before loading GNU Lisp macros.
use super::{Form, Result, binding, call, l, nil, progn, quote, s, temporary};

pub(super) fn guard(head: &str, args: &[Form]) -> Result<Form> {
    let Some((test, body)) = args.split_first() else { return Err(format!("{head} needs a condition")) };
    let body = progn(body.to_vec());
    Ok(if head == "when" {
        call("if", vec![test.clone(), body])
    } else {
        call("if", vec![test.clone(), nil(), body])
    })
}

/// Both OR and a single-test COND clause return the test's own value.
fn or_else(test: Form, tail: Form) -> Form {
    let saved = temporary();
    binding(saved.clone(), test, call("if", vec![saved.clone(), saved, tail]))
}

pub(super) fn and_or(head: &str, args: &[Form]) -> Form {
    match args {
        [] => s(if head == "and" { "t" } else { "nil" }),
        [only] => only.clone(),
        [test, rest @ ..] => {
            let tail = call(head, rest.to_vec());
            if head == "and" {
                call("if", vec![test.clone(), tail])
            } else {
                or_else(test.clone(), tail)
            }
        }
    }
}

/// GNU Fcond signals listp only when it reaches a non-list clause. A
/// dotted clause runs the list part of its body, nil for (TEST . X).
pub(super) fn cond(args: &[Form]) -> Form {
    let mut tail = nil();
    for clause in args.iter().rev() {
        let items = if let Form::Dotted(items, _) = clause {
            if let [test] = items.as_slice() {
                tail = call("if", vec![test.clone(), progn(vec![nil()]), tail]);
                continue;
            }
            items.as_slice()
        } else if let Ok(items) = clause.list() {
            items
        } else {
            tail = crate::let_forms::signal("wrong-type-argument", vec![s("listp"), clause.clone()]);
            continue;
        };
        tail = match items {
            [] => continue,
            [test] => or_else(test.clone(), tail),
            [test, body @ ..] => call("if", vec![test.clone(), progn(body.to_vec()), tail]),
        };
    }
    tail
}

pub(super) fn prog(head: &str, args: &[Form]) -> Result<Form> {
    let index = usize::from(head == "prog2");
    let Some(result) = args.get(index) else {
        if head == "prog2" { return Err(format!("{head} has too few arguments")); }
        // eval_sub: prog1's own arity error is signalled at execution.
        let data = l(vec![s("prog1"), Form::Int(0)]);
        return Ok(call("signal", vec![quote(s("wrong-number-of-arguments")), quote(data)]));
    };
    let temp = temporary();
    let mut body = args[index + 1..].to_vec();
    body.push(temp.clone());
    let saved = binding(temp, result.clone(), progn(body));
    Ok(if index == 0 { saved } else { progn(vec![args[0].clone(), saved]) })
}

pub(super) fn iteration(head: &str, args: &[Form]) -> Result<Form> {
    let Some((spec, body)) = args.split_first() else { return Err(format!("{head} needs a binding")) };
    let spec = spec.list()?;
    if !(2..=3).contains(&spec.len()) { return Err(format!("bad {head} binding")); }
    spec[0].name()?;
    let var = spec[0].clone();
    let source = temporary();
    let result = spec.get(2).cloned().unwrap_or_else(nil);
    let loop_body = if head == "dotimes" {
        let counter = temporary();
        let iteration = binding(var.clone(), counter.clone(), progn(body.to_vec()));
        let advance = call("setq", vec![counter.clone(), call("1+", vec![counter.clone()])]);
        let test = call("<", vec![counter.clone(), source.clone()]);
        let loop_form = call("while", vec![test, iteration, advance]);
        let finish = binding(var, counter.clone(), result);
        binding(counter, Form::Int(0), progn(vec![loop_form, finish]))
    } else {
        let mut body = body.to_vec();
        body.push(call("setq", vec![source.clone(), call("cdr", vec![source.clone()])]));
        let iteration = binding(var, call("car", vec![source.clone()]), progn(body));
        let loop_form = call("while", vec![source.clone(), iteration]);
        // GNU 32.0.50's dolist result is outside the iteration binding.
        progn(vec![loop_form, result])
    };
    Ok(binding(source, spec[1].clone(), loop_body))
}

pub(super) fn quoted_maphash(form: &Form) -> bool {
    matches!(form, Form::List(items) if matches!(items.as_slice(),
        [Form::Sym(head), Form::Sym(name)] if (head == "function" || head == "quote") && name == "maphash"))
}

/// Inline GNU's `DOHASH_SAFE` slot walk. Indices survive collection inside
/// FUNCTION, and the primitive key and value reads cannot collect.
pub(super) fn maphash(function_form: &Form, table_form: &Form) -> Form {
    let [function, table, at, slot] = std::array::from_fn(|_| temporary());
    let next = call("#:vm2-hash-next", vec![table.clone(), at.clone()]);
    let key = call("#:vm2-hash-key", vec![table.clone(), slot.clone()]);
    let value = call("#:vm2-hash-value", vec![table.clone(), slot.clone()]);
    let step = call("while", vec![
        call("setq", vec![slot.clone(), next]),
        call("setq", vec![at.clone(), call("1+", vec![slot.clone()])]),
        call("funcall", vec![function.clone(), key, value]),
    ]);
    let walk = binding(at, Form::Int(0), binding(slot, nil(), progn(vec![step, nil()])));
    binding(function, function_form.clone(), binding(table, table_form.clone(), walk))
}
