//! What `ROMACS_BUILD_ID` hashes (`build_id.rs`, `build.rs`), over a workspace
//! of the test's own: an input's edit moves the id, and what is no input
//! does not.

#[path = "../build_id.rs"]
mod inputs;

use std::fs;
use std::path::Path;

/// The bytes the id hashes of WORKSPACE's files, with the Cargo home `cargo_home`.
fn hashed_with(workspace: &Path, cargo_home: Option<&Path>) -> Vec<u8> {
    let mut bytes = Vec::new();
    inputs::feed(&inputs::sources(workspace, cargo_home).unwrap(), &mut |chunk| bytes.extend_from_slice(chunk)).unwrap();
    bytes
}

/// The bytes the id hashes of WORKSPACE's files, with no Cargo home.
fn hashed(workspace: &Path) -> Vec<u8> { hashed_with(workspace, None) }

/// This user's Cargo home, as the build script finds it.
fn user_cargo_home() -> Option<std::path::PathBuf> { inputs::cargo_home(|name| std::env::var_os(name)) }

fn write(workspace: &Path, relative: &str, text: &str) {
    let path = workspace.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A workspace whose one crate's build script reads `assets/icons` from its
/// package, as the icon font's does, and names the workspace's root.
fn workspace() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"crates/icons\"]\n");
    write(&root, "Cargo.lock", "version = 4\n");
    write(&root, "crates/icons/Cargo.toml", "[package]\nname = \"icons\"\n");
    write(&root, "crates/icons/src/lib.rs", "");
    write(&root, "crates/icons/build.rs", "fn main() { let _ = (\"../../assets/icons\", \"../..\"); }\n");
    write(&root, "assets/icons/codepoints.txt", "e900 romacs\n");
    write(&root, "assets/icons/romacs.svg", "<svg/>\n");
    write(&root, "notes.txt", "no input\n");
    (dir, root)
}

/// romacs#293: a file under a directory a build script names, by a path
/// from its package, is an input; the directory is watched for new files.
#[test]
fn an_edit_under_a_directory_a_build_script_names_moves_the_id() {
    let (_dir, root) = workspace();
    let sources = inputs::sources(&root, None).unwrap();
    assert!(sources.watched.contains(&root.join("assets/icons")), "{:?}", sources.watched);
    let before = hashed(&root);
    write(&root, "assets/icons/codepoints.txt", "e901 romacs\n");
    let edited = hashed(&root);
    assert_ne!(before, edited, "codepoints.txt is an input");
    write(&root, "assets/icons/new.svg", "<svg/>\n");
    assert_ne!(edited, hashed(&root), "a new file there is an input");
}

/// This workspace's icon font sources, which the icon font's build script
/// names as `../../assets/icons`, are hashed, every file of them, and the
/// directory is watched.
#[test]
fn this_workspace_hashes_every_icon_source() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let sources = inputs::sources(&workspace, user_cargo_home().as_deref()).unwrap();
    let icons = workspace.join("assets/icons");
    assert!(sources.watched.contains(&icons), "{icons:?} is not watched");
    let mut entries: Vec<_> = fs::read_dir(&icons).unwrap().map(|entry| entry.unwrap().path()).collect();
    entries.sort();
    assert!(entries.len() > 3, "{entries:?}");
    for path in entries.iter().filter(|path| path.extension().is_none_or(|e| e != "md")) {
        assert!(sources.files.iter().any(|(_, hashed)| hashed == path), "{path:?} is not hashed");
    }
}

/// The workspace's root, which `../..` names, is no directory input.
#[test]
fn the_workspace_a_build_script_names_is_no_input() {
    let (_dir, root) = workspace();
    let before = hashed(&root);
    write(&root, "notes.txt", "still no input\n");
    assert_eq!(before, hashed(&root));
    assert!(!inputs::sources(&root, None).unwrap().watched.contains(&root), "the root is not watched");
}

/// A workspace whose root manifest patches `grammar` in from a checkout
/// beside it, which reads `helper` from beside itself, and whose Cargo
/// configuration patches `extra` in by a dotted key.
fn patched() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().canonicalize().unwrap();
    let root = top.join("ws");
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n\n[patch.crates-io]\n\
                                # old = { path = \"../commented\" }\ngrammar = { path = \"../checkout/grammar\" }\n");
    write(&root, "Cargo.lock", "[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"grammar\"\n\
                                version = \"1.0.0\"\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\n\
                                source = \"registry+https://github.com/rust-lang/crates.io-index\"\n");
    write(&root, ".cargo/config.toml", "patch.crates-io.extra.path = \"../checkout/extra\"\n");
    write(&root, "crates/a/Cargo.toml", "[package]\nname = \"a\"\n");
    write(&root, "crates/a/src/lib.rs", "");
    write(&top, "checkout/grammar/Cargo.toml", "[package]\nname = \"grammar\"\n\n[dependencies]\nhelper.path = \"../helper\"\n");
    write(&top, "checkout/grammar/src/parser.c", "int parse;\n");
    write(&top, "checkout/grammar/tests/corpus.txt", "a test the package builds with\n");
    write(&top, "checkout/grammar/target/debug/out", "build output\n");
    write(&top, "checkout/helper/Cargo.toml", "[package]\nname = \"helper\"\n");
    write(&top, "checkout/helper/src/lib.rs", "");
    write(&top, "checkout/extra/Cargo.toml", "[package]\nname = \"extra\"\n");
    write(&top, "checkout/extra/src/lib.rs", "");
    write(&top, "commented/Cargo.toml", "[package]\nname = \"commented\"\n");
    (dir, root)
}

/// romacs#388: the sources of a path dependency outside `crates/` are
/// inputs, by its name, whichever manifest or configuration names it;
/// what Cargo builds into is not, and a comment names nothing.
#[test]
fn an_edit_to_a_path_dependency_moves_the_id() {
    let (dir, root) = patched();
    let top = dir.path().canonicalize().unwrap();
    let sources = inputs::sources(&root, None).unwrap();
    let names: Vec<&str> = sources.files.iter().map(|(name, _)| name.as_str()).filter(|name| name.starts_with("path-dependency")).collect();
    assert_eq!(names, ["path-dependency extra/Cargo.toml", "path-dependency extra/src/lib.rs",
                       "path-dependency grammar/Cargo.toml", "path-dependency grammar/src/parser.c",
                       "path-dependency grammar/tests/corpus.txt", "path-dependency helper/Cargo.toml",
                       "path-dependency helper/src/lib.rs"]);
    assert!(sources.watched.contains(&top.join("checkout/grammar")) && sources.watched.contains(&root.join(".cargo/config.toml")));
    assert!(sources.unseen.is_empty(), "{:?}", sources.unseen);
    let before = hashed(&root);
    write(&top, "checkout/grammar/src/parser.c", "int parse; /* edited */\n");
    let edited = hashed(&root);
    assert_ne!(before, edited, "the patched checkout's source is an input");
    write(&top, "checkout/helper/src/lib.rs", "// edited\n");
    assert_ne!(edited, hashed(&root), "and its own path dependency's");
    let edited = hashed(&root);
    write(&top, "checkout/grammar/target/debug/out", "other output\n");
    assert_eq!(edited, hashed(&root), "its build output is not");
}

/// A path package `Cargo.lock` lists that no manifest or configuration
/// names, as a patch by `cargo --config` would be, is reported.
#[test]
fn a_path_package_the_id_cannot_see_is_reported() {
    let (_dir, root) = patched();
    write(&root, "Cargo.lock", "[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"elsewhere\"\nversion = \"1.0.0\"\n");
    assert_eq!(inputs::sources(&root, None).unwrap().unseen, ["elsewhere"]);
}

/// Every path package of this workspace's own `Cargo.lock` is hashed.
#[test]
fn this_workspace_hashes_every_path_package() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    assert_eq!(inputs::sources(&workspace, user_cargo_home().as_deref()).unwrap().unseen, Vec::<String>::new());
}

/// A user-level Cargo configuration's patch (`$CARGO_HOME/config.toml`,
/// its paths from the directory holding the Cargo home) is hashed too, and
/// the configuration watched.
#[test]
fn a_path_dependency_the_users_cargo_configuration_names_moves_the_id() {
    let (dir, root) = patched();
    let top = dir.path().canonicalize().unwrap();
    write(&top, "cargo-home/config.toml", "[patch.crates-io]\nmine = { path = \"checkout/mine\" }\n");
    write(&top, "checkout/mine/Cargo.toml", "[package]\nname = \"mine\"\n");
    write(&top, "checkout/mine/src/lib.rs", "");
    let home = top.join("cargo-home");
    let sources = inputs::sources(&root, Some(&home)).unwrap();
    assert!(sources.files.iter().any(|(name, _)| name == "path-dependency mine/src/lib.rs"));
    assert!(sources.watched.contains(&home.join("config.toml")));
    let before = hashed_with(&root, Some(&home));
    write(&top, "checkout/mine/src/lib.rs", "// edited\n");
    assert_ne!(before, hashed_with(&root, Some(&home)));
    assert_eq!(inputs::cargo_home(|name| (name == "HOME").then(|| "/home/u".into())), Some("/home/u/.cargo".into()));
    assert_eq!(inputs::cargo_home(|name| Some(if name == "CARGO_HOME" { "/c" } else { "/home/u" }.into())), Some("/c".into()));
}

/// A symbolic link back up a path dependency's tree is walked once: the
/// walk ends, and nothing is hashed twice.
#[test]
fn a_symbolic_link_cycle_ends_the_walk() {
    let (dir, root) = patched();
    let top = dir.path().canonicalize().unwrap();
    std::os::unix::fs::symlink("..", top.join("checkout/grammar/src/up")).unwrap();
    let sources = inputs::sources(&root, None).unwrap();
    let grammar: Vec<&str> = sources.files.iter().map(|(name, _)| name.as_str()).filter(|name| name.starts_with("path-dependency grammar/")).collect();
    assert_eq!(grammar, ["path-dependency grammar/Cargo.toml", "path-dependency grammar/src/parser.c",
                         "path-dependency grammar/tests/corpus.txt"]);
}
