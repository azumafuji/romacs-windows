//! The host boundary: the VM's and its embedders' host queries and effects
//! (files, processes, sockets) go through this module, so a world builder can
//! record and classify each one. `tests/host_boundary_lint.rs` keeps other
//! sources from calling the host APIs it names directly and checks the
//! `// HOST(CLASS): reason` classification of every function exported by this
//! module and its submodules under `host/`.
//!
//! No read descriptor leaves this module (`Input`). Output files, pipes,
//! ptys, sockets and children are made only here, so a note at these entry
//! points also covers the descriptor calls made on them elsewhere.
//!
//! In `Mode::Off`, the default, each function is a direct passthrough: it
//! returns exactly what the host call returns. In `Mode::Build` each query is
//! also recorded with its site and classified (`class`): a keyed (K) fact is
//! recorded in full, a per-process (P) fact read outside startup is not
//! captured, and an effect (F) is not performed in a build: it fails there with
//! `EPERM`. What a build cannot capture is noted, not raised: the trace names
//! every one, and a builder declines to publish a world that has any.
use std::io;
use std::path::Path;

mod blocking;
pub mod call_deadline;
mod clock;
mod env;
mod error;
pub(crate) mod file_names;
mod fs;
mod identity;
mod inspect;
mod isolate;
mod process;
#[cfg(target_os = "macos")]
mod proc_table;
#[cfg(windows)]
mod proc_table_windows;
#[cfg(target_os = "macos")]
mod darwin;
mod notify;
#[cfg(unix)]
mod platform;
mod quit_wake;
mod record;
pub(crate) mod runtime_epoch;
mod socket;
mod store;
#[cfg(unix)]
mod sys;
#[cfg(windows)]
#[path = "host/sys_windows.rs"]
mod sys;
// An editor's file lock on Windows: its owner's liveness, the lock held by handle.
#[cfg(windows)]
#[path = "host/liveness_windows.rs"]
mod liveness;
// Time zones on Windows: ICU's past, Windows's own rules after it.
#[cfg(windows)]
#[path = "host/zone_windows.rs"]
mod zone;
// Processes on Windows: the wait registry, pipes, jobs and `CreateProcessW`.
#[cfg(windows)]
pub(crate) mod proc_windows;

pub use sys::Passwd;

pub use blocking::{Blocking, Since, Tally, blocked, blocking, blocking_now, set_span, take_blocked_by};
#[cfg(test)]
pub(crate) use blocking::tests::as_evaluator;

pub use clock::{
    boot_clock, clock, clock_ticks_per_second, collection_clock, collection_time, cpu_sampler, instruction_count, load_average, memory_info,
    monotonic, page_size, random_seed, run_time, stat_clock, thread_cpu_time, thread_major_faults, thread_run_delay, zone_file,
};
pub(crate) use clock::{note_collection_time, thread_instructions};
// A mark twin's own.
#[cfg(unix)]
pub(crate) use clock::live_run_time;

pub use env::{
    BUILD_TREES, EnvList, LAUNCH_MARKERS, RUNTIME_RECORD, SOURCE_LINK, env_snapshot, getenv, has_marker, inherited_env, lisp_env,
    one_test_process, own_arguments, per_process_env, runtime_lisp, runtime_root, source_directory, take_marker,
};
pub(crate) use env::RUNTIME_EPOCH;

pub use error::{c_error, c_number, error_text, words};

pub use fs::{
    DirEntry, FsUsage, Ids, Input, OpenOptions, Probe, ReadDir, absolute, access, canonicalize, chmod, clone_file, close_file, create_dir,
    create_dir_all, entry_type, fchown, file_metadata, hard_link, metadata, names_working_directory, open_input, open_output, private_file, probe,
    read_dir, read_file, read_link, read_to_string, remove_dir, remove_file, rename, rename_noreplace, set_times, statvfs, symlink,
    symlink_metadata, sync_all, sync_dir, temp_file, truncate, write,
};
pub use fs::{Failed, Found, Left, Recovery, file_mode, recovery, replace_file};
#[cfg(target_os = "linux")]
pub use fs::{directory_flags, filesystem_type};
#[cfg(unix)]
pub use fs::{open_child_input, posix_acl, random_source, set_posix_acl};
#[cfg(target_os = "macos")]
pub use fs::case_sensitive;
#[cfg(windows)]
pub use fs::{NO_FOLLOW, access_rules, case_sensitive, copy_streams, replace_file_by, set_access_rules, set_umask, streams_fit, umask};

#[cfg(unix)]
pub use identity::{egid, euid, gid, uid};
#[cfg(windows)]
pub use identity::{
    Account, Facts, FileId, FileKind, HeldDir, Sid, facts, file_id, hold_private_dir, me, name_of, own_account, owner, private, runs_by_name,
    same_file,
};

#[cfg(windows)]
pub use clock::{RandomSource, random_source};

#[cfg(windows)]
pub use liveness::{HeldLock, Liveness, LockText, hold_lock, lock_gone, lock_made_at, machine_name, make_lock, process_state, read_lock};
#[cfg(windows)]
pub use zone::{ZoneAt, ZoneTable, named_zone, system_zone};

pub use notify::{inotify_add_watch, inotify_init, inotify_possible, inotify_read, inotify_rm_watch};

pub(crate) use inspect::is_watched_evaluator;
pub use inspect::{
    InspectAnswer, inspect_answer_since, inspect_enabled, inspect_generation, inspect_listen, inspect_pending, inspect_publish, inspect_raise,
    inspect_stop, inspect_watch, note_ongoing_stall, note_stall, on_stall_take, stall_sample_cpu, stall_sample_state, stall_sample_unwatch,
    stall_sample_watch, take_stalls,
};
#[cfg(test)]
pub use inspect::{inspect_answer, inspect_enable, inspect_request, inspect_target};

#[cfg(any(test, feature = "test-hooks"))]
pub use isolate::test_block;
pub use isolate::{
    USER_SIGNAL_NAMES, await_gate, clear_user_signal_arrival, drain_isolate_wake, exit_at_once,
    fork_isolate, forked_child, forked_child_reset, interrupt_pending, isolate_wake_fd, limit_termination, open_gate, other_threads,
    process_pss, recv_packet, safepoint_pending, send_packet, set_nonblocking,
    socketpair, spawn_isolate, take_interrupt, take_terminate_quit, take_user_signal, take_user_signals, terminate_pending, thread_affinity,
    thread_id, user_signal_waiting, workers_possible,
};
// The signals a worker and a session take, and a mark twin's fork.
#[cfg(unix)]
pub(crate) use isolate::fork_threaded;
#[cfg(unix)]
pub use isolate::{catch_isolate_signals, catch_user_signals, parent_pid, pidfd_send_signal, set_parent_death_signal};

pub use quit_wake::{QuitWake, forget_quit_wake, made_quit_wake, quit_wake};

pub use process::{
    Priority, Processors, account_names, child, close_standard_stream, command,
    command_line_max, current_dir, current_exe, daemon, die_with_parent,
    event_line, eventfd, foreign, group_by_gid, group_by_name,
    lower_priority, messages_to_stderr, os_release, pid, pidfd_open, pipe, processors,
    set_daemon, set_messages_to_stderr, set_process_name, signal_text, sqlite_open, system_name,
    termination_signal, user_by_name, user_by_uid, with_signals_blocked,
};
// What makes and signals processes, terminals and sockets, and a session's
// keeper (`crate::keeper`): Windows has none of it yet.
#[cfg(unix)]
pub use process::{
    allocate_pty, catch_termination_signals, kill, open_tty, set_thread_name, set_umask, spawn_child, umask,
};
pub(crate) use socket::LOCAL_SOCKET_PATH_MAX;
pub use socket::{Family, connect, connect_local, connect_local_nonblocking, connect_nonblocking, listen, listen_local, lookup_addresses, resolve};
#[cfg(unix)]
pub use socket::{
    accept, keeper_attach, keeper_exec, keeper_heal, keeper_reconnect,
};
#[cfg(windows)]
pub(crate) use socket::accept;

#[cfg(target_os = "macos")]
pub use proc_table::{ProcessRecord, Task, Usage, process_ids, process_record, process_state};
#[cfg(windows)]
pub use proc_table_windows::{WindowsProcessRecord, process_ids, process_record};

pub use record::{
    Fact, FactClass, Mode, P_ENV, Pinned, Site, SiteGuard, begin_recipe, class, encoded, end_at_dump_point, enter_build, enter_record, form_site,
    keyed, leave_build, leave_record, mode, replay, same_fact, unrecorded,
};
pub(crate) use record::{
    at_baked_host, dumping, enter_site, in_recipe, in_startup, note_uncaptured, record, reseed_output, reseed_reads, startups, switch_startup,
};

pub use store::{
    Flock, StoreOpen, agent_log_gate, close_on_exec, lock, open_own_executable, open_store_dir, open_store_file, open_world_file,
    read_sealed, read_store_file, sealed_memfd, world_images_possible, write_store_file,
};
#[cfg(unix)]
pub use store::{make_store_private, open_store_file_at, store_dir_is_empty};

/// rustix's error, as std's.
#[cfg(unix)]
fn os(error: rustix::io::Errno) -> io::Error {
    error.into()
}

/// The refusal of WHAT, as "Processes are", that Windows has no side for yet.
// HOST(pure): makes an error in memory
#[cfg(windows)]
pub(crate) fn unavailable(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, format!("{what} not available on Windows yet"))
}

/// The path Lisp's file name NAME, its bytes, names: those bytes.
///
/// # Errors
/// None on Unix.
// HOST(pure): makes a path in memory
#[cfg(unix)]
#[expect(clippy::unnecessary_wraps, reason = "Windows refuses some names")]
pub(crate) fn file_path(name: Vec<u8>) -> io::Result<std::path::PathBuf> {
    Ok(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(name).into())
}

/// The path Lisp's file name NAME, its bytes, names: WTF-8 bytes, read by
/// `file_names::to_windows`, an absolute name given as `\\?\` and its own
/// form, which Windows takes as written.
///
/// # Errors
/// `InvalidInput` when NAME names no file Windows can be given, saying why:
/// never another file's name in its place.
// HOST(pure): makes a path in memory
#[cfg(windows)]
#[expect(clippy::needless_pass_by_value, reason = "matches the Unix file_path signature, which takes ownership of the bytes")]
pub(crate) fn file_path(name: Vec<u8>) -> io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    crate::host::file_names::to_windows(&name)
        .map(|units| std::ffi::OsString::from_wide(&units).into())
        .map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why.to_string()))
}

/// The bytes of Lisp's file name for the host path PATH, which
/// `file_path` gives back: on Unix its bytes.
// HOST(pure): reads a path in memory
#[cfg(unix)]
pub(crate) fn lisp_name(path: &std::ffi::OsStr) -> Vec<u8> {
    std::os::unix::ffi::OsStrExt::as_bytes(path).to_vec()
}

/// The bytes of Lisp's file name for the host path PATH, which
/// `file_path` gives back: its units in WTF-8, `/` for `\`, without the
/// `\\?\` of a drive's or a share's path (`file_names::from_windows`).
// HOST(pure): reads a path in memory
#[cfg(windows)]
pub(crate) fn lisp_name(path: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    crate::host::file_names::from_windows(&path.encode_wide().collect::<Vec<_>>())
}

/// The bytes of the host string TEXT, an environment variable's name or
/// value: on Unix its bytes, on Windows its UTF-16 units in WTF-8 (never
/// Rust's own inner form, which is not promised).
// HOST(pure): reads a string in memory
#[cfg(unix)]
pub(crate) fn os_bytes(text: &std::ffi::OsStr) -> Vec<u8> {
    std::os::unix::ffi::OsStrExt::as_bytes(text).to_vec()
}

/// The bytes of the host string TEXT, an environment variable's name or
/// value: on Unix its bytes, on Windows its UTF-16 units in WTF-8 (never
/// Rust's own inner form, which is not promised).
// HOST(pure): reads a string in memory
#[cfg(windows)]
pub(crate) fn os_bytes(text: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    crate::host::file_names::wtf8(&text.encode_wide().collect::<Vec<_>>())
}

/// The host string whose bytes BYTES are (`os_bytes`): on Unix those
/// bytes; on Windows the units their WTF-8 spells, or None when they are
/// no WTF-8, so none of the system's strings.
// HOST(pure): makes a string in memory
#[cfg(unix)]
#[expect(clippy::unnecessary_wraps, reason = "Windows refuses some bytes")]
pub(crate) fn os_string(bytes: &[u8]) -> Option<std::ffi::OsString> {
    Some(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes.to_vec()))
}

/// The host string whose bytes BYTES are (`os_bytes`): on Unix those
/// bytes; on Windows the units their WTF-8 spells, or None when they are
/// no WTF-8, so none of the system's strings.
// HOST(pure): makes a string in memory
#[cfg(windows)]
pub(crate) fn os_string(bytes: &[u8]) -> Option<std::ffi::OsString> {
    use std::os::windows::ffi::OsStringExt;
    crate::host::file_names::units(bytes).map(|units| std::ffi::OsString::from_wide(&units))
}

/// The open flag that keeps `open_input` from waiting on a FIFO with no
/// writer: `O_NONBLOCK` on Unix. Windows has no FIFO an open waits on.
#[cfg(unix)]
pub(crate) const NO_WAIT: i32 = libc::O_NONBLOCK;
/// The open flag that keeps `open_input` from waiting on a FIFO with no
/// writer: `O_NONBLOCK` on Unix. Windows has no FIFO an open waits on.
#[cfg(windows)]
pub(crate) const NO_WAIT: i32 = 0;

/// `access`' modes, as POSIX numbers them on every system: whether the
/// file is there; may be read; written; run, or a directory passed.
pub(crate) const F_OK: i32 = 0;
pub(crate) const R_OK: i32 = 4;
pub(crate) const W_OK: i32 = 2;
pub(crate) const X_OK: i32 = 1;

/// Which file PATH names, links followed: its device and inode on Unix.
///
/// # Errors
/// The stat's.
// HOST(pure): a stat
#[cfg(unix)]
pub(crate) fn file_key(path: &std::path::Path) -> io::Result<(u64, u128)> {
    use std::os::unix::fs::MetadataExt;
    metadata(path).map(|meta| (meta.dev(), u128::from(meta.ino())))
}

/// Which file PATH names, links followed: its volume's serial number and
/// its whole 128-bit number there (`file_id`), asked of the open file.
///
/// # Errors
/// The open's; `Unsupported` where the file system numbers no files.
// HOST(pure): a stat of one open file
#[cfg(windows)]
pub(crate) fn file_key(path: &std::path::Path) -> io::Result<(u64, u128)> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_READ_ATTRIBUTES, and FILE_FLAG_BACKUP_SEMANTICS so a directory opens too.
    let file = std::fs::OpenOptions::new().access_mode(0x80).share_mode(7).custom_flags(0x0200_0000).open(path)?;
    file_id(&file).map(|id| (id.volume(), id.number()))
}

/// When META's file was last written, in seconds and nanoseconds since
/// 1970: `mtime` on Unix.
// HOST(pure): reads a stat in memory
#[cfg(unix)]
pub(crate) fn modified_time(meta: &std::fs::Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (meta.mtime(), meta.mtime_nsec())
}

/// The system's time zone, as a key for a cache of its rules
/// (`Vm::zone_cache`): `/etc/localtime`'s modification time and inode.
/// None where it cannot be read.
// HOST(pure): a stat
#[cfg(unix)]
#[must_use]
pub fn local_zone_identity() -> Option<(i64, i64, u64)> {
    use std::os::unix::fs::MetadataExt;
    metadata("/etc/localtime").ok().map(|m| (m.mtime(), m.mtime_nsec(), m.ino()))
}
/// The system's time zone, as a key for a cache of its rules
/// (`Vm::zone_cache`): Windows's zone setting. None where it cannot be read.
// HOST(pure): a system query
#[cfg(windows)]
#[must_use]
pub fn local_zone_identity() -> Option<(i64, i64, u64)> {
    zone::system_zone_identity().ok()
}
/// When META's file was last written, in seconds and nanoseconds since
/// 1970: Windows's last write time, in steps of 100 nanoseconds.
// HOST(pure): reads a stat in memory
#[cfg(windows)]
pub(crate) fn modified_time(meta: &std::fs::Metadata) -> (i64, i64) {
    use std::os::windows::fs::MetadataExt;
    let ticks = i64::try_from(meta.last_write_time()).unwrap_or(i64::MAX) - 116_444_736_000_000_000;
    (ticks.div_euclid(10_000_000), ticks.rem_euclid(10_000_000) * 100)
}

/// PATH's Lisp name (`lisp_name`) as text, bytes that are no UTF-8
/// replaced as `to_string_lossy` replaces them: for the names Romacs keeps
/// as text, on Linux as before.
// HOST(pure): reads a path in memory
pub(crate) fn lisp_text(path: &std::ffi::OsStr) -> String {
    String::from_utf8_lossy(&lisp_name(path)).into_owned()
}

/// PATH's Lisp name (`lisp_name`) as text, or an error naming it when it
/// is no UTF-8: for the names Romacs keeps as text and then uses to find a
/// file, where a replaced character would name another one.
///
/// # Errors
/// The name is no UTF-8, on Windows a lone surrogate's bytes.
// HOST(pure): reads a path in memory
pub fn exact_text(path: &std::ffi::OsStr) -> Result<String, String> {
    String::from_utf8(lisp_name(path)).map_err(|_| format!("File name is not UTF-8 text, which this use needs: {}", lisp_text(path)))
}

/// PATH as display text, for messages.
fn bytes(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
