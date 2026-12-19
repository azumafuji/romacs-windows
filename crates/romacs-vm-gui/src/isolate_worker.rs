//! `--isolate FD`: this binary as a worker isolate (`romacs_vm::isolate`,
//! lisp/vm/isolate.el). The worker boots as its spawner did: `--world
//! STORE KEY` adopts that exact world and refuses any other; with
//! `--live-image FILE GENERATION` too, the live image of its spawner's
//! session made from that world at that write generation
//! (lisp/vm/live-image.el), or the world when that image cannot be had;
//! `--source` runs the GNU loadup chain from source, `--bare` is a VM with
//! `*scratch*` current and the Lisp prelude alone (`Vm::bare_worker`);
//! `--compiled-store DIR` loads compiled Lisp from the store its spawner
//! loads from. It then serves the spawner on descriptor FD until the
//! spawner's bye, its death, or SIGTERM.
#![cfg(unix)] // Over a descriptor and exec: not on Windows yet (services.rs).
use romacs_vm::Vm;
use std::path::PathBuf;

enum Boot { World(PathBuf, [u8; 32]), Live { image: PathBuf, generation: u32, store: PathBuf, key: [u8; 32] }, Source, Bare }

/// HEX, 64 hexadecimal digits, as a key.
fn key(hex: &str) -> Result<[u8; 32], String> {
    let mut key = [0u8; 32];
    if hex.len() != 64 { return Err("world key must be 64 hexadecimal digits".into()); }
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
    }
    Ok(key)
}

struct Start { fd: i32, parent: Option<i32>, boot: Boot, compiled: Option<PathBuf> }

fn parse(args: Vec<String>) -> Result<Start, String> {
    let mut args = args.into_iter();
    let (mut fd, mut parent, mut boot, mut compiled, mut live) = (None, None, None, None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--isolate" => fd = Some(args.next().ok_or("missing descriptor")?.parse::<i32>().map_err(|e| e.to_string())?),
            "--parent" => parent = Some(args.next().ok_or("missing parent pid")?.parse::<i32>().map_err(|e| e.to_string())?),
            "--world" => {
                let store = PathBuf::from(args.next().ok_or("missing world store")?);
                boot = Some(Boot::World(store, key(&args.next().ok_or("missing world key")?)?));
            }
            "--live-image" => {
                let file = PathBuf::from(args.next().ok_or("missing live image")?);
                let generation = args.next().ok_or("missing generation")?.parse::<u32>().map_err(|e| e.to_string())?;
                live = Some((file, generation));
            }
            "--compiled-store" => compiled = Some(PathBuf::from(args.next().ok_or("missing compiled store")?)),
            "--source" => boot = Some(Boot::Source),
            "--bare" => boot = Some(Boot::Bare),
            other => return Err(format!("unsupported worker argument {other}")),
        }
    }
    let fd = fd.ok_or("--isolate FD required")?;
    let boot = match (boot.ok_or("a boot is required: --world, --source or --bare")?, live) {
        (Boot::World(store, key), Some((image, generation))) => Boot::Live { image, generation, store, key },
        (_, Some(_)) => return Err("--live-image needs the --world it was made from".into()),
        (boot, None) => boot,
    };
    Ok(Start { fd, parent, boot, compiled })
}

/// Run as a worker with ARGS (after `--isolate`, which the caller saw).
/// On the main thread, before the evaluator exists, so it inherits them:
/// the process's name (`romacs-worker`, for `ps`, `pgrep` and any CPU
/// policy that pins processes by name), the worker priority, and, for a
/// world boot, the compiled Lisp its spawner loads.
pub fn run(args: Vec<String>) -> Result<(), String> {
    let Start { fd, parent, boot, compiled } = parse(args)?;
    let socket = romacs_vm::isolate_worker_socket(fd, parent)?;
    let _ = romacs_vm::host::set_thread_name("romacs-worker");
    romacs_vm::host::lower_priority(romacs_vm::host::Priority::Worker);
    if let (Boot::World(..) | Boot::Live { .. }, Some(store)) = (&boot, compiled) {
        super::batch::configure_worker_compiled_lisp(store);
    }
    super::spawn_evaluator(move || -> Result<(), String> {
        let (mut vm, name, socket) = boot_vm(boot, socket)?;
        super::batch::attach_cells(&mut vm);
        // A worker of a live image boots its own workers as its session did.
        vm.eval_source(&format!("(setq isolate-boot '{})", if name == "live" { "world" } else { name }))?;
        vm.serve_isolate(socket, name)?;
        vm.shutdown_background_processes()
    })?.join().map_err(|_| "isolate worker panicked".to_owned())?
}

/// The VM BOOT says, with the boot's name and SOCKET back; a world or live
/// image that cannot be had is refused to the spawner on SOCKET, which
/// settles this worker's jobs with it and boots no more from it.
fn boot_vm(boot: Boot, socket: std::os::fd::OwnedFd) -> Result<(Vm, &'static str, std::os::fd::OwnedFd), String> {
    match boot {
        Boot::Bare => Ok((Vm::bare_worker()?, "bare", socket)),
        Boot::Source => {
            let mut vm = Vm::new();
            vm.set_frame_geometry(80, 25, 1, 1)?;
            super::startup::drive_loadup(&mut vm, &super::startup::lisp_dir())?;
            Ok((vm, "source", socket))
        }
        Boot::World(store, key) => match super::world::adopt(&store, key) {
            Ok((vm, _carry)) => Ok((world_ready(*vm)?, "world", socket)),
            Err(reason) => refused(socket, format!("isolate world unavailable: {reason}")),
        },
        Boot::Live { image, generation, store, key } => match super::world::map_live(&image, &romacs_vm::world::save::live_key(&key, generation)) {
            Ok(()) => match super::world::restore_live(&key, generation) {
                Ok(vm) => Ok((live_ready(*vm)?, "live", socket)),
                // Mapped, the image is this process's: it cannot adopt its
                // world now. The refusal names the image, which its spawner
                // starts no more workers from; its world stays.
                Err(reason) => refused(socket, format!("isolate live image unavailable: {reason}")),
            },
            // Nothing mapped yet (the image gone or another, say): its world serves.
            Err(reason) => {
                romacs_vm::host::event_line("romacs-worker", &serde_json::json!({"event": "live-image-unavailable", "reason": reason, "boot": "world"}));
                boot_vm(Boot::World(store, key), socket)
            }
        },
    }
}

/// REASON said to the spawner on SOCKET, and returned.
fn refused<T>(socket: std::os::fd::OwnedFd, reason: String) -> Result<T, String> {
    romacs_vm::isolate_refuse(socket, &reason)?;
    Err(reason)
}

/// VM, adopted from a world, made a worker: the errors its world's build
/// noted said, as a source worker says its own, its restart run, and batch.
fn world_ready(mut vm: Vm) -> Result<Vm, String> {
    vm.world_reinit();
    super::startup::say_noted_lisp_errors(&mut vm)?;
    vm.eval_source("(romacs-world-restart)")?;
    // A worker is batch, whatever its world.
    vm.eval_source("(setq noninteractive t)")?;
    Ok(vm)
}

/// VM, adopted from a live image, made a worker: the session's own state,
/// buffers' directories and the environment lists, is kept, and startup is
/// not run again (the session ran it); what the session's process held is
/// dropped (`romacs--live-image-adopted`).
fn live_ready(mut vm: Vm) -> Result<Vm, String> {
    vm.live_reinit();
    vm.eval_source("(romacs--live-image-adopted)")?;
    vm.eval_source("(setq noninteractive t)")?;
    Ok(vm)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    /// A bare worker has `*scratch*` current before its prelude or any job
    /// runs Lisp, as GNU's `init_buffer_once` leaves a session (romacs#314).
    #[test]
    fn a_bare_boot_makes_scratch_current_before_lisp() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let (mut vm, name, _socket) = boot_vm(Boot::Bare, socket.into()).unwrap();
        assert_eq!(name, "bare");
        let buffers = vm.eval_source("(list (mapcar #'buffer-name (buffer-list)) (buffer-name (make-indirect-buffer \"*scratch*\" \"ind\")))").unwrap();
        assert_eq!(buffers.display().unwrap(), r#"(("*scratch*") "ind")"#);
    }

    #[test]
    fn a_world_worker_is_given_its_spawners_compiled_store() {
        let key = "ab".repeat(32);
        let start = parse(args(&["--isolate", "0", "--parent", "7", "--world", "/w", &key, "--compiled-store", "/s"])).unwrap();
        assert!(matches!(start.boot, Boot::World(ref store, k) if store == std::path::Path::new("/w") && k == [0xab; 32]));
        assert_eq!(start.compiled.as_deref(), Some(std::path::Path::new("/s")));
        assert_eq!((start.fd, start.parent), (0, Some(7)));
        let start = parse(args(&["--isolate", "0", "--world", "/w", &key])).unwrap();
        assert!(start.compiled.is_none());
        // A live image's worker is given the world it falls back to.
        let start = parse(args(&["--isolate", "0", "--live-image", "/i", "3", "--world", "/w", &key])).unwrap();
        assert!(matches!(start.boot, Boot::Live { ref image, generation: 3, ref store, key: k }
                         if image == std::path::Path::new("/i") && store == std::path::Path::new("/w") && k == [0xab; 32]));
        assert!(parse(args(&["--isolate", "0", "--live-image", "/i", "3", "--source"])).is_err());
        assert!(parse(args(&["--isolate", "0", "--bare", "--compiled-store"])).is_err());
    }
}
