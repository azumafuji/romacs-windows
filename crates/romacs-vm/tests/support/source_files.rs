//! Recursive source checks must see nested modules and fail on unreadable paths.
use std::path::{Path, PathBuf};

pub fn under(dir: &Path, extension: Option<&str>) -> Vec<PathBuf> {
    let mut pending = vec![dir.to_owned()];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if extension.is_none_or(|ext| path.extension().is_some_and(|x| x == ext)) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}
