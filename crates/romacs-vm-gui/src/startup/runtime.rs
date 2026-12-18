//! Locate the runtime tree, assemble its Lisp search paths and load GUI extensions.
use crate::lisp_layout;
use romacs_vm::Vm;

/// The Lisp tree for this process; see [`lisp_dir_from`].
pub fn lisp_dir() -> std::path::PathBuf {
    let (dir, ignored) = lisp_dir_from(std::env::var_os("ROMACS_LISP_DIR"), romacs_vm::host::runtime_root, is_lisp_tree);
    if let Some(ignored) = ignored {
        eprintln!("romacs: ROMACS_LISP_DIR {} holds no Lisp tree; using {}", ignored.display(), dir.display());
    }
    dir
}

/// Whether DIR is a Lisp tree: GNU's original lisp/ (loadup.el at its top,
/// [`lisp_layout::gnu_original`]) or a runtime tree's (its `bundled.json`).
pub(super) fn is_lisp_tree(dir: &std::path::Path) -> bool {
    lisp_layout::gnu_original(dir) || dir.join("bundled.json").is_file()
}

/// `ROMACS_LISP_DIR` when `IS_LISP_TREE` says it holds a Lisp tree, else the
/// runtime tree's `lisp/` (`romacs_vm::host::runtime_root`), with the
/// override it ignored: one left from another build's layout (a tree
/// that layout had, gone) must not end the start.
pub(super) fn lisp_dir_from(lisp_dir: Option<std::ffi::OsString>, runtime_root: impl FnOnce() -> std::path::PathBuf,
                 is_lisp_tree: impl Fn(&std::path::Path) -> bool) -> (std::path::PathBuf, Option<std::path::PathBuf>) {
    match lisp_dir.map(std::path::PathBuf::from) {
        Some(dir) if is_lisp_tree(&dir) => (dir, None),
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

/// Romacs's Lisp tree for GNU's Lisp in DIR: the runtime tree's lisp/,
/// DIR's parent's, where Romacs's own files, its layout (`bundled.json`)
/// and the chain's bootstrap are.  In every runtime the two are one tree,
/// but `ROMACS_LISP_DIR` may name GNU's original tree apart.
#[must_use]
pub fn own_lisp(dir: &std::path::Path) -> std::path::PathBuf {
    dir.parent().unwrap_or(dir).join("lisp")
}

/// The runtime tree around the Lisp directory `dir` (`<root>/lisp`): the
/// checkout or an installed `share/romacs`, which lisp/bundled.json's paths
/// are relative to.
#[must_use]
pub fn runtime_of(dir: &std::path::Path) -> Option<&std::path::Path> {
    dir.parent()
}

/// The library of the GNU-loadup chain `--loadup` shares with the batch
/// package runner.
pub const LOADUP_BOOTSTRAP: &str = "romacs-loadup-bootstrap";

/// [`LOADUP_BOOTSTRAP`] in the runtime tree of the Lisp directory `dir`.
///
/// # Errors
/// When the layout cannot be read or its load path has no such library.
pub fn loadup_bootstrap(dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let path = bundled_load_path(dir)?;
    lisp_layout::locate(&path, LOADUP_BOOTSTRAP)
        .ok_or_else(|| format!("{}: no {LOADUP_BOOTSTRAP} on its load path", own_lisp(dir).display()))
}

/// The runtime tree's load path for the Lisp directory `dir`
/// ([`lisp_layout::own_load_path`] of [`own_lisp`]): its lisp/, the
/// directories its layout declares, then each package. It follows GNU's
/// original tree when `dir` is one, without shadowing it.
///
/// # Errors
/// Returns an error if the layout or the package directory cannot be read.
pub fn bundled_load_path(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    lisp_layout::own_load_path(&own_lisp(dir))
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

/// The session's load-path for the Lisp directory `dir`: GNU's installed
/// one when `dir` is GNU's original tree (`loadup::installed_load_path`),
/// then [`bundled_load_path`]. The VM's own Lisp (lisp/vm/), which the VM
/// reads itself, is in no directory of it.
///
/// # Errors
/// Returns an error if the runtime layout or a directory listing is unavailable.
pub fn runtime_load_path(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    let mut path = crate::loadup::installed_load_path(dir)?;
    path.extend(bundled_load_path(dir)?);
    Ok(path)
}

/// Recipe line naming the Lisp tree's subdirectory set, so deleting or
/// restoring a directory (e.g. `DIR`) changes the world key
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
    for path in runtime_load_path(&root).unwrap_or_default() {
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

/// The directory of GUI command modules, relative to the runtime tree's lisp/.
const GUI_EXTENSIONS: &str = "session/romacs-gui-extensions";

/// Evaluate sorted `.el` command modules of the runtime tree around the
/// Lisp directory `dir`. Both checkouts and installed `share/romacs` use
/// `lisp/session/romacs-gui-extensions`; a missing directory is optional.
/// Modules call `romacs-gui-install-command` with a key and quoted definition.
/// Errors abort startup with the module path; GNU-only startup does not load them.
///
/// # Errors
/// Returns the path and cause of a directory, file read or evaluation failure.
pub fn load_gui_extensions(vm: &mut Vm, dir: &std::path::Path) -> Result<(), String> {
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    let root = own_lisp(&dir).join(GUI_EXTENSIONS);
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
