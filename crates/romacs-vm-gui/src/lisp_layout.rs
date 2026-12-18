//! The Lisp tree's layout, from `lisp/bundled.json` (`tools/lib/lisp_layout.py` reads the
//! same file for the Python tools), and where `load` finds a library in it. No VM and no
//! other module of the crate, so a file that includes `loadup.rs` by path can include this
//! one beside it.

/// The Lisp tree's layout, declared once in `lisp/bundled.json` for the
/// load-path ([`own_load_path`]), the bundled autoloads
/// (`lisp/session/romacs-bundled-autoloads.el`, which reads the installed
/// copy) and `tools/test-ert`: the directories in load-path order, each
/// holding GNU's and Romacs's files by what they do, and the packages'
/// directory.  (The directories on no load path, `off_path`, are the
/// Python tools'.)
#[derive(Debug)]
pub struct Layout {
    pub directories: Vec<String>,
    pub packages: String,
}

/// `bundled.json` of the Lisp tree LISP (a runtime tree's `lisp/`) as JSON,
/// as the tree holds it now: never a copy compiled in.  Read through the
/// host, so a world built with it goes stale when it changes.
///
/// # Errors
/// When the file cannot be read or is not JSON.
pub fn bundled_layout(lisp: &std::path::Path) -> Result<serde_json::Value, String> {
    let file = lisp.join("bundled.json");
    let text = romacs_vm::host::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
}

/// The layout the Lisp tree LISP's `bundled.json` declares.
///
/// # Errors
/// When the file cannot be read, lacks a key or a key's value has the
/// wrong shape.
pub fn layout(lisp: &std::path::Path) -> Result<Layout, String> {
    let json = bundled_layout(lisp)?;
    let names = |key: &str| -> Result<Vec<String>, String> {
        json[key].as_array().ok_or(format!("lisp/bundled.json: no {key}"))?.iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or(format!("lisp/bundled.json: malformed {key}"))).collect()
    };
    Ok(Layout {
        directories: names("directories")?,
        packages: json["packages"].as_str().ok_or("lisp/bundled.json: no packages")?.to_owned(),
    })
}

/// Whether DIR is GNU's original `lisp/`, as GNU's build lays it out, with
/// loadup.el at its top (`ROMACS_LISP_DIR` naming a GNU tree). A runtime
/// tree's lisp/ holds every file in a directory its layout declares.
#[must_use]
pub fn gnu_original(dir: &std::path::Path) -> bool {
    dir.join("loadup.el").is_file()
}

/// The directories `load` searches in the runtime tree LISP, in order: LISP
/// itself (where `vm/` names resolve), the layout's directories, then
/// PACKAGES (each bundled package's directory).
#[must_use]
pub fn search_path(lisp: &std::path::Path, layout: &Layout, packages: Vec<std::path::PathBuf>) -> Vec<std::path::PathBuf> {
    std::iter::once(lisp.to_path_buf()).chain(layout.directories.iter().map(|name| lisp.join(name))).chain(packages).collect()
}

/// [`search_path`] of the runtime tree LISP as it is on disk: the declared
/// directories it has and each package directory, sorted.
///
/// # Errors
/// As [`layout`], or when the package directory cannot be listed.
pub fn own_load_path(lisp: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    let layout = layout(lisp)?;
    let packages = lisp.join(&layout.packages);
    let mut listed = Vec::new();
    if packages.is_dir() {
        for entry in std::fs::read_dir(&packages).map_err(|e| format!("{}: {e}", packages.display()))? {
            let entry = entry.map_err(|e| e.to_string())?.path();
            if entry.is_dir() { listed.push(entry); }
        }
    }
    listed.sort();
    Ok(search_path(lisp, &layout, listed).into_iter().filter(|dir| dir.is_dir()).collect())
}

/// Where `(load NAME)` finds NAME on SEARCH: in each directory in turn,
/// NAME.el, then NAME. A NAME with a directory (`vm/process`, `quail/greek`)
/// is relative to each directory, as `load` takes it.
#[must_use]
pub fn locate(search: &[std::path::PathBuf], name: &str) -> Option<std::path::PathBuf> {
    search.iter().flat_map(|dir| [dir.join(format!("{name}.el")), dir.join(name)]).find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("romacs-lisp-layout-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_search_path_is_the_tree_its_directories_then_its_packages() {
        let dir = scratch("search");
        std::fs::write(dir.join("bundled.json"), r#"{
            "directories": ["editing", "absent", "elisp", "elisp/compiler"],
            "off_path": ["vm"],
            "packages": "packages"
        }"#).unwrap();
        for sub in ["editing", "elisp/compiler", "vm", "packages/zeta", "packages/alpha"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let expected: Vec<_> = ["", "editing", "elisp", "elisp/compiler", "packages/alpha", "packages/zeta"]
            .iter().map(|sub| if sub.is_empty() { dir.clone() } else { dir.join(sub) }).collect();
        assert_eq!(own_load_path(&dir).unwrap(), expected, "declared order, absent directories left out");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn locate_takes_the_first_directory_with_the_library_as_load_does() {
        let dir = scratch("locate");
        for (file, text) in [("a/x.el", "a"), ("b/x.el", "b"), ("b/y", "y"), ("vm/process.el", "p")] {
            std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
            std::fs::write(dir.join(file), text).unwrap();
        }
        let search = [dir.clone(), dir.join("a"), dir.join("b")];
        assert_eq!(locate(&search, "x"), Some(dir.join("a/x.el")));
        assert_eq!(locate(&search, "y"), Some(dir.join("b/y")));
        assert_eq!(locate(&search, "vm/process"), Some(dir.join("vm/process.el")));
        assert_eq!(locate(&search, "absent"), None);
        assert!(!gnu_original(&dir));
        std::fs::write(dir.join("loadup.el"), "").unwrap();
        assert!(gnu_original(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn malformed_or_missing_layout_reports_an_error() {
        let dir = scratch("errors");
        assert!(layout(&dir).is_err(), "missing bundled.json");
        std::fs::write(dir.join("bundled.json"), r#"{"packages": "packages", "off_path": []}"#).unwrap();
        assert!(layout(&dir).unwrap_err().contains("no directories"));
        std::fs::write(dir.join("bundled.json"), r#"{"directories": [1], "packages": "packages", "off_path": []}"#).unwrap();
        assert!(layout(&dir).unwrap_err().contains("malformed directories"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
