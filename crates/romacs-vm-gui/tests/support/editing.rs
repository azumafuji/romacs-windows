use romacs_vm::Vm;

pub(crate) fn workspace() -> Vm {
    let mut vm = Vm::new();
    vm.set_frame_geometry(1000, 700, 20, 10).unwrap();
    romacs_vm_gui::startup::initialize_files(&mut vm, &[]).unwrap();
    vm
}

pub(crate) fn printed(vm: &mut Vm, source: &str) -> String {
    match vm.eval_source(source) {
        Ok(value) => value.display().unwrap(),
        Err(error) => format!("VM-ERROR {error}"),
    }
}
