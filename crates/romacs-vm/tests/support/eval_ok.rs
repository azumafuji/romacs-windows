include!("eval.rs");

#[track_caller]
fn eval(vm: &mut romacs_vm::Vm, source: &str) -> String {
    match eval_display(vm, source) {
        Ok(text) => text,
        Err(error) => panic!("{source}: {error}"),
    }
}
