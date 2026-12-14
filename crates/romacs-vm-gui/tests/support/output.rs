/// Print a value or expose the VM error in the test report.
pub(crate) fn printed(vm: &mut romacs_vm::Vm, source: &str) -> String {
    vm.eval_source(source)
        .and_then(romacs_vm::Local::display)
        .unwrap_or_else(|e| format!("VM-ERROR {e}"))
}
