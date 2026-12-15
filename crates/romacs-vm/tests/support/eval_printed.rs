include!("eval.rs");

// A probe can return a quoted string or print a Lisp value directly.
fn eval_printed(vm: &mut romacs_vm::Vm, source: &str) -> romacs_vm::Result<String> {
    let printed = eval_display(vm, source)?;
    Ok(serde_json::from_str(&printed).unwrap_or(printed))
}
