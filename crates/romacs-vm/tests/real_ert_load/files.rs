//! Rebuild each filesystem fixture before each evaluator reads or modifies it.
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

pub(super) fn links(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::new(1_000_000_000, 500);
    let times = std::fs::FileTimes::new().set_accessed(old).set_modified(old);
    for (name, text, mode) in [("a", "hello", 0o640), ("sub/inner", "inner\n", 0o600), ("Big.TXT", "", 0o644), ("x.elc", "", 0o644)] {
        std::fs::write(dir.join(name), text).unwrap();
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        std::fs::File::options().write(true).open(dir.join(name)).unwrap().set_times(times).unwrap();
    }
    for (target, name) in [("a", "ln"), ("sub", "dl"), ("absent", "dangling")] {
        std::os::unix::fs::symlink(target, dir.join(name)).unwrap();
    }
}

pub(super) fn links_snapshot(base: &Path, at: &Path, out: &mut Vec<String>) {
    let mut entries: Vec<_> = std::fs::read_dir(at).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let time = |seconds: i64, nanos: i64| if seconds < 1_500_000_000 { format!("{seconds}.{nanos}") } else { "now".into() };
        let times = format!("m{} a{}", time(meta.mtime(), meta.mtime_nsec()), time(meta.atime(), meta.atime_nsec()));
        let name = path.strip_prefix(base).unwrap().display().to_string();
        if meta.file_type().is_symlink() {
            out.push(format!("{name} -> {} {times}", std::fs::read_link(&path).unwrap().display()));
        } else if meta.is_dir() {
            out.push(format!("{name}/ {:o}", meta.mode() & 0o7777));
            links_snapshot(base, &path, out);
        } else {
            out.push(format!("{name} {:o} n{} {times} {:?}", meta.mode() & 0o7777, meta.nlink(), std::fs::read_to_string(&path).unwrap()));
        }
    }
}

pub(super) fn clear_locked(dir: &Path) {
    if dir.join("locked").exists() { std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap(); }
    let _ = std::fs::remove_dir_all(dir);
}

pub(super) fn file_io(dir: &Path) {
    clear_locked(dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::create_dir_all(dir.join("locked")).unwrap();
    for (name, text) in [("a", "hello\n"), ("b", "bee\n"), ("ext", "ext\n"), ("sub/inner", "inner\n"), ("locked/x", "x\n")] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let at = |name: &str, seconds: u64| std::fs::File::options().write(true).open(dir.join(name)).unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)).unwrap();
    at("a", 2_000_000_000);
    at("b", 1_000_000_000);
    let status = std::process::Command::new("setfacl").args(["-m", "u:root:rwx,g:wheel:r-x,m::r--"]).arg(dir.join("ext")).status().unwrap();
    assert!(status.success(), "setfacl");
    std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
}

pub(super) fn file_io_snapshot(base: &Path, at: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(at) else { return };
    let mut entries: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        let name = path.strip_prefix(base).unwrap().display().to_string();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let mode = meta.permissions().mode() & 0o7777;
        if meta.file_type().is_symlink() {
            out.push(format!("{name} -> {}", std::fs::read_link(&path).unwrap().display()));
        } else if meta.is_dir() {
            out.push(format!("{name}/ {mode:o}"));
            file_io_snapshot(base, &path, out);
        } else {
            out.push(format!("{name} {mode:o} {:?}", std::fs::read_to_string(&path).unwrap()));
        }
    }
}

pub(super) fn handlers(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("rt-h-sub")).unwrap();
    for (name, text) in [("rt-h-a", "hello\n"), ("rt-h-sub/inner", "inner\n"), ("plain", "plain\n")] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    std::os::unix::fs::symlink("rt-h-a", dir.join("rt-h-link")).unwrap();
}

pub(super) fn handlers_snapshot(dir: &Path) -> Vec<String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    entries.iter().map(|path| {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        match std::fs::read_link(path) {
            Ok(target) => format!("{name} -> {}", target.display()),
            Err(_) if path.is_dir() => format!("{name}/"),
            Err(_) => format!("{name} {:?}", std::fs::read_to_string(path).unwrap()),
        }
    }).collect()
}

pub(super) fn directories(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("sub/deep")).unwrap();
    for (name, text) in [("a", "hello"), ("sub/inner", "inner\n"), ("sub/deep/leaf", "leaf")] {
        std::fs::write(dir.join(name), text).unwrap();
    }
}

pub(super) fn directories_snapshot(base: &Path, at: &Path, out: &mut Vec<String>) {
    let mut entries: Vec<_> = std::fs::read_dir(at).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        let name = path.strip_prefix(base).unwrap().display().to_string();
        if path.is_dir() {
            out.push(format!("{name}/"));
            directories_snapshot(base, &path, out);
        } else {
            out.push(format!("{name} {:?}", std::fs::read_to_string(&path).unwrap()));
        }
    }
}
