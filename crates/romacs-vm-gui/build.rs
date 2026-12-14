//! `ROMACS_BUILD_ID`: what this build of the executable is computed from, so
//! that what depends only on that (compiled Lisp, `compiled_lisp`) is shared
//! by every build of the same inputs, wherever its executable lies and
//! however its bytes came out. Two builds of one commit differ in their code
//! sections (romacs#277), so the executable cannot stand for its inputs.
//!
//! It hashes the workspace's files a build reads (`build_id::sources`: the
//! crates, what they compile in, what their build scripts name, such as
//! `etc/rgb.txt` and `assets/icons`, `Cargo.lock` and the root
//! `Cargo.toml`, path dependencies outside `crates/`), and the configuration a build
//! takes from cargo: profile, target, features, cfg, `RUSTFLAGS`, the
//! compiler's version and the environment native builds read (`CC`,
//! `CFLAGS`, the bundled `SQLite`'s `SQLITE_*`). The libraries the process loads are not known here:
//! the embedder hashes them at run time, as the world store does.
use sha2::Digest;
use std::path::PathBuf;
use std::env;

#[path = "build_id.rs"]
mod build_id;

/// Environment variables the native parts of a build read (cc, pkg-config,
/// the bundled `SQLite`'s compile-time settings): what changes the code they
/// make without a file changing.
/// Each is also a rerun trigger; the prefixes are hashed when present, and
/// the names among them the bundled `SQLite`'s build reads are listed here so
/// a change reruns this script.
const NATIVE_ENV: &[&str] = &["CC", "CXX", "AR", "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "PKG_CONFIG_PATH",
    "PKG_CONFIG_LIBDIR", "LIBSQLITE3_FLAGS", "LIBSQLITE3_SYS_USE_PKG_CONFIG", "SQLITE_MAX_VARIABLE_NUMBER",
    "SQLITE_MAX_EXPR_DEPTH", "SQLITE_MAX_COLUMN", "CC_SHELL_ESCAPED_FLAGS"];
const NATIVE_ENV_PREFIXES: &[&str] = &["SQLITE_", "LIBSQLITE3", "TREE_SITTER"];

/// The `cc` crate's settings, each read in its target and build-kind forms
/// (`CFLAGS_x86_64-unknown-linux-gnu`, `CFLAGS_x86_64_unknown_linux_gnu`,
/// `TARGET_CFLAGS`, `HOST_CFLAGS`): every form is hashed and watched.
const CC_ENV: &[&str] = &["CC", "CXX", "AR", "CFLAGS", "CXXFLAGS", "CPPFLAGS", "ARFLAGS", "CRATE_CC_NO_DEFAULTS"];

/// Every variable name `CC_ENV` reads for TARGET and HOST. One literal
/// selector of name templates, the shape `tools/gate` reads to pass the same
/// variables through to a gated build.
fn cc_variants(target: &str, host: &str) -> Vec<String> {
    let mut names = Vec::new();
    for &base in CC_ENV {
        for triple in [target, host] {
            let under = triple.replace('-', "_");
            for name in [base.to_owned(), format!("{base}_{triple}"), format!("{base}_{under}"), format!("HOST_{base}"), format!("TARGET_{base}")] {
                names.push(name);
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

#[path = "../romacs-vm/runtime_epoch_build.rs"]
mod runtime_epoch_build;

/// Hash the workspace's files into HASH, each a rerun trigger.
fn hash_sources(workspace: &std::path::Path, hash: &mut sha2::Sha256) {
    println!("cargo:rerun-if-env-changed=CARGO_HOME");
    let cargo_home = build_id::cargo_home(|name| env::var_os(name));
    let sources = build_id::sources(workspace, cargo_home.as_deref()).unwrap_or_else(|error| panic!("ROMACS_BUILD_ID: {error}"));
    for path in sources.watched.iter().chain(sources.files.iter().map(|(_, path)| path)) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    for name in &sources.unseen {
        println!("cargo:warning=ROMACS_BUILD_ID does not hash path package {name}'s sources: \
                  name its path in a manifest or a Cargo configuration file");
    }
    build_id::feed(&sources, &mut |bytes| hash.update(bytes)).unwrap_or_else(|error| panic!("ROMACS_BUILD_ID: {error}"));
}

/// Hash the configuration a build takes from cargo and the environment
/// into HASH, and watch the variables it reads.
fn hash_configuration(hash: &mut sha2::Sha256) {
    let cc = cc_variants(&env::var("TARGET").unwrap(), &env::var("HOST").unwrap());
    let mut config: Vec<(String, String)> = env::vars()
        .filter(|(name, _)| {
            name.starts_with("CARGO_FEATURE_")
                || name.starts_with("CARGO_CFG_")
                || matches!(name.as_str(), "PROFILE" | "OPT_LEVEL" | "DEBUG" | "TARGET" | "CARGO_ENCODED_RUSTFLAGS")
                || NATIVE_ENV.contains(&name.as_str())
                || NATIVE_ENV_PREFIXES.iter().any(|p| name.starts_with(p))
                || cc.contains(name)
        })
        .collect();
    config.sort();
    for (name, value) in config {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(value.as_bytes());
        hash.update([0]);
    }
    let watched = ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC"].iter().chain(NATIVE_ENV).map(|n| (*n).to_owned()).chain(cc);
    for name in watched {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let rustc = std::process::Command::new(env::var_os("RUSTC").unwrap()).arg("-vV").output().unwrap();
    assert!(rustc.status.success());
    hash.update(rustc.stdout);
}

fn main() {
    let workspace = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let workspace = workspace.canonicalize().unwrap();
    let mut hash = runtime_epoch_build::build_hash(&workspace);
    hash_sources(&workspace, &mut hash);
    hash_configuration(&mut hash);
    let id = data_encoding::HEXLOWER.encode(&hash.finalize());
    println!("cargo:rustc-env=ROMACS_BUILD_ID={id}");
}
