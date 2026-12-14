include!("eval_signal.rs");

/// GNU prints one result per case, separated by the record separator.
fn keyboard_cases(cases: &[&str]) -> String {
    use std::fmt::Write as _;
    let mut program = String::new();
    for case in cases {
        write!(
            program,
            "(kt-case (princ (prin1-to-string {case}))) (princ \"\\n\\x1e\\n\")"
        )
        .unwrap();
    }
    program
}

fn keyboard_result(vm: &mut romacs_vm::Vm, case: &str) -> String {
    let source = format!("(kt-case (prin1-to-string {case}))");
    let printed = eval_signal(vm, &source, "VM-ERROR");
    serde_json::from_str(&printed).unwrap_or(printed)
}
