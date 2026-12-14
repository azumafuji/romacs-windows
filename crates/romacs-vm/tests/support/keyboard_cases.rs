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
