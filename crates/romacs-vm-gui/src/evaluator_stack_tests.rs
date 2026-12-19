use std::os::unix::process::ExitStatusExt;

const CHILD: &str = "ROMACS_GUI_EVALUATOR_STACK_CHILD";
const COMPLETE: &str = "romacs-evaluator-stack-workload-complete";
/// GNU's widest real forms, byte-exact from the pinned oracle tree
/// 45b0f7699df (our lisp/config/cus-start.el is edited in place and is one
/// operand narrower, so it is not the fixture). Operand counts were
/// measured by GNU 32.0.50 `read`.
const GNU_WIDEST: [(&str, &str, usize); 2] = [
    ("lisp/cus-start.el:86", include_str!("../tests/fixtures/gnu-45b0f7699df-cus-start-86.el"), 208),
    ("lisp/emacs-lisp/comp-common.el:71", include_str!("../tests/fixtures/gnu-45b0f7699df-comp-common-71.el"), 270),
];
/// Optimized code spends roughly an order of magnitude less native stack
/// per operand than debug code, so GNU's real forms alone fit in 2 MiB
/// there (measured: 2 MiB overflows at ~1750 operands). Ten times GNU's
/// widest form keeps the same guard meaningful in optimized builds.
const OPTIMIZED_WIDTH: usize = 2700;

fn workload() {
    let mut vm = romacs_vm::Vm::new();
    for (origin, source, operands) in GNU_WIDEST {
        vm.compile_source(source)
            .unwrap_or_else(|error| panic!("compile GNU {origin} on the evaluator: {error}"));
        // Compiling is the stack-hungry step. Executing would need the rest
        // of cus-start.el's environment, so the form is compiled, not run.
        let counted = vm.eval_source(&format!(
            "(let ((form (quote {source}))) (length (car (cdr (if (eq (car form) 'defconst) (car (cdr (cdr form))) form)))))"))
            .unwrap_or_else(|error| panic!("count GNU {origin}: {error}"));
        assert_eq!(counted.display().unwrap(), operands.to_string(), "fixture {origin} is not GNU's form");
    }
    if !cfg!(debug_assertions) {
        let source = format!("(and {}42)", "t ".repeat(OPTIMIZED_WIDTH));
        let value = vm.eval_source(&source).expect("compile 10x GNU's widest form on the evaluator");
        assert_eq!(value.display().unwrap(), "42");
    }
    println!("{COMPLETE}");
}

/// R209: the GUI evaluator's 64 MiB reservation is load-bearing. Remove
/// it (or shrink it to the 2 MiB default) and this child dies of stack
/// overflow, so the parent assertion below fails.
#[test]
fn evaluator_compiles_wider_than_gnu_startup_forms() {
    if std::env::var_os(CHILD).is_some() {
        super::spawn_evaluator(workload)
            .expect("spawn evaluator")
            .join()
            .expect("evaluator completed");
        return;
    }
    // Stack overflow aborts the process, so run the production helper in a child.
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "evaluator_stack_tests::evaluator_compiles_wider_than_gnu_startup_forms", "--nocapture"])
        .env(CHILD, "1")
        .env_remove("RUST_MIN_STACK")
        .output()
        .expect("run evaluator stack regression child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && output.status.signal().is_none() && stdout.contains(COMPLETE),
        "evaluator could not compile GNU's widest forms on its reserved stack \
             (status {}, signal {:?}, overflow {})\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status, output.status.signal(), stderr.contains("has overflowed its stack"),
    );
}
