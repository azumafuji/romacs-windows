fn eval_display(vm: &mut romacs_vm::Vm, source: &str) -> romacs_vm::Result<String> {
    vm.eval_source(source).and_then(romacs_vm::Local::display)
}
