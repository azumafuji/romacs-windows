//! The GUI's world (`romacs_vm::world`): a live `--loadup` launch keeps the
//! VM at the end of the GNU-loadup chain and the bundled packages'
//! autoloads, with the chain's report beside it. The world ends at GNU's
//! dump point, as the batch world does (`romacs--dumping`): it holds no
//! startup step, so nothing of its builder's HOME, XDG directories, locale
//! or login name, and no font, window geometry or collection floor. Those
//! are each process's: a restored launch sets its frame's geometry and
//! floor, attaches its hosts, sets its launch font (`LaunchFont`, as GNU's
//! `--font` is), runs `romacs-world-restart`, which takes the startup steps,
//! and continues with the interactive session (`startup::start_session`)
//! and the workspace. One world serves every launch of this executable over
//! this Lisp tree.
//!
//! A live `--loadup` launch uses a world unless `ROMACS_WORLD=off`: in
//! `--world-store`, or else in `$XDG_CACHE_HOME/romacs/worlds`
//! (`default_store`). A launch that finds its world missing or stale builds
//! it first, which costs about what a boot from source does, and boots from
//! it; later launches restore it. A build that could not capture or failed on the same
//! inputs is not tried again until one of them changes.
//!
//! The world ends after the chain and Romacs's definitions
//! (`startup::install_session_definitions`), before the session's own
//! startup steps (lisp/session/romacs-gui-loadup.el): those read and write the
//! delayed variables and the inputs of this process, which a world build
//! does not capture, so a restored launch takes them itself. The user's
//! init loads after it, its libraries from the compiled-Lisp store.
use crate::{cli, loading, startup};
use romacs_vm::Vm;
#[cfg(unix)]
use romacs_vm::world::store::{Launch, World};
use serde_json::json;
use std::path::{Path, PathBuf};

/// What a GUI world carries beside its VM: the chain's report.
#[derive(romacs_snapshot::Snapshot)]
pub struct Carry {
    pub loadup: crate::loadup::Loadup,
}

/// A launch opens its world while the display starts. The VM remains
/// untouched until the evaluator has installed its error boundary.
pub(super) struct Boot {
    pub restored: Option<(Box<Vm>, Carry)>,
    pub isolate_world: Option<(PathBuf, String)>,
    pub store_problem: Option<String>,
    /// Only a user store is writable. Prune it after the first frame.
    pub writable: Option<World>,
}

pub(super) fn boot(store: cli::Store) -> Boot {
    let cli::Store { path, try_installed } = store;
    // The installation's world serves first, unless a store was named:
    // its installer built it, and a launch only reads it (world::installed).
    let (installed, installed_vm) = match path.as_ref().filter(|_| try_installed).and_then(|_| installed()) {
        Some((world, vm, carry)) => (Some(world), Some((vm, carry))),
        None => (None, None),
    };
    // A store that cannot be used boots from source, and says so once
    // the session is up (`world::store_warning_form`).
    let mut store_problem = None;
    let world = path.filter(|_| installed.is_none()).and_then(|store| match open(store) {
        Ok(world) => Some(world),
        Err(reason) => {
            romacs_vm::host::event_line("romacs-world", &json!({"mode": "source", "reason": reason}));
            store_problem = Some(reason);
            None
        }
    });
    startup::mark_phase("world-open");
    let restored = installed_vm.or_else(|| world.as_ref().and_then(|world| launch(world, |reason| {
        // Said on stderr too, so a launcher sees it whether or not a
        // window can, with why the world was not usable.
        romacs_vm::host::event_line("romacs-world", &json!({"event": "preparing", "message": loading::FIRST_START, "reason": reason}));
        loading::step("world-build", loading::FIRST_START);
    })));
    // The world this launch booted from, which its worker isolates adopt.
    let isolate_world = isolate_world(installed.as_ref().or(world.as_ref()));
    startup::mark_phase(if restored.is_some() { "world-restored" } else { "world-none" });
    Boot { restored, isolate_world, store_problem, writable: world }
}

#[cfg(unix)]
pub(super) fn prune(current: World) {
    std::thread::spawn(move || {
        if let Ok(deleted) = current.prune() && !deleted.is_empty() {
            romacs_vm::host::event_line("romacs-world", &json!({"event": "pruned", "worlds": deleted}));
        }
    });
}

/// Windows: never called, as no world exists ([`World`]).
#[cfg(windows)]
#[expect(clippy::needless_pass_by_value, reason = "matches the Unix prune signature")]
pub(super) fn prune(current: World) {
    match current {}
}

/// Reinitialize the image before touching any Lisp object in it.
pub(super) fn initialize_vm(
    restored: Option<(Box<Vm>, Carry)>,
    isolate_world: Option<(PathBuf, String)>,
    quit: Option<std::sync::Arc<romacs_vm::QuitSignal>>,
    launch: startup::Launch,
) -> Result<(Vm, Option<Carry>), String> {
    let (mut vm, carry) = match restored {
        Some((vm, carry)) => {
            let mut vm = *vm;
            vm.world_reinit();
            // Its build's first Lisp error, first, whatever fails after it.
            if let Err(error) = startup::first_noted_from_world(&mut vm) { eprintln!("romacs: world Lisp errors: {error}"); }
            (vm, Some(carry))
        }
        None => (Vm::new(), None),
    };
    if let Some(quit) = quit { vm.share_quit_signal(quit); }
    startup::mark_phase("vm");
    // How this VM booted, which its worker isolates repeat (lisp/vm/isolate.el).
    match (&carry, isolate_world, launch) {
        (Some(_), Some((store, key)), _) => {
            let compiled = romacs_vm::compiled_lisp::store_dir()
                .map_or("nil".to_owned(), |dir| startup::lisp_string(&dir.display().to_string()));
            vm.eval_source(&format!("(setq isolate-boot 'world isolate-world (cons {} {:?}) isolate-compiled-store {compiled})",
                                    startup::lisp_string(&store.display().to_string()), key))?;
        }
        (_, _, startup::Launch::Loadup | startup::Launch::GnuOnly) => { vm.eval_source("(setq isolate-boot 'source)")?; }
        _ => { vm.eval_source("(setq isolate-boot 'bare)")?; }
    }
    Ok((vm, carry))
}

/// The launch font, from `ROMACS_GUI_FONT` and `ROMACS_GUI_FONT_SIZE`: this
/// process's, as GNU's `--font FAMILY-POINTS` is, so no world holds it and
/// a world serves every launch font.
pub struct LaunchFont {
    pub family: String,
    pub points: u16,
}

/// The default face's font (lisp/session/romacs-startup.el), which a launch
/// font naming only a family or only a size keeps the rest of.
const DEFAULT_FAMILY: &str = "Iosevka";
const DEFAULT_POINTS: u16 = 14;

impl LaunchFont {
    pub fn from_env() -> Result<Option<LaunchFont>, String> {
        Self::from_values(std::env::var("ROMACS_GUI_FONT").ok(), std::env::var("ROMACS_GUI_FONT_SIZE").ok())
    }

    /// The font the session's default face will have: the launch font,
    /// else the default face's own.  A launch font the session refuses
    /// gives the default face's: the session fails on it before its first
    /// frame, and says so over this font.
    pub fn session() -> LaunchFont {
        Self::or_default(Self::from_env().ok().flatten())
    }

    /// FONT, else the default face's font.
    fn or_default(font: Option<LaunchFont>) -> LaunchFont {
        font.unwrap_or_else(|| LaunchFont { family: DEFAULT_FAMILY.into(), points: DEFAULT_POINTS })
    }

    /// The size in pixels, as the VM realizes a face's height: points at
    /// 96 dots an inch.
    fn pixel_size(&self) -> f32 {
        f32::from(self.points) * 96.0 / 72.0
    }

    /// The family and the size in pixels, as the launch screen draws them
    /// (`loading::start`).
    pub fn screen(self) -> (String, f32) {
        let size = self.pixel_size();
        (self.family, size)
    }

    /// The launch font a FAMILY and a SIZE name, either of them alone
    /// keeping the default face's other half; none without either.
    fn from_values(family: Option<String>, size: Option<String>) -> Result<Option<LaunchFont>, String> {
        if family.is_none() && size.is_none() { return Ok(None) }
        let family = family.unwrap_or_else(|| DEFAULT_FAMILY.into());
        if family.chars().any(char::is_control) { return Err("font family contains a control character".into()); }
        let points = size.map_or(Ok(DEFAULT_POINTS), |size| size.parse::<u16>().map_err(|e| e.to_string()))?;
        if !(6..=72).contains(&points) { return Err("font size must be 6..72 points".into()); }
        Ok(Some(LaunchFont { family, points }))
    }

    /// The default face's spec, and the frame's `font-parameter` naming
    /// the font as given, each as Lisp.
    fn parts(&self) -> (String, String) {
        let family = startup::lisp_string(&self.family);
        (format!("((t (:family {family} :height {})))", self.points * 10),
         format!("(modify-frame-parameters nil '((font-parameter . {})))", startup::lisp_string(&format!("{}-{}", self.family, self.points))))
    }

    /// The font declared before GNU's Lisp, whose own `defface` (custom.el)
    /// then leaves the default face's spec alone.
    pub fn declaration(&self) -> String {
        let (spec, frame) = self.parts();
        format!("(progn (defface default '{spec} \"Launch font\") {frame})")
    }

    /// The font set in a restored session, where GNU's Lisp declared the
    /// default face, before the init runs: its spec becomes the launch
    /// font's, as the declaration leaves it, and the face takes the font on
    /// every frame, whatever theme the world enabled.  It is no default for
    /// new frames, which every recomputation of all faces puts over the
    /// user's own font (GNU's `--font` is a frame's, too).
    pub fn restored(&self) -> String {
        let (spec, frame) = self.parts();
        format!("(progn (put 'default 'face-defface-spec '{spec}) \
                 (dolist (frame (frame-list)) (set-face-attribute 'default frame :family {} :height {})) {frame})",
                startup::lisp_string(&self.family), self.points * 10)
    }
}

/// The steps a live `--loadup` launch takes before the chain, which its
/// world holds.
pub const INTERPROGRAM: &str = "(defvar interprogram-cut-function 'romacs-clipboard-select-text) (defvar interprogram-paste-function 'romacs-clipboard-selection-value)";

/// Windows: world images are not available. `romacs_vm::world::store` is
/// Unix (an image is a fixed-address mapping of the heap), so no world exists
/// there: `World` has no value, the store counts as disabled
/// ([`store_disabled`]), a `--loadup` launch boots from source and says why
/// ([`SOURCE_REASON`]), the world options are refused
/// (`services::before_session`), and the default launch never asks.
#[cfg(windows)]
pub enum World {}

#[cfg(windows)]
const UNAVAILABLE: &str = "world images are not available on Windows: Romacs boots from source";

/// Why a live `--loadup` launch whose store is disabled boots from source.
pub const SOURCE_REASON: &str = std::cfg_select! { unix => "ROMACS_WORLD=off", _ => UNAVAILABLE };

/// Whether this process boots without a world: `ROMACS_WORLD=off`, or a
/// platform with none (Windows).
pub fn store_disabled() -> bool {
    std::cfg_select! {
        unix => romacs_vm::world::store::disabled(),
        _ => true,
    }
}

/// Whether this process is a world builder (`romacs_vm::world::store`):
/// never on Windows.
pub fn store_building() -> bool {
    std::cfg_select! {
        unix => romacs_vm::world::store::building(),
        _ => false,
    }
}

/// `--world-reset`: STORE's failed builds forgotten, or with EVERYTHING its
/// worlds removed; what was removed. Refused on Windows, which has none.
pub fn reset_store(store: &Path, everything: bool) -> Result<serde_json::Value, String> {
    std::cfg_select! {
        unix => romacs_vm::world::store::reset(store, everything).map(|removed| json!(removed)).map_err(|e| e.to_string()),
        _ => {
            let _ = (store, everything);
            Err(UNAVAILABLE.into())
        }
    }
}

/// Windows: refused, no world can be opened ([`World`]).
#[cfg(windows)]
pub fn open(_store: PathBuf) -> Result<World, String> {
    Err(UNAVAILABLE.into())
}

/// The world of a live `--loadup` launch in STORE, resolved against this
/// process's directory (`World::new`).
#[cfg(unix)]
pub fn open(store: PathBuf) -> Result<World, String> {
    World::new(store, recipe()?).map_err(|e| e.to_string())
}

/// The recipe of a live `--loadup` launch: the chain over this Lisp tree.
#[cfg(unix)]
fn recipe() -> Result<Vec<String>, String> {
    Ok(recipe_for(&startup::lisp_root(&startup::lisp_dir())?))
}

#[cfg(unix)]
fn recipe_for(dir: &Path) -> Vec<String> {
    vec!["consumer romacs-vm-gui".to_owned(), "launch loadup live".into(),
         format!("lisp {}", dir.display()), startup::lisp_subdirs_recipe(dir)]
}

/// Where a launch keeps its worlds when no --world-store names a place:
/// `$XDG_CACHE_HOME/romacs/worlds`, or `~/.cache/romacs/worlds` (the XDG
/// base directory default), from GET. None without an absolute directory
/// to put it in.
pub fn default_store(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    Some(startup::cache_dir(get)?.join("worlds"))
}

/// Windows: never called, as no world exists ([`World`]).
#[cfg(windows)]
pub fn launch(world: &World, _on_wait: impl FnOnce(&serde_json::Value)) -> Option<(Box<Vm>, Carry)> {
    match *world {}
}

/// This launch with WORLD: the restored VM and its carry, or None to boot
/// from source. A missing or stale world is built first, or the build
/// another launch runs waited for, which costs about what a boot from
/// source does, and the launch then boots from it; `ON_WAIT` runs, with why
/// the world was not usable, before it blocks for that. One whose build
/// could not capture these very inputs, or failed lately
/// (`romacs_vm::world::store`), boots from source. A builder process builds
/// and exits here.
#[cfg(unix)]
pub fn launch(world: &World, on_wait: impl FnOnce(&serde_json::Value)) -> Option<(Box<Vm>, Carry)> {
    match world.launch::<Carry>(|| builder_args(world), true, on_wait) {
        Launch::Restored { vm, carry, manifest } => {
            romacs_vm::host::event_line("romacs-world", &json!({"mode": "restored", "key": manifest["key"], "guard": format!("{:?}", romacs_vm::world::arena::executable_guard())}));
            Some((vm, carry))
        }
        Launch::Build => build_and_exit(world),
        Launch::Chain { reason } => {
            romacs_vm::host::event_line("romacs-world", &json!({"mode": "source", "reason": reason}));
            None
        }
    }
}

/// The installation's store beside this executable (`EXECUTABLE.worlds`),
/// when there is one: an installer fills it with `--world-build`.
pub fn installed_store() -> Option<PathBuf> {
    crate::batch::beside_executable("worlds").filter(|store| store.is_dir())
}

/// Windows: none, as no world exists ([`World`]).
#[cfg(windows)]
pub fn installed() -> Option<(World, Box<Vm>, Carry)> {
    None
}

/// This launch's world from the installation's store ([`installed_store`]),
/// restored read only without asking its records again
/// (`World::restore_read_only`): None, saying why on stderr, when the store
/// has no world for this executable and Lisp tree, and the launch goes on
/// to the user's store. Nothing is built or written there.
#[cfg(unix)]
pub fn installed() -> Option<(World, Box<Vm>, Carry)> {
    let store = installed_store()?;
    match World::restore_read_only::<Carry>(&store, recipe().ok()?) {
        Ok((world, vm, carry)) => {
            romacs_vm::host::event_line("romacs-world", &json!({"mode": "restored", "installed": true, "key": hex(&world.key),
                                                                "guard": format!("{:?}", romacs_vm::world::arena::executable_guard())}));
            Some((world, vm, carry))
        }
        Err(reason) => {
            romacs_vm::host::event_line("romacs-world", &json!({"installed": store, "reason": reason}));
            None
        }
    }
}

/// In a worker isolate: the world of KEY in STORE, restored as its session
/// restored it, when this executable and Lisp tree key it as KEY: a worker
/// exec'd after its executable was replaced by another build's refuses it.
/// From the installation's store ([`installed_store`]) read only, its
/// records not asked again and nothing written there, as a launch reads it
/// ([`installed`]); from any other store checked and used as
/// `World::restore_only` does.
#[cfg(unix)]
pub fn adopt(store: &Path, key: [u8; 32]) -> Result<(Box<Vm>, Carry), String> {
    let installed = installed_store().and_then(|installed| std::fs::canonicalize(installed).ok());
    if installed.is_some() && std::fs::canonicalize(store).ok() == installed {
        let (world, vm, carry) = World::restore_read_only::<Carry>(store, recipe()?).map_err(|reason| reason.to_string())?;
        ours(&world, &key)?;
        return Ok((vm, carry));
    }
    // Keyed read only: a worker makes, changes, locks or writes nothing in a
    // store to learn whether its world is this executable's.
    let world = World::keyed(store, recipe()?).map_err(|e| e.to_string())?;
    ours(&world, &key)?;
    world.restore_only::<Carry>().map_err(|reason| reason.to_string())
}

/// Refused unless WORLD, as this executable and Lisp tree key it, is KEY.
#[cfg(unix)]
fn ours(world: &World, key: &[u8; 32]) -> Result<(), String> {
    if world.key == *key { Ok(()) } else { Err(format!("{} is not the world of this executable and Lisp tree", hex(key))) }
}

/// In a worker isolate: map the live image FILE of its spawner's session
/// (`romacs_vm::world::save`), whose key is KEY. Refused when FILE cannot be
/// opened, is no image of this format or has another key, before anything
/// is mapped: the worker may then adopt its world instead.
#[cfg(unix)]
pub fn map_live(file: &Path, key: &[u8; 32]) -> Result<(), String> {
    let image = romacs_vm::host::open_store_file(file, romacs_vm::host::StoreOpen::Read).map_err(|e| format!("{}: {e}", file.display()))?;
    if romacs_vm::world::arena::image_key(&image).as_ref() != Some(key) {
        return Err(format!("{}: not the image of this world at this generation", file.display()));
    }
    match romacs_vm::world::arena::adopt(&image) {
        romacs_vm::world::arena::Restore::Mapped => Ok(()),
        failed => Err(format!("{}: {failed:?}", file.display())),
    }
}

/// The VM of the live image `map_live` mapped, made from the world WORLD
/// at write GENERATION, restored: refused when it is no image of this build
/// of that world at that generation.
#[cfg(unix)]
pub fn restore_live(world: &[u8; 32], generation: u32) -> Result<Box<Vm>, String> {
    let key = romacs_vm::world::save::live_key(world, generation);
    romacs_vm::world::image::restore::<()>(&key).map(|(vm, ())| Box::new(vm))
}

/// KEY in hexadecimal, as a manifest names it.
#[cfg(unix)]
pub(super) fn hex(key: &[u8; 32]) -> String {
    data_encoding::HEXLOWER.encode(key)
}

/// The world a launch booted from, as its worker isolates adopt it: the
/// store it is in and its key in hexadecimal. None on Windows, which has no
/// world ([`World`]).
pub fn isolate_world(world: Option<&World>) -> Option<(PathBuf, String)> {
    std::cfg_select! {
        unix => world.map(|w| (w.store.clone(), hex(&w.key))),
        _ => world.map(|w| match *w {}),
    }
}

/// Windows: never called, as no world exists ([`World`]).
#[cfg(windows)]
pub fn build_here(world: &World) -> Result<(), String> {
    match *world {}
}

/// This process is a builder: build WORLD and exit.
#[cfg(unix)]
pub fn build_here(world: &World) -> Result<(), String> {
    let Launch::Build = world.launch::<Carry>(Vec::new, false, |_| {}) else { return Err("not a world builder".into()) };
    build_and_exit(world)
}

/// Build WORLD and exit with the outcome.
#[cfg(unix)]
fn build_and_exit(world: &World) -> ! {
    let result = build(world);
    if let Err(error) = &result { eprintln!("romacs-world: build failed: {error}"); }
    std::process::exit(i32::from(result.is_err()))
}

/// What a session says once when its world store cannot be used and it
/// boots from source (`store_note_form`), on this system.
pub fn store_warning_form(reason: &str) -> String {
    store_note_form(reason, romacs_vm::host::world_images_possible())
}

/// The form that says why a session booted from source. Where IMAGES are
/// possible, a warning: REASON names the path and what is wrong. The
/// store's checks keep a directory another local user owns, or could swap,
/// from handing this session an image of theirs, which runs as code.
/// Without them booting from source is the only start, as with
/// `ROMACS_WORLD=off`, and a line in *Messages* says so, unshown.
fn store_note_form(reason: &str, images: bool) -> String {
    if !images {
        return "(let ((inhibit-message t)) (message \"Romacs started from source: this system has no world images yet\"))".to_owned();
    }
    let message = format!(
        "Romacs started from source, without its saved world, because {reason}. \
         A world store holds images this session runs as code, so Romacs uses one only where no one else \
         can change it or the directories above it. To fix it, correct the ownership or permissions named \
         above, or give the store a directory of your own with --world-store DIR or XDG_CACHE_HOME.");
    format!("(display-warning 'romacs-world {} :warning)", startup::lisp_string(&message))
}

/// Windows: refused, as no world exists ([`World`]).
#[cfg(windows)]
pub fn census(_store: &Path) -> Result<serde_json::Value, String> {
    Err(UNAVAILABLE.into())
}

/// `--world-census`: the census (`romacs_vm::world::image::census`) of the
/// base world in STORE of a live `--loadup` launch, restored read only as
/// it was published, before anything of this process runs in it. Nothing
/// is written to the store.
#[cfg(unix)]
pub fn census(store: &Path) -> Result<serde_json::Value, String> {
    let (_, vm, carry) = World::restore_read_only::<Carry>(store, recipe()?).map_err(|reason| reason.to_string())?;
    let census = romacs_vm::world::image::census(&vm, &carry);
    // The process exits next: the image need not be taken apart.
    std::mem::forget((vm, carry));
    Ok(census)
}

/// Windows: never called, as no world exists ([`World`]).
#[cfg(windows)]
pub fn prepare(world: &World) -> Result<(), String> {
    match *world {}
}

/// WORLD made usable for this launch's recipe, with no window: built here,
/// or waited for, when it is missing or stale (`World::prepare`). Says on
/// stderr why it builds, and how it ended with the key and the recipe, as
/// a launch says how it booted.
#[cfg(unix)]
pub fn prepare(world: &World) -> Result<(), String> {
    let building = |reason: &serde_json::Value| romacs_vm::host::event_line("romacs-world", &json!({"event": "world-build", "reason": reason}));
    match world.prepare(|| builder_args(world), building) {
        Ok(manifest) => {
            // Romacs's Lisp that failed in the world's build (`lisp_errors`,
            // each with its file and line), which an installer refuses.
            romacs_vm::host::event_line("romacs-world", &json!({"mode": "prepared", "key": manifest["key"], "recipe": world.recipe,
                                                               "lisp_errors": manifest["events"]["lisp_errors"]}));
            Ok(())
        }
        Err(reason) => Err(format!("world not prepared: {reason}")),
    }
}

/// A builder's arguments for WORLD's launch: the store absolute, since the
/// builder runs in the store's pinned directory. Nothing of this launch
/// reaches it.
#[cfg(unix)]
fn builder_args(world: &World) -> Vec<std::ffi::OsString> {
    vec!["--loadup".into(), "--world-store".into(), world.store.clone().into()]
}

/// The builder: the launch's steps up to the world's end, headless, on the
/// evaluator's stack, then publish.
#[cfg(unix)]
fn build(world: &World) -> Result<(), String> {
    let world = world.clone();
    crate::spawn_evaluator(move || -> Result<(), String> {
        let dir = startup::lisp_root(&startup::lisp_dir())?;
        world.begin_build().map_err(|e| e.to_string())?;
        // GNU's dump point: the chain leaves its startup steps to each
        // restored process (`romacs-world-restart`).
        romacs_vm::host::end_at_dump_point();
        let len = world.build(|| build_world(&dir))?;
        romacs_vm::host::event_line("romacs-world", &json!({"event": "world-build", "ok": true, "image_bytes": len}));
        Ok(())
    })?.join().map_err(|_| "world builder panicked".to_owned())?
}

/// The build's steps once it records: up to the chain's end, with no font
/// and on GNU batch's initial frame, as the batch world's chain; each
/// restored launch sets its own frame's geometry. The world's VM, its carry
/// and its events, for `World::build` to publish.
#[cfg(unix)]
fn build_world(dir: &std::path::Path) -> Result<(Vm, Carry, serde_json::Value), String> {
    let mut vm = Vm::new();
    vm.world_begin();
    // A live launch attaches its terminal service here; the world keeps
    // what that declares, and the restored launch attaches the service.
    vm.declare_terminal_errors()?;
    vm.set_echo_area_host(true);
    vm.set_frame_geometry(80, 25, 1, 1)?;
    vm.eval_source(INTERPROGRAM)?;
    // A world holds no launch font (`LaunchFont`).
    let loadup = startup::initialize_chain(&mut vm, startup::Launch::Loadup, None, dir)?;
    startup::install_session_definitions(&mut vm, startup::Launch::Loadup, dir)?;
    // Romacs's Lisp that failed in the build, for the manifest: each session
    // restored from the world shows the same errors itself.
    let events = json!({"lisp_errors": startup::noted_lisp_errors(&mut vm)?});
    Ok((vm, Carry { loadup }, events))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Either half of a launch font alone keeps the default face's other.
    #[test]
    fn a_launch_font_naming_one_half_keeps_the_default_other() {
        let font = |family: Option<&str>, size: Option<&str>| {
            LaunchFont::from_values(family.map(str::to_owned), size.map(str::to_owned))
                .map(|font| font.map(|font| (font.family, font.points)))
        };
        assert_eq!(font(None, None), Ok(None));
        assert_eq!(font(None, Some("18")), Ok(Some(("Iosevka".to_owned(), 18))));
        assert_eq!(font(Some("Monospace"), None), Ok(Some(("Monospace".to_owned(), 14))));
        assert_eq!(font(Some("Monospace"), Some("15")), Ok(Some(("Monospace".to_owned(), 15))));
        assert!(font(None, Some("90")).is_err());
    }

    /// Without a launch font, the launch screen's font is the one the
    /// session's default face realizes (lisp/session/romacs-startup.el).
    #[test]
    fn without_a_launch_font_the_screen_has_the_session_default_faces_font() {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        startup::initialize(&mut vm).unwrap();
        let face = vm.display_default_face().unwrap();
        let font = LaunchFont::or_default(None);
        assert_eq!(font.family, face.family);
        assert!((font.pixel_size() - face.pixel_size).abs() < 0.01, "{} px, the session's {face:?}", font.pixel_size());
    }

    #[test]
    fn an_unusable_store_says_why_and_how_to_fix_it() {
        let form = store_note_form("/tmp/x is writable by others and not sticky", true);
        assert!(form.starts_with("(display-warning 'romacs-world \"Romacs started from source"), "{form}");
        assert!(form.contains("because /tmp/x is writable by others and not sticky.") && form.contains("--world-store DIR"), "{form}");
        // A reason's quotes and backslashes stay inside the one string.
        assert!(store_note_form(r#"/a "b" \c"#, true).contains(r#"/a \"b\" \\c"#));
    }

    #[test]
    fn without_world_images_a_source_start_is_a_quiet_line_in_messages() {
        let form = store_note_form("world images are not available on this system", false);
        assert!(form.starts_with("(let ((inhibit-message t)) (message ") && !form.contains("display-warning"), "{form}");
    }

    #[test]
    fn a_launch_keeps_its_worlds_in_the_users_cache_by_default() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |name: &str| {
            pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| std::ffi::OsString::from(v))
        };
        assert_eq!(default_store(env(&[("XDG_CACHE_HOME", "/c"), ("HOME", "/h")])), Some(PathBuf::from("/c/romacs/worlds")));
        assert_eq!(default_store(env(&[("HOME", "/h")])), Some(PathBuf::from("/h/.cache/romacs/worlds")));
        // A relative XDG_CACHE_HOME is invalid and ignored (XDG base directories).
        assert_eq!(default_store(env(&[("XDG_CACHE_HOME", "c"), ("HOME", "/h")])), Some(PathBuf::from("/h/.cache/romacs/worlds")));
        assert_eq!(default_store(env(&[])), None);
    }

    // A world key needs world images, which macOS lacks (`host::open_own_executable`).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_builder_gets_the_recipe_and_an_absolute_store_whatever_the_launch_was_given() {
        let scratch = std::env::temp_dir().join(format!("romacs-gui-world-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        // A relative name of the scratch store, from this process's
        // directory, without changing that directory under other tests.
        let cwd = std::env::current_dir().unwrap();
        let mut relative: PathBuf = cwd.components().skip(1).map(|_| "..").collect();
        relative.push(scratch.join("store").strip_prefix("/").unwrap());
        assert!(relative.is_relative());
        let world = open(relative).unwrap();
        assert!(world.store.is_absolute(), "{}", world.store.display());
        assert_eq!(std::fs::canonicalize(&world.store).unwrap(), std::fs::canonicalize(scratch.join("store")).unwrap());
        let args = builder_args(&world);
        let store = world.store.clone().into_os_string();
        assert_eq!(args, ["--loadup", "--world-store", store.to_str().unwrap()]
            .map(std::ffi::OsString::from));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    // A world key needs world images, which macOS lacks (`host::open_own_executable`).
    #[cfg(target_os = "linux")]
    #[test]
    fn deleting_or_restoring_a_lisp_subdir_changes_the_world_key() {
        let scratch = std::env::temp_dir().join(format!("romacs-world-subdirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let store = scratch.join("store");
        let lisp = scratch.join("lisp");
        std::fs::create_dir_all(lisp.join("a/sub")).unwrap();
        std::fs::create_dir_all(lisp.join("obsolete")).unwrap();
        // A runtime tree whose layout puts a/sub on the load path.
        std::fs::write(lisp.join("bundled.json"), r#"{"directories": ["a", "a/sub"], "packages": "packages", "off_path": []}"#).unwrap();

        let gui_all = World::new(store.clone(), recipe_for(&lisp)).unwrap().key;
        let batch_all = World::new(store.clone(), crate::batch::recipe(&lisp)).unwrap().key;

        std::fs::remove_dir_all(lisp.join("obsolete")).unwrap();
        let gui_no_obs = World::new(store.clone(), recipe_for(&lisp)).unwrap().key;
        let batch_no_obs = World::new(store.clone(), crate::batch::recipe(&lisp)).unwrap().key;
        assert_ne!(gui_no_obs, gui_all, "deleting DIR must invalidate GUI world key");
        assert_ne!(batch_no_obs, batch_all, "deleting DIR must invalidate batch world key");

        std::fs::remove_dir_all(lisp.join("a/sub")).unwrap();
        let gui_no_nested = World::new(store.clone(), recipe_for(&lisp)).unwrap().key;
        assert_ne!(gui_no_nested, gui_no_obs, "deleting a nested subdir must invalidate world key");

        std::fs::create_dir_all(lisp.join("a/sub")).unwrap();
        std::fs::create_dir_all(lisp.join("obsolete")).unwrap();
        let gui_restored = World::new(store.clone(), recipe_for(&lisp)).unwrap().key;
        let batch_restored = World::new(store.clone(), crate::batch::recipe(&lisp)).unwrap().key;
        assert_eq!(gui_restored, gui_all, "restoring subdirs must restore GUI world key");
        assert_eq!(batch_restored, batch_all, "restoring subdirs must restore batch world key");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// Restored GUI startup skips `romacs-batch-startup` in
    /// `romacs-world-restart` when a display host is attached, so
    /// `romacs-gui-startup` itself must finish
    /// `custom-delayed-init-variables` (`t`): a late `defcustom` with
    /// `:initialize #'custom-initialize-delay` (such as in user init) then
    /// binds and runs its `:set` immediately instead of staying void.
    #[test]
    fn restored_gui_startup_finishes_delayed_custom_init() {
        std::thread::Builder::new().stack_size(64 << 20).spawn(|| {
            let (mut vm, loadup) = crate::test_world::chain(crate::test_world::Boot::LOADUP);
            vm.set_display_host(Some(Box::new(crate::fonts::Display::new().unwrap())));
            vm.eval_source(r#"(setq romacs-pgtk--display-class "GdkWaylandDisplay")"#).unwrap();
            assert_ne!(vm.eval_source("(pgtk-backend-display-class)").unwrap(), romacs_vm::Fixed::NIL);
            // Simulate a freshly restored dump-point world: `custom-delayed-init-variables`
            // is still the pending list and `romacs-startup-function` is batch's.
            vm.eval_source("(setq custom-delayed-init-variables romacs-loadup-delayed-init-variables \
                                  romacs-startup-function #'romacs-batch-startup)").unwrap();
            vm.eval_source("(romacs-world-restart)").unwrap();
            // `romacs-world-restart` skipped `romacs-batch-startup` on the attached GUI display.
            assert_ne!(vm.eval_source("(listp custom-delayed-init-variables)").unwrap(), romacs_vm::Fixed::NIL);
            startup::resume_loadup(&mut vm, startup::Launch::Loadup, loadup).unwrap();
            let state = vm.eval_source(
                "(progn
                   (defvar romacs-test-late-set nil)
                   (defcustom romacs-test-late-delayed 'late-ok
                     \"Late delayed custom.\"
                     :type 'symbol
                     :initialize #'custom-initialize-delay
                     :set (lambda (sym val) (setq romacs-test-late-set t) (set-default sym val)))
                   (list custom-delayed-init-variables
                         (boundp 'romacs-test-late-delayed)
                         (and (boundp 'romacs-test-late-delayed) romacs-test-late-delayed)
                         romacs-test-late-set))",
            ).unwrap().display().unwrap();
            assert_eq!(state, "(t t late-ok t)");
        }).unwrap().join().unwrap();
    }
}
