//! The workspace files `ROMACS_BUILD_ID` hashes (build.rs), found from the
//! workspace's root alone: no environment, no output, so a test can compute
//! them for a workspace of its own (`tests/build_id_inputs.rs`).
//!
//! They are every file under `crates/` but tests, harnesses, fixtures,
//! benches, examples and notes; every file a source compiles in with
//! `include_str!` or `include_bytes!`; every workspace file or directory a
//! build script names by a literal path (`etc/rgb.txt`, the icon font's
//! `../../assets/icons`), a directory with every file under it;
//! `Cargo.lock` and the root `Cargo.toml`; and every file of each path
//! dependency outside `crates/` a manifest or the workspace's Cargo
//! configuration or the user's (`$CARGO_HOME`) names (a `[patch]` from a
//! local checkout) but what Cargo builds into and Git keeps. A directory
//! reached again through a symbolic link is walked once. `Cargo.lock` records only that such a
//! dependency exists, not its contents. A path package `Cargo.lock` lists
//! whose sources none of these name (a patch given by `cargo --config`) is
//! reported, as the id cannot see it.
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// What the id hashes, each file by its name relative to the workspace, in
/// order; and the directories whose new files must rerun the build script,
/// as Cargo watches a directory's whole tree.
pub struct Sources {
    pub files: Vec<(String, PathBuf)>,
    pub watched: Vec<PathBuf>,
    /// The path packages `Cargo.lock` lists whose sources are not hashed.
    pub unseen: Vec<String>,
}

/// Whether PATH (relative to the workspace) is no input of the executable.
fn skipped(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.components().any(|c| {
        matches!(c.as_os_str().to_str(), Some("tests" | "harness" | "fixtures" | "benches" | "examples" | "target"))
    }) || name.ends_with("_tests.rs")
        || name.ends_with("_test.rs")
        || name == "tests.rs"
        || path.extension().is_some_and(|e| e == "md")
}

/// Whether PATH (relative to a path dependency's root) is no input: what
/// Cargo builds into and Git keeps.
fn foreign(path: &Path) -> bool {
    path.components().any(|c| matches!(c.as_os_str().to_str(), Some("target" | ".git")))
}

/// The files under DIR, relative to ROOT, in sorted order, but those SKIP
/// names; and each crate's `src`, into WATCHED: a file added there (a new
/// primitive module) changes the id. A directory in SEEN, by its canonical
/// path, is not walked again: a symbolic link's cycle ends there.
fn walk(root: &Path, dir: &Path, skip: fn(&Path) -> bool, out: &mut Vec<PathBuf>, watched: &mut Vec<PathBuf>,
        seen: &mut HashSet<PathBuf>) -> Result<(), String> {
    if !seen.insert(dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?) {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut paths = entries.map(|e| e.map(|e| e.path())).collect::<Result<Vec<_>, _>>().map_err(|e| format!("{}: {e}", dir.display()))?;
    paths.sort();
    for path in paths {
        let Ok(relative) = path.strip_prefix(root) else { continue };
        if skip(relative) {
            continue;
        }
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "src") {
                watched.push(path.clone());
            }
            walk(root, &path, skip, out, watched, seen)?;
        } else {
            out.push(relative.to_path_buf());
        }
    }
    Ok(())
}

/// The files SOURCE (a Rust file under WORKSPACE) compiles in with
/// `include_str!` or `include_bytes!` and a literal path: inputs of the
/// executable wherever they lie (`lisp/` among them).
fn included(workspace: &Path, source: &Path, out: &mut Vec<PathBuf>) {
    let path = workspace.join(source);
    let (Ok(text), Some(directory)) = (fs::read_to_string(&path), path.parent()) else { return };
    for marker in ["include_str!(\"", "include_bytes!(\""] {
        for (at, _) in text.match_indices(marker) {
            let rest = &text[at + marker.len()..];
            let Some(end) = rest.find('"') else { continue };
            if let Ok(target) = directory.join(&rest[..end]).canonicalize()
                && let Ok(relative) = target.strip_prefix(workspace)
                && target.is_file()
            {
                out.push(relative.to_path_buf());
            }
        }
    }
}

/// The workspace files a build script SOURCE names by a literal path, from
/// the workspace's root (`etc/rgb.txt`) or from its package, as Cargo reads
/// a `rerun-if-changed` path (`../../assets/icons`), into FILES; and the
/// directories, into DIRECTORIES: what it generates code from. A directory
/// under `crates/` is walked already, and the workspace itself is none.
fn named_by_build_script(workspace: &Path, source: &Path, files: &mut Vec<PathBuf>, directories: &mut Vec<PathBuf>) {
    let path = workspace.join(source);
    let (Ok(text), Some(package)) = (fs::read_to_string(&path), path.parent()) else { return };
    for literal in text.split('"').skip(1).step_by(2).filter(|literal| !literal.is_empty()) {
        for base in [workspace, package] {
            let Ok(target) = base.join(literal).canonicalize() else { continue };
            let Ok(relative) = target.strip_prefix(workspace) else { continue };
            if target.is_file() {
                files.push(relative.to_path_buf());
            } else if target.is_dir() && !relative.as_os_str().is_empty() && !relative.starts_with("crates") && !skipped(relative) {
                directories.push(relative.to_path_buf());
            }
        }
    }
}

/// The `path = "..."` values in TEXT, a manifest or a Cargo configuration,
/// as a key of its own or the last part of a dotted one, but on comment lines.
fn path_values(text: &str) -> Vec<&str> {
    let mut values = Vec::new();
    for line in text.lines().filter(|line| !line.trim_start().starts_with('#')) {
        for (at, _) in line.match_indices("path") {
            if line[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-') {
                continue;
            }
            let value = line[at + 4..].trim_start().strip_prefix('=').map(str::trim_start).and_then(|rest| rest.strip_prefix('"'));
            if let Some(end) = value.and_then(|rest| rest.find('"').map(|end| &rest[..end])) {
                values.push(end);
            }
        }
    }
    values
}

/// The name of the package manifest TEXT declares, if it declares one.
fn package_name(text: &str) -> Option<&str> {
    let section = text.split("[package]").nth(1)?;
    section.lines().take_while(|line| !line.trim_start().starts_with('[')).find_map(|line| {
        line.trim().strip_prefix("name")?.trim_start().strip_prefix('=')?.trim().strip_prefix('"')?.split('"').next()
    })
}

/// The user's Cargo home in GET's environment: `$CARGO_HOME`, else
/// `$HOME/.cargo`, as Cargo finds it.
pub fn cargo_home(get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    get("CARGO_HOME").filter(|home| !home.is_empty()).map(PathBuf::from)
        .or_else(|| get("HOME").filter(|home| !home.is_empty()).map(|home| PathBuf::from(home).join(".cargo")))
}

/// The Cargo configurations of WORKSPACE, the directories above it and
/// `cargo_home`, each once, with the directory its paths are relative to:
/// the one holding the directory it is in.
fn configurations(workspace: &Path, cargo_home: Option<&Path>) -> Vec<(PathBuf, PathBuf)> {
    let directories = workspace.ancestors().map(|dir| dir.join(".cargo")).chain(cargo_home.map(Path::to_path_buf));
    let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
    for path in directories.flat_map(|dir| ["config.toml", "config"].map(|name| dir.join(name))) {
        let (Ok(path), Some(base)) = (path.canonicalize(), path.parent().and_then(Path::parent)) else { continue };
        if path.is_file() && !found.iter().any(|(known, _)| *known == path) {
            found.push((path, base.to_path_buf()));
        }
    }
    found
}

/// The path dependencies outside `crates/` that MANIFESTS (each with the
/// directory its paths are relative to) name, and theirs: each package's
/// name and canonical root, by name.
fn path_dependencies(workspace: &Path, mut queue: Vec<(PathBuf, PathBuf)>) -> Vec<(String, PathBuf)> {
    let crates = workspace.join("crates");
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    while let Some((manifest, base)) = queue.pop() {
        let Ok(text) = fs::read_to_string(&manifest) else { continue };
        for value in path_values(&text) {
            let Ok(root) = base.join(value).canonicalize() else { continue };
            let manifest = root.join("Cargo.toml");
            if root.starts_with(&crates) || crates.starts_with(&root) || !manifest.is_file() || found.iter().any(|(_, known)| *known == root) {
                continue;
            }
            let fallback = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let name = fs::read_to_string(&manifest).ok().and_then(|text| package_name(&text).map(str::to_owned)).unwrap_or(fallback);
            found.push((name, root.clone()));
            queue.push((manifest, root));
        }
    }
    found.sort();
    found
}

/// The path packages (no `source`) `Cargo.lock` at WORKSPACE lists that
/// are none of KNOWN.
fn unseen(workspace: &Path, known: &[String]) -> Vec<String> {
    let Ok(lock) = fs::read_to_string(workspace.join("Cargo.lock")) else { return Vec::new() };
    let local = lock.split("[[package]]").skip(1).filter(|entry| !entry.contains("\nsource = "));
    let names = local.filter_map(|entry| entry.lines().find_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"')));
    names.filter(|name| !known.iter().any(|known| known == name)).map(str::to_owned).collect()
}

/// The files of each path dependency outside `crates/` the workspace's
/// manifests (INPUTS among them) and Cargo configurations name, into FILES,
/// each under its package's name; their roots and the configurations, into
/// WATCHED. The names of the packages under `crates/` and of these.
fn dependencies(workspace: &Path, cargo_home: Option<&Path>, inputs: &[PathBuf], files: &mut Vec<(String, PathBuf)>,
                watched: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) -> Result<Vec<String>, String> {
    let manifests = inputs.iter().filter(|path| path.file_name().is_some_and(|n| n == "Cargo.toml")).map(|path| workspace.join(path));
    let manifests: Vec<(PathBuf, PathBuf)> = manifests.filter_map(|path| Some((path.clone(), path.parent()?.to_path_buf()))).collect();
    let mut known: Vec<String> = manifests.iter().filter_map(|(path, _)| package_name(&fs::read_to_string(path).ok()?).map(str::to_owned)).collect();
    let configurations = configurations(workspace, cargo_home);
    watched.extend(configurations.iter().map(|(path, _)| path.clone()));
    for (name, root) in path_dependencies(workspace, manifests.into_iter().chain(configurations).collect()) {
        let mut found = Vec::new();
        walk(&root, &root, foreign, &mut found, watched, seen)?;
        files.extend(found.into_iter().map(|relative| (format!("path-dependency {name}/{}", relative.display()), root.join(relative))));
        watched.push(root);
        known.push(name);
    }
    Ok(known)
}

/// What `ROMACS_BUILD_ID` hashes of WORKSPACE (canonical).
///
/// # Errors
/// A directory it cannot list.
pub fn sources(workspace: &Path, cargo_home: Option<&Path>) -> Result<Sources, String> {
    let (mut inputs, mut watched, mut directories) = (Vec::new(), Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    walk(workspace, &workspace.join("crates"), skipped, &mut inputs, &mut watched, &mut seen)?;
    let mut extra = Vec::new();
    for source in inputs.iter().filter(|p| p.extension().is_some_and(|e| e == "rs")) {
        included(workspace, source, &mut extra);
        if source.file_name().is_some_and(|n| n == "build.rs") {
            named_by_build_script(workspace, source, &mut extra, &mut directories);
        }
    }
    directories.sort();
    directories.dedup();
    for directory in directories {
        let directory = workspace.join(directory);
        walk(workspace, &directory, skipped, &mut extra, &mut watched, &mut seen)?;
        watched.push(directory);
    }
    inputs.extend(extra);
    inputs.sort();
    inputs.dedup();
    inputs.extend([PathBuf::from("Cargo.lock"), PathBuf::from("Cargo.toml")]);
    let named = inputs.iter().map(|relative| (relative.to_string_lossy().into_owned(), workspace.join(relative)));
    let mut files: Vec<(String, PathBuf)> = named.collect();
    let known = dependencies(workspace, cargo_home, &inputs, &mut files, &mut watched, &mut seen)?;
    let unseen = unseen(workspace, &known);
    Ok(Sources { files, watched, unseen })
}

/// Feed SOURCES' names and contents to SINK, in order: what the id hashes
/// of the workspace.
///
/// # Errors
/// A file it cannot read.
pub fn feed(sources: &Sources, sink: &mut dyn FnMut(&[u8])) -> Result<(), String> {
    for (name, path) in &sources.files {
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        sink(name.as_bytes());
        sink(&[0]);
        sink(&(bytes.len() as u64).to_le_bytes());
        sink(&bytes);
    }
    Ok(())
}
