//! Rust sources for checks that inspect the whole VM, named relative to src.
#[path = "source_files.rs"]
mod source_files;
use std::path::Path;

pub fn sources() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    source_files::under(&src, Some("rs")).into_iter().map(|path| {
        let name = path.strip_prefix(&src).unwrap().to_string_lossy().into_owned();
        (name, std::fs::read_to_string(path).unwrap())
    }).collect()
}
