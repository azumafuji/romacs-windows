include!("eval.rs");

fn eval(vm: &mut romacs_vm::Vm, source: &str) -> String {
    eval_display(vm, source).unwrap_or_else(|error| format!("ERROR {error}"))
}
