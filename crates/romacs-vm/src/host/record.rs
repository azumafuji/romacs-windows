//! World-build and compile-time recording, fact classification, effect gating,
//! and fact replay for the host boundary.
use serde_json::{Value as Json, json};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs::Metadata;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use super::bytes;

/// How the boundary treats host access. Per thread: tests run VMs on
/// parallel threads, and some callers have no `Vm`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    /// A world build: record, classify, note what it cannot capture.
    Build,
    /// A compiled-Lisp compile process (`crate::compiled_lisp`): record the
    /// K facts its compile-time code reads, as a build does, but note
    /// nothing and pin nothing. Its effects happen, as GNU's compile's do.
    Record,
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Off) };
    static BUILD: RefCell<Option<Build>> = const { RefCell::new(None) };
}

// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn mode() -> Mode {
    MODE.get()
}

pub(super) fn building() -> bool {
    mode() != Mode::Off
}

/// Whether effects go unperformed, what cannot be captured is noted and P
/// facts are pinned: a world build only.
pub(super) fn capturing() -> bool {
    mode() == Mode::Build
}

/// Start recording a compile process's K facts on this thread
/// (`Mode::Record`).
// HOST(pure): the world build's recorder: thread-local state, no host access
pub fn enter_record() {
    let pinned = Pinned { clock: SystemTime::UNIX_EPOCH, pid: 0, seed: [0; 4] };
    BUILD.set(Some(Build::new(pinned, Phase::Recipe)));
    MODE.set(Mode::Record);
}

/// Stop recording: the keyed records and the recorder's own (`record`
/// of a kind of its caller's, such as compiled Lisp's "loaded"), in
/// first-occurrence order, without their sites.
// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn leave_record() -> Vec<Json> {
    MODE.set(Mode::Off);
    let Some(build) = BUILD.take() else { return vec![] };
    let written: HashSet<&[u8]> = build.written.iter().map(|p| p.as_os_str().as_bytes()).collect();
    build.records.into_iter()
        .filter(|r| keyed(r) || r["kind"] == "loaded" || r["kind"] == "resolved")
        .filter(|r| !decoded(&r["path"]).is_some_and(|path| written.contains(path.as_slice())))
        .map(|mut r| { r.as_object_mut().map(|o| o.remove("site")); r })
        .collect()
}

/// Where a build is. P facts may be read while the VM is made (`Init`, which
/// restore repeats) and inside the startup function (`Startup`, which restore
/// reruns), not while the recipe runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Init,
    Recipe,
    Startup,
}

/// The pinned answers to the P facts that the launch environment and working
/// directory cannot carry.
#[derive(Clone, Copy, Debug)]
pub struct Pinned {
    /// The build time, `t_b`.
    pub clock: SystemTime,
    pub pid: u32,
    pub seed: [u8; 4],
}

/// The top-level form being loaded when a fact is read.
#[derive(Debug)]
pub struct Site {
    pub file: String,
    pub line: usize,
    /// The form's first line, shortened.
    pub head: String,
}

impl Site {
    fn json(&self) -> Json {
        json!({"file": self.file, "line": self.line, "form": self.head})
    }

    fn at(&self, (file, head): (&str, &str)) -> bool {
        self.named(file) && self.head.starts_with(head)
    }

    /// Whether the site's file is named NAME, in whichever directory of the
    /// tree: a library's name is unique on the load path.
    fn named(&self, name: &str) -> bool {
        std::path::Path::new(&self.file).file_name().is_some_and(|file| file == name)
    }
}

/// A host fact, as `class` sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact<'a> {
    /// One environment name, through the host or a Lisp environment list.
    Env(&'a [u8]),
    /// The whole environment.
    Environment,
    CurrentDir,
    Pid,
    Clock,
    Monotonic,
    Seed,
    /// The processor counts: affinity, cgroups and hotplug change them
    /// between processes, so each process asks again, as GNU's
    /// `num-processors` does.
    Processors,
    /// The machine's live load: memory and load averages change at every
    /// read, so no world is keyed on them.
    Machine,
    /// The machine's name: keyed, except where GNU bakes it as the build
    /// host (`BAKED_HOST`).
    SystemName,
    /// Files, the user database, the machine and every other query.
    Other,
    /// A write, child, socket, lock or terminal.
    Effect,
}

/// §6.2's classes: keyed, baked, per-process, forbidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactClass {
    K,
    B,
    P,
    F,
}

/// The per-process environment names. Every other name is keyed: a wrong K
/// costs a world that is not captured, a wrong P a wrong one.
pub const P_ENV: [&str; 17] = [
    "PWD", "OLDPWD", "TMPDIR", "TMP", "TEMP", "PATH", "TERM", "COLORTERM", "DISPLAY",
    "WAYLAND_DISPLAY", "INSIDE_EMACS", "SHLVL", "COLUMNS", "LINES", "_",
    // `num-processors' reads these, a per-process fact (`Fact::Processors`).
    "OMP_NUM_THREADS", "OMP_THREAD_LIMIT",
];

/// The baked site, (file name, form head): `emacs-build-time` is the time
/// the world was built, as a dumped GNU's is its dump time.
const BAKED: (&str, &str) = ("version.el", "(defconst emacs-build-time");
/// The baked site of the machine's name: `emacs-build-system` is the host
/// the world was built on, as a dumped GNU's is its dump's.
const BAKED_HOST: (&str, &str) = ("version.el", "(defconst emacs-build-system");
/// jit-lock.el's default for `jit-lock-stealth-load' only asks whether
/// `load-average' works, and a dumped GNU keeps the dump's answer.
const BAKED_LOAD: (&str, &str) = ("jit-lock.el", "(defcustom jit-lock-stealth-load");

/// Load-time forms outside startup that GNU evaluates in each process and
/// restore re-seeds (`romacs--world-reseed`): (file name, form head, the P
/// fact or tracked variable the form may read, the variable it sets, which is
/// tracked once the form ends).
const RESEED: [(&str, &str, &str, Option<&str>); 4] = [
    ("cl-extra.el", "(defvar cl--random-state", "clock", Some("cl--random-state")),
    ("find-func.el", "(defvar find-function-C-source-directory", "default-directory",
     Some("find-function-C-source-directory")),
    // It asks only whether exec-path is bound: its standard value is the
    // expression cus-start gives, so nothing it sets needs re-seeding.
    ("cus-start.el", "(let* ((quoter", "exec-path", None),
    // The lock-refresh timer org-persist starts when it loads: restore
    // starts this process's own.
    ("org-persist.el", "(unless (and org-persist--disable-when-emacs-Q", "clock", Some("org-persist--refresh-gc-lock-timer")),
];

/// The re-seed entry of the form being loaded, if it is one.
fn reseed_entry() -> Option<(&'static str, Option<&'static str>)> {
    with_build(|b| b.site.as_deref().and_then(|site| RESEED.iter().find(|r| site.at((r.0, r.1)))).map(|r| (r.2, r.3)))
        .flatten()
}

/// Whether the form being loaded re-seeds and may read WHAT: a P fact's
/// name or a tracked variable's.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn reseed_reads(what: &str) -> bool {
    let allowed = reseed_entry().is_some_and(|(reads, _)| reads == what);
    if allowed {
        record("reseed", json!({"reads": what}));
    }
    allowed
}

/// Whether the form being loaded is the baked build host's (`BAKED_HOST`).
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn at_baked_host() -> bool {
    with_build(|b| b.site.as_deref().is_some_and(|s| s.at(BAKED_HOST))).unwrap_or(false)
}

/// The variable the form being loaded re-seeds, if it is a re-seed entry.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn reseed_output() -> Option<&'static str> {
    reseed_entry().and_then(|(_, output)| output)
}

/// The sites that may switch the startup phase, in order: the chain's batch
/// steps, then an interactive session's, which supersede them.
const STARTUP: [&str; 2] = ["romacs-loadup-bootstrap.el", "romacs-gui-loadup.el"];

// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn class(fact: Fact<'_>, site: Option<&Site>) -> FactClass {
    match fact {
        Fact::Env(name) => if P_ENV.iter().any(|p| p.as_bytes() == name) { FactClass::P } else { FactClass::K },
        Fact::Clock if site.is_some_and(|s| s.at(BAKED)) => FactClass::B,
        Fact::Machine if site.is_some_and(|s| s.at(BAKED_LOAD)) => FactClass::B,
        Fact::SystemName if site.is_some_and(|s| s.at(BAKED_HOST)) => FactClass::B,
        Fact::Environment | Fact::CurrentDir | Fact::Pid | Fact::Clock | Fact::Monotonic | Fact::Seed | Fact::Processors | Fact::Machine => FactClass::P,
        Fact::SystemName | Fact::Other => FactClass::K,
        Fact::Effect => FactClass::F,
    }
}

struct Build {
    pinned: Pinned,
    phase: Phase,
    startups: usize,
    /// The build ends at GNU's dump point (`end_at_dump_point`).
    dump: bool,
    site: Option<Rc<Site>>,
    records: Vec<Json>,
    uncaptured: Vec<Json>,
    seen: HashSet<String>,
    /// In `Mode::Record`, the paths this process's own effects wrote: a
    /// later read of one is of the compile's making, not an input.
    written: HashSet<PathBuf>,
}

impl Build {
    fn new(pinned: Pinned, phase: Phase) -> Self {
        Self {
            pinned, phase, startups: 0, dump: false, site: None,
            records: Vec::new(), uncaptured: Vec::new(), seen: HashSet::new(), written: HashSet::new(),
        }
    }

    fn site(&self) -> Json {
        self.site.as_ref().map_or(Json::Null, |s| s.json())
    }

    /// Keep the first occurrence of each fact at each site.
    fn push(&mut self, uncaptured: bool, kind: &str, fields: Json) {
        let mut item = serde_json::Map::new();
        item.insert("kind".into(), kind.into());
        item.insert("site".into(), self.site());
        if let Json::Object(fields) = fields {
            item.extend(fields);
        }
        let item = Json::Object(item);
        let key = format!("{uncaptured}{item}");
        if self.seen.insert(key) {
            if uncaptured { self.uncaptured.push(item) } else { self.records.push(item) }
        }
    }
}

fn with_build<T>(f: impl FnOnce(&mut Build) -> T) -> Option<T> {
    BUILD.with(|b| b.borrow_mut().as_mut().map(f))
}

pub(super) fn pinned_clock() -> SystemTime {
    with_build(|b| b.pinned.clock).unwrap_or(SystemTime::UNIX_EPOCH)
}

pub(super) fn pinned_pid() -> u32 {
    with_build(|b| b.pinned.pid).unwrap_or_default()
}

pub(super) fn pinned_seed() -> [u8; 4] {
    with_build(|b| b.pinned.seed).unwrap_or_default()
}

pub(super) fn is_baked_system_name() -> bool {
    with_build(|b| class(Fact::SystemName, b.site.as_deref()) == FactClass::B).unwrap_or(false)
}

/// Start recording a build on this thread, in `Phase::Init`.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub fn enter_build(pinned: Pinned) {
    BUILD.set(Some(Build::new(pinned, Phase::Init)));
    MODE.set(Mode::Build);
}

/// Stop recording: `{"records": [...], "uncaptured": [...]}`, in first-occurrence
/// order. `None` when no build was recording.
// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn leave_build() -> Option<Json> {
    MODE.set(Mode::Off);
    BUILD.take().map(|b| json!({"records": b.records, "uncaptured": b.uncaptured}))
}

/// The VM is made: the recipe starts.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub fn begin_recipe() {
    with_build(|b| b.phase = Phase::Recipe);
}

/// This build ends at GNU's dump point, as loadup.el does under
/// `dump-mode`: the chain leaves its startup steps to each restored
/// process (`romacs--dumping`). A no-op outside a build.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub fn end_at_dump_point() {
    with_build(|b| b.dump = true);
}

/// Whether this process builds a world that ends at GNU's dump point.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn dumping() -> bool {
    capturing() && with_build(|b| b.dump).unwrap_or(false)
}

/// How many startup runs a build has begun.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn startups() -> usize {
    with_build(|b| b.startups).unwrap_or(0)
}

/// Whether the startup function is running in a build.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn in_startup() -> bool {
    with_build(|b| b.phase == Phase::Startup).unwrap_or(false)
}

/// Whether a world build's recipe is running: what a P fact read here
/// gives is the build host's, which no world may keep.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn in_recipe() -> bool {
    capturing() && with_build(|b| b.phase == Phase::Recipe).unwrap_or(false)
}

/// `romacs--startup-phase`: enter or leave startup. The bootstrap's single
/// run may switch, then once an interactive session's file; any other
/// switch is noted and changes nothing. True when the phase changed.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn switch_startup(on: bool) -> bool {
    with_build(|b| {
        let (from, to, run) = if on {
            (Phase::Recipe, Phase::Startup, b.startups)
        } else {
            (Phase::Startup, Phase::Recipe, b.startups.saturating_sub(1))
        };
        let allowed = b.phase == from
            && b.site.as_ref().is_some_and(|s| STARTUP.get(run).is_some_and(|file| s.named(file)));
        if allowed {
            b.phase = to;
            b.startups += usize::from(on);
        }
        b.push(!allowed, "startup", json!({"on": on}));
        allowed
    }).unwrap_or(false)
}

/// Restores the enclosing site when a top-level form ends.
pub struct SiteGuard(PreviousSite);

enum PreviousSite {
    Inactive,
    Restore(Option<Rc<Site>>),
}

impl Drop for SiteGuard {
    // HOST(pure): the world build's recorder: thread-local state, no host access
    fn drop(&mut self) {
        if let PreviousSite::Restore(previous) = &mut self.0 {
            with_build(|b| b.site = previous.take());
        }
    }
}

/// The top-level form at LINE of FILE, whose first line is HEAD, is the site
/// of what follows until the guard drops: for an embedder that evaluates a
/// file's forms itself.
// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn form_site(file: &Path, line: usize, head: &str) -> SiteGuard {
    enter_site(|| Site { file: file.to_string_lossy().into_owned(), line, head: head.chars().take(80).collect() })
}

/// Make the form SITE describes the site of what follows, until the guard
/// drops. SITE is built only in build mode.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn enter_site(site: impl FnOnce() -> Site) -> SiteGuard {
    if !building() {
        return SiteGuard(PreviousSite::Inactive);
    }
    let site = Rc::new(site());
    let previous = with_build(|b| PreviousSite::Restore(b.site.replace(site)));
    SiteGuard(previous.unwrap_or(PreviousSite::Inactive))
}

/// Whether a query of PATH is keyed. A relative PATH resolves against the
/// working directory, so its query is a P read instead.
pub(super) fn keyed_path(path: &Path, kind: &str) -> bool {
    if path.is_relative() {
        p_read(Fact::CurrentDir, &format!("working directory, for {kind} {}", bytes(path)));
        return false;
    }
    true
}

/// Record a K fact: KIND with FIELDS and the current site.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn record(kind: &str, fields: Json) {
    with_build(|b| b.push(false, kind, fields));
}

/// Note what the build cannot capture: KIND with FIELDS and the current site.
/// The world is not published, and the launch boots without it.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub(crate) fn note_uncaptured(kind: &str, fields: Json) {
    if !capturing() {
        return;
    }
    with_build(|b| b.push(true, kind, fields));
}

/// A P fact WHAT is read: recorded where a world may hold it, else noted
/// as not captured.
pub(super) fn p_read(fact: Fact<'_>, what: &str) {
    if !capturing() {
        return;
    }
    // Asked before the build is borrowed: it records, and notes a timer's allowance.
    let reseed = reseed_reads(what);
    with_build(|b| {
        let site = b.site.as_deref();
        let allowed = match (b.phase, class(fact, site)) {
            (Phase::Init, _) => Some("init"),
            (Phase::Startup, _) => Some("startup"),
            (Phase::Recipe, FactClass::B) => Some("baked"),
            (Phase::Recipe, _) if reseed => Some("reseed"),
            _ => None,
        };
        b.push(allowed.is_none(), "p-read", json!({"what": what, "allowed": allowed}));
    });
}

/// F's host queries, unrecorded in `Mode::Record`: for a recorder that
/// records their outcome as one fact of its own.
// HOST(pure): the world build's recorder: thread-local state, no host access
pub fn unrecorded<T>(f: impl FnOnce() -> T) -> T {
    if mode() != Mode::Record {
        return f();
    }
    MODE.set(Mode::Off);
    let result = f();
    MODE.set(Mode::Record);
    result
}

/// PATH is written by this process's own effect: noted in `Mode::Record`.
pub(super) fn wrote(path: &Path) {
    if mode() == Mode::Record {
        let path = if path.is_relative() {
            std::env::current_dir().map_or_else(|_| path.to_owned(), |d| d.join(path))
        } else {
            path.to_owned()
        };
        with_build(|b| b.written.insert(path));
    }
}

/// An effect WHAT: not performed in a build, where it fails with EPERM and
/// is noted; Ok outside build mode.
pub(super) fn gate(what: impl FnOnce() -> String) -> io::Result<()> {
    if !capturing() {
        return Ok(());
    }
    note_uncaptured("effect", json!({"what": what()}));
    Err(io::Error::from_raw_os_error(libc::EPERM))
}

/// DATA as a record holds it: a string when it is UTF-8, else
/// `{"hex": ...}`, so that distinct host byte strings stay distinct.
// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn encoded(data: &[u8]) -> Json {
    match std::str::from_utf8(data) {
        Ok(text) => json!(text),
        Err(_) => json!({"hex": crate::digest::hex(data)}),
    }
}

pub(super) fn path_json(path: &Path) -> Json {
    encoded(path.as_os_str().as_bytes())
}

pub(super) fn errno(error: &io::Error) -> Json {
    json!({"errno": error.raw_os_error()})
}

/// A file's content as a record: its length and digest, or the error.
pub(super) fn file_read(path: &Path, result: &io::Result<impl AsRef<[u8]>>) {
    if reseed_reads("user-file") {
        return;
    }
    // This process's own entries (its umask, its maps): a per-process fact.
    if path.starts_with("/proc/self") {
        p_read(Fact::Pid, &format!("{} read", bytes(path)));
        return;
    }
    let result = match result {
        Ok(data) => json!({"len": data.as_ref().len(), "sha256": crate::digest::sha256_hex(data.as_ref())}),
        Err(e) => errno(e),
    };
    if keyed_path(path, "read") {
        record("file-read", Json::from_iter([("path", path_json(path)), ("result", result)]));
    }
}

pub(super) fn probed(kind: &str, path: &Path, result: Json) {
    if reseed_reads("user-file") {
        return;
    }
    if keyed_path(path, kind) {
        record("probe", Json::from_iter([("probe", kind.into()), ("path", path_json(path)), ("result", result)]));
    }
}

/// The facts of a stat that Lisp can observe.
pub(super) fn stat_json(meta: &io::Result<Metadata>) -> Json {
    use std::os::unix::fs::MetadataExt;
    match meta {
        Ok(m) => json!({"mode": m.mode(), "len": m.len(), "mtime": [m.mtime(), m.mtime_nsec()],
                        "dev": m.dev(), "ino": m.ino(), "nlink": m.nlink(), "uid": m.uid(), "gid": m.gid()}),
        Err(e) => errno(e),
    }
}

/// A machine or user fact, recorded with its value.
pub(super) fn host_fact(fact: &str, value: Json) {
    record("host", Json::from_iter([("fact", fact.into()), ("value", value)]));
}

// Replay.

/// The bytes a record's `encoded` field holds.
pub(super) fn decoded(field: &Json) -> Option<Vec<u8>> {
    if let Some(text) = field.as_str() {
        return Some(text.as_bytes().to_vec());
    }
    let hex = field["hex"].as_str()?;
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect()
}

/// Whether RECORDED, a keyed fact as its site aside recorded it, still
/// holds as NOW, the same question's answer now ([`replay`]'s). A file's
/// stat is compared without its device, inode and link count: where the
/// file lies and how many names it has, which a copy, a restore or a
/// reflink of the tree changes (a hard-linked installation's file has two
/// names, its copy one), while what was kept of it (its content, bound by
/// its file-read records, and its length, mode, owner and mtime) stays. A
/// copy that drops mtimes changes it.
// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn same_fact(recorded: &Json, now: &Json) -> bool {
    let placeless = |record: &Json| {
        let mut record = record.clone();
        if record["kind"] == "probe" && matches!(record["probe"].as_str(), Some("stat" | "lstat" | "fstat"))
            && let Some(result) = record["result"].as_object_mut() {
            result.remove("dev");
            result.remove("ino");
            result.remove("nlink");
        }
        record
    };
    recorded == now || placeless(recorded) == placeless(now)
}

/// The record a keyed RECORD's query makes now, its site aside: the host's
/// present answer to the same question, asked the same way (§6.4). None for
/// a record that asks the host nothing.
// HOST(escape): asks a keyed query again: reads by path, and reaches runtime_root, which may exit
#[must_use]
pub fn replay(record: &Json) -> Option<Json> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let kind = record["kind"].as_str()?;
    let path = || decoded(&record["path"]).map(|bytes| PathBuf::from(OsString::from_vec(bytes)));
    let saved = (mode(), BUILD.take());
    enter_build(Pinned { clock: SystemTime::UNIX_EPOCH, pid: 0, seed: [0; 4] });
    begin_recipe();
    let asked = (|| -> Option<()> {
        match kind {
            "file-read" => { let _ = super::fs::read_file(path()?); }
            "probe" => replay_probe(record["probe"].as_str()?, path()?)?,
            "dir-list" => {
                if let Ok(entries) = super::fs::read_dir(path()?) {
                    let read = if record["terminal"] == "stopped" { record["names"].as_array()?.len() } else { usize::MAX };
                    entries.take(read).for_each(drop);
                }
            }
            "canon" => { let _ = super::fs::canonicalize(path()?); }
            "env" => replay_env(record)?,
            "host" => replay_host(record["fact"].as_str()?)?,
            "user-db" => ask_user_db(&record["key"])?,
            _ => return None,
        }
        Some(())
    })();
    let trace = leave_build();
    MODE.set(saved.0);
    BUILD.set(saved.1);
    asked?;
    let mut answer = trace?["records"].as_array()?.iter()
        .find(|r| r["kind"] == record["kind"] && r["probe"] == record["probe"] && r["fact"] == record["fact"])?.clone();
    answer.as_object_mut()?.remove("site");
    Some(answer)
}

/// `replay`'s probe question for KIND at PATH.
fn replay_probe(kind: &str, path: PathBuf) -> Option<()> {
    use std::os::unix::ffi::OsStringExt;
    use super::fs::{self, Ids, Probe};
    match kind {
        "Exists" => { fs::probe(Probe::Exists, path); }
        "IsFile" => { fs::probe(Probe::IsFile, path); }
        "IsDir" => { fs::probe(Probe::IsDir, path); }
        "stat" => { let _ = fs::metadata(path); }
        "lstat" => { let _ = fs::symlink_metadata(path); }
        "fstat" | "open" => { if let Ok(input) = fs::open_input(path, 0) { let _ = input.stat(); } }
        "readlink" => { let _ = fs::read_link(path); }
        "entry-type" => { let _ = fs::entry_type(&path); }
        "statvfs" => { let _ = fs::statvfs(&std::ffi::CString::new(path.into_os_string().into_vec()).ok()?); }
        #[cfg(target_os = "linux")]
        "fs-type" => { let _ = fs::filesystem_type(&path); }
        #[cfg(target_os = "linux")]
        "dir-flags" => { let _ = fs::directory_flags(&path); }
        #[cfg(target_os = "macos")]
        "case-sensitive" => { let _ = fs::case_sensitive(&path); }
        "acl" => { let _ = fs::posix_acl(&path); }
        access => {
            let mut words = access.strip_prefix("access ")?.split(' ');
            let mode = words.next()?.parse().ok()?;
            let ids = match words.next()? { "Effective" => Ids::Effective, "Real" => Ids::Real, _ => return None };
            let _ = fs::access(&std::ffi::CString::new(path.into_os_string().into_vec()).ok()?, mode, ids);
        }
    }
    Some(())
}

/// `replay`'s environment lookup: asked as a compile process's recorder asks
/// it, which records a per-process name too (`env_read`); a build records
/// none of those as `env`.
fn replay_env(record: &Json) -> Option<()> {
    use super::env::{self, EnvList};
    let name = decoded(&record["name"])?;
    MODE.set(Mode::Record);
    match record["form"].as_str()? {
        "host" => { let _ = env::getenv(std::str::from_utf8(&name).ok()?); }
        "process" => env::lisp_env(EnvList::Process, &name),
        "initial" => env::lisp_env(EnvList::Initial, &name),
        "explicit" => env::lisp_env(EnvList::Explicit, &name),
        _ => return None,
    }
    Some(())
}

/// `replay`'s host fact question for FACT.
fn replay_host(fact: &str) -> Option<()> {
    use super::process;
    match fact {
        "exe" => { let _ = process::current_exe(); }
        "runtime-root" => { let _ = super::env::runtime_root(); }
        "uid" => { let _ = process::uid(); }
        "euid" => { let _ = process::euid(); }
        "gid" => { let _ = process::gid(); }
        "egid" => { let _ = process::egid(); }
        "system-name" => { let _ = process::system_name(); }
        _ => return None,
    }
    Some(())
}

/// `replay`'s user database question, by KEY: a list, an id or a name.
fn ask_user_db(key: &Json) -> Option<()> {
    use super::process;
    if let Some(list) = key.as_str() {
        match list { "users" => { process::account_names(false); } "groups" => { process::account_names(true); } _ => return None }
    } else if let Some(uid) = key["uid"].as_u64() {
        let _ = process::user_by_uid(crate::repr::low_word(uid), 1 << 16);
    } else if let Some(gid) = key["gid"].as_u64() {
        let _ = process::group_by_gid(crate::repr::low_word(gid), 1 << 16);
    } else if key.get("group").is_some() {
        let _ = process::group_by_name(&std::ffi::CString::new(decoded(&key["group"])?).ok()?, 1 << 16);
    } else {
        let _ = process::user_by_name(&std::ffi::CString::new(decoded(&key["name"])?).ok()?, 1 << 16);
    }
    Some(())
}

/// Whether RECORD is a keyed query restore must ask again: the other kinds
/// say what the build did, not what the host answered.
// HOST(pure): the world build's recorder: thread-local state, no host access
#[must_use]
pub fn keyed(record: &Json) -> bool {
    matches!(record["kind"].as_str(), Some("file-read" | "probe" | "dir-list" | "canon" | "env" | "host" | "user-db"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_sites_restore_the_outer_site_and_keep_first_occurrences() {
        let inactive = form_site(Path::new("other.el"), 1, "(ignored)");
        enter_build(Pinned { clock: SystemTime::UNIX_EPOCH, pid: 0, seed: [0; 4] });
        {
            let _outer = form_site(Path::new("outer.el"), 1, "(outer)");
            drop(inactive);
            host_fact("question", json!(1));
            {
                let _inner = form_site(Path::new("inner.el"), 1, "(inner)");
                host_fact("question", json!(1));
            }
            host_fact("question", json!(1));
            host_fact("question", json!(2));
        }
        host_fact("question", json!(1));
        let trace = leave_build().expect("a build trace");
        let facts: Vec<_> = trace["records"].as_array().unwrap().iter()
            .map(|r| (r["site"]["form"].as_str(), r["value"].as_u64()))
            .collect();
        assert_eq!(facts, [(Some("(outer)"), Some(1)), (Some("(inner)"), Some(1)), (Some("(outer)"), Some(2)), (None, Some(1))]);
    }

    /// A file's stat holds whatever its device and inode, which a copy
    /// changes; any other field still decides, and other kinds compare whole.
    #[test]
    fn a_stat_holds_across_a_copy_of_the_file() {
        let stat = |dev: u64, ino: u64, len: u64| json!({"kind": "probe", "path": "/t/f.el", "probe": "fstat",
            "result": {"mode": 33188, "len": len, "mtime": [1, 2], "dev": dev, "ino": ino, "nlink": 1, "uid": 1, "gid": 1}});
        assert!(same_fact(&stat(1, 2, 3), &stat(9, 8, 3)), "another device and inode");
        let mut linked = stat(1, 2, 3);
        linked["result"]["nlink"] = json!(2);
        assert!(same_fact(&linked, &stat(1, 2, 3)), "another link count: a hard-linked file and its copy");
        assert!(!same_fact(&stat(1, 2, 3), &stat(1, 2, 4)), "another length");
        let other = |result: u64| json!({"kind": "probe", "path": "/t", "probe": "fs-type", "result": result});
        assert!(!same_fact(&other(1), &other(2)), "no field of another kind is left out");
    }

    /// A build's walk of the account database replays as the same walk.
    #[test]
    fn account_name_walks_replay() {
        for (groups, key) in [(false, "users"), (true, "groups")] {
            enter_build(Pinned { clock: SystemTime::UNIX_EPOCH, pid: 0, seed: [0; 4] });
            begin_recipe();
            super::super::process::account_names(groups);
            let trace = leave_build().expect("a build trace");
            let record = trace["records"].as_array().unwrap().iter()
                .find(|r| r["kind"] == "user-db" && r["key"] == key).expect("the walk is recorded").clone();
            let mut answer = replay(&record).expect("the walk replays");
            let mut recorded = record;
            recorded.as_object_mut().unwrap().remove("site");
            answer.as_object_mut().unwrap().remove("site");
            assert_eq!(answer["result"], recorded["result"], "{key}");
        }
    }

    /// Each named site is one file of the runtime tree's Lisp, holding its
    /// form: a site that names a file the tree no longer has, or has twice,
    /// would never match, and no fact there would be classed as it says.
    #[test]
    fn every_named_site_is_one_file_of_the_tree_with_its_form() {
        fn files(dir: &Path, name: &str, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() { files(&path, name, found) } else if path.file_name().is_some_and(|n| n == name) { found.push(path) }
            }
        }
        let lisp = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lisp");
        let sites = [BAKED, BAKED_HOST, BAKED_LOAD].into_iter().chain(RESEED.iter().map(|r| (r.0, r.1)))
            .chain(STARTUP.iter().map(|file| (*file, "")));
        for (name, head) in sites {
            let mut found = vec![];
            files(&lisp, name, &mut found);
            assert_eq!(found.len(), 1, "{name}: {found:?}");
            assert!(std::fs::read_to_string(&found[0]).unwrap().lines().any(|line| line.starts_with(head)), "{name}: no {head}");
        }
    }
}
