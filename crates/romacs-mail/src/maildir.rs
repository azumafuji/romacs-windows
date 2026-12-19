//! Maildir scanning, ignore filtering, flag decoding, and pure flag-rename planning.

use crate::db::schema::expand_tilde;
use crate::model::MailError;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::HashSet;
use std::hash::BuildHasher;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SENT_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Default ignore entries matching standard Maildir metadata and notmuch excludes.
pub const DEFAULT_IGNORES: &[&str] = &[
    ".notmuch",
    ".git",
    ".claude",
    ".state",
    ".secrets",
    "bin",
    "git",
    ".mbsyncstate",
    ".uidvalidity",
    "*~",
    ".#*",
];

/// Compiled set of ignore rules supporting literals, simple `*` globs, and `/regex/` forms.
#[derive(Debug, Clone)]
pub struct IgnoreSet {
    rules: Vec<IgnoreRule>,
}

#[derive(Debug, Clone)]
enum IgnoreRule {
    Exact(String),
    Prefix(String),
    Suffix(String),
    Contains(String),
}

impl IgnoreSet {
    /// Build an ignore set from user patterns combined with built-in Maildir metadata ignores.
    #[must_use]
    pub fn new(extra: &[String]) -> Self {
        let mut rules = Vec::with_capacity(DEFAULT_IGNORES.len() + extra.len());
        for pat in DEFAULT_IGNORES {
            if let Some(rule) = parse_ignore_pattern(pat) {
                rules.push(rule);
            }
        }
        for pat in extra {
            if let Some(rule) = parse_ignore_pattern(pat) {
                rules.push(rule);
            }
        }
        Self { rules }
    }

    /// Return true if directory or file `name` should be skipped.
    #[must_use]
    pub fn is_ignored(&self, name: &str) -> bool {
        self.rules.iter().any(|rule| match rule {
            IgnoreRule::Exact(s) => name == s,
            IgnoreRule::Prefix(p) => name.starts_with(p.as_str()),
            IgnoreRule::Suffix(s) => name.ends_with(s.as_str()),
            IgnoreRule::Contains(c) => name.contains(c.as_str()),
        })
    }
}

fn parse_ignore_pattern(raw: &str) -> Option<IgnoreRule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(inner) = trimmed.strip_prefix('/').and_then(|s| s.strip_suffix('/')) {
        return parse_simple_regex(inner);
    }
    if let Some(suffix) = trimmed.strip_prefix('*') {
        return (!suffix.is_empty()).then(|| IgnoreRule::Suffix(suffix.to_owned()));
    }
    if let Some(prefix) = trimmed.strip_suffix('*') {
        return (!prefix.is_empty()).then(|| IgnoreRule::Prefix(prefix.to_owned()));
    }
    Some(IgnoreRule::Exact(trimmed.to_owned()))
}

fn parse_simple_regex(pattern: &str) -> Option<IgnoreRule> {
    let anchored_start = pattern.starts_with('^');
    let anchored_end = pattern.ends_with('$');
    let body = pattern
        .strip_prefix('^')
        .unwrap_or(pattern)
        .strip_suffix('$')
        .unwrap_or(pattern.strip_prefix('^').unwrap_or(pattern));
    let unescaped = body.replace("\\.", ".").replace("\\/", "/").replace("\\-", "-");
    if unescaped.is_empty() {
        return None;
    }
    match (anchored_start, anchored_end) {
        (true, true) => Some(IgnoreRule::Exact(unescaped)),
        (true, false) => Some(IgnoreRule::Prefix(unescaped)),
        (false, true) => Some(IgnoreRule::Suffix(unescaped)),
        (false, false) => Some(IgnoreRule::Contains(unescaped)),
    }
}

/// One discovered `cur/` or `new/` directory under a Maildir root.
#[derive(Debug, Clone)]
pub struct MaildirSubdir {
    /// Folder path relative to `root` (e.g. `"MUSofia/Inbox"` or `""`).
    pub folder: String,
    /// Absolute path to the `cur` or `new` directory.
    pub dir_path: PathBuf,
    /// Directory modification time seconds.
    pub mtime_sec: i64,
    /// Directory modification time nanoseconds.
    pub mtime_nsec: i64,
}

/// Discover all `cur/` and `new/` Maildir subdirectories under `root`, honoring `ignores`.
///
/// Classifies each directory entry by name before opening it, so `cur/`, `new/`,
/// `tmp/`, and ignored directories are never opened or enumerated here.
#[must_use]
pub fn discover_maildir_dirs(root: &Path, ignores: &IgnoreSet) -> Vec<MaildirSubdir> {
    let mut dirs = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == "tmp" || ignores.is_ignored(&name_str) {
                continue;
            }
            let path = entry.path();
            if name_str == "cur" || name_str == "new" {
                let folder = current
                    .strip_prefix(root)
                    .map_or_else(|_| String::new(), |p| p.to_string_lossy().into_owned());
                let (sec, nsec) = dir_mtime(&path);
                dirs.push(MaildirSubdir {
                    folder,
                    dir_path: path,
                    mtime_sec: sec,
                    mtime_nsec: nsec,
                });
            } else {
                stack.push(path);
            }
        }
    }
    dirs
}

/// Return `cur/` or `new/` sibling directories of `removed_paths` whose on-disk
/// mtime changed since `subdirs` was sampled (e.g. a concurrent `new` -> `cur` move),
/// honoring `ignores` identically to [`discover_maildir_dirs`].
#[must_use]
pub fn stale_sibling_dirs(
    removed_paths: &[String],
    subdirs: &[MaildirSubdir],
    ignores: &IgnoreSet,
) -> FxHashSet<PathBuf> {
    let sampled: FxHashMap<&Path, (i64, i64)> = subdirs
        .iter()
        .map(|d| (d.dir_path.as_path(), (d.mtime_sec, d.mtime_nsec)))
        .collect();
    let mut stale = FxHashSet::default();
    for path in removed_paths {
        let Some(maildir) = Path::new(path).parent().and_then(Path::parent) else { continue };
        for sub in ["cur", "new"] {
            if ignores.is_ignored(sub) {
                continue;
            }
            let cand = maildir.join(sub);
            if std::fs::symlink_metadata(&cand).is_ok_and(|m| m.file_type().is_dir())
                && sampled.get(cand.as_path()) != Some(&dir_mtime(&cand))
            {
                stale.insert(cand);
            }
        }
    }
    stale
}

/// Drop any path in `removed_paths` whose Maildir has a stale sibling in `stale`,
/// and add both `cur/` and `new/` of those Maildirs to `failed_dirs` so their mtimes
/// stay uncheckpointed for the next pass.
pub fn defer_stale_removals(
    removed_paths: &mut Vec<String>,
    failed_dirs: &mut HashSet<PathBuf, impl BuildHasher>,
    stale: &HashSet<PathBuf, impl BuildHasher>,
) {
    let stale_maildirs: FxHashSet<&Path> = stale.iter().filter_map(|p| p.parent()).collect();
    removed_paths.retain(|p| {
        !Path::new(p)
            .parent()
            .and_then(Path::parent)
            .is_some_and(|m| stale_maildirs.contains(m))
    });
    for m in stale_maildirs {
        failed_dirs.insert(m.join("cur"));
        failed_dirs.insert(m.join("new"));
    }
}

/// Read `(mtime_sec, mtime_nsec)` of `path` (or `(0, 0)` on metadata error).
#[must_use]
pub fn dir_mtime(path: &Path) -> (i64, i64) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let Ok(mtime) = meta.modified() else {
        return (0, 0);
    };
    let Ok(dur) = mtime.duration_since(UNIX_EPOCH) else {
        return (0, 0);
    };
    let sec = i64::try_from(dur.as_secs()).unwrap_or(0);
    let nsec = i64::from(dur.subsec_nanos());
    (sec, nsec)
}

/// List regular message files directly inside a `cur/` or `new/` directory,
/// propagating I/O errors so callers do not confuse a failed read with an empty folder.
///
/// # Errors
/// Returns any I/O error from opening or reading `dir`.
pub fn try_list_maildir_files(dir: &Path, ignores: &IgnoreSet) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || ignores.is_ignored(&name_str) {
            continue;
        }
        if entry.file_type().is_ok_and(|ft| ft.is_file()) {
            files.push(entry.path());
        }
    }
    Ok(files)
}

/// List regular message files directly inside a `cur/` or `new/` directory.
#[must_use]
pub fn list_maildir_files(dir: &Path, ignores: &IgnoreSet) -> Vec<PathBuf> {
    try_list_maildir_files(dir, ignores).unwrap_or_default()
}

/// Decode initial tags implied by a Maildir filename's `:2,FLAGS` suffix.
#[must_use]
pub fn tags_from_maildir_flags(path: &Path) -> Vec<&'static str> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let flags = extract_info_flags(name).unwrap_or("");
    let mut tags = Vec::with_capacity(4);
    if !flags.contains('S') {
        tags.push("unread");
    }
    if flags.contains('F') {
        tags.push("flagged");
    }
    if flags.contains('R') {
        tags.push("replied");
    }
    if flags.contains('T') {
        tags.push("deleted");
    }
    if flags.contains('D') {
        tags.push("draft");
    }
    tags
}

/// Return true if `folder` is a top-level standalone archive export
/// (e.g. `emacs-devel-archive`), as opposed to an account subfolder
/// (such as `Acct/Archive` or `Acct/2025-archive`).
#[must_use]
pub fn is_archive_export_folder(folder: &str) -> bool {
    !folder.contains('/') && folder.to_ascii_lowercase().ends_with("-archive")
}

/// Default initial tags for a message discovered on disk in `folder`.
#[must_use]
pub fn indexer_tags(folder: &str, from_own: bool, flag_tags: &[&'static str]) -> Vec<&'static str> {
    let mut tags = flag_tags.to_vec();
    let folder_lower = folder.to_ascii_lowercase();
    if from_own || folder_lower.ends_with("sent") || folder_lower.ends_with("sent mail") {
        tags.push("sent");
    } else if folder_lower.contains("spam") || folder_lower.contains("junk") {
        tags.push("spam");
    } else if folder_lower.contains("draft") {
        tags.push("draft");
    } else if folder_lower.is_empty() || folder_lower.ends_with("inbox") {
        tags.push("inbox");
    }
    tags
}

/// Pure Maildir flag rename planner.
///
/// Mirrors `unread` (`!S`), `flagged` (`F`), `replied` (`R`), and `deleted` (`T`) into
/// the `:2,FLAGS` suffix while preserving other Maildir flags and `,U=...` metadata.
/// Returns `None` if the filename already matches `tags`.
#[must_use]
pub fn plan_flag_rename(path: &Path, tags: &[String]) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    let parent = path.parent()?;
    let in_new = parent.file_name().is_some_and(|n| n == "new");

    let (base, old_flags) = split_maildir_info(file_name);
    let mut chars: Vec<char> = old_flags
        .chars()
        .filter(|&c| !matches!(c, 'S' | 'F' | 'R' | 'T'))
        .collect();

    let has = |tag: &str| tags.iter().any(|t| t == tag);
    if !has("unread") {
        chars.push('S');
    }
    if has("flagged") {
        chars.push('F');
    }
    if has("replied") {
        chars.push('R');
    }
    if has("deleted") {
        chars.push('T');
    }
    chars.sort_unstable();
    chars.dedup();
    let new_flags: String = chars.into_iter().collect();

    if !in_new && old_flags == new_flags && file_name.contains(":2,") {
        return None;
    }
    let target_dir = if in_new {
        parent.parent()?.join("cur")
    } else {
        parent.to_path_buf()
    };
    let target_name = format!("{base}:2,{new_flags}");
    let target_path = target_dir.join(target_name);
    (target_path != path).then_some(target_path)
}

/// Apply a planned Maildir flag rename on disk (ensures `cur/` exists when moving from `new/`).
///
/// # Errors
/// Returns `MailError::Io` if creating `cur/` or renaming fails.
pub fn apply_flag_rename(from: &Path, to: &Path) -> Result<(), MailError> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(from, to)?;
    Ok(())
}

/// Resolve an account's local sent Maildir path and its folder path relative to `root`.
#[must_use]
pub fn resolve_sent_folder(root: &Path, account_maildir: &str, sent_folder: &str) -> (PathBuf, String) {
    let account_dir = if account_maildir.is_empty() {
        root.to_path_buf()
    } else {
        let expanded = expand_tilde(account_maildir);
        if expanded.is_absolute() {
            expanded
        } else {
            root.join(expanded)
        }
    };
    let sent_dir = account_dir.join(sent_folder);
    let rel = sent_dir
        .strip_prefix(root)
        .map_or_else(|_| sent_folder.to_owned(), |p| p.to_string_lossy().into_owned());
    (sent_dir, rel)
}

/// Atomically write a sent message copy into `sent_dir/cur/<unique>:2,S` via `tmp/`.
///
/// # Errors
/// Returns `MailError::Io` if creating Maildir subdirs, writing, or renaming fails.
pub fn write_sent_maildir_copy(sent_dir: &Path, raw: &[u8]) -> Result<PathBuf, MailError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seq = SENT_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let unique = format!(
        "{}.M{}P{}Q{}.romacs",
        now.as_secs(),
        now.subsec_micros(),
        std::process::id(),
        seq,
    );
    Ok(deliver(sent_dir, &unique, "S", raw)?)
}

/// A message written and fsynced in `tmp/`, waiting to be renamed into `cur/` or `new/`.
///
/// Removes its `tmp` file on drop if it was never published.
#[derive(Debug)]
pub struct StagedDelivery {
    /// Temporary file inside `tmp/`.
    pub tmp: PathBuf,
    /// Target path inside `cur/` or `new/`.
    pub dest: PathBuf,
    published: bool,
}

impl Drop for StagedDelivery {
    fn drop(&mut self) {
        if !self.published {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

impl StagedDelivery {
    /// Rename this staged `tmp/` delivery into `cur/` or `new/`.
    ///
    /// # Errors
    /// I/O errors from renaming the file (on error, `Drop` removes `tmp`).
    pub fn publish(&mut self) -> std::io::Result<PathBuf> {
        std::fs::rename(&self.tmp, &self.dest)?;
        self.published = true;
        Ok(self.dest.clone())
    }
}

/// Write and fsync `bytes` into `dir/tmp/<base>` (creating `tmp/`, `cur/`, `new/`),
/// returning a staged delivery to rename later.  The `tmp/` file never outlives a failure.
///
/// # Errors
/// I/O errors from creating directories or writing/syncing the file.
pub fn stage_delivery(
    dir: &Path,
    base: &str,
    flags: &str,
    bytes: &[u8],
) -> std::io::Result<StagedDelivery> {
    for sub in ["tmp", "cur", "new"] {
        std::fs::create_dir_all(dir.join(sub))?;
    }
    let tmp = dir.join("tmp").join(base);
    let sub = if flags.contains('S') { "cur" } else { "new" };
    let dest = dir.join(sub).join(format!("{base}:2,{flags}"));
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    if let Err(err) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(StagedDelivery {
        tmp,
        dest,
        published: false,
    })
}

/// Deliver `bytes` into the Maildir at `dir` (created as needed) as
/// `<base>:2,<flags>`: written and synced in `tmp/`, then renamed into `cur/`
/// when seen (`S`), else `new/`.  The `tmp/` file never outlives a failure.
///
/// # Errors
/// I/O errors from creating directories, writing or renaming.
pub fn deliver(dir: &Path, base: &str, flags: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let mut staged = stage_delivery(dir, base, flags, bytes)?;
    staged.publish()
}

/// List the message files in a Maildir's `cur/` and `new/` (missing: none).
#[must_use]
pub fn list_message_files(dir: &Path) -> Vec<PathBuf> {
    let ignores = IgnoreSet::new(&[]);
    let mut files = list_maildir_files(&dir.join("cur"), &ignores);
    files.extend(list_maildir_files(&dir.join("new"), &ignores));
    files
}

fn extract_info_flags(name: &str) -> Option<&str> {
    let idx = name.rfind(":2,")?;
    Some(&name[idx + 3..])
}

/// Split a Maildir file name into its base and its `:2,` info flags.
#[must_use]
pub fn split_maildir_info(name: &str) -> (&str, &str) {
    if let Some(idx) = name.rfind(":2,") {
        (&name[..idx], &name[idx + 3..])
    } else {
        (name, "")
    }
}
