//! Availability fixture for GNU cl-lib's pre-generated-cl-loaddefs branch.
//! Only search-path availability changes; explicit owner loads use production GNU files.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
#[path = "lisp_path.rs"]
pub mod lisp_path;

pub struct SourceOnlyEmacsLisp {
    production: PathBuf,
    directory: PathBuf,
}

impl SourceOnlyEmacsLisp {
    pub fn new(root: &Path) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let production = Self::production(root);
        let fixture = loop {
            let directory = std::env::temp_dir().join(format!(
                "romacs-source-only-emacs-lisp-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&directory) {
                Ok(()) => break Self { production, directory },
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("create source-only GNU search directory: {error}"),
            }
        };
        // cl-lib.el deliberately requires cl-macs/cl-seq when cl-loaddefs is absent.
        // Never remove that generated file from the production GNU tree.
        for entry in fs::read_dir(&fixture.production).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() && entry.file_name() != "cl-loaddefs.el" {
                fs::copy(entry.path(), fixture.directory.join(entry.file_name())).unwrap();
            }
        }
        fixture
    }

    /// The directory of ROOT's load path that holds the generated cl-loaddefs.
    pub fn production(root: &Path) -> PathBuf {
        lisp_path::library(root, "cl-loaddefs.el").parent().unwrap().to_owned()
    }

    pub fn path(&self) -> &Path {
        &self.directory
    }

    /// ROOT's load path with this copy in place of the production directory.
    pub fn load_path(&self, root: &Path) -> Vec<PathBuf> {
        lisp_path::load_path(root).into_iter()
            .map(|dir| if dir == self.production { self.path().to_owned() } else { dir })
            .collect()
    }
}

impl Drop for SourceOnlyEmacsLisp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}
