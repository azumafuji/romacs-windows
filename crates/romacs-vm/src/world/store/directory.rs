//! Create, validate and lock the private store and its pinned directories.
use crate::host;
use serde_json::json;
use std::ffi::OsString;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};

/// A directory DIR of the store's own, made 0700 if missing: private
/// whatever the umask, as the store is.
pub(in crate::world) fn store_subdir(dir: &Path) -> std::io::Result<()> {
    subdir(dir, 0o700)
}

/// `BASE/p` and the pinned table's directories in it, `cwd`, `tmp` and
/// `bin`, empty and read-only: each made, or found made by another process
/// (two builders starting in one fresh store, or a trace runner beside
/// one). `BASE/p`.
///
/// # Errors
///
/// When one cannot be made.
pub fn pinned_dirs(base: &Path) -> std::io::Result<PathBuf> {
    let p = base.join("p");
    store_subdir(&p)?;
    for name in ["cwd", "tmp", "bin"] {
        subdir(&p.join(name), 0o500)?;
    }
    Ok(p)
}

/// DIR made with MODE, or there already as a directory: whoever makes it
/// first, as two processes starting builders in one fresh store may both
/// try. A file or a symlink there is refused.
pub(super) fn subdir(dir: &Path, mode: u32) -> std::io::Result<()> {
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    match host::create_dir(dir, mode) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if host::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_dir()) { Ok(()) } else { Err(e) }
        }
        other => other,
    }
}

/// The file that makes a directory a world store: Romacs wrote it there,
/// with the store's format. `reset` and `prune` touch no directory without
/// it.
pub(super) const MARKER: &str = ".romacs-world-store";
/// The store-wide lock (`store_lock`), never deleted.
pub(super) const STORE_LOCK: &str = "store.lock";
pub(super) const MARKER_TEXT: &str = "romacs-world-store 1\n";

/// The store directory: made, private and marked, where no directory is
/// or an empty one is; any other is not used unless it holds a valid marker
/// (`marker_error`). It must be owned by this user, private to them (§9.2),
/// and no symlink (`owned_store`); $HOME or `/` is used with a warning.
pub(super) fn private_store(store: &Path) -> std::io::Result<()> {
    let home = host::getenv("HOME").map(PathBuf::from);
    // Made, with whatever is missing on the way, relative to directories
    // checked on the way down.
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let dir = host::open_store_dir(store, true)?;
    owned_store(&dir, store, home.as_deref())?;
    // Marked and read under a lock on the directory itself, released as it
    // closes: processes that start at once on a new store all find it
    // empty, and one must make and write the marker before any other reads
    // it, or the others' exclusive creation of it fails (EEXIST).
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    host::lock(&dir, host::Flock::Exclusive)?;
    // Read through the directory opened again under the lock: btrfs lists
    // to a directory's reader only the entries it had when the reader
    // opened it, so a marker made since would not be seen through DIR.
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let now = host::open_store_dir(store, false)?;
    let identity = |fd: &std::os::fd::OwnedFd| -> std::io::Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        // HOST(acquisition): duplicates a store descriptor for its stat, closed at once
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        host::file_metadata(&std::fs::File::from(fd.try_clone()?)).map(|m| (m.dev(), m.ino()))
    };
    if identity(&now)? != identity(&dir)? {
        return Err(std::io::Error::other(format!("world store {}: replaced while it was opened", store.display())));
    }
    if host::store_dir_is_empty(now.as_fd())? {
        return write_marker(&now);
    }
    match marker_error(&now) {
        None => Ok(()),
        Some(why) => Err(std::io::Error::other(format!("{} is no world store: {why}", store.display()))),
    }
}

/// STORE as a world knows it: absolute against this process's directory,
/// with `.` and `..` taken by name, as `expand-file-name` takes them. The
/// walk (`host::open_store_dir`) then meets no `..`, and every later open
/// names the directory it checked.
pub(super) fn store_path(store: impl Into<PathBuf>) -> std::io::Result<PathBuf> {
    use std::path::Component;
    let store = store.into();
    let absolute = if store.is_absolute() { store } else { host::current_dir()?.join(store) };
    Ok(absolute.components().fold(PathBuf::new(), |mut path, component| {
        match component {
            Component::ParentDir => { path.pop(); }
            Component::CurDir => {}
            other => path.push(other),
        }
        path
    }))
}

/// Mark the store DIR as a world store: a new marker, made in DIR itself,
/// never through a symlink.
fn write_marker(dir: &std::os::fd::OwnedFd) -> std::io::Result<()> {
    use std::io::Write;
    // HOST(escape): the marker's bytes; the new file is open_store_file_at's acquisition
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    host::open_store_file_at(dir.as_fd(), MARKER, host::StoreOpen::New)?.write_all(MARKER_TEXT.as_bytes())
}

/// Why the store DIR's marker is no valid one, or None when it is: opened
/// in DIR without following a symlink, a regular file this user owns, of
/// this format.
fn marker_error(dir: &std::os::fd::OwnedFd) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let mut file = match host::open_store_file_at(dir.as_fd(), MARKER, host::StoreOpen::Read) {
        Ok(file) => file,
        Err(e) => return Some(format!("its {MARKER} cannot be opened as a file of its own: {e}")),
    };
    let meta = match host::file_metadata(&file) { Ok(meta) => meta, Err(e) => return Some(e.to_string()) };
    if !meta.file_type().is_file() || meta.uid() != host::euid() {
        return Some(format!("its {MARKER} is not a regular file of this user's"));
    }
    let mut text = String::new();
    if file.by_ref().take(256).read_to_string(&mut text).is_err() || text != MARKER_TEXT {
        return Some(format!("its {MARKER} is not of this format ({})", MARKER_TEXT.trim()));
    }
    None
}

/// Fail on the store DIR, at STORE, unless this user owns it and no one
/// else may enter, and it is neither HOME nor `/`.
fn owned_store(dir: &std::os::fd::OwnedFd, store: &Path, home: Option<&Path>) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let fail = |why: &str| Err(std::io::Error::other(format!("world store {}: {why}", store.display())));
    // HOST(acquisition): duplicates a store descriptor for its stat, closed at once
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let meta = host::file_metadata(&std::fs::File::from(dir.try_clone()?))?;
    if !meta.file_type().is_dir() {
        return fail("not a directory");
    }
    if meta.uid() != host::euid() {
        return fail("not this user's");
    }
    // The home or the root directory as the store is the user's own doing (a
    // store marks only a directory it found empty, `private_store`): it is
    // used, with a warning, and never made private, which would change who
    // may read them. Reset and prune remove only a world's own files there.
    let same = |other: &Path| host::metadata(other).is_ok_and(|m| (m.dev(), m.ino()) == (meta.dev(), meta.ino()));
    let home_or_root = same(Path::new("/")) || home.is_some_and(same);
    if home_or_root {
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        host::event_line("romacs-world", &json!({"warning": "the world store is the home or root directory", "store": store.display().to_string()}));
    }
    // The user's own store, open to others: made private again, as a world
    // maps its images and its directory holds no one else's.
    if !home_or_root && meta.permissions().mode() & 0o777 != 0o700
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        && host::make_store_private(dir).is_err() {
        return fail("open to others, and not made private (0700)");
    }
    Ok(())
}

/// STORE, checked as `reset` and `prune` need it: reached by
/// `host::open_store_dir` without making anything, owned, private, not
/// HOME or `/` (`owned_store`), and marked as a store.
pub(super) fn checked_store(store: &Path, home: Option<&Path>) -> std::io::Result<()> {
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let dir = host::open_store_dir(store, false)?;
    owned_store(&dir, store, home)?;
    match marker_error(&dir) {
        None => Ok(()),
        Some(why) => Err(std::io::Error::other(format!("{} is not touched: {why}", store.display()))),
    }
}

/// STORE's store-wide lock (`World::store_lock`), taken as KIND.
pub(super) fn lock_store(store: &Path, how: host::Flock) -> std::io::Result<std::fs::File> {
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let file = host::open_store_file(store.join(STORE_LOCK), host::StoreOpen::Write { create: true, truncate: false })?;
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    if !host::lock(&file, how)? {
        return Err(std::io::ErrorKind::WouldBlock.into());
    }
    Ok(file)
}

/// Make the file at PATH readable by its owner only, as a published world's
/// files are (§9.2).
pub(super) fn read_only(path: &Path) -> std::io::Result<()> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(std::io::Error::other)?;
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    host::chmod(&path, 0o400, false)
}

/// The builder's environment: INVOKING without its per-process names, which
/// the pinned table under P supplies (§5 step 1). Keyed names keep their
/// values.
#[must_use]
pub fn pinned_env(invoking: &[(OsString, OsString)], p: &Path) -> Vec<(OsString, OsString)> {
    let pinned = [
        ("PWD", p.join("cwd")), ("TMPDIR", p.join("tmp")), ("TMP", p.join("tmp")),
        ("TEMP", p.join("tmp")), ("PATH", p.join("bin")), ("TERM", PathBuf::from("dumb")),
    ];
    invoking.iter()
        .filter(|(name, _)| !host::P_ENV.iter().any(|p| name == p))
        .cloned()
        .chain(pinned.map(|(name, value)| (OsString::from(name), value.into_os_string())))
        .collect()
}
