// These tests compare evaluation errors as text. A printer failure still fails the test.
#[track_caller]
fn eval_signal(vm: &mut romacs_vm::Vm, source: &str, prefix: &str) -> String {
    match vm.eval_source(source) {
        Ok(value) => value.display().unwrap(),
        Err(error) => format!("{prefix} {error}"),
    }
}
