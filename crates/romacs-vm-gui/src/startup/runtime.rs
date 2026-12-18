//! Locate the runtime tree, assemble its Lisp search paths and load GUI extensions.
use crate::lisp_layout::{self, own_lisp};
use romacs_vm::Vm;

/// GNU's `lisp/` for this process; see [`lisp_dir_from`].
pub fn lisp_dir() -> std::path::PathBuf {
    let (dir, ignored) = lisp_dir_from(std::env::var_os("ROMACS_LISP_DIR"), romacs_vm::host::runtime_root, is_gnu_lisp);
    if let Some(ignored) = ignored {
        eprintln!("romacs: ROMACS_LISP_DIR {} holds no GNU Lisp; using {}", ignored.display(), dir.display());
    }
    dir
}

/// Whether DIR is a GNU Lisp tree: the directory loadup.el is in.
pub(super) fn is_gnu_lisp(dir: &std::path::Path) -> bool {
    dir.join("loadup.el").is_file()
}

/// `ROMACS_LISP_DIR` when `IS_GNU_LISP` says it holds GNU's Lisp, else the
/// runtime tree's `lisp/` (`romacs_vm::host::runtime_root`), with the
/// override it ignored: one left from another build's layout (a tree
/// that layout had, gone) must not end the start.
pub(super) fn lisp_dir_from(lisp_dir: Option<std::ffi::OsString>, runtime_root: impl FnOnce() -> std::path::PathBuf,
                 is_gnu_lisp: impl Fn(&std::path::Path) -> bool) -> (std::path::PathBuf, Option<std::path::PathBuf>) {
    match lisp_dir.map(std::path::PathBuf::from) {
        Some(dir) if is_gnu_lisp(&dir) => (dir, None),
        other => (runtime_root().join("lisp"), other),
    }
}

/// Romacs's per-user cache, `$XDG_CACHE_HOME/romacs`, or `~/.cache/romacs`
/// (the XDG base directory default), from GET: where worlds and the icon
/// font file go. None without an absolute directory to put it in; a
/// relative `XDG_CACHE_HOME` is invalid and ignored.
#[must_use]
pub fn cache_dir(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    let cache = get("XDG_CACHE_HOME").map(std::path::PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| get("HOME").map(std::path::PathBuf::from).filter(|p| p.is_absolute()).map(|h| h.join(".cache")))?;
    Some(cache.join("romacs"))
}

/// The runtime tree around the Lisp directory `dir` (`<root>/lisp`): the
/// checkout or an installed `share/romacs`, which lisp/bundled.json's paths
/// are relative to.
#[must_use]
pub fn runtime_of(dir: &std::path::Path) -> Option<&std::path::Path> {
    dir.parent()
}

fn sorted_subdirectories(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    let mut children = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?.path();
        if entry.is_dir() {
            children.push(entry);
        }
    }
    children.sort();
    Ok(children)
}

/// The GNU-loadup chain `--loadup` shares with the batch package runner,
/// beside the GNU Lisp directory `dir`.
#[must_use]
pub fn loadup_bootstrap(dir: &std::path::Path) -> std::path::PathBuf {
    runtime_of(dir).unwrap_or(dir).join("lisp/romacs/session/romacs-loadup-bootstrap.el")
}

/// Romacs's own directories of the Lisp tree `dir`, on top of GNU's: its
/// subsystem directories, in lisp/bundled.json's order, then each package
/// in lisp/packages/. No name in them is another library's, so they follow GNU's load-path without shadowing it.
///
/// # Errors
/// Returns an error if the layout or the package directory cannot be read.
pub fn bundled_load_path(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    // The layout names directories of the tree it lies in.
    let own = own_lisp(dir);
    let layout = lisp_layout::layout(&own)?;
    let mut path: Vec<_> = layout.directories.iter().map(|name| own.join(name)).filter(|p| p.is_dir()).collect();
    let packages = own.join(&layout.packages);
    if packages.is_dir() {
        path.extend(sorted_subdirectories(&packages)?);
    }
    Ok(path)
}

/// The library that defines the bundled packages' autoloads as it loads, by
/// scanning their directories, beside the GNU Lisp directory `dir`, when present.
///
/// # Errors
/// Returns an error if the layout cannot be read or lacks an autoloads path.
pub fn bundled_autoloads(dir: &std::path::Path) -> Result<Option<std::path::PathBuf>, String> {
    let file = lisp_layout::bundled_layout(&own_lisp(dir))?["autoloads"].as_str().ok_or("lisp/bundled.json: no autoloads path")?.to_owned();
    Ok(runtime_of(dir).map(|runtime| runtime.join(file)).filter(|path| path.is_file()))
}

/// The session's load-path: `dir`, its GNU subdirectories sorted (GNU's
/// `term/` among them), then [`bundled_load_path`]. The VM's own Lisp
/// (lisp/vm/), which the VM reads itself, stays off it.
///
/// # Errors
/// Returns an error if the runtime layout or either directory listing is unavailable.
pub fn runtime_load_path(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    let own = lisp_layout::own_directories(&own_lisp(dir))?;
    let mut path = vec![dir.to_path_buf()];
    path.extend(sorted_subdirectories(dir)?.into_iter()
        .filter(|p| !own.iter().any(|name| p.file_name() == Some(std::ffi::OsStr::new(name)))));
    path.extend(bundled_load_path(dir)?);
    Ok(path)
}

/// Recipe line naming the Lisp tree's subdirectory set, so deleting or
/// restoring a directory (e.g. `lisp/obsolete`) changes the world key
/// instead of reusing a world built with a stale `load-path`.
#[must_use]
pub fn lisp_subdirs_recipe(dir: &std::path::Path) -> String {
    let root = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut names: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    for path in crate::loadup::installed_load_path(&root).unwrap_or_default().into_iter()
        .chain(bundled_load_path(&root).unwrap_or_default())
    {
        if let Ok(rel) = path.strip_prefix(&root) && !rel.as_os_str().is_empty() {
            names.push(rel.to_string_lossy().into_owned());
        }
    }
    names.sort();
    names.dedup();
    format!("lisp-subdirs {}", serde_json::to_string(&names).unwrap_or_default())
}

/// One canonical directory for loadup and for finding the runtime around it:
/// `.` or a symlinked lisp/ must not pick a different sibling.
///
/// # Errors
/// Returns an error if the host cannot resolve the directory.
pub fn lisp_root(dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    romacs_vm::host::canonicalize(dir).map_err(|e| format!("GNU lisp directory {}: {e}", dir.display()))
}

/// Evaluate sorted `.el` command modules beside GNU's runtime Lisp directory.
/// Both checkouts and installed `share/romacs` use
/// `lisp/romacs/session/romacs-gui-extensions`; a missing directory is optional.
/// Modules call `romacs-gui-install-command` with a key and quoted definition.
/// Errors abort startup with the module path; GNU-only startup does not load them.
///
/// # Errors
/// Returns the path and cause of a directory, file read or evaluation failure.
pub fn load_gui_extensions(vm: &mut Vm, dir: &std::path::Path) -> Result<(), String> {
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    let root = runtime_of(&dir).ok_or("Lisp directory is not in a runtime tree")?
        .join("lisp/romacs/session/romacs-gui-extensions");
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", root.display())),
    };
    let mut modules = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", root.display()))?.path();
        if path.extension().is_some_and(|extension| extension == "el") && path.is_file() {
            modules.push(path);
        }
    }
    modules.sort();
    for path in modules {
        let source = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        vm.eval_source(&source).map_err(|e| format!("GUI command module {}: {e}", path.display()))?;
    }
    Ok(())
}
