//! Changes to the session store while the editor and agent hosts can
//! write it. A scan that sees a new stamp in its last directory must
//! not advance past a write it missed in its first directory.
use super::{SincePlace, Stamp, Stop, dir_names, open_root, rel_path, stopped};
use rustix::fd::OwnedFd;
use std::collections::HashSet;
use std::io;
use std::path::Path;

/// Read `(mtime, ino, size)` of `rel` under `root_fd` in one `statx` call.
fn statx_meta(root_fd: &OwnedFd, rel: &str) -> Option<(Stamp, u64, u64)> {
    let mask = rustix::fs::StatxFlags::MTIME | rustix::fs::StatxFlags::INO | rustix::fs::StatxFlags::SIZE;
    // HOST(rustix::file, pure): read session metadata mtime, inode and size without opening the file
    let st = rustix::fs::statx(root_fd, rel, rustix::fs::AtFlags::empty(), mask).ok()?;
    Some(((st.stx_mtime.tv_sec, i64::from(st.stx_mtime.tv_nsec)), st.stx_ino, st.stx_size))
}

const WATCHED_SUFFIXES: [&str; 6] = [
    "/status.json",
    "/host.json",
    "/journal.jsonl",
    "/manifest.json",
    "/stopped",
    "/cancelled",
];

/// Keep the same overlap as `romacs-agent-index-now` for timestamp
/// granularity. Only recent files need a timestamp in their key.
fn before_scan() -> Stamp {
    let now = crate::host::clock().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (i64::try_from(now.as_secs()).unwrap_or(i64::MAX) - 1, i64::from(now.subsec_nanos()))
}

/// No session's relative path starts with a slash. Preserve the existing
/// exact-floor keys and distinguish later writes even at the same size.
fn key(path: &str, (stamp, ino, size): (Stamp, u64, u64), floor: Stamp) -> String {
    if stamp == floor { return format!("{path}:{ino}:{size}"); }
    let (sec, ns) = stamp;
    format!("/{sec}/{ns}/{path}:{ino}:{size}")
}

struct Scan<'a> {
    floor: Option<Stamp>,
    seen: HashSet<&'a str>,
    until: Stamp,
    next: SincePlace,
}

impl<'a> Scan<'a> {
    fn new(since: Option<&'a SincePlace>) -> Self {
        let floor = since.map(|p| p.stamp);
        let seen = since.into_iter().flat_map(|p| p.at_floor.iter().map(String::as_str)).collect();
        let stamp = floor.unwrap_or_default();
        Self { floor, seen, until: before_scan().max(stamp), next: SincePlace { stamp, at_floor: Vec::new() } }
    }

    /// Check the previous cursor and include this file in the next one.
    /// A file since UNTIL is already reported, but doesn't raise the floor
    /// above another concurrent write that the next scan still has to see.
    fn note(&mut self, path: &str, meta: (Stamp, u64, u64)) -> bool {
        let stamp = meta.0;
        let changed = self.floor.is_some_and(|floor| stamp >= floor && !self.seen.contains(key(path, meta, floor).as_str()));
        if stamp >= self.next.stamp {
            let at = stamp.min(self.until);
            if at > self.next.stamp {
                self.next.stamp = at;
                self.next.at_floor.clear();
            }
            self.next.at_floor.push(key(path, meta, at));
        }
        changed
    }
}

/// Return changed session ids and the next cursor, with no file reads.
/// A first scan establishes the cursor only.
///
/// # Errors
/// Returns an I/O error if `root` exists but cannot be opened or listed,
/// or `Interrupted` once STOP holds.
pub fn rows_since(root: &Path, since: Option<&SincePlace>, stop: Stop<'_>) -> io::Result<(Vec<String>, SincePlace)> {
    let Some(root_fd) = open_root(root)? else {
        return Ok((Vec::new(), since.cloned().unwrap_or_default()));
    };
    let mut scan = Scan::new(since);
    let mut changed = Vec::new();
    let mut rel = String::with_capacity(64);
    for id in dir_names(root)? {
        #[cfg(test)]
        held(root, stop);
        if stop() { return Err(stopped()); }
        let mut id_changed = false;
        for suffix in WATCHED_SUFFIXES {
            let path = rel_path(&mut rel, &id, suffix);
            if let Some(meta) = statx_meta(&root_fd, path) {
                id_changed |= scan.note(path, meta);
            }
        }
        if id_changed { changed.push(id); }
    }
    scan.next.at_floor.sort();
    changed.sort();
    Ok((changed, scan.next))
}

/// A test's slow scan: under a root named `held*`, each session waits
/// until its parent holds `release` or the scan is given up.
#[cfg(test)]
fn held(root: &Path, stop: Stop<'_>) {
    let Some(release) = root.parent().map(|p| p.join("release")) else { return };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while root.file_name().is_some_and(|n| n.to_string_lossy().starts_with("held"))
        && !release.exists() && !stop() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
