use super::*;
use super::directory::{MARKER, MARKER_TEXT, STORE_LOCK, subdir};
use super::keyed::tree_digest;
use super::recipe::recipe_differences;
use super::names::identity_entry;
use super::prune::{MOST_WORLDS, reset_in};

/// The Lisp a world read keys compiled Lisp by its content, wherever
/// the tree lies: a file changed in place, or a read that now fails,
/// changes the digest, and the same files under another root do not.
#[test]
fn a_worlds_lisp_digest_is_its_files_content_relative_to_the_tree() {
    let manifest = |root: &str, result: serde_json::Value| serde_json::json!({"records": [
        {"kind": "file-read", "path": format!("{root}/lisp/subr.el"), "result": result},
        {"kind": "probe", "path": format!("{root}/etc"), "result": "ok"}]});
    let read = |sha: &str| serde_json::json!({"len": 3, "sha256": sha});
    let at = |root: &str| vec![std::path::PathBuf::from(root)];
    let a = super::lisp_digest(&manifest("/a/tree", read("11")), &at("/a/tree")).unwrap();
    assert_eq!(a, super::lisp_digest(&manifest("/b/c/tree", read("11")), &at("/b/c/tree")).unwrap());
    assert_ne!(a, super::lisp_digest(&manifest("/a/tree", read("22")), &at("/a/tree")).unwrap());
    assert_ne!(a, super::lisp_digest(&manifest("/a/tree", serde_json::json!({"errno": 2})), &at("/a/tree")).unwrap());
}

/// A world's file reads are asked by their stat first: a file read once
/// and holding is not read again while its stat stands (the digest
/// cache's `read-` entry vouches for it, and an installation's store is
/// never written), and a changed file is read and found stale.
#[test]
fn a_worlds_file_reads_are_asked_by_their_stat_first() {
    let store = marked_store("stat-first");
    let file = store.join("subr.el");
    std::fs::write(&file, "(defmacro m () 1)").unwrap();
    // A file changed within RACY_SECONDS is read again each time, its stat not trusted yet.
    std::thread::sleep(std::time::Duration::from_secs(RACY_SECONDS + 1));
    let record = |sha: String| serde_json::json!({"kind": "file-read", "path": file.to_str().unwrap(),
                                                  "result": {"len": 17, "sha256": sha}});
    let sha = hex(&sha256(b"(defmacro m () 1)"));
    let world = World { store: store.clone(), key: [0x5a; 32], recipe: vec![] };
    std::fs::write(world.file(".json"), serde_json::json!({"records": [record(sha.clone())]}).to_string()).unwrap();
    let entry = || world.read_entry(&std::fs::metadata(&file).unwrap());
    assert!(world.checked_manifest(false, None).is_ok());
    assert!(!entry().exists(), "an installation's store is not written");
    assert!(world.valid_manifest().is_ok());
    assert_eq!(std::fs::read_to_string(entry()).unwrap(), sha);
    assert!(identity_entry(&entry().file_name().unwrap().to_string_lossy()), "prune and reset know the entry");
    // The entry vouches for the file while its stat stands: a manifest
    // naming other content holds, which only a read would contradict.
    std::fs::write(world.file(".json"), serde_json::json!({"records": [record("00".repeat(32))]}).to_string()).unwrap();
    std::fs::write(entry(), "00".repeat(32)).unwrap();
    assert!(world.valid_manifest().is_ok());
    // A changed file changes its stat: it is read, and the world is stale.
    std::fs::write(world.file(".json"), serde_json::json!({"records": [record(sha)]}).to_string()).unwrap();
    std::fs::write(&file, "(defmacro m () 2)").unwrap();
    assert!(world.valid_manifest().is_err_and(|why| why.get("stale").is_some()));
    // A file read and holding, but changed within RACY_SECONDS, is not
    // vouched for: its stat is not trusted yet.
    std::fs::write(world.file(".json"), serde_json::json!({"records": [record(hex(&sha256(b"(defmacro m () 2)")))]}).to_string()).unwrap();
    assert!(world.valid_manifest().is_ok());
    assert!(!entry().exists(), "a file changed within RACY_SECONDS is not vouched for");
    // A probe is asked directly, once however often the build asked it:
    // an absent file made since is a stale world.
    let absent = store.join("absent.el");
    let probe = serde_json::json!({"kind": "probe", "probe": "IsFile", "path": absent.to_str().unwrap(), "result": false});
    let site = |line: u32| { let mut p = probe.clone(); p["site"] = serde_json::json!({"line": line}); p };
    std::fs::write(&file, "(defmacro m () 1)").unwrap();
    std::fs::write(world.file(".json"), serde_json::json!({"records": [site(1), site(2)]}).to_string()).unwrap();
    assert!(world.valid_manifest().is_ok());
    std::fs::write(&absent, "").unwrap();
    assert!(world.valid_manifest().is_err_and(|why| why.get("stale").is_some()));
    let _ = std::fs::remove_dir_all(&store);
}

/// A world's digest is its own store's manifest, checked: another
/// store's stale world under the same key gives none, nor does this
/// store's manifest published again stale. A process that restored a
/// world keys by that world's own manifest (`lisp_digest`): after a
/// preloaded file changed and a valid world was published again, the
/// restored world's digest is not the new one's, so what it compiles
/// is never found by a loader of the new world.
#[test]
fn a_worlds_digest_is_its_own_checked_manifest_or_the_restored_one() {
    let (a, b) = (marked_store("digest-a"), marked_store("digest-b"));
    let file = b.join("subr.el");
    std::fs::write(&file, "x").unwrap();
    let manifest = |sha: String| serde_json::json!({"records": [{"kind": "file-read", "path": file.to_str().unwrap(),
                                                                "result": {"len": 1, "sha256": sha}}]});
    let publish = |world: &World, text: String| {
        let staged = world.store.join("staged.json");
        std::fs::write(&staged, text).unwrap();
        std::fs::rename(&staged, world.file(".json")).unwrap();
    };
    let key = [0x6b; 32];
    let (in_a, in_b) = (World { store: a.clone(), key, recipe: vec![] }, World { store: b.clone(), key, recipe: vec![] });
    let restored = manifest(hex(&sha256(b"x")));
    publish(&in_b, restored.to_string());
    publish(&in_a, manifest("00".repeat(32)).to_string());
    let roots = [b.clone()];
    assert_eq!(in_b.lisp_files_digest(&roots, &[]), lisp_digest(&restored, &roots));
    assert!(in_a.lisp_files_digest(&roots, &[]).is_none(), "another store's stale world, same key");
    publish(&in_b, manifest("00".repeat(32)).to_string());
    assert!(in_b.lisp_files_digest(&roots, &[]).is_none(), "the same store's manifest published again, stale");
    // The restored world's preloaded file changes, and a valid world is published again.
    std::fs::write(&file, "y").unwrap();
    publish(&in_b, manifest(hex(&sha256(b"y"))).to_string());
    let published = in_b.lisp_files_digest(&roots, &[]);
    assert!(published.is_some());
    assert_ne!(lisp_digest(&restored, &roots), published, "the restored world keys as the new one");
    let _ = std::fs::remove_dir_all(&a);
    let _ = std::fs::remove_dir_all(&b);
}

/// The digest asks a world's environment records of the environment of
/// the processes that restore it, not of the asking process's: a
/// compile world, built where no LOGNAME is set, holds for a session
/// that has one. A launch's own check still asks its own environment.
#[test]
fn a_worlds_digest_asks_its_environment_records_of_the_given_environment() {
    let store = marked_store("digest-env");
    let file = store.join("subr.el");
    std::fs::write(&file, "x").unwrap();
    // A name no test process has, recorded with a value.
    let name = "ROMACS_TEST_DIGEST_ENV_NAME";
    let world = World { store: store.clone(), key: [0x5e; 32], recipe: vec![] };
    std::fs::write(world.file(".json"), serde_json::json!({"records": [
        {"kind": "file-read", "path": file.to_str().unwrap(), "result": {"len": 1, "sha256": hex(&sha256(b"x"))}},
        {"kind": "env", "form": "initial", "name": name, "value": "compile", "site": "x.el:1"}]}).to_string()).unwrap();
    let roots = [store.clone()];
    let compile = [(OsString::from("LANG"), OsString::from("C.UTF-8")), (OsString::from(name), OsString::from("compile"))];
    assert!(world.lisp_files_digest(&roots, &compile).is_some(), "the compile environment's value holds");
    assert!(world.lisp_files_digest(&roots, &compile[..1]).is_none(), "the name unset there: stale");
    let other = [(OsString::from(name), OsString::from("session"))];
    assert!(world.lisp_files_digest(&roots, &other).is_none(), "another value: stale");
    assert!(world.valid_manifest().is_err_and(|why| why.get("stale").is_some()), "a launch asks its own environment");
    let _ = std::fs::remove_dir_all(&store);
}

/// A world built over a tree holds over a copy of it, whose files have
/// other inodes: a stat record is kept by what the file holds and its
/// times, not by where it lies. Another mtime is a stale world.
#[test]
fn a_world_holds_over_a_copy_of_the_files_it_stat() {
    use std::os::unix::fs::MetadataExt;
    let store = marked_store("copied-stat");
    let file = store.join("subr.el");
    std::fs::write(&file, "x").unwrap();
    let meta = std::fs::metadata(&file).unwrap();
    let stat = |ino: u64, mtime: i64| serde_json::json!({"kind": "probe", "path": file.to_str().unwrap(), "probe": "stat",
        "result": {"mode": meta.mode(), "len": meta.len(), "mtime": [mtime, meta.mtime_nsec()], "dev": meta.dev(), "ino": ino,
                   "nlink": meta.nlink(), "uid": meta.uid(), "gid": meta.gid()}});
    let world = World { store: store.clone(), key: [0x3c; 32], recipe: vec![] };
    let publish = |record: serde_json::Value| std::fs::write(world.file(".json"), serde_json::json!({"records": [record]}).to_string()).unwrap();
    publish(stat(meta.ino() + 1, meta.mtime()));
    assert!(world.valid_manifest().is_ok(), "another inode: the same file, copied");
    publish(stat(meta.ino(), meta.mtime() + 1));
    assert!(world.valid_manifest().is_err_and(|why| why.get("stale").is_some()), "another mtime: stale");
    let _ = std::fs::remove_dir_all(&store);
}

/// Two listings of one directory are two facts: one stopped before any
/// entry (a count of 0) and one complete. An entry made since is a
/// stale world, though the first still holds.
#[test]
fn two_listings_of_a_directory_are_each_asked() {
    let store = marked_store("listings");
    let dir = store.join("lib");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.el"), "").unwrap();
    let listing = |names: Vec<&str>, terminal: &str| serde_json::json!({"kind": "dir-list", "path": dir.to_str().unwrap(),
                                                                      "open": "ok", "names": names, "terminal": terminal});
    let world = World { store: store.clone(), key: [0x7c; 32], recipe: vec![] };
    std::fs::write(world.file(".json"), serde_json::json!({"records": [listing(vec![], "stopped"), listing(vec!["a.el"], "end")]})
                   .to_string()).unwrap();
    assert!(world.valid_manifest().is_ok());
    std::fs::write(dir.join("b.el"), "").unwrap();
    assert!(world.valid_manifest().is_err_and(|why| why.get("stale").is_some()));
    let _ = std::fs::remove_dir_all(&store);
}

/// A fresh store for test NAME, as `private_store` makes one.
fn marked_store(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("romacs-store-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    private_store(&dir).unwrap();
    dir
}

#[test]
fn reset_and_prune_touch_only_a_marked_private_store_and_follow_no_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let world = |store: &Path| World { store: store.to_owned(), key: [0xaa; 32], recipe: vec![] };
    let key = "b".repeat(64);
    // Without the marker: refused, every file left.
    let plain = std::env::temp_dir().join(format!("romacs-store-{}-plain", std::process::id()));
    let _ = std::fs::remove_dir_all(&plain);
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(plain.join(format!("{key}.failed")), "{}").unwrap();
    assert!(reset_in(&plain, true, None).is_err());
    assert!(world(&plain).prune_in(None, false, MOST_WORLDS).is_err());
    assert!(plain.join(format!("{key}.failed")).exists());
    // Marked and the user's, but open to others: made private, then reset.
    let open = marked_store("open");
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(reset_in(&open, true, None).is_ok());
    assert_eq!(std::fs::metadata(&open).unwrap().permissions().mode() & 0o777, 0o700);
    // The home directory, marked by its user: used, with a warning,
    // and never made private.
    let home = marked_store("home");
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(reset_in(&home, true, Some(&home)).is_ok());
    assert!(world(&home).prune_in(Some(&home), false, MOST_WORLDS).is_ok());
    assert_eq!(std::fs::metadata(&home).unwrap().permissions().mode() & 0o777, 0o755);
    // The root, unmarked, is no store.
    assert!(reset_in(Path::new("/"), true, None).is_err());
    // Symlinks: never followed, their targets intact.
    let outside = std::env::temp_dir().join(format!("romacs-store-{}-outside", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(outside.join("cwd")).unwrap();
    std::fs::write(outside.join("1-2-3-4.5-6.7"), "00").unwrap();
    std::fs::write(outside.join("precious"), "mine").unwrap();
    let store = marked_store("links");
    symlink(&outside, store.join("ids")).unwrap();
    symlink(&outside, store.join("p")).unwrap();
    symlink(outside.join("precious"), store.join(format!("{key}.rwi"))).unwrap();
    std::fs::write(store.join(format!("{key}.json")), "{}").unwrap();
    assert_eq!(reset_in(&store, true, None).unwrap(), 1, "only the regular world file");
    assert!(outside.join("1-2-3-4.5-6.7").exists() && outside.join("cwd").exists());
    assert_eq!(std::fs::read_to_string(outside.join("precious")).unwrap(), "mine");
    assert!(!store.join(format!("{key}.json")).exists() && store.join(MARKER).exists());
    world(&store).prune_in(None, false, MOST_WORLDS).unwrap();
    assert_eq!(std::fs::read_to_string(outside.join("precious")).unwrap(), "mine");
    for dir in [plain, open, home, outside, store] {
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A store directory is made, or found made as a directory; a file or a
/// symlink in its place is refused, not taken for one.
#[test]
fn a_store_subdirectory_is_made_or_found_but_never_a_file_or_a_link() {
    let root = std::env::temp_dir().join(format!("romacs-store-{}-subdir", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let made = root.join("made");
    subdir(&made, 0o700).unwrap();
    subdir(&made, 0o700).unwrap();
    assert!(made.is_dir());
    std::fs::write(root.join("file"), "").unwrap();
    assert_eq!(subdir(&root.join("file"), 0o700).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    std::os::unix::fs::symlink(&made, root.join("link")).unwrap();
    assert_eq!(subdir(&root.join("link"), 0o700).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    // The pinned directories, as a builder and the GNU trace runner make
    // them: a regular file at `p/cwd` is an error, not a directory.
    let base = root.join("base");
    std::fs::create_dir_all(base.join("p")).unwrap();
    std::fs::write(base.join("p/cwd"), "").unwrap();
    assert_eq!(pinned_dirs(&base).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    std::fs::remove_file(base.join("p/cwd")).unwrap();
    assert_eq!(pinned_dirs(&base).unwrap(), base.join("p"));
    assert!(["cwd", "tmp", "bin"].iter().all(|name| base.join("p").join(name).is_dir()));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_store_path_is_absolute_and_takes_dot_and_dot_dot_by_name() {
    let cwd = host::current_dir().unwrap();
    assert_eq!(store_path(Path::new("/a/./b/../c/")).unwrap(), Path::new("/a/c"));
    assert_eq!(store_path(Path::new("/../a")).unwrap(), Path::new("/a"));
    assert_eq!(store_path(Path::new("worlds")).unwrap(), cwd.join("worlds"));
    let up: PathBuf = cwd.components().skip(1).map(|_| "..").collect();
    assert_eq!(store_path(up.join("x/y")).unwrap(), Path::new("/x/y"));
}

#[test]
fn a_store_is_reached_only_through_directories_no_one_else_may_replace() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = std::env::temp_dir().join(format!("romacs-store-{}-ancestors", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mode = |dir: &Path, mode: u32| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    mode(&root, 0o700);
    // Missing parents are made private, whatever the umask allows.
    let destination = root.join("made/a/b/store");
    private_store(&destination).unwrap();
    for dir in [root.join("made"), root.join("made/a"), root.join("made/a/b"), destination] {
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o7777, 0o700, "{}", dir.display());
    }
    // An ancestor others may write, and not sticky: refused, nothing made.
    let shared = root.join("shared");
    std::fs::create_dir(&shared).unwrap();
    mode(&shared, 0o770);
    let error = private_store(&shared.join("store")).unwrap_err().to_string();
    assert!(error.contains("writable by others"), "{error}");
    assert!(!shared.join("store").exists());
    mode(&shared, 0o702);
    assert!(private_store(&shared.join("store")).is_err());
    assert!(!shared.join("store").exists());
    // A sticky one, as /tmp is: others may not replace what is ours.
    let sticky = root.join("sticky");
    std::fs::create_dir(&sticky).unwrap();
    mode(&sticky, 0o1777);
    private_store(&sticky.join("store")).unwrap();
    assert!(checked_store(&sticky.join("store"), None).is_ok());
    // A symlinked ancestor: refused, and nothing made at its target.
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    mode(&elsewhere, 0o700);
    symlink(&elsewhere, root.join("linked")).unwrap();
    let error = private_store(&root.join("linked/store")).unwrap_err().to_string();
    assert!(error.contains("symlink"), "{error}");
    assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());
    // Nor are reset and prune led through one to a real store.
    private_store(&elsewhere.join("store")).unwrap();
    assert!(reset_in(&root.join("linked/store"), true, None).is_err());
    assert!(World { store: root.join("linked/store"), key: [0; 32], recipe: vec![] }.prune_in(None, false, MOST_WORLDS).is_err());
    assert!(elsewhere.join("store").join(MARKER).exists());
    mode(&shared, 0o700);
    let _ = std::fs::remove_dir_all(root);
}

/// Launches that start at once on a new store each find it a store:
/// one marks it, the others read its marker once written. Its failure
/// on btrfs, whose reader of a directory sees only the entries it had
/// when opened, was a temporary directory there (the train's).
#[test]
fn a_new_store_opened_at_once_by_many_is_marked_once() {
    let store = std::env::temp_dir().join(format!("romacs-store-{}-at-once", std::process::id()));
    let _ = std::fs::remove_dir_all(&store);
    let start = std::sync::Barrier::new(16);
    let opened: Vec<std::io::Result<()>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..16).map(|_| scope.spawn(|| { start.wait(); private_store(&store) })).collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    let marker = std::fs::read_to_string(store.join(MARKER));
    let _ = std::fs::remove_dir_all(&store);
    assert!(opened.iter().all(Result::is_ok), "{}: {opened:?}", store.display());
    assert_eq!(marker.unwrap(), MARKER_TEXT);
}

/// A build whose image cannot be written or placed leaves no image
/// behind in the store: here no image is captured, as this test process's
/// heap is not a builder's arena.
#[test]
fn an_image_not_placed_is_removed() {
    let store = std::env::temp_dir().join(format!("romacs-store-{}-unplaced", std::process::id()));
    let _ = std::fs::remove_dir_all(&store);
    private_store(&store).unwrap();
    let world = World { store: store.clone(), key: [7; 32], recipe: vec![] };
    let error = world.publish_world(Vm::new(), (), &json!({"uncaptured": []}), json!({})).unwrap_err();
    assert!(error.contains("arena"), "{error}");
    let left: Vec<String> = std::fs::read_dir(&store).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".rwi")).collect();
    let _ = std::fs::remove_dir_all(&store);
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_store_is_made_only_where_nothing_is_and_kept_only_with_a_valid_marker() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = |name: &str| {
        let dir = std::env::temp_dir().join(format!("romacs-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    };
    let private = |dir: &Path| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    // Nothing there, or an empty directory: made a store.
    let fresh = dir("fresh");
    private_store(&fresh).unwrap();
    assert_eq!(std::fs::read_to_string(fresh.join(MARKER)).unwrap(), MARKER_TEXT);
    let empty = dir("empty");
    private(&empty);
    private_store(&empty).unwrap();
    assert!(checked_store(&empty, None).is_ok());
    // A directory holding anything without the marker, even only names
    // a store would have: refused, untouched.
    let unmarked = dir("unmarked");
    private(&unmarked);
    std::fs::write(unmarked.join(format!("{}.notes", "a".repeat(64))), "mine").unwrap();
    assert!(private_store(&unmarked).is_err());
    assert!(!unmarked.join(MARKER).exists());
    assert!(reset_in(&unmarked, true, None).is_err());
    // A marker of another format: refused.
    let old = dir("version");
    private(&old);
    std::fs::write(old.join(MARKER), "romacs-world-store 0\n").unwrap();
    assert!(private_store(&old).unwrap_err().to_string().contains("format"));
    assert!(reset_in(&old, true, None).is_err());
    // A marker that is a symlink: refused, and its target never written.
    let linked = dir("symlinked");
    private(&linked);
    let target = dir("marker-target");
    std::fs::write(&target, MARKER_TEXT).unwrap();
    symlink(&target, linked.join(MARKER)).unwrap();
    assert!(private_store(&linked).is_err());
    assert!(reset_in(&linked, true, None).is_err());
    assert!(World { store: linked.clone(), key: [0; 32], recipe: vec![] }.prune_in(None, false, MOST_WORLDS).is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), MARKER_TEXT);
    // A dangling one: never created through.
    let dangling = dir("dangling");
    private(&dangling);
    let nowhere = dir("nowhere");
    symlink(&nowhere, dangling.join(MARKER)).unwrap();
    assert!(private_store(&dangling).is_err());
    assert!(!nowhere.exists());
    for d in [fresh, empty, unmarked, old, linked, dangling] {
        let _ = std::fs::remove_dir_all(d);
    }
    let _ = std::fs::remove_file(target);
}

fn fifo(path: &Path) {
    use rustix::fs::{FileType, Mode, CWD};
    rustix::fs::mknodat(CWD, path, FileType::Fifo, Mode::from_raw_mode(0o600), 0).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// Run F on a thread of its own: its result, unless it blocks.
fn bounded<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = send.send(f()); });
    receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_else(|_| panic!("{what} blocked"))
}

#[test]
fn a_fifo_in_place_of_a_store_file_is_refused_without_blocking() {
    // As the marker: launch, reset and prune refuse the store at once.
    let marked = marked_store("fifo-marker");
    std::fs::remove_file(marked.join(MARKER)).unwrap();
    fifo(&marked.join(MARKER));
    let store = marked.clone();
    assert!(bounded("validating the store", move || private_store(&store)).is_err());
    let store = marked.clone();
    assert!(bounded("reset", move || reset_in(&store, true, None)).is_err());
    // As a world's files and the store lock: each open refuses it.
    let dir = marked_store("fifo-files");
    let world = World { store: dir.clone(), key: [0xdd; 32], recipe: vec![] };
    for suffix in ["json", "lock", "use", "failed", "rwi", "log"] {
        fifo(&world.file(&format!(".{suffix}")));
    }
    let w = world.clone();
    assert!(bounded("the manifest", move || w.valid_manifest()).is_err());
    let w = world.clone();
    assert!(bounded("the image", move || w.checked_image(&json!({"image": "00"}), true)).is_err());
    // As the digest cache's entry for a real file: not read, and the
    // digest made from the file itself.
    let input = dir.join("input");
    std::fs::write(&input, "bytes").unwrap();
    let meta = std::fs::metadata(&input).unwrap();
    std::fs::create_dir_all(dir.join("ids")).unwrap();
    fifo(&dir.join("ids").join(identity_name(&meta)));
    let store = dir.clone();
    let digest = bounded("the digest cache", move || file_digest(&store, &std::fs::File::open(input).unwrap(), true)).unwrap();
    assert_eq!(digest, tree_digest(b"bytes"));
    let w = world.clone();
    assert!(bounded("the world's lock", move || w.try_lock()).is_err());
    let w = world.clone();
    bounded("the use file", move || w.mark_use());
    let w = world.clone();
    assert!(bounded("the failure record", move || w.failures()).is_none());
    let w = world.clone();
    assert!(bounded("the builder's log", move || w.start_builder(vec![], tempfile_lock(&w))).is_err());
    let w = world.clone();
    bounded("pruning", move || w.prune_in(None, false, MOST_WORLDS)).unwrap();
    let store = dir.clone();
    bounded("reset", move || reset_in(&store, true, None)).unwrap();
    std::fs::remove_file(dir.join(STORE_LOCK)).unwrap();
    fifo(&dir.join(STORE_LOCK));
    let store = dir.clone();
    assert!(bounded("the store lock", move || lock_store(&store, host::Flock::Shared)).is_err());
    let _ = std::fs::remove_dir_all(marked);
    let _ = std::fs::remove_dir_all(dir);
}

/// A lock file to hand `start_builder`, which never gets to use it.
fn tempfile_lock(world: &World) -> std::fs::File {
    std::fs::File::create(world.store.join("handed.lock")).unwrap()
}

#[test]
fn pruning_deletes_an_old_worlds_files_and_spares_one_in_use() {
    let dir = marked_store("prune");
    std::fs::create_dir_all(dir.join("ids")).unwrap();
    let current = World { store: dir.clone(), key: [0xaa; 32], recipe: vec![] };
    let (old, held) = ("b".repeat(64), "c".repeat(64));
    let week_ago = host::clock() - std::time::Duration::from_hours(8 * 24);
    for key in [hex(&current.key), old.clone(), held.clone()] {
        for suffix in ["rwi", "json", "log", "lock", "use", "failed"] {
            let file = std::fs::File::create(dir.join(format!("{key}.{suffix}"))).unwrap();
            std::io::Write::write_all(&mut &file, &[1; 8192]).unwrap();
            if key != hex(&current.key) { file.set_modified(week_ago).unwrap(); }
        }
    }
    // A recent file with another suffix is not a use of this world.
    std::fs::write(dir.join(format!("{old}.JSON")), "").unwrap();
    let stale_id = dir.join("ids/1-2-3-4.5-6.7");
    std::fs::write(&stale_id, "00").unwrap();
    std::fs::File::options().write(true).open(&stale_id).unwrap().set_modified(week_ago).unwrap();
    // A restored process maps HELD: it holds its use lock shared.
    let in_use = std::fs::File::open(dir.join(format!("{held}.use"))).unwrap();
    assert!(host::lock(&in_use, host::Flock::Shared).unwrap());
    assert_eq!(current.prune().unwrap(), std::slice::from_ref(&old));
    let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(!names.iter().any(|n| n.starts_with(&old)), "{names:?}");
    assert_eq!(names.iter().filter(|n| n.starts_with(&held)).count(), 6);
    assert_eq!(names.iter().filter(|n| n.starts_with(&hex(&current.key))).count(), 6);
    assert!(!stale_id.exists(), "an old identity entry no kept file has");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_world_being_built_counts_in_its_familys_bound() {
    let dir = marked_store("prune-family");
    let recipe = |launch: &str, more: &str| vec!["consumer t".to_owned(), format!("launch {launch}"), more.to_owned()];
    // The world a builder builds: its lock and log, no manifest yet.
    let current = World { store: dir.clone(), key: [0xaa; 32], recipe: recipe("batch", "environment C") };
    for suffix in ["lock", "log"] { std::fs::write(dir.join(format!("{}.{suffix}", hex(&current.key))), "").unwrap(); }
    // Three batch worlds of other locales, the oldest first, and a GUI's.
    let now = host::clock();
    let worlds = [("b", "batch", 3), ("c", "batch", 2), ("d", "batch", 1), ("e", "gui", 4), ("f", "gui", 9 * 24)];
    for (key, launch, hours) in worlds {
        let manifest = json!({"recipe": recipe(launch, key)}).to_string();
        for (suffix, text) in [("json", manifest.as_str()), ("rwi", "image")] {
            let file = std::fs::File::create(dir.join(format!("{}.{suffix}", key.repeat(64)))).unwrap();
            std::io::Write::write_all(&mut &file, text.as_bytes()).unwrap();
            file.set_modified(now - std::time::Duration::from_secs(hours * 3600)).unwrap();
        }
    }
    // A batch builder's prune leaves the GUI's family alone, even a
    // world of it unused for over a week, which `prune` deletes.
    assert_eq!(current.prune_family().unwrap(), ["b".repeat(64)]);
    assert_eq!(current.prune().unwrap(), ["f".repeat(64)]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A builder that published a world has not failed, even when the world
/// is stale already because its inputs changed while it built (a Lisp
/// tree edited meanwhile): no failure is counted, so no backoff holds the
/// next launch, which builds it again as any stale world. A builder that
/// published nothing has failed: one that ended well built another key's.
#[test]
fn a_world_published_stale_is_no_builder_failure() {
    let dir = marked_store("published-stale");
    let world = World { store: dir.clone(), key: [0xab; 32], recipe: vec!["consumer t".into()] };
    // A record that no longer holds: a variable the build saw set, unset now.
    let manifest = json!({"records": [{"kind": "env", "form": "process", "name": "ROMACS_TEST_PUBLISHED_STALE", "value": "built"}],
                          "uncaptured": []});
    let before = world.publication();
    world.publish(".json", manifest.to_string().as_bytes()).unwrap();
    assert!(world.usable().is_err(), "the world holds");
    world.note_builder_end(Ok("exit status: 0".into()), None, before);
    assert_eq!(world.failures(), None, "a published world counted as a builder failure");
    // Nothing published since the manifest was read: the builder failed,
    // by its exit, or, ending well, by building another key's world.
    let kind = || serde_json::from_str::<Json>(&std::fs::read_to_string(world.file(".failed")).unwrap()).unwrap()["kind"].clone();
    world.note_builder_end(Err("the builder ended: exit status: 1".into()), None, world.publication());
    assert_eq!((world.failures().map(|f| f.0), kind()), (Some(1), json!("transient")));
    world.note_builder_end(Ok("exit status: 0".into()), Some(1), world.publication());
    assert_eq!((world.failures().map(|f| f.0), kind()), (Some(2), json!("another-key")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_miss_names_the_recipe_lines_that_differ_from_the_nearest_world() {
    let dir = marked_store("nearest");
    let recipe = |lines: &[&str]| lines.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
    let gui = ["consumer g", "launch live", "geometry 800 600", "font default", "lisp /l"];
    let now = host::clock();
    // Published worlds: the latest a batch world, of another family;
    // the oldest differing in two lines; one between them differing in
    // its geometry alone.
    let worlds: [(&str, Vec<String>, u64); 3] = [
        ("b", recipe(&["consumer g", "launch batch", "geometry 80 25"]), 1),
        ("c", recipe(&["consumer g", "launch live", "geometry 800 600", "font Iosevka", "lisp /other"]), 3),
        ("d", recipe(&["consumer g", "launch live", "geometry 900 700", "font default", "lisp /l"]), 2),
    ];
    for (key, lines, hours) in &worlds {
        let file = std::fs::File::create(dir.join(format!("{}.json", key.repeat(64)))).unwrap();
        std::io::Write::write_all(&mut &file, json!({"recipe": lines}).to_string().as_bytes()).unwrap();
        file.set_modified(now - std::time::Duration::from_secs(hours * 3600)).unwrap();
    }
    let missing = World { store: dir.clone(), key: [0xaa; 32], recipe: recipe(&gui) };
    let reason = missing.explained(json!({"missing": "No such file"}));
    assert_eq!(reason["nearest"], json!({"key": "d".repeat(64), "differs": [{"was": "geometry 900 700", "now": "geometry 800 600"}]}), "{reason}");
    // A line only one side has is named alone; the same recipe means
    // another executable or its libraries.
    assert_eq!(recipe_differences(&["consumer g", "init /i"], &["consumer g", "floor 5"]),
               [json!({"was": "init /i", "now": null}), json!({"was": null, "now": "floor 5"})]);
    let same = World { recipe: worlds[2].1.clone(), ..missing.clone() };
    assert_eq!(same.explained(json!({"missing": "x"}))["nearest"]["differs"], "the executable or the libraries it loaded");
    // A stale world says which record changed already: nothing is added.
    assert_eq!(missing.explained(json!({"stale": {}})), json!({"stale": {}}));
    let alone = World { recipe: recipe(&["consumer other", "launch live"]), ..missing };
    assert_eq!(alone.explained(json!({"missing": "x"})), json!({"missing": "x"}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retry_intervals_cover_the_first_failure_through_the_largest_counter() {
    assert_eq!([0, 1, 2, 3, 4, u64::MAX].map(retry_delay), [60, 60, 600, 3600, 86400, 86400]);
}

#[test]
fn malformed_failure_records_cannot_hold_off_a_retry() {
    let now = 100_000;
    let read = |attempts: u64, at: u64| retry_state(&json!({"attempts": attempts, "at": at}), now);
    assert_eq!(read(1, u64::MAX), None);
    assert_eq!(read(4, u64::MAX - 86_400), None);
    assert_eq!(read(1, now + 1), None);
    assert_eq!(read(u64::MAX, now), None);
    assert_eq!(read(1, now - 59), Some((1, 1)));
    assert_eq!(read(1, now - 60), Some((1, 0)));
    assert_eq!(read(4, now), Some((4, 86_400)));
}

#[test]
fn the_next_failure_starts_fresh_after_an_invalid_record() {
    let store = marked_store("broken-failure");
    let world = World { store: store.clone(), key: [0x77; 32], recipe: vec![] };
    for (attempts, at) in [(1, u64::MAX), (u64::MAX, now_seconds())] {
        let record = json!({"attempts": attempts, "at": at});
        world.publish(".failed", record.to_string().as_bytes()).unwrap();
        assert_eq!(world.retry_in(), None);
        world.record_failure("transient", "new failure").unwrap();
        assert_eq!(world.failures().map(|f| f.0), Some(1));
    }
    let _ = std::fs::remove_dir_all(store);
}
