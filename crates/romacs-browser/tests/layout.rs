//! The vendored bindings' layouts are C's at the API floor.
//!
//! bindgen asserted every struct's size and every field's offset as it saw
//! them; this compiles each assertion as C against the system's CEF headers
//! at API 15100 (`CEF_API_VERSION`), through the header bindgen read
//! (`crates/vendor/cef-dll-sys/wrapper.h`). Needs `/usr/include/cef`; says
//! `skipped:` without it.

use std::io::Write;
use std::path::Path;
use std::process::Command;

const HEADERS: &str = "/usr/include/cef";

/// Rust keywords bindgen renamed by appending `_`, as C names them.
fn c_field(name: &str) -> &str {
    match name {
        "str_" | "type_" => &name[..name.len() - 1],
        _ => name,
    }
}

fn c_type(name: &str) -> String { if name.starts_with('_') { format!("struct {name}") } else { name.to_owned() } }

/// One `_Static_assert` for each size and offset assertion in BINDINGS.
fn assertions(bindings: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in bindings.lines() {
        let Some(line) = line.find("[::std::mem::").map(|at| &line[at..]) else { continue };
        let Some((call, value)) = line.split_once(") - ").map(|(call, rest)| (call, rest.trim_end_matches("usize];"))) else { continue };
        if let Some(name) = call.strip_prefix("[::std::mem::size_of::<").and_then(|rest| rest.strip_suffix(">(")) {
            out.push(format!("_Static_assert(sizeof({}) == {value}, \"size of {name}\");", c_type(name)));
        } else if let Some((name, field)) = call.strip_prefix("[::std::mem::offset_of!(").and_then(|rest| rest.split_once(", ")) {
            out.push(format!("_Static_assert(offsetof({}, {}) == {value}, \"offset of {name}.{field}\");", c_type(name), c_field(field)));
        }
    }
    out
}

#[test]
fn every_layout_matches_c_at_the_floor() {
    if !Path::new(HEADERS).join("include/cef_api_hash.h").is_file() {
        let _ = writeln!(std::io::stderr(), "skipped: no CEF headers at {HEADERS}");
        return;
    }
    let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/cef-dll-sys");
    let bindings = std::fs::read_to_string(vendor.join("src/bindings/linux_gnu.rs")).expect("the bindings");
    let checks = assertions(&bindings);
    assert!(checks.len() > 1000, "found only {} layout assertions: has bindgen's form changed?", checks.len());
    let source = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cef-layout.c");
    let wrapper = vendor.join("wrapper.h");
    std::fs::write(&source, format!("#include <stddef.h>\n#include \"{}\"\n{}\n", wrapper.display(), checks.join("\n"))).expect("the C source");
    let output = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
        .args(["-fsyntax-only", "-std=c11", "-DCEF_API_VERSION=15100", "-I", HEADERS])
        .arg(&source)
        .output()
        .expect("run the C compiler");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "layouts that differ from C at API 15100:\n{errors}");
    println!("{} sizes and offsets match C at API 15100", checks.len());
}
