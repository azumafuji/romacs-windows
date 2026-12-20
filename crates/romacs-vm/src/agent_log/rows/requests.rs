//! Delegation retries. A single worker owns the last state root's index.
//! Manifests stay authoritative, including writes from other processes.
use super::{Stamp, Stop, dir_entries, json_str, manifest_parent, manifest_request, open_root, read_file_at, statx_mtime, stopped};
use std::sync::Arc;
use std::collections::{BTreeSet, HashSet};
use std::hash::BuildHasher;
use std::io;
use std::path::Path;

#[cfg(target_os = "linux")]
mod watched;

type Key = (Option<String>, String);
// Ties use the directory name. A legacy manifest can return a different id.
type Candidate = (Stamp, String, String);
pub(crate) type Matches = Arc<BTreeSet<Candidate>>;

fn decode(dir: String, time: Stamp, buf: &[u8]) -> Option<(Key, Candidate)> {
    let manifest = serde_json::from_slice(buf).ok()?;
    let key = (manifest_parent(&manifest).map(str::to_owned), manifest_request(&manifest)?.to_owned());
    let id = json_str(&manifest, "id").unwrap_or_else(|| dir.clone());
    Some((key, (time, dir, id)))
}

/// The newest non-excluded session matching parent and request.
///
/// # Errors
/// Returns an I/O error if the root exists but cannot be opened or listed.
pub fn find_requested<S: BuildHasher>(
    root: &Path,
    parent: Option<&str>,
    request: &str,
    exclude: &HashSet<String, S>,
) -> io::Result<Option<String>> {
    let matches = requested(root, parent, request, &|| false)?;
    Ok(matches.iter().rev().find(|(_, dir, _)| !exclude.contains(dir)).map(|(_, _, id)| id.clone()))
}

pub(crate) fn requested(
    root: &Path,
    parent: Option<&str>,
    request: &str,
    stop: Stop<'_>,
) -> io::Result<Matches> {
    let Some(fd) = open_root(root)? else { return Ok(Matches::default()) };
    let key = (parent.map(str::to_owned), request.to_owned());
    #[cfg(target_os = "linux")]
    if let Ok(result) = watched::lookup(&fd, &key, stop, dir_entries) {
        return Ok(result);
    }

    // No reliable watch coverage (including overflow and watch limits).
    // Never use a partial index to declare a retry a new request.
    if stop() { return Err(stopped()); }
    let mut buf = Vec::new();
    let mut matches = BTreeSet::new();
    for dir in dir_entries(root)? {
        let dir = dir?;
        if stop() { return Err(stopped()); }
        let path = format!("{dir}/manifest.json");
        if let Some(time) = statx_mtime(&fd, &path)
            && read_file_at(&fd, &path, &mut buf).is_ok()
            && let Some((found, candidate)) = decode(dir, time, &buf)
            && found == key
        {
            matches.insert(candidate);
        }
    }
    Ok(Arc::new(matches))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    fn publish(root: &Path, dir: &str, request: &str, time: u64) {
        let session = root.join(dir);
        fs::create_dir_all(&session).unwrap();
        let data = serde_json::json!({"options":{"parent":"lead","clientRequestId":request}});
        let temp = session.join("new");
        fs::write(&temp, data.to_string()).unwrap();
        let file = fs::File::options().write(true).open(&temp).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(time)).unwrap();
        fs::rename(temp, session.join("manifest.json")).unwrap();
    }

    fn lookup(root: &Path, request: &str) -> Option<String> {
        find_requested(root, Some("lead"), request, &HashSet::new()).unwrap()
    }

    #[test]
    fn retries_track_new_tied_replaced_removed_and_restored_manifests() {
        let root = TempDir::new().unwrap();
        let path = root.path();
        assert_eq!(lookup(path, "r"), None);
        publish(path, "a", "r", 100);
        publish(path, "b", "r", 100);
        assert_eq!(lookup(path, "r").as_deref(), Some("b"));
        let excluded = HashSet::from(["b".to_owned()]);
        assert_eq!(find_requested(path, Some("lead"), "r", &excluded).unwrap().as_deref(), Some("a"));
        publish(path, "a", "r", 200);
        assert_eq!(lookup(path, "r").as_deref(), Some("a"));
        publish(path, "a", "s", 200);
        assert_eq!(lookup(path, "r").as_deref(), Some("b"));
        assert_eq!(lookup(path, "s").as_deref(), Some("a"));
        fs::rename(path.join("a"), path.join("c")).unwrap();
        assert_eq!(lookup(path, "s").as_deref(), Some("c"));
        fs::remove_dir_all(path.join("b")).unwrap();
        assert_eq!(lookup(path, "r"), None);
        // A fresh worker has no cached state.
        std::thread::scope(|s| {
            s.spawn(|| assert_eq!(lookup(path, "s").as_deref(), Some("c")));
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn replacement_during_the_first_scan_is_visible_before_it_returns() {
        let root = TempDir::new().unwrap();
        let path = root.path();
        publish(path, "a", "first", 10);
        let visits = AtomicUsize::new(0);
        let during_scan = || {
            // After indexing the only directory, before draining its events.
            if visits.fetch_add(1, Ordering::Relaxed) == 1 {
                std::thread::scope(|s| { s.spawn(|| publish(path, "a", "second", 10)); });
            }
            false
        };
        let observed = requested(path, Some("lead"), "second", &during_scan).unwrap();
        assert_eq!(observed.len(), 1);
        assert_eq!(lookup(path, "first"), None);
        assert_eq!(lookup(path, "second").as_deref(), Some("a"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_listing_never_publishes_a_negative_result() {
        let root = TempDir::new().unwrap();
        let path = root.path();
        publish(path, "a", "first", 10);
        publish(path, "b", "second", 10);
        let fd = open_root(path).unwrap().unwrap();
        let key = (Some("lead".into()), "second".into());
        let result = watched::lookup(&fd, &key, &|| false, |_| {
            Ok([Ok("a".to_owned()), Err(io::Error::other("listing failed"))])
        });
        assert!(result.is_err());
        assert_eq!(lookup(path, "second").as_deref(), Some("b"));
    }

    #[test]
    fn interrupted_build_cannot_publish_partial_results() {
        let root = TempDir::new().unwrap();
        let path = root.path();
        publish(path, "a", "first", 10);
        publish(path, "b", "second", 20);
        let visits = AtomicUsize::new(0);
        let result = requested(path, None, "fresh", &|| visits.fetch_add(1, Ordering::Relaxed) > 0);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(lookup(path, "first").as_deref(), Some("a"));
        assert_eq!(lookup(path, "second").as_deref(), Some("b"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_directory_does_not_reread_old_manifests() {
        let root = TempDir::new().unwrap();
        let path = root.path();
        for n in 0..64 {
            publish(path, &n.to_string(), &n.to_string(), n);
        }
        let old = requested(path, Some("lead"), "0", &|| false).unwrap();
        assert_eq!(old.len(), 1);
        publish(path, "new", "new", 100);
        assert_eq!(lookup(path, "fresh"), None);
        assert_eq!(lookup(path, "new").as_deref(), Some("new"));
        let again = requested(path, Some("lead"), "0", &|| false).unwrap();
        assert!(Arc::ptr_eq(&old, &again));
    }
}
