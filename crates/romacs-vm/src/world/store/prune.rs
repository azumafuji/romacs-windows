//! Decide which worlds to keep and remove only files in a checked store.
use super::names::{identity_entry, world_file};
use super::{Json, World, checked_store, hex, host, identity_name, lock_store, now_seconds, store_path};
use std::collections::{BTreeMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Whether PATH is a regular file, its own and not a symlink's target.
fn regular(path: &Path) -> bool {
    host::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Whether PATH is a directory, not a symlink to one.
fn real_dir(path: &Path) -> bool {
    host::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

/// A world unused this long is pruned (`prune`).
const UNUSED: u64 = 7 * 86400;
/// The most worlds, and bytes on disk, a store keeps beside those in use.
pub(super) const MOST_WORLDS: usize = 3;
const MOST_BYTES: u64 = 4 << 30;

/// One world in a store, as `prune` sees it.
struct Stored {
    key: String,
    /// Its family (`family`), which `prune_plan` bounds alone.
    family: String,
    /// When it was last used (seconds since the epoch).
    used: u64,
    /// Its files' size on disk.
    bytes: u64,
    /// A builder or a restored process holds it.
    busy: bool,
    /// It has a manifest and no image: what a build on its inputs could not
    /// capture, which keeps a launch from building it again.
    uncaptured: bool,
}

/// The worlds of WORLDS to delete, family by family (`plan_family`), each
/// keeping at most MOST beside those it must.
fn prune_plan(worlds: &[Stored], current: &str, now: u64, most: usize) -> Vec<String> {
    let mut families = BTreeMap::<&str, Vec<&Stored>>::new();
    for world in worlds {
        families.entry(&world.family).or_default().push(world);
    }
    families.into_values().flat_map(|group| plan_family(group, current, now, most)).collect()
}

/// The worlds of WORLDS, one family's, to delete, CURRENT's kept: those a
/// builder or a restored process holds are kept too, and the others, most
/// recently used first, while they were used within `UNUSED` and the family
/// stays within MOST worlds (`MOST_WORLDS` but for a test's) and
/// `MOST_BYTES` bytes. A manifest of what was not captured is
/// kept while it is within `UNUSED`, outside the bounds: forgotten, the
/// next launch would build its inputs again.
fn plan_family(mut others: Vec<&Stored>, current: &str, now: u64, most: usize) -> Vec<String> {
    let (mut count, mut bytes) = (0, 0);
    others.retain(|world| {
        if world.key == current || world.busy {
            count += 1;
            bytes += world.bytes;
            return false;
        }
        !world.uncaptured || now.saturating_sub(world.used) > UNUSED
    });
    others.sort_by(|a, b| b.used.cmp(&a.used).then_with(|| a.key.cmp(&b.key)));
    let mut delete = vec![];
    for world in others {
        if now.saturating_sub(world.used) <= UNUSED && count < most && bytes + world.bytes <= MOST_BYTES {
            count += 1;
            bytes += world.bytes;
        } else {
            delete.push(world.key.clone());
        }
    }
    delete
}

/// Forget STORE's failure records: every world's transient failures and
/// manifests of what was not captured, so its next launch builds again. With EVERYTHING,
/// every world, the plans, the digest cache and the pinned table too,
/// leaving the marker and the store lock. Only a marked store is touched
/// (`checked_store`), and in it only regular files and real directories
/// with a store's names: no symlink is followed. How many it removed.
///
/// # Errors
/// Returns an I/O error if the store cannot be validated, locked, read or cleaned.
pub fn reset(store: &Path, everything: bool) -> std::io::Result<usize> {
    reset_in(store, everything, host::getenv("HOME").map(PathBuf::from).as_deref())
}

pub(super) fn reset_in(store: &Path, everything: bool, home: Option<&Path>) -> std::io::Result<usize> {
    let store = &store_path(store)?;
    if host::symlink_metadata(store).is_err() { return Ok(0) }
    checked_store(store, home)?;
    let _store = lock_store(store, host::Flock::Exclusive)?;
    let mut removed = 0;
    for entry in host::read_dir(store)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        let path = store.join(name);
        let uncaptured = || host::read_store_file(&path).ok()
            .and_then(|text| serde_json::from_str::<Json>(&text).ok())
            .is_some_and(|m| m["uncaptured"].as_array().is_some_and(|r| !r.is_empty()));
        let busy = |suffix: &str| matches!(suffix, "lock" | "use") && held(&path);
        match world_file(name) {
            Some((_, suffix)) if regular(&path) && !busy(suffix) && (everything || suffix == "failed" || (suffix == "json" && uncaptured())) => {
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                host::remove_file(&path)?;
                removed += 1;
            }
            _ => {}
        }
    }
    if everything {
        removed += remove_matching(&store.join("ids"), identity_entry)?;
        let p = store.join("p");
        if real_dir(&p) {
            for name in ["cwd", "tmp", "bin"] {
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                if real_dir(&p.join(name)) && host::remove_dir(p.join(name)).is_ok() {
                    removed += 1;
                }
            }
        }
        // A former init layer's plan was a digest and .json or .last.json.
        removed += remove_matching(&store.join("plans"), |name| matches!(world_file(name), Some((_, "json" | "last.json"))))?;
    }
    Ok(removed)
}

fn remove_matching(dir: &Path, matches: impl Fn(&str) -> bool) -> std::io::Result<usize> {
    if !real_dir(dir) { return Ok(0) }
    let mut removed = 0;
    for entry in host::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(&matches) && regular(&entry.path()) {
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            host::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// A world's lock or use file goes only when no process holds it.
fn held(path: &Path) -> bool {
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    host::open_store_file(path, host::StoreOpen::Write { create: false, truncate: false })
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        .is_ok_and(|file| !host::lock(&file, host::Flock::TryExclusive).unwrap_or(false))
}

type Files = BTreeMap<String, Vec<(String, std::fs::Metadata)>>;

impl World {
    /// Bound the store: delete the worlds `prune_plan` gives up, holding
    /// each one's locks while its files go, and the digest cache's entries
    /// for files no kept world or executable is, once they are a week old.
    /// The worlds deleted.
    ///
    /// # Errors
    /// Returns an I/O error if the store cannot be validated, locked, read or cleaned.
    pub fn prune(&self) -> std::io::Result<Vec<String>> {
        self.prune_in(host::getenv("HOME").map(PathBuf::from).as_deref(), false, MOST_WORLDS)
    }

    /// `prune` within this world's family only: what a batch builder
    /// bounds, so it never deletes a GUI's world, however long unused.
    ///
    /// # Errors
    /// Returns an I/O error if the store cannot be validated, locked, read or cleaned.
    pub fn prune_family(&self) -> std::io::Result<Vec<String>> {
        self.prune_in(host::getenv("HOME").map(PathBuf::from).as_deref(), true, MOST_WORLDS)
    }

    /// `prune_family` keeping no world beside this one and those in use: a
    /// test executable's (`for_test`), whose others are of the executables
    /// it was before it was rebuilt, which no process can restore.
    ///
    /// # Errors
    ///
    /// When the store cannot be read or a world's files removed.
    pub fn prune_family_to_current(&self) -> std::io::Result<Vec<String>> {
        self.prune_in(host::getenv("HOME").map(PathBuf::from).as_deref(), true, 0)
    }

    pub(super) fn prune_in(&self, home: Option<&Path>, own_family: bool, most: usize) -> std::io::Result<Vec<String>> {
        checked_store(&self.store, home)?;
        // No process is between opening a world's lock or use file and
        // locking it while this is held: each lock below is as it is.
        let _store = self.store_lock(host::Flock::Exclusive)?;
        let mut files = Files::new();
        for entry in host::read_dir(&self.store)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((key, _)) = world_file(&name) && let Ok(meta) = host::symlink_metadata(entry.path())
                && meta.file_type().is_file()
            {
                files.entry(key.to_owned()).or_default().push((name, meta));
            }
        }
        let current = hex(&self.key);
        let mine = self.family(&current);
        let worlds: Vec<Stored> = files.iter().map(|(key, group)| self.stored(key, group))
            .filter(|world| !own_family || world.family == mine).collect();
        let mut deleted = vec![];
        for key in prune_plan(&worlds, &current, now_seconds(), most) {
            // Taken now, these say no builder or restored process came since.
            let locks: Vec<std::fs::File> = ["lock", "use"].iter()
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                .filter_map(|s| host::open_store_file(self.store.join(format!("{key}.{s}")), host::StoreOpen::Write { create: false, truncate: false }).ok())
                .collect();
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            if locks.iter().any(|f| !host::lock(f, host::Flock::TryExclusive).unwrap_or(false)) { continue }
            for (name, _) in &files[&key] {
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                host::remove_file(self.store.join(name))?;
            }
            deleted.push(key);
        }
        self.prune_digest_cache(&files, &deleted)?;
        Ok(deleted)
    }

    fn stored(&self, key: &str, files: &[(String, std::fs::Metadata)]) -> Stored {
        let (mut used, mut bytes) = (0, 0);
        let (mut manifest, mut image) = (false, false);
        for (name, meta) in files {
            bytes += meta.blocks() * 512;
            match name.rsplit_once('.') {
                Some((_, "json")) => manifest = true,
                Some((_, "rwi")) => image = true,
                Some((_, "use")) => {}
                _ => continue,
            }
            used = used.max(meta.mtime().max(0).cast_unsigned());
        }
        Stored {
            key: key.to_owned(),
            family: self.family(key),
            used,
            bytes,
            busy: held(&self.store.join(format!("{key}.lock"))) || held(&self.store.join(format!("{key}.use"))),
            uncaptured: manifest && !image,
        }
    }

    /// Keep the executable's entry and each kept image's in the digest cache.
    fn prune_digest_cache(&self, files: &Files, deleted: &[String]) -> std::io::Result<()> {
        let deleted: HashSet<_> = deleted.iter().collect();
        let mut referenced = HashSet::new();
        referenced.extend(host::metadata("/proc/self/exe").ok().map(|m| identity_name(&m)));
        for key in files.keys().filter(|k| !deleted.contains(k)) {
            referenced.extend(host::metadata(self.store.join(format!("{key}.rwi"))).ok().map(|m| identity_name(&m)));
        }
        if real_dir(&self.store.join("ids")) && let Ok(entries) = host::read_dir(self.store.join("ids")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let old = host::symlink_metadata(entry.path())
                    .is_ok_and(|m| m.file_type().is_file() && now_seconds().saturating_sub(m.mtime().max(0).cast_unsigned()) > UNUSED);
                if old && identity_entry(&name) && !referenced.contains(&name) {
                    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                    host::remove_file(entry.path())?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(key: &str, days_ago: u64, mib: u64, busy: bool) -> Stored {
        Stored { key: key.repeat(64 / key.len()), family: String::new(), used: 100 * 86400 - days_ago * 86400, bytes: mib << 20, busy, uncaptured: false }
    }

    #[test]
    fn pruning_keeps_the_current_and_the_held_and_bounds_the_rest() {
        let now = 100 * 86400;
        let key = |k: &str| k.repeat(64 / k.len());
        // Unused for over a week: gone. Within it: the most recent kept, up
        // to three worlds in all.
        let worlds = [stored("a", 0, 300, false), stored("b", 1, 300, false), stored("c", 2, 300, false),
                      stored("d", 3, 300, false), stored("e", 8, 300, false)];
        assert_eq!(prune_plan(&worlds, &key("a"), now, MOST_WORLDS), [key("d"), key("e")]);
        // The current world and held ones stay, whatever their age or the
        // cap; they count toward it.
        let worlds = [stored("a", 30, 300, false), stored("b", 20, 300, true), stored("c", 1, 300, false), stored("d", 0, 300, false)];
        assert_eq!(prune_plan(&worlds, &key("a"), now, MOST_WORLDS), [key("c")]);
        // Four GiB at most: the older of two large worlds goes.
        let worlds = [stored("a", 0, 1024, false), stored("b", 1, 2048, false), stored("c", 2, 2048, false)];
        assert_eq!(prune_plan(&worlds, &key("a"), now, MOST_WORLDS), [key("c")]);
        // Each family is bounded alone: three batch worlds beside three of
        // a GUI's, whichever family the current world is of.
        let batch = |k, days| Stored { family: "launch batch".into(), ..stored(k, days, 300, false) };
        let worlds = [stored("a", 0, 300, false), stored("b", 1, 300, false), stored("c", 2, 300, false),
                      batch("d", 0), batch("e", 1), batch("f", 2), batch("g", 3)];
        assert_eq!(prune_plan(&worlds, &key("a"), now, MOST_WORLDS), [key("g")]);
        assert_eq!(prune_plan(&worlds, &key("g"), now, MOST_WORLDS), [key("f")]);
        // What was not captured within a week stays beside three worlds and counts toward
        // nothing; an older one goes.
        let uncaptured = |k, days| Stored { uncaptured: true, ..stored(k, days, 1, false) };
        let worlds = [stored("a", 0, 300, false), stored("b", 1, 300, false), stored("c", 2, 300, false),
                      uncaptured("d", 0), uncaptured("e", 8)];
        assert_eq!(prune_plan(&worlds, &key("a"), now, MOST_WORLDS), [key("e")]);
        // A test's family keeps none beside the current and the held
        // (`prune_family_to_current`), however recent.
        let worlds = [stored("a", 0, 300, false), stored("b", 0, 300, false), stored("c", 0, 300, true), uncaptured("d", 0)];
        assert_eq!(prune_plan(&worlds, &key("a"), now, 0), [key("b")]);
    }
}
