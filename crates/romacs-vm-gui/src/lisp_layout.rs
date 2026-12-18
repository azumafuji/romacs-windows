//! The Lisp tree's layout, from `lisp/bundled.json` (`tools/lib/lisp_layout.py` reads the
//! same file for the Python tools). Pure: no VM and no other module of the crate, so a
//! file that includes `loadup.rs` by path can include this one beside it.

/// The Lisp tree's layout, declared once in `lisp/bundled.json` for the
/// load-path (`startup::runtime_load_path`), GNU's subdirs port (`loadup`),
/// the bundled autoloads (`lisp/romacs/session/romacs-bundled-autoloads.el`, which
/// reads the installed copy) and `tools/test-ert`: Romacs's subsystem
/// directories in load-path order, the packages' directory, and the
/// directories on no load path.
#[derive(Debug)]
pub struct Layout {
    pub directories: Vec<String>,
    pub packages: String,
    pub off_path: Vec<String>,
}

/// Romacs's Lisp tree for GNU's Lisp in DIR: the runtime tree's lisp/,
/// DIR's parent's, where Romacs's own files, its layout (`bundled.json`)
/// and the chain's bootstrap are.  In every runtime the two are one tree,
/// but `ROMACS_LISP_DIR` may name GNU's apart.
#[must_use]
pub fn own_lisp(dir: &std::path::Path) -> std::path::PathBuf {
    dir.parent().unwrap_or(dir).join("lisp")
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
        off_path: names("off_path")?,
    })
}

/// The first path component of a directory entry relative to `lisp/`
/// (e.g. `"romacs/ui/themes"` -> `"romacs"`).
#[must_use]
pub fn top_directory(name: &str) -> Option<&str> {
    name.split('/').find(|part| !part.is_empty())
}

/// The top-level names under `lisp/` that are Romacs's, not GNU's
/// directories: the top component of each subsystem directory, the
/// packages' directory and those on no load-path.
///
/// # Errors
/// As [`layout`].
pub fn own_directories(lisp: &std::path::Path) -> Result<Vec<String>, String> {
    let layout = layout(lisp)?;
    let mut own = Vec::new();
    for name in layout.directories.iter().chain(&layout.off_path).chain(std::iter::once(&layout.packages)) {
        if let Some(top) = top_directory(name)
            && !own.iter().any(|existing: &String| existing == top)
        {
            own.push(top.to_owned());
        }
    }
    Ok(own)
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
    fn top_directory_extracts_first_non_empty_component() {
        assert_eq!(top_directory("romacs/ui/themes"), Some("romacs"));
        assert_eq!(top_directory("/romacs/agents/chat"), Some("romacs"));
        assert_eq!(top_directory("vm"), Some("vm"));
        assert_eq!(top_directory(""), None);
        assert_eq!(top_directory("///"), None);
    }

    #[test]
    fn own_directories_deduplicates_nested_entries() {
        let dir = scratch("nested");
        std::fs::write(dir.join("bundled.json"), r#"{
            "directories": ["romacs/agents", "romacs/agents/chat", "romacs/ui", "romacs/ui/themes"],
            "off_path": ["vm", "romacs/internal"],
            "packages": "packages"
        }"#).unwrap();
        assert_eq!(own_directories(&dir).unwrap(), vec!["romacs", "vm", "packages"]);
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
