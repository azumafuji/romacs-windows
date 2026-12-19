//! The runtime tree's Lisp as a session finds it: the load path
//! lisp/bundled.json lays out (lisp/, its directories in their order,
//! then each bundled package), and a library by its name on that path.
use std::path::{Path, PathBuf};

/// The load path of the runtime tree ROOT: lisp/, the layout's
/// `directories`, then each directory of its `packages`, sorted.
pub fn load_path(root: &Path) -> Vec<PathBuf> {
    let lisp = root.join("lisp");
    let manifest = lisp.join("bundled.json");
    let text = std::fs::read_to_string(&manifest).unwrap_or_else(|error| panic!("{}: {error}", manifest.display()));
    let layout: serde_json::Value = serde_json::from_str(&text).unwrap();
    let directories = layout["directories"].as_array().unwrap().iter().map(|name| lisp.join(name.as_str().unwrap()));
    let packages = lisp.join(layout["packages"].as_str().unwrap());
    let mut bundled: Vec<PathBuf> = std::fs::read_dir(&packages).into_iter().flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path())).filter(|path| path.is_dir()).collect();
    bundled.sort();
    std::iter::once(lisp.clone()).chain(directories).chain(bundled).collect()
}

/// The file of library NAME (`subr.el`, `quail/latin-pre.el`) on ROOT's
/// load path, the first as `load` finds it.
pub fn library(root: &Path, name: &str) -> PathBuf {
    load_path(root).into_iter().map(|dir| dir.join(name)).find(|file| file.is_file())
        .unwrap_or_else(|| panic!("{name}: no such library on the load path of {}", root.display()))
}
