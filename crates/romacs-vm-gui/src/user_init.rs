//! User configuration loaded after the editor's built-in policy.
use crate::{echo, startup};
use romacs_vm::Vm;
use std::path::{Path, PathBuf};

fn path_from(config: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    config.filter(|path| path.is_absolute())
        .or_else(|| home.map(|path| path.join(".config")))
        .map(|path| path.join("romacs/init.el"))
}

/// Resolve XDG configuration, falling back to ~/.config/romacs/init.el.
pub fn path() -> Option<PathBuf> {
    path_from(std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
              std::env::var_os("HOME").map(PathBuf::from))
}

/// The session's init is PATH, as GNU's startup says whether or not it
/// exists: `user-init-file', and the directory beside it. Nothing reads or
/// writes a settings file: `custom-file' is only a variable
/// (ledger/divergences VM2-NO-CUSTOMIZE).
pub fn identify(vm: &mut Vm, path: &Path) -> Result<(), String> {
    let file = path.to_str().ok_or("init path is not UTF-8")?;
    let directory = path.parent().ok_or("init path has no parent")?;
    let directory = format!("{}/", directory.to_str().ok_or("init directory is not UTF-8")?);
    vm.eval_source(&format!("(setq user-init-file {} user-emacs-directory {})",
        romacs_vm_gui::startup::lisp_string(file),
        romacs_vm_gui::startup::lisp_string(&directory)))?;
    Ok(())
}

/// Load PATH as Lisp source; an absent init is optional, other errors propagate.
pub fn load(vm: &mut Vm, path: &Path) -> Result<bool, String> {
    match path.metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("{}: {error}", path.display())),
        Ok(metadata) if !metadata.is_file() => return Err(format!("{} is not a file", path.display())),
        Ok(_) => {},
    }
    identify(vm, path)?;
    // Through Lisp where the session has it (lisp/romacs/session/romacs-init-load.el):
    // an error's backtrace is kept as it happens, for the warning that says
    // so.  Its answer is nil, or the error worded as the loader words one.
    let file = romacs_vm_gui::startup::lisp_string(path.to_str().ok_or("init path is not UTF-8")?);
    let answer = vm.eval_source(&format!(
        "(if (fboundp 'romacs-init-load) (let ((said (romacs-init-load {file}))) (if (stringp said) (encode-coding-string said 'utf-8) said)) t)"))?;
    if answer.is_nil() { return Ok(true); }
    if !answer.is_t() { return Err(named(path, &String::from_utf8_lossy(answer.bytes()?))); }
    // The loader's error names the file already (`FILE: line N form M:
    // ...`); one that does not is named once here.
    vm.load_file(path).map_err(|error| named(path, &error))?;
    Ok(true)
}

/// ERROR, an error loading PATH, naming PATH once.
fn named(path: &Path, error: &str) -> String {
    let file = path.display().to_string();
    if error.starts_with(&file) { error.to_owned() } else { format!("{file}: {error}") }
}

/// Interactive startup continues past a bad package or init file. Keep the
/// original load path until the user's overrides have been applied.
pub(super) fn configure(vm: &mut Vm) {
    let Some(path) = path() else { return };
    // `load-path' before the packages and the init add to it: a
    // directory they add may shadow a library loaded already
    // (lisp/romacs/session/romacs-user-shadows.el).
    if let Err(error) = vm.eval_source("(setq romacs--load-path-at-start load-path)") {
        eprintln!("romacs: user shadows: {error}");
    }
    if let Err(error) = identify(vm, &path) {
        eprintln!("romacs: init name: {error}");
    }
    // GNU's step before the init (startup.el:1560): installed
    // packages activate.
    if let Err(error) = vm.eval_source("(romacs--activate-packages)") {
        eprintln!("romacs: packages: {error}");
    }
    if let Err(error) = load(vm, &path) {
        eprintln!("romacs: init failed: {error}");
        // As GNU's startup says it (startup.el `startup--load-user-init-file'):
        // a *Warnings* buffer the first frame shows, with the
        // backtrace a button away, and the launch screen's init
        // stage failed (lisp/romacs/session/romacs-init-load.el).
        let warned = vm.eval_source(&format!("(romacs-init-failed {})", startup::lisp_string(&error)));
        if warned.is_err() { let _ = echo::show(vm, "Error loading init.el; see stderr for details"); }
    }
    // A user's copy of a library loaded before the init wins, as
    // in a session that first loaded it now.
    if let Err(error) = vm.eval_source("(progn (require 'romacs-user-shadows) (romacs--load-user-shadows romacs--load-path-at-start))") {
        eprintln!("romacs: user shadows: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_init_error_names_its_file_once() {
        let path = Path::new("/home/user/.config/romacs/init.el");
        let loader = "/home/user/.config/romacs/init.el: line 3 form 2: (oops): (void-function oops)";
        assert_eq!(named(path, loader), loader);
        assert_eq!(named(path, "Permission denied"), "/home/user/.config/romacs/init.el: Permission denied");
    }

    #[test]
    fn xdg_paths_follow_the_standard_fallback() {
        assert_eq!(path_from(Some("/config".into()), Some("/home/user".into())), Some("/config/romacs/init.el".into()));
        assert_eq!(path_from(Some("relative".into()), Some("/home/user".into())), Some("/home/user/.config/romacs/init.el".into()));
        assert_eq!(path_from(None, None), None);
    }

    #[test]
    fn source_init_is_optional_and_overrides_existing_defaults() {
        let root = std::env::temp_dir().join(format!("romacs-user-init-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("init.el");
        let mut vm = Vm::new();
        assert!(!load(&mut vm, &root.join("absent.el")).unwrap());
        vm.eval_source("(defvar init-fixture-value 1)").unwrap();
        std::fs::write(&file, ";;; -*- lexical-binding: t -*-\n(setq init-fixture-value 42)\n").unwrap();
        assert!(load(&mut vm, &file).unwrap());
        assert_eq!(vm.eval_source("init-fixture-value").unwrap().display().unwrap(), "42");
        assert_eq!(vm.eval_source("(equal user-init-file load-file-name)").unwrap().display().unwrap(), "nil");
        std::fs::write(&file, "(error \"INIT_FIXTURE_FAILURE\")").unwrap();
        assert!(load(&mut vm, &file).unwrap_err().contains("INIT_FIXTURE_FAILURE"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
