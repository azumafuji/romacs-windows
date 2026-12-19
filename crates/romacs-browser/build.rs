//! Link the helper against a stub `libcef.so`, built here from the
//! bindings, so that building it needs no CEF and no network.
//!
//! The stub defines every `cef_*` function the vendored bindings declare
//! (and the few the helper declares itself), each returning 0, and carries
//! the real library's SONAME. The binary records `libcef.so` as needed and
//! looks for it beside itself (`$ORIGIN`), where the session stages the
//! user's real one. `cef_api_hash` returning NULL is how the stub refuses
//! to be mistaken for a runtime. Only the binary links it: the library and
//! the tests name no libcef symbol. The binary names the library itself
//! (`ffi.rs`), so that it comes before libc among the binary's needed
//! libraries, which Chromium's interposed `close` relies on; this script
//! gives the linker the stub's directory and the binary its rpath.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Functions the helper declares itself, which the bindings leave out.
const OWN: &[&str] = &["cef_version_info"];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    let bindings = manifest.join("../vendor/cef-dll-sys/src/bindings/linux_gnu.rs");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={}", bindings.display());
    let text = std::fs::read_to_string(&bindings).map_err(|error| format!("reading {}: {error}", bindings.display()))?;
    let mut names = declared(&text);
    names.extend(OWN.iter().map(|name| (*name).to_owned()));
    names.sort();
    names.dedup();
    let source = out.join("libcef-stub.c");
    std::fs::write(&source, stub(&names))?;
    let library = out.join("libcef.so");
    compile(&source, &library)?;
    println!("cargo::rustc-link-arg-bin=romacs-browser=-L{}", out.display());
    println!("cargo::rustc-link-arg-bin=romacs-browser=-Wl,-rpath,$ORIGIN");
    println!("cargo::rustc-env=ROMACS_BROWSER_STUB_LIBCEF={}", library.display());
    Ok(())
}

/// The `cef_*` functions an extern block of TEXT declares.
fn declared(text: &str) -> Vec<String> {
    text.split("pub fn ")
        .skip(1)
        .filter_map(|rest| rest.split_once('(').map(|(name, _)| name.trim()))
        .filter(|name| name.starts_with("cef_") && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .map(str::to_owned)
        .collect()
}

/// C source defining each of NAMES to return 0: a NULL pointer, a false,
/// an empty count.
fn stub(names: &[String]) -> String {
    let mut source = String::from("/* A stand-in for libcef.so that the helper links against. */\n");
    for name in names {
        let _ = writeln!(source, "long {name}(void) {{ return 0; }}");
    }
    source
}

fn compile(source: &Path, library: &Path) -> Result<(), String> {
    let compiler = cc::Build::new().cargo_metadata(false).get_compiler();
    let status = compiler
        .to_command()
        .args(["-shared", "-fPIC", "-Wl,-soname,libcef.so", "-o"])
        .arg(library)
        .arg(source)
        .status()
        .map_err(|error| format!("running the C compiler: {error}"))?;
    status.success().then_some(()).ok_or_else(|| format!("compiling the libcef stub failed: {status}"))
}
