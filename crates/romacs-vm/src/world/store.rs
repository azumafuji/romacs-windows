//! The world store and the launch protocol (DESIGN-M1 §5, §7, §9, as the
//! addendum revises them). A world is two files in a private store, named
//! by its key: `KEY.rwi`, the arena image, and `KEY.json`, its manifest,
//! with the keyed host records the build consumed and the events the
//! embedder printed while it built.
//!
//! The key binds the executable's content, the libraries it loaded
//! (`libraries_digest`) and the embedder's recipe. The records bind every
//! host fact the build read; a launch asks the host each of them again and
//! boots from source on any difference. The manifest binds the image's
//! content by its digest (`content_digest`), which a launch checks against the file it maps,
//! hashed once and then known by its identity.
//!
//! A launch is one of two processes:
//! - the launcher, with its world valid, maps the image and allocates from
//!   it from then on (`arena::adopt`), and takes the VM
//!   (`Launch::Restored`);
//! - with no valid world, the launcher starts a builder in the pinned
//!   environment, holding the world's lock from its check through the
//!   spawn and handing it on, or waits for the one that runs. A waiting
//!   launch boots from the world it built (`wait`); one that does not wait
//!   boots from source beside it (`Launch::Chain`). The builder runs the
//!   recipe in build mode (`Launch::Build`), then `finish_build` publishes
//!   the world.
//!
//! A build that fails is recorded, and how depends on why. What a build
//! deterministically cannot capture, the tracking's or a capture's (a resource
//! of the builder, a VM not at rest), is a manifest bound to the records the build read: launches
//! boot from source until one of those changes. Any other failure (an I/O
//! error, a full disk, a builder killed or timed out) is transient, and so is
//! counted a builder that ended well with another key than its launcher's:
//! `KEY.failed` counts the attempts, and a launch retries one minute after
//! the first, ten after the second, an hour after the third and a day
//! after any later one. `reset` forgets both.
//!
//! A restored process holds `KEY.use` shared for its life and stamps it
//! with the time: what `prune` keeps beside the current world. One lock
//! orders them all: `store.lock`, never deleted, held shared by whoever
//! opens and locks a world's lock or use file or maps an image, and
//! exclusive by `prune` and `reset` while they unlink.
use super::{arena, image};
use crate::digest::{hex, sha256};
use crate::{Vm, host};
use serde_json::{Value as Json, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

mod directory;
mod keyed;
mod names;
mod prune;
mod publish;
mod recipe;

use directory::{checked_store, lock_store, private_store, read_only, store_path};
pub(super) use directory::store_subdir;
pub use directory::{pinned_dirs, pinned_env};
use keyed::{file_digest, identity_name};
pub use keyed::{libraries_identity, lisp_digest};
pub use prune::reset;

/// The format written to the manifest.
pub const FORMAT: &str = "romacs-world 3";
/// Set in a builder: the store it publishes to.
const BUILD_ENV: &str = "ROMACS_WORLD_BUILD";
/// Set in a builder: the descriptor of the world's lock, which its
/// launcher took and handed on as the builder's standard input.
const LOCK_ENV: &str = "ROMACS_WORLD_LOCK_FD";
/// How long a launch waits for a builder before it boots from source and
/// counts the build as failed.
const BUILD_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(10);
/// A file's identity, as a publication changes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity { device: u64, inode: u64, modified: (i64, i64) }

/// How long after the Nth transient failure a launch builds again.
fn retry_delay(attempts: u64) -> u64 {
    match attempts {
        0 | 1 => 60,
        2 => 600,
        3 => 3600,
        _ => 86400,
    }
}

/// The failure count and remaining wait. A future timestamp or a counter
/// we cannot advance is treated like any other invalid failure record.
fn retry_state(record: &Json, now: u64) -> Option<(u64, u64)> {
    let attempts = record["attempts"].as_u64()?;
    if attempts == u64::MAX {
        return None;
    }
    let elapsed = now.checked_sub(record["at"].as_u64()?)?;
    Some((attempts, retry_delay(attempts).saturating_sub(elapsed)))
}

/// Whether worlds are off for this process: `ROMACS_WORLD=off`.
#[must_use]
pub fn disabled() -> bool {
    host::getenv("ROMACS_WORLD").is_some_and(|v| v == "off")
}

/// Whether this process is a world's builder: one `launch` makes
/// `Launch::Build`, before any window.
#[must_use]
pub fn building() -> bool {
    host::has_marker(BUILD_ENV)
}

/// One recipe's world in a store.
#[derive(Clone)]
pub struct World {
    pub store: PathBuf,
    pub key: [u8; 32],
    pub recipe: Vec<String>,
}

/// What this process does with its world. T is what the embedder carries
/// beside the VM.
pub enum Launch<T> {
    /// The image is mapped: its VM, to reinitialize, what the builder
    /// carried, and the manifest.
    Restored { vm: Box<Vm>, carry: T, manifest: Json },
    /// This process builds the world: run the recipe in build mode, then
    /// `finish_build`.
    Build,
    /// Boot from source, for the reason given.
    Chain { reason: Json },
}

/// Why the arena could not restore an image, for a launch's reason: a range the
/// process could not map says at which step, with what error, and whether
/// the range was reserved (not under an address-space limit, nor where
/// something was mapped before the process's first allocation).
fn arena_reason(failed: arena::Restore) -> Json {
    match arena::map_failure() {
        Some((step, errno, reserved)) if failed == arena::Restore::Map => {
            let error = (errno != 0).then(|| std::io::Error::from_raw_os_error(errno).to_string());
            json!({"image": "Map", "step": step, "error": error, "reserved": reserved})
        }
        _ => json!({"image": format!("{failed:?}")}),
    }
}

/// Ok when MANIFEST's build captured everything it read, else what it did not.
fn captured(manifest: &Json) -> Result<(), Json> {
    match manifest["uncaptured"].as_array().filter(|r| !r.is_empty()) {
        Some(uncaptured) => Err(json!({"uncaptured": uncaptured})),
        None => Ok(()),
    }
}

/// How long ago a file must have changed for its stat to vouch for its
/// content (`World::held_read`).
const RACY_SECONDS: u64 = 2;

impl World {
    /// RECIPE's world in STORE: the key of this executable and RECIPE.
    ///
    /// # Errors
    /// Fails if the private store cannot be opened or the executable or libraries cannot be identified.
    pub fn new(store: PathBuf, recipe: Vec<String>) -> std::io::Result<World> {
        let store = store_path(store)?;
        private_store(&store)?;
        Self::in_store(store, recipe, true)
    }

    /// Whether RECIPE's world in STORE, a store this process only reads,
    /// is current, writing nothing there: what an installer asks before it
    /// keeps an installation's world, so every record is asked again, as a
    /// build would (a Lisp tree updated in place stales it). A launch only
    /// restores it (`restore_read_only`).
    #[must_use]
    pub fn ready_read_only(store: &Path, recipe: Vec<String>) -> bool {
        World::read_only(store, recipe, true).is_ok()
    }

    /// RECIPE's world in STORE, read only, and its image opened, when it was
    /// published for this executable and RECIPE and the image is the one
    /// bound; with REPLAY, when its records also still hold.
    fn read_only(store: &Path, recipe: Vec<String>, replay: bool) -> Result<(World, std::fs::File), Json> {
        let fail = |e: std::io::Error| json!({"store": e.to_string()});
        let store = store_path(store).map_err(fail)?;
        checked_store(&store, host::getenv("HOME").map(PathBuf::from).as_deref()).map_err(fail)?;
        let world = Self::in_store(store, recipe, false).map_err(fail)?;
        let manifest = if replay { world.checked_manifest(false, None) } else { world.published_manifest() }
            .map_err(|reason| world.explained(reason))?;
        let image = world.checked_image(&manifest, false)?;
        Ok((world, image))
    }

    /// RECIPE's world restored from STORE, a store this process only reads:
    /// an installation's (`EXECUTABLE.worlds`), which its installer built
    /// with the executable and the copy of the Lisp tree beside it. Its key
    /// binds the executable, its libraries and RECIPE; what else its build
    /// read is the installation's own, so its records are kept in its
    /// manifest but not asked again. Nothing is
    /// made or written there, no lock taken, no use stamped and the digest
    /// cache, which the installer's build filled, is only read. No launch
    /// prunes such a store or builds in it.
    ///
    /// # Errors
    ///
    /// Why the world is not usable: worlds unavailable to this process, a
    /// store that is no private one of this user's, a missing manifest, or
    /// an image the arena cannot adopt.
    pub fn restore_read_only<T: super::safe::SnapshotSafe + 'static>(store: &Path, recipe: Vec<String>)
        -> Result<(World, Box<Vm>, T), Json> {
        if !arena::active() {
            return Err(json!("no arena"));
        }
        let (world, image) = World::read_only(store, recipe, false)?;
        match arena::adopt(&image) {
            arena::Restore::Mapped => image::restore::<T>(&world.key).map(|(vm, carry)| (world, Box::new(vm), carry))
                .map_err(|reason| json!({"image": reason})),
            failed => Err(arena_reason(failed)),
        }
    }

    fn file(&self, suffix: &str) -> PathBuf {
        self.store.join(format!("{}{suffix}", hex(&self.key)))
    }

    /// The digest of the Lisp this world's build read, from its manifest
    /// once every record holds again, as a launch checks it
    /// (`lisp_digest`). None when no world was published, or a file its
    /// build read has changed since: no process that did not restore this
    /// world keys compiled Lisp by a world that would be built again.
    ///
    /// ENVIRONMENT is the whole environment of the processes that restore
    /// this world, a compile process's for the compile world: its
    /// environment records are asked of it, not of this process's, which
    /// may differ (a session's LOGNAME, which no compile process has). A
    /// world build records no per-process name (the names `pinned_env`
    /// sets are pinned), so ENVIRONMENT answers each as its builder saw it.
    /// No verdict is kept: the digest cache holds file contents by stat,
    /// whatever the environment.
    #[must_use]
    pub fn lisp_files_digest(&self, roots: &[PathBuf], environment: &[(OsString, OsString)]) -> Option<String> {
        lisp_digest(&self.checked_manifest(true, Some(environment)).ok()?, roots)
    }

    /// Whether a launch would restore this world now: its manifest holds
    /// and its image is the one bound.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.usable().is_ok()
    }

    /// The manifest as its build published it.
    fn published(&self) -> Result<Json, Json> {
        let text = host::read_store_file(self.file(".json")).map_err(|e| json!({"missing": e.to_string()}))?;
        serde_json::from_str(&text).map_err(|e| json!({"manifest": e.to_string()}))
    }

    /// The manifest, when its build captured everything it read.
    fn published_manifest(&self) -> Result<Json, Json> {
        let manifest = self.published()?;
        captured(&manifest)?;
        Ok(manifest)
    }

    /// The manifest, when its records still hold: every keyed fact the build
    /// read, asked again, gives the same answer. A file read is asked by its
    /// stat first (`held_read`), a path probe directly (`held_probe`), and
    /// a record the build made twice once.
    fn valid_manifest(&self) -> Result<Json, Json> {
        self.checked_manifest(true, None)
    }

    /// `valid_manifest`, the digest cache filled with each file read asked
    /// again when REMEMBER, as a store this process may write is (not an
    /// installation's), and each environment record asked of ENVIRONMENT
    /// when given (`env_record`), else of this process.
    fn checked_manifest(&self, remember: bool, environment: Option<&[(OsString, OsString)]>) -> Result<Json, Json> {
        let manifest = self.published()?;
        // A build asks many facts more than once: each record, its site
        // aside, is asked again once.
        let mut asked = std::collections::HashSet::new();
        for record in manifest["records"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let mut expected = record.clone();
            if let Some(fields) = expected.as_object_mut() { fields.remove("site"); }
            if !asked.insert(expected.to_string())
                || host::unrecorded(|| Self::held_probe(record) || self.held_read(record, remember)) {
                continue;
            }
            let now = match environment {
                Some(environment) if record["kind"] == "env" => Some(Self::env_record(&expected, environment)),
                // A fact asked again validates the store, derived: `cache` (`KEPT`).
                _ => host::replay(record),
            };
            match now {
                Some(now) if host::same_fact(&expected, &now) => {}
                now => return Err(json!({"stale": expected, "now": now})),
            }
        }
        captured(&manifest)?;
        Ok(manifest)
    }

    /// The environment record EXPECTED, its site aside, as a process whose
    /// whole environment is ENVIRONMENT makes it: every form of lookup
    /// records the process's value of the name (`host::lisp_env`).
    fn env_record(expected: &Json, environment: &[(OsString, OsString)]) -> Json {
        let value = environment.iter().find(|(name, _)| host::encoded(name.as_encoded_bytes()) == expected["name"])
            .map(|(_, value)| host::encoded(value.as_encoded_bytes()));
        let mut now = expected.clone();
        now["value"] = value.unwrap_or(Json::Null);
        now
    }

    /// Whether RECORD is a path probe (existence, file or directory) whose
    /// answer is the same now, asked directly: a build's load-path search
    /// asks thousands, mostly of absent files, and the replay a record of
    /// another kind needs costs more than the probe.
    fn held_probe(record: &Json) -> bool {
        let probe = match record["probe"].as_str() {
            Some("Exists") => host::Probe::Exists,
            Some("IsFile") => host::Probe::IsFile,
            Some("IsDir") => host::Probe::IsDir,
            _ => return false,
        };
        record["kind"] == "probe"
            && record["path"].as_str().is_some_and(|path| Some(host::probe(probe, path)) == record["result"].as_bool())
    }

    /// Whether RECORD, a file read naming its content, still holds. By its
    /// stat first: the digest cache's entry for the file's device, inode,
    /// size and change times (`identity_name`) names the content it had
    /// when hashed. Else the file is read and hashed now from one
    /// descriptor, whose stat before and after the read binds the digest to
    /// that file: with REMEMBER, and the same stat both times, unchanged for
    /// `RACY_SECONDS` (the kernel stamps change times from a coarse clock,
    /// so a write in the same tick that keeps the size keeps the stat), the
    /// entry is written. False otherwise: a replay then says why.
    fn held_read(&self, record: &Json, remember: bool) -> bool {
        use std::os::unix::fs::MetadataExt;
        let (Some(path), Some(sha)) = (Self::read_path(record), record["result"]["sha256"].as_str()) else { return false };
        if host::metadata(path).ok().and_then(|meta| host::read_store_file(self.read_entry(&meta)).ok())
            .is_some_and(|cached| cached == sha) {
            return true;
        }
        let Ok(mut input) = host::open_input(path, 0) else { return false };
        let (Ok(before), Ok(bytes)) = (input.stat(), input.read_range(0, u64::MAX)) else { return false };
        if hex(&sha256(&bytes)) != sha {
            return false;
        }
        let stable = input.stat().is_ok_and(|after| identity_name(&after) == identity_name(&before));
        let settled = before.mtime().max(before.ctime()).max(0).cast_unsigned().saturating_add(RACY_SECONDS) < now_seconds();
        if remember && stable && settled {
            // The digest cache is derived: `cache` (`KEPT`).
            let _ = store_subdir(&self.store.join("ids")).and_then(|()| host::write_store_file(self.read_entry(&before), sha));
        }
        true
    }

    /// The path of RECORD when it is a file read named by a plain string.
    fn read_path(record: &Json) -> Option<&str> {
        (record["kind"] == "file-read").then(|| record["path"].as_str()).flatten()
    }

    /// The digest cache's entry for a file read of the file whose stat is META.
    fn read_entry(&self, meta: &std::fs::Metadata) -> PathBuf {
        self.store.join("ids").join(format!("read-{}", identity_name(meta)))
    }

    /// The image MANIFEST names, opened, when its content is the one it
    /// binds; REMEMBER as `file_digest` takes it.
    fn checked_image(&self, manifest: &Json, remember: bool) -> Result<std::fs::File, Json> {
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        let image = host::open_store_file(self.file(".rwi"), host::StoreOpen::Read).map_err(|e| json!({"missing": e.to_string()}))?;
        let digest = file_digest(&self.store, &image, remember).map_err(|e| json!({"image": e.to_string()}))?;
        match manifest["image"].as_str() {
            Some(bound) if bound == hex(&digest) => Ok(image),
            bound => Err(json!({"image": {"bound": bound, "now": hex(&digest)}})),
        }
    }

    /// What this process does: see the module documentation. `BUILDER_ARGS`
    /// are this process's arguments as a builder, which runs elsewhere, needs
    /// them: every path absolute. With WAIT a missing or stale world is
    /// built first, or the running build waited for, and the launch then
    /// boots from it; `ON_WAIT` runs once before the launch blocks for that,
    /// with why the world was not usable (`explained`), so its embedder can
    /// say so.
    pub fn launch<T: super::safe::SnapshotSafe + 'static>(&self, builder_args: impl FnOnce() -> Vec<OsString>, wait: bool,
                                                          on_wait: impl FnOnce(&Json)) -> Launch<T> {
        if host::take_marker(BUILD_ENV).is_some() {
            return Launch::Build;
        }
        if disabled() {
            return Launch::Chain { reason: json!("ROMACS_WORLD=off") };
        }
        if !arena::active() {
            return Launch::Chain { reason: json!("no arena") };
        }
        let usable = match self.usable() {
            Ok(usable) => usable,
            Err(reason) => match self.build_for(reason, builder_args, wait, on_wait) {
                Ok(usable) => usable,
                Err(reason) => return Launch::Chain { reason },
            },
        };
        let (image, manifest) = usable;
        // Mapped and marked in use under the store's lock: `prune` then
        // finds this world held, or does not find it at all.
        let _store = self.store_lock(host::Flock::Shared);
        match arena::adopt(&image) {
            arena::Restore::Mapped => match image::restore::<T>(&self.key) {
                Ok((vm, carry)) => {
                    self.mark_use();
                    Launch::Restored { vm: Box::new(vm), carry, manifest }
                }
                Err(reason) => Launch::Chain { reason: json!({"image": reason}) },
            },
            failed => Launch::Chain { reason: arena_reason(failed) },
        }
    }

    /// The world made usable without mapping it: its manifest when it
    /// already holds, else once a build made it so (built here, holding the
    /// lock from the check through the spawn, or waited for); `ON_BUILD` runs
    /// first, as `launch`'s `ON_WAIT` does. The reason it could not be,
    /// otherwise, as `launch` would boot from source for.
    ///
    /// # Errors
    /// Returns the reason worlds are disabled, unavailable or could not be built.
    pub fn prepare(&self, builder_args: impl FnOnce() -> Vec<OsString>, on_build: impl FnOnce(&Json)) -> Result<Json, Json> {
        if disabled() {
            return Err(json!("ROMACS_WORLD=off"));
        }
        match self.usable() {
            Ok((_, manifest)) => Ok(manifest),
            Err(reason) => self.build_for(reason, builder_args, true, on_build).map(|(_, manifest)| manifest),
        }
    }

    /// A test's costly boot from RECIPE's world in STORE: its VM restored,
    /// reinitialized and past `romacs-world-restart`, so the test takes the
    /// startup steps in its own process (its environment, temporary
    /// directory and user are its own, not the builder's), with what the
    /// builder carried; None to boot from source. Only a process that runs
    /// one test (`host::one_test_process`), whose global allocator is the
    /// arena and which maps no image yet may map one: under libtest's
    /// threads, which run many tests in one process, the mapping would be
    /// raced, and a process maps one image. A missing or stale world is built
    /// first by a builder that runs the same test again (this process's own
    /// arguments); BUILD gives it the VM and the carry, in build mode. The
    /// builder first deletes the worlds of this executable before it was
    /// rebuilt, and exits once it has built, or failed to; the test then
    /// boots from source.
    ///
    /// # Panics
    ///
    /// When the restored VM's `romacs-world-restart` fails: the world is
    /// the test's to answer for.
    #[must_use]
    pub fn for_test<T: super::safe::SnapshotSafe + super::safe::Schema + 'static>(store: PathBuf, recipe: &[String],
                                                            build: impl FnOnce() -> Result<(Vm, T), String>) -> Option<(Vm, T)> {
        // Before the key, which reads this executable.
        if !host::one_test_process() || !arena::serves_heap() || arena::mapped_image().is_some() {
            return None;
        }
        // Its family (`family`) is the whole recipe's and this
        // executable's: the worlds a build prunes are those of this
        // executable before it was rebuilt, never another boot's.
        let exe = host::current_exe().ok()?;
        let world = World::new(store, vec![format!("consumer test: {}", recipe.join("; ")), format!("exe {}", exe.display())]).ok()?;
        match world.launch::<T>(host::own_arguments, true, |_| {}) {
            Launch::Restored { mut vm, carry, .. } => {
                vm.world_reinit();
                if let Err(error) = vm.eval_source("(romacs-world-restart)") {
                    panic!("a restored test world: romacs-world-restart: {error}");
                }
                Some((*vm, carry))
            }
            Launch::Build => {
                // The family's other worlds are of this executable before it
                // was rebuilt, which nothing restores: gone before the build.
                if let Err(error) = world.prune_family_to_current() {
                    // HOST(escape): stdout and stderr are sends another process reads
                    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                    eprintln!("test world: prune failed: {error}");
                }
                let outcome = world.begin_build().map_err(|e| e.to_string())
                    .and_then(|()| world.build(|| build().map(|(vm, carry)| (vm, carry, Json::Null))));
                if let Err(error) = &outcome {
                    // HOST(escape): stdout and stderr are sends another process reads
                    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                    eprintln!("test world: {error}");
                }
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                host::exit_at_once(i32::from(outcome.is_err()))
            }
            Launch::Chain { reason } => {
                // Said, so a test that needs its world can tell why it has none.
                // HOST(escape): stdout and stderr are sends another process reads
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                eprintln!("test world: booting from source: {reason}");
                None
            }
        }
    }

    /// The world restored, when it is usable now, without building: for a
    /// worker isolate, which runs its spawner's exact world or nothing; a
    /// spawner with no world starts its workers from source instead
    /// (lisp/vm/isolate.el `romacs--isolate-boot-arguments`).
    ///
    /// # Errors
    /// Reports an unavailable arena, stale manifest or image that could not be restored.
    pub fn restore_only<T: super::safe::SnapshotSafe + 'static>(&self) -> Result<(Box<Vm>, T), Json> {
        if !arena::active() {
            return Err(json!("no arena"));
        }
        let (image, _manifest) = self.usable()?;
        let _store = self.store_lock(host::Flock::Shared);
        match arena::adopt(&image) {
            arena::Restore::Mapped => match image::restore::<T>(&self.key) {
                Ok((vm, carry)) => {
                    self.mark_use();
                    Ok((Box::new(vm), carry))
                }
                Err(reason) => Err(json!({"image": reason})),
            },
            failed => Err(json!({"image": format!("{failed:?}")})),
        }
    }

    /// The world's image, opened, and its manifest, when both hold: every
    /// record and the image's content.
    fn usable(&self) -> Result<(std::fs::File, Json), Json> {
        let manifest = self.valid_manifest()?;
        Ok((self.checked_image(&manifest, true)?, manifest))
    }

    /// The world's image and manifest once a build made them usable, for a
    /// launch that found them not for REASON: built here, holding the lock from its
    /// check through the spawn; or waited for while another builds. Without
    /// WAIT a builder is started, and the launch boots from source. The
    /// reason to boot from source otherwise: what these inputs left uncaptured, a
    /// transient failure not yet due a retry, or a failed or timed-out
    /// build.
    fn build_for(&self, reason: Json, builder_args: impl FnOnce() -> Vec<OsString>, wait: bool,
                 on_wait: impl FnOnce(&Json)) -> Result<(std::fs::File, Json), Json> {
        let mut reason = self.explained(reason);
        let first = reason.clone();
        let mut on_wait = Some(on_wait);
        let mut announce = || if let Some(f) = on_wait.take() { f(&first) };
        let lock = loop {
            if reason.get("uncaptured").is_some() { return Err(json!({"world": reason})) }
            if let Some(seconds) = self.retry_in() {
                return Err(json!({"world": reason, "retry_in": seconds}));
            }
            match self.try_lock() {
                Ok(Some(lock)) => break lock,
                Ok(None) if wait => {
                    // Another launch's builder runs: wait for it, then look
                    // at what it left.
                    announce();
                    if !self.wait_unlocked(BUILD_TIMEOUT) {
                        return Err(json!({"world": reason, "builder": "another builder still runs"}));
                    }
                    match self.usable() {
                        Ok(usable) => return Ok(usable),
                        Err(now) => reason = now,
                    }
                }
                Ok(None) => return Err(json!({"world": reason, "builder": "a builder runs"})),
                Err(e) => return Err(json!({"world": reason, "builder": e.to_string()})),
            }
        };
        // With the lock held, no builder runs: what one left is final.
        if let Ok(usable) = self.usable() {
            return Ok(usable);
        }
        let attempts = self.failures().map(|f| f.0);
        let published = self.publication();
        if wait {
            announce();
        }
        let child = match self.start_builder(builder_args(), lock) {
            Ok(child) => child,
            Err(e) => return Err(json!({"world": reason, "builder": e.to_string()})),
        };
        if !wait {
            let pid = child.id();
            self.reap_builder(child, attempts, published);
            return Err(json!({"world": reason, "builder": pid}));
        }
        let ended = wait_bounded(child, BUILD_TIMEOUT);
        self.note_builder_end(ended.clone(), attempts, published);
        self.usable().map_err(|now| json!({"world": now, "builder": ended.err().unwrap_or_else(|| "built".into())}))
    }

    /// Reap an asynchronous builder and count a failure it could not record itself.
    fn reap_builder(&self, mut child: std::process::Child, attempts: Option<u64>, published: Option<FileIdentity>) {
        let world = self.clone();
        std::thread::spawn(move || {
            // HOST(block): waits for the child to end
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            let status = child.wait();
            world.note_builder_end(status.map_err(|e| e.to_string()).and_then(builder_status), attempts, published);
        });
    }

    /// After a builder ended (ENDED, its status or why there is none):
    /// record a failure it could not record itself, unless it recorded one
    /// since ATTEMPTS or published since the manifest was PUBLISHED. A world
    /// it published is no builder failure even when it is stale already, its
    /// inputs changed while it built (a Lisp tree edited meanwhile): a later
    /// launch builds it again as it builds any stale world, with no backoff.
    ///
    /// A builder that succeeded and published nothing here built another
    /// world: it keys its own executable and libraries, and this process's
    /// differ (a wrapper such as valgrind preloads libraries its builder
    /// does not load). That is recorded as `another-key`, with the same
    /// backoff: each retry would find the builder's world and end again.
    fn note_builder_end(&self, ended: Result<String, String>, attempts: Option<u64>, published: Option<FileIdentity>) {
        let recorded = self.failures().map(|f| f.0) != attempts || self.publication() != published
            || self.usable().is_ok() || self.valid_manifest().is_err_and(|r| r.get("uncaptured").is_some());
        if !recorded {
            let _ = match ended {
                Ok(_) => self.record_failure("another-key", "the builder built its own key's world, not this one's: \
                    this process's executable or the libraries it loaded differ from the builder's"),
                Err(e) => self.record_failure("transient", &e),
            };
        }
    }

    /// The world's lock, if no builder holds it.
    fn try_lock(&self) -> std::io::Result<Option<std::fs::File>> {
        let _store = self.store_lock(host::Flock::Shared)?;
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        let file = host::open_store_file(self.file(".lock"), host::StoreOpen::Write { create: true, truncate: false })?;
        pause_for_test();
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        Ok(host::lock(&file, host::Flock::TryExclusive)?.then_some(file))
    }

    /// The store-wide lock, `STORE/store.lock`, taken as KIND and held
    /// while the file lives. Never deleted, so every process locks the same
    /// one. Every process holds it shared while it opens and locks a
    /// world's own lock or use file, or maps an image; `prune` and `reset`
    /// hold it exclusive while they unlink: no process is then between
    /// opening such a file and locking it.
    fn store_lock(&self, how: host::Flock) -> std::io::Result<std::fs::File> {
        lock_store(&self.store, how)
    }

    /// Wait up to TIMEOUT for the builder holding the lock to end: whether
    /// it did.
    fn wait_unlocked(&self, timeout: std::time::Duration) -> bool {
        let deadline = host::monotonic() + timeout;
        loop {
            match self.try_lock() {
                Ok(Some(_)) => return true,
                Ok(None) if host::monotonic() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
                _ => return false,
            }
        }
    }

    /// Start a builder with ARGS, handing it LOCK as its standard input: in
    /// the pinned environment under the store, its output in `KEY.log`.
    ///
    /// The builder is spawned, never forked: a launch forks while its GPU
    /// thread may be unloading a Vulkan driver, and fork runs the driver's
    /// atfork handlers, which glibc unregisters only after the driver's
    /// destructors ran (NVIDIA's then lock a mutex that is gone, at NULL).
    /// With no `pre_exec` the standard library uses `posix_spawn`, which runs
    /// no handlers (`host::spawn_isolate` does the same).
    fn start_builder(&self, args: Vec<OsString>, lock: std::fs::File) -> std::io::Result<std::process::Child> {
        use std::os::unix::process::CommandExt;
        let pinned = pinned_dirs(&self.store)?;
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        let log = host::open_store_file(self.file(".log"), host::StoreOpen::Write { create: true, truncate: true })?;
        let mut env = pinned_env(&host::env_snapshot(), &pinned);
        env.push((BUILD_ENV.into(), self.store.clone().into_os_string()));
        env.push((LOCK_ENV.into(), "0".into()));
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        let mut command = host::command(host::current_exe()?)?;
        // The builder holds the lock this process took, on its descriptor 0;
        // this one's copy closes once the builder runs.
        command.args(args).env_clear().envs(env).current_dir(pinned.join("cwd"))
            // HOST(acquisition): duplicates the log descriptor for the child's output
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            .stdin(lock).stdout(log.try_clone()?).stderr(log).process_group(0);
        // HOST(acquisition): starts the world builder's child
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        command.spawn()
    }

    /// The published manifest's identity: a publication renames a new file
    /// into place, so another identity means another publication.
    fn publication(&self) -> Option<FileIdentity> {
        use std::os::unix::fs::MetadataExt;
        let meta = host::metadata(self.file(".json")).ok()?;
        Some(FileIdentity { device: meta.dev(), inode: meta.ino(), modified: (meta.mtime(), meta.mtime_nsec()) })
    }

    /// Transient failures since the last success and seconds until a retry.
    fn failures(&self) -> Option<(u64, u64)> {
        let text = host::read_store_file(self.file(".failed")).ok()?;
        let record: Json = serde_json::from_str(&text).ok()?;
        retry_state(&record, now_seconds())
    }

    /// How many seconds until a transient failure is due a retry, if one is
    /// recorded and not yet due.
    fn retry_in(&self) -> Option<u64> {
        let (_, remaining) = self.failures()?;
        (remaining > 0).then_some(remaining)
    }

    /// Count a failure of KIND, ERROR, after those recorded.
    fn record_failure(&self, kind: &str, error: &str) -> std::io::Result<()> {
        let attempts = self.failures().map_or(0, |f| f.0) + 1;
        let record = json!({"kind": kind, "error": error, "attempts": attempts, "at": now_seconds()});
        self.publish(".failed", &serde_json::to_vec(&record).map_err(std::io::Error::other)?)
    }

    /// Hold `KEY.use` shared for this process's life, stamped with the time:
    /// the world is in use, and was just now (`prune`).
    fn mark_use(&self) {
        let Ok(_store) = self.store_lock(host::Flock::Shared) else { return };
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        if let Ok(file) = host::open_store_file(self.file(".use"), host::StoreOpen::Write { create: true, truncate: false }) {
            // HOST(escape): the usage marker's time, which pruning reads: metadata others see
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            let _ = file.set_modified(host::clock());
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            if host::lock(&file, host::Flock::TryShared).unwrap_or(false) {
                std::mem::forget(file);
            }
        }
    }
}

/// A test's hook between opening a world's lock and locking it: with
/// ROMACS_WORLD_TEST_PAUSE_LOCK=DIR, say so in DIR/paused and wait for
/// DIR/resume. Only under the `test-hooks` feature, which only test
/// targets enable; a shipped binary has no such hook.
#[cfg(not(feature = "test-hooks"))]
fn pause_for_test() {}

#[cfg(feature = "test-hooks")]
fn pause_for_test() {
    let Some(dir) = host::getenv("ROMACS_WORLD_TEST_PAUSE_LOCK").map(PathBuf::from) else { return };
    // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
    let _ = host::write_store_file(dir.join("paused"), b"");
    let deadline = host::monotonic() + std::time::Duration::from_mins(1);
    while !host::probe(host::Probe::Exists, dir.join("resume")) && host::monotonic() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The clock, in seconds since the epoch.
fn now_seconds() -> u64 {
    host::clock().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Wait for CHILD for up to TIMEOUT: its status, or why there is none, after
/// killing it at the deadline.
fn wait_bounded(mut child: std::process::Child, timeout: std::time::Duration) -> Result<String, String> {
    let deadline = host::monotonic() + timeout;
    loop {
        // HOST(take): reaps a finished child without blocking: its exit is consumed
        match child.try_wait() {
            Ok(Some(status)) => return builder_status(status),
            Ok(None) if host::monotonic() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
            Ok(None) => {
                // HOST(escape): kills the child: a signal another process receives
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                let _ = child.kill();
                // HOST(block): waits for the child to end
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                let _ = child.wait();
                return Err(format!("the builder ran past {} s and was killed", timeout.as_secs()));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// A builder's exit STATUS: its text on success, else why it failed.
fn builder_status(status: std::process::ExitStatus) -> Result<String, String> {
    if status.success() { Ok(status.to_string()) } else { Err(format!("the builder ended: {status}")) }
}

// World images require the Linux arena.
#[cfg(all(test, target_os = "linux"))]
#[path = "store/store_tests.rs"]
mod tests;
