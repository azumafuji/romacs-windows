//! A VM with GNU's Lisp, booted as GNU batch: its terminal frame, its
//! installed load path, the prelude and the loadup bootstrap.
//!
//! In a test executable whose allocator is the world arena (the `gnu`
//! target), the boot is a world, as GNU batch's is (`src/batch.rs`): the
//! first test process to ask starts the dedicated builder to boot up to
//! GNU's dump point. Each test maps the world and runs
//! `romacs-world-restart` with its own environment, temporary directory
//! and user. The executable and the files read during boot determine when
//! to rebuild the world. The boot runs from source in other targets, when
//! an image is already mapped, when restore fails, or when `ROMACS_WORLD=off`.
use romacs_vm::{Vm, host};
use romacs_vm::world::arena;
use romacs_vm::world::store::{self, Launch, World};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[path = "cells.rs"]
pub mod cells;
#[path = "lisp_path.rs"]
mod lisp_path;

/// GNU batch's VM after the loadup bootstrap, with each file of THEN (a
/// path under the checkout) loaded after it.
pub fn gnu_lisp(then: &[&str]) -> Vm {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut vm = gnu_lisp_with("");
    for name in then {
        load(&mut vm, &root.join(name));
    }
    vm
}

/// Override the Cargo target's store for tests of a cold world.
pub(super) const TEST_WORLD_STORE: &str = "ROMACS_GNU_TEST_WORLD_STORE";
pub(super) const BUILDER_SOURCE_ARG: &str = "--skip=gnu-world-source:";

/// GNU batch's VM as `gnu_lisp` gives it, with SOURCE evaluated after the
/// boot and before its world is captured. A test process in the `gnu`
/// target can restore this recipe once. A source boot evaluates SOURCE afterwards.
pub fn gnu_lisp_with(source: &str) -> Vm {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut vm = test_world(&root, source).unwrap_or_else(|| boot_with(&root, source, false).unwrap());
    // Laid out as GNU batch's frame, in its character cells.
    cells::attach(&mut vm);
    vm
}

fn boot_with(root: &Path, source: &str, world: bool) -> Result<Vm, String> {
    let mut vm = booted(root, world);
    if !source.is_empty() {
        vm.eval_source(source).map_err(|error| format!("{source}: {error}"))?;
    }
    Ok(vm)
}

fn world_store() -> PathBuf {
    if store::building() {
        // The launcher resolved the store before changing the builder's cwd.
        return std::env::var_os("ROMACS_WORLD_BUILD").expect("the builder's store").into();
    }
    std::env::var_os(TEST_WORLD_STORE).map_or_else(
        || Path::new(env!("CARGO_TARGET_TMPDIR")).join("gnu-lisp-worlds"),
        PathBuf::from,
    )
}

fn test_world(root: &Path, source: &str) -> Option<Vm> {
    if !host::one_test_process() || !arena::serves_heap() || arena::mapped_image().is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let mut recipe = format!("consumer test: romacs-vm tests gnu_lisp; lisp {}", root.display());
    if !source.is_empty() {
        recipe.push_str("; then ");
        recipe.push_str(source);
    }
    let world = World::new(world_store(), vec![recipe, format!("exe {}", exe.display())]).ok()?;
    match world.launch::<()>(|| builder_args(source), true, |_| {}) {
        Launch::Restored { mut vm, .. } => {
            vm.world_reinit();
            if let Err(error) = vm.eval_source("(romacs-world-restart)") {
                panic!("a restored test world: romacs-world-restart: {error}");
            }
            Some(*vm)
        }
        Launch::Build => build_world(&world, root, source),
        Launch::Chain { reason } => {
            eprintln!("test world: booting from source: {reason}");
            None
        }
    }
}

fn builder_args(source: &str) -> Vec<OsString> {
    // libtest takes only its own arguments. An exact skip that cannot
    // match a test name carries the recipe's optional Lisp to the builder.
    vec!["--exact".into(), "--ignored".into(), "--nocapture".into(),
         "gnu_world_builder::build_gnu_test_world".into(),
         format!("{BUILDER_SOURCE_ARG}{}", serde_json::json!(source)).into()]
}

fn build_world(world: &World, root: &Path, source: &str) -> ! {
    if let Err(error) = world.prune_family_to_current() {
        eprintln!("test world: prune failed: {error}");
    }
    let result = world.begin_build().map_err(|error| error.to_string()).and_then(|()| {
        world.build(|| {
            host::end_at_dump_point();
            boot_with(root, source, true).map(|vm| (vm, (), serde_json::Value::Null))
        })
    });
    if let Err(error) = &result {
        eprintln!("test world: {error}");
    }
    host::exit_at_once(i32::from(result.is_err()))
}

/// The boot from source, recording for a world when WORLD.
pub(super) fn booted(root: &Path, world: bool) -> Vm {
    let mut vm = Vm::new();
    // Its tests read the chain's steps back (`load_report`).
    vm.record_load_steps(true);
    if world {
        vm.world_begin();
    }
    // GNU batch, as the gnu-ert runner sets it before the chain loads:
    // noninteractive, on its 80x25 terminal frame of 1x1 characters.
    vm.eval_source("(setq noninteractive t)").unwrap();
    vm.set_frame_geometry(80, 25, 1, 1).unwrap();
    vm.set_load_path(&lisp_path::load_path(root)).unwrap();
    vm.install_lisp_prelude().unwrap();
    load(&mut vm, &lisp_path::library(root, "romacs-loadup-bootstrap.el"));
    vm
}

/// Load FILE, or panic with the load's failed steps.
fn load(vm: &mut Vm, file: &Path) {
    if let Err(error) = vm.load_file(file) {
        let report = vm.load_report();
        let failed = report["steps"].as_array().unwrap().iter()
            .filter(|step| step["status"] != "ok").collect::<Vec<_>>();
        panic!("{}: {error}\n{failed:?}", file.display());
    }
}
