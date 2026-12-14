//! A test that runs again in a child process names itself to the child's
//! `--exact`. Its name depends on the executable: the file is the crate
//! root of a test target of its own, and a module of the `all` target.

/// The name libtest gives the test function NAME of the module MODULE, the
/// caller's `module_path!()`: the module's path less its crate, then NAME.
/// So a test of `tests/FILE.rs` is NAME in its own target and `FILE::NAME`
/// in `all`.
pub fn name(module: &str, name: &str) -> String {
    match module.split_once("::") {
        Some((_crate, path)) => format!("{path}::{name}"),
        None => name.to_owned(),
    }
}

/// Run a test that owns process-wide state. Its parent checks that the
/// child actually ran the named test, including in the combined binary.
pub fn alone(module: &str, test: &str) -> bool {
    const CHILD: &str = "ROMACS_TEST_ALONE";
    let own = name(module, test);
    if std::env::var(CHILD).is_ok_and(|child| child == own) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &own, "--nocapture", "--test-threads=1"])
        .env(CHILD, &own)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "{own} in its own process: {}\n{stdout}{stderr}", output.status);
    false
}

/// A child given a name that selects nothing runs no test and exits 0, so a
/// wrong name would pass every test that runs itself. This one asks the
/// executable it is in to list what the name selects: exactly itself.
#[test]
fn own_test_name_selects_exactly_this_test() {
    const TEST: &str = "own_test_name_selects_exactly_this_test";
    if !alone(module_path!(), TEST) { return; }
    let own = name(module_path!(), TEST);
    let listed = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--list", "--exact", &own])
        .output()
        .unwrap();
    assert!(listed.status.success(), "--list failed: {listed:?}");
    assert_eq!(String::from_utf8_lossy(&listed.stdout).lines().filter(|line| line.ends_with(": test")).collect::<Vec<_>>(),
               [format!("{own}: test")]);
}
