//! Compare the printed results of a batch of Lisp forms under GNU and Romacs.
use std::fmt::Write;
use std::path::Path;
use std::process::Command;

pub(crate) fn probe(prelude: &str, cases: &str, separator: &str) -> String {
    let mut text = prelude.to_owned();
    for case in cases.lines().filter(|line| !line.is_empty()) {
        writeln!(text, "(prin1 (condition-case e {case} (error (list 'signal e))))\n{separator}").unwrap();
    }
    text
}

pub(crate) fn run(command: &mut Command, dir: &Path, probe: &str) -> (Option<i32>, String, String) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("probe.el"), probe).unwrap();
    let output = command.args(["-Q", "--batch", "-l", "probe.el"]).current_dir(dir)
        .env("HOME", dir).env("XDG_CONFIG_HOME", dir.join("config")).env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_DATA_HOME", dir.join("data")).env("XDG_STATE_HOME", dir.join("state"))
        .output().unwrap();
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    (output.status.code(), text(output.stdout), text(output.stderr))
}
