use romacs_vm::Vm;
include!("eval.rs");

pub fn forms(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with(';'))
}

pub fn printed(vm: &mut Vm, form: &str) -> String {
    let source = format!("(prin1-to-string (condition-case e {form} (error (list 'signal e))))");
    // `display' prints the printed string as Lisp reads it.
    eval_display(vm, &source).map_or_else(
        |error| format!("eval failed: {error}"),
        |printed| {
            printed[1..printed.len() - 1]
                .replace("\\\"", "\"")
                .replace("\\\\", "\\")
        },
    )
}
