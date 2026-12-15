//! Publish a world or the manifest explaining why a build could not capture it.
use super::{FORMAT, Json, LOCK_ENV, World, file_digest, hex, host, image, json, now_seconds, read_only};
use crate::Vm;
use crate::world::safe::{Schema, SnapshotSafe};
use std::path::PathBuf;

impl World {
    /// A builder, once it holds the lock: record in build mode. The builder
    /// reads what its user can; the host boundary records each read, and
    /// nothing it cannot capture reaches the image. The lock is held until
    /// the process exits.
    ///
    /// # Errors
    /// Fails if the builder cannot hold the exclusive world lock or clear abandoned files.
    pub fn begin_build(&self) -> std::io::Result<()> {
        use std::os::fd::FromRawFd;
        // The launcher's lock, handed on; taking it again on the same open
        // file only confirms it.
        let handed = host::take_marker(LOCK_ENV).and_then(|fd| fd.to_str()?.parse::<i32>().ok());
        // Without one, the world's lock is opened and locked under the
        // store's, held until the flock is: `prune` cannot unlink it between.
        let lock = if let Some(fd) = handed {
            // UNSAFE(a descriptor inherited by number has no safe owner: from_raw_fd is unsafe)
            // SAFETY: the launcher handed this process the world's lock at FD,
            // named in LOCK_ENV, which is read once and removed above, so no
            // other owner in this process holds it.
            let lock = unsafe { std::fs::File::from_raw_fd(fd) };
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            host::lock(&lock, host::Flock::TryExclusive)?.then_some(lock)
        } else {
            self.try_lock()?
        }.ok_or_else(|| std::io::Error::other("another builder holds the lock"))?;
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        host::close_on_exec(&lock)?;
        std::mem::forget(lock);
        self.remove_abandoned()?;
        let seed = std::array::from_fn(|i| self.key[i]);
        host::enter_build(host::Pinned { clock: host::clock(), pid: 4242, seed });
        Ok(())
    }

    /// The keyed reads of TRACE, what the build could not capture and the events the recipe printed.
    fn manifest(&self, trace: &Json, uncaptured: &Json, events: Json) -> Json {
        let records: Vec<&Json> = trace["records"].as_array().map(|r| r.iter().filter(|r| host::keyed(r)).collect()).unwrap_or_default();
        let mut manifest = json!({"format": FORMAT, "key": hex(&self.key), "recipe": self.recipe,
                                  "records": records, "uncaptured": uncaptured, "events": null, "built": now_seconds()});
        manifest["events"] = events;
        manifest
    }

    /// Publish BYTES as this world's SUFFIX file, read-only.
    pub(super) fn publish(&self, suffix: &str, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        let (temporary, mut file) = self.temporary(suffix)?;
        // HOST(escape): writes a world store file
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        file.write_all(bytes)?;
        read_only(&temporary)?;
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        host::rename(&temporary, self.file(suffix))
    }

    /// A builder's work once `begin_build` returned: STEPS, in build mode,
    /// give the VM, what the embedder carries beside it and the events to
    /// keep, and `finish_build` publishes them. The one owner of what a
    /// failure leaves: a step's failure is transient, retried after a while
    /// (`retry_in`), and `finish_build` records its own. The image's
    /// length, or the failure to report.
    ///
    /// # Errors
    /// Reports a failed recipe, uncaptured inputs, or an image that could not be published.
    pub fn build<T: SnapshotSafe + Schema>(&self, steps: impl FnOnce() -> Result<(Vm, T, Json), String>)
        -> Result<usize, String> {
        match steps() {
            Ok((vm, carry, events)) => self.finish_build(vm, carry, events),
            Err(error) => {
                let _ = host::leave_build();
                let _ = self.record_failure("transient", &error);
                Err(error)
            }
        }
    }

    /// Record what a build on its inputs could not capture, UNCAPTURED, with the records of
    /// TRACE: launches boot from source until a record changes.
    fn record_uncaptured(&self, trace: &Json, uncaptured: &Json) -> std::io::Result<()> {
        let manifest = self.manifest(trace, uncaptured, json!({}));
        self.publish(".json", &serde_json::to_vec(&manifest).map_err(std::io::Error::other)?)
    }

    /// A new file for what will be published as SUFFIX: a unique name, so
    /// no file a builder left behind stands in its way.
    fn temporary(&self, suffix: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        host::temp_file(&self.file(&format!("{suffix}.XXXXXX")))
    }

    /// Remove what interrupted builders of this world left unpublished: its
    /// temporaries, read-only once they were written. Only the holder of
    /// the lock runs this, so no builder is still writing one.
    fn remove_abandoned(&self) -> std::io::Result<()> {
        let prefix = format!("{}.", hex(&self.key));
        for entry in host::read_dir(&self.store)? {
            let name = entry?.file_name();
            let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(&prefix)) else { continue };
            let temporary = match rest.split_once('.') {
                Some(("rwi" | "json", tail)) => tail == "new" || (tail.len() == 6 && tail.bytes().all(|b| b.is_ascii_alphanumeric())),
                _ => false,
            };
            if temporary {
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                host::remove_file(self.store.join(&name))?;
            }
        }
        Ok(())
    }

    /// The builder's end: check what startup read, then publish VM, with
    /// CARRY beside it, as this world's image, and EVENTS, what the recipe
    /// printed, in its manifest. A build that could not capture anything publishes its
    /// manifest only, so launches boot from source until its records
    /// change. The image's length.
    fn finish_build<T: SnapshotSafe + Schema>(&self, mut vm: Vm, carry: T, events: Json) -> Result<usize, String> {
        vm.world_check_inputs();
        // Kept to the end: whatever fails from here on is recorded with it.
        let trace = host::leave_build().ok_or("no world build was recording")?;
        if trace["uncaptured"].as_array().is_some_and(|r| !r.is_empty()) {
            self.record_uncaptured(&trace, &trace["uncaptured"]).map_err(|e| e.to_string())?;
            return Err(format!("world not captured: {}", trace["uncaptured"]));
        }
        match self.publish_world(vm, carry, &trace, events) {
            Ok(len) => {
                // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
                let _ = host::remove_file(self.file(".failed"));
                Ok(len)
            }
            // A VM a capture cannot take is the VM's state, which the same inputs
            // make again; anything else (a full disk, an I/O error) may pass.
            Err(error) if error.starts_with("no world captured") => {
                let _ = self.record_uncaptured(&trace, &json!([{"kind": "capture", "error": error}]));
                Err(error)
            }
            Err(error) => {
                let _ = self.record_failure("transient", &error);
                Err(error)
            }
        }
    }

    /// Capture VM and CARRY as this world's image and publish it with the
    /// manifest of TRACE and EVENTS: the image's length.
    pub(super) fn publish_world<T: SnapshotSafe + Schema>(&self, mut vm: Vm, carry: T, trace: &Json, events: Json) -> Result<usize, String> {
        let mut manifest = self.manifest(trace, &trace["uncaptured"], events);
        vm.world_lift();
        vm.world_normalize();
        // Dense, as `image::capture` requires.
        // REENTRY(collect_compacting, collector): a build's end: no engine runs, and the VM is all the image holds
        vm.collect_compacting();
        let (temporary, file) = self.temporary(".rwi").map_err(|e| e.to_string())?;
        let placed = image::capture(vm, carry, &file, self.key).and_then(|len| {
            // HOST(escape): forces a world store file's writes to disk: no inverse
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            file.sync_all().map_err(|e| e.to_string())?;
            read_only(&temporary).map_err(|e| e.to_string())?;
            // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
            host::rename(&temporary, self.file(".rwi")).map_err(|e| e.to_string()).map(|()| len)
        });
        // An image not placed goes now: what it holds of a full store (in
        // memory, a tmpfs) is not to wait for the next build's sweep.
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        let len = placed.inspect_err(|_| { let _ = host::remove_file(&temporary); })?;
        // Hashed from the file as published, which also caches it.
        // HOST(thread): the world store's launcher side, which runs before any segment (romacs-vm-gui's main.rs, batch.rs)
        let image = host::open_store_file(self.file(".rwi"), host::StoreOpen::Read).map_err(|e| e.to_string())?;
        let digest = file_digest(&self.store, &image, true).map_err(|e| e.to_string())?;
        manifest["image"] = json!(hex(&digest));
        self.publish(".json", &serde_json::to_vec(&manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        Ok(len)
    }
}
