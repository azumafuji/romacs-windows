//! Starting a child: `CreateProcessW`, the counterpart of the Unix spawn
//! (`subprocess/unix.rs` `spawn`), whose child gets the three descriptors it
//! is given and nothing else.
//!
//! - **Only the named handles are inherited.** Each standard handle is given
//!   as an inheritable duplicate made for this spawn alone, named in
//!   `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, and closed as soon as
//!   `CreateProcessW` returns. The handles Romacs keeps are never
//!   inheritable. Romacs's spawns share one lock, so no spawn of Romacs's
//!   sees another's duplicates; a library that starts a process from another
//!   thread with every inheritable handle could still take them in that
//!   window, which no lock of Romacs's reaches.
//! - **The child is in its job before it runs**, through
//!   `PROC_THREAD_ATTRIBUTE_JOB_LIST`, else created suspended, assigned and
//!   resumed; a child that cannot be assigned is ended before it runs.
//! - **The program is the full path Lisp resolved** (`exec-path`,
//!   `exec-suffixes`), given as the application name: nothing is searched.
//!   A batch file runs through this system's cmd.exe, as Windows would run
//!   it, by std's rule for its line (`quote`).
//! - Its own process group, so Ctrl-Break reaches it alone; the editor's
//!   console when it has one, else a hidden one of its own.
use super::{children, job, quote, registry};
use crate::host::file_names::{creatable, to_windows, units, wtf8};
use std::cmp::Ordering;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use romacs_core::turn::SourceKey;
use std::sync::{Mutex, PoisonError};
use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CSTR_LESS_THAN, CompareStringOrdinal};
use windows_sys::Win32::System::Console::GetConsoleProcessList;
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
    ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
};

/// What to start, in Lisp's terms: names and strings as WTF-8 bytes.
pub(crate) struct Spawn<'a> {
    /// The program's absolute name, as Lisp resolved it.
    pub program: &'a [u8],
    /// The arguments after the program's own name.
    pub args: &'a [Vec<u8>],
    /// `NAME=VALUE` entries, in Lisp's order (`romacs--environment-block`).
    pub env: &'a [Vec<u8>],
    /// The working directory's absolute name.
    pub dir: &'a [u8],
    /// The child's standard input, output and error.
    pub stdio: [&'a OwnedHandle; 3],
    /// The program is a shell Lisp names (`w32-system-shells`): given a
    /// switch and one command, that command goes as written (`command`).
    pub verbatim: bool,
}

/// Romacs's spawns, one at a time, so none sees another's inheritable
/// duplicates.
static SPAWNING: Mutex<()> = Mutex::new(());

/// Start SPEC's program in a job of its own, held in the children's table
/// until its exit is taken: its pid, and the wait source readable once it
/// exited. A child whose exit cannot be watched is ended before this
/// returns, its job with it.
///
/// # Errors
/// A name or argument Windows cannot be given, or that its program's rule
/// cannot carry (`quote`); Windows's error from the calls.
// HOST(acquisition): starts a child process
pub(crate) fn spawn(spec: &Spawn<'_>) -> io::Result<(u32, SourceKey)> {
    crate::host::record::gate(|| format!("run {}", String::from_utf8_lossy(spec.program)))?;
    let job = job::new()?;
    let (process, pid) = start(spec, &job)?;
    match process.try_clone().and_then(registry::add_process) {
        Ok(key) => {
            children::adopt(pid, process, job, key);
            Ok((pid, key))
        }
        Err(error) => {
            // The child ran: its job ends it, and what it started.
            let _ = job::kill(&job, 1);
            Err(error)
        }
    }
}

/// `CreateProcessW` for SPEC, in JOB: the child's process handle and id.
fn start(spec: &Spawn<'_>, job: &OwnedHandle) -> io::Result<(OwnedHandle, u32)> {
    let program = program_path(spec.program)?;
    let args = spec.args.iter().map(|arg| units(arg).ok_or_else(|| refused("an argument is not text Windows can take")))
        .collect::<io::Result<Vec<Vec<u16>>>>()?;
    let (mut application, mut line) = command(spec.program, program, &args, spec.verbatim)?;
    application.push(0);
    let mut dir = plain(spec.dir).ok_or_else(|| refused("the working directory has no name a program takes"))?;
    dir.push(0);
    let block = environment(spec.env)?;
    let _serial = SPAWNING.lock().unwrap_or_else(PoisonError::into_inner);
    let stdio = [inheritable(spec.stdio[0])?, inheritable(spec.stdio[1])?, inheritable(spec.stdio[2])?];
    let call = Call { application: &application, line: &mut line, dir: &dir, block: &block, stdio: &stdio };
    match Attributes::new(&stdio, Some(job)) {
        Ok(mut attributes) => call.create(&mut attributes, 0),
        Err(_) => suspended(call, job),
    }
}

/// The fallback where a job cannot be named at creation: created suspended,
/// assigned, resumed; ended before it runs when it cannot be assigned.
fn suspended(call: Call<'_>, job: &OwnedHandle) -> io::Result<(OwnedHandle, u32)> {
    let mut attributes = Attributes::new(call.stdio, None)?;
    let (process, thread, pid) = call.start(&mut attributes, CREATE_SUSPENDED)?;
    // UNSAFE(std has no job objects)
    // SAFETY: the job's and the suspended child's handles, open.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        // UNSAFE(std ends a process only through its own Child)
        // SAFETY: our own suspended child's handle: it never ran.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(error);
    }
    // UNSAFE(std has no thread handle of a child)
    // SAFETY: the suspended child's primary thread, open.
    unsafe { ResumeThread(thread.as_raw_handle()) };
    Ok((process, pid))
}

/// The plain form of the Lisp name NAME when it names the same file as its
/// verbatim form: under `MAX_PATH`, every part one a file could be made with
/// (no device's name, no closing dot or space, no stream). A working
/// directory and cmd.exe read a verbatim name as a share and refuse it.
fn plain(name: &[u8]) -> Option<Vec<u16>> {
    let verbatim = to_windows(name).ok()?;
    let text = verbatim.as_slice();
    let prefix: Vec<u16> = r"\\?\".encode_utf16().collect();
    let unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    let form: Vec<u16> = if text.starts_with(&unc) {
        r"\\".encode_utf16().chain(text[unc.len()..].iter().copied()).collect()
    } else if text.starts_with(&prefix) {
        text[prefix.len()..].to_vec()
    } else {
        return None;
    };
    let fits = form.len() < 260;
    let parts = form.split(|&unit| unit == u16::from(b'\\')).filter(|part| !part.is_empty()).skip(1);
    let made = parts.map(wtf8).all(|part| !part.contains(&b':') && creatable(&part).is_ok());
    (fits && made).then_some(form)
}

/// The program's name for `CreateProcessW`: plain when that names the same
/// file, else verbatim, which it takes too.
fn program_path(name: &[u8]) -> io::Result<Vec<u16>> {
    if let Some(form) = plain(name) { return Ok(form); }
    to_windows(name).map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why.to_string()))
}

/// What `CreateProcessW` runs for PROGRAM (NAME's form), and its line: a
/// batch file through this system's cmd.exe by std's rule, its plain name
/// in the line (cmd reads no verbatim one); a shell Lisp names (VERBATIM)
/// given a switch and one command, that command as written; any other, a
/// shell given other arguments too, by the C runtime's rule, each argument
/// whole.
fn command(name: &[u8], program: Vec<u16>, args: &[Vec<u16>], verbatim: bool) -> io::Result<(Vec<u16>, Vec<u16>)> {
    let file = program.rsplit(|&unit| unit == u16::from(b'\\')).next().unwrap_or(&program);
    let file = String::from_utf16_lossy(file);
    if std::path::Path::new(&file).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd")) {
        let script = plain(name).ok_or_else(|| refused("a batch file has no name cmd.exe can read"))?;
        return Ok((command_prompt()?, quote::batch_line(&script, args)?));
    }
    let line = match args {
        [switch, command] if verbatim => quote::verbatim_line(&program, switch, command)?,
        args => quote::command_line(&program, args)?,
    };
    Ok((program, line))
}

/// This system's cmd.exe, in the system folder Windows reports, as std
/// finds it to run a batch file: never by `PATH` or the environment.
fn command_prompt() -> io::Result<Vec<u16>> {
    let mut folder = vec![0u16; 260];
    loop {
        let size = u32::try_from(folder.len()).map_err(io::Error::other)?;
        // UNSAFE(std does not report the system folder)
        // SAFETY: a buffer of SIZE units, which the call writes at most.
        let written = unsafe { GetSystemDirectoryW(folder.as_mut_ptr(), size) } as usize;
        if written == 0 { return Err(io::Error::last_os_error()); }
        if written < folder.len() {
            folder.truncate(written);
            folder.extend("\\cmd.exe".encode_utf16());
            return Ok(folder);
        }
        folder.resize(written, 0);
    }
}

fn refused(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

/// How Windows compares the environment names A and B: ordinally, without
/// regard to case, by its own case table.
fn compare_names(a: &[u16], b: &[u16]) -> Ordering {
    let (Ok(a_len), Ok(b_len)) = (i32::try_from(a.len()), i32::try_from(b.len())) else { return a.len().cmp(&b.len()) };
    // UNSAFE(std compares no strings by Windows's case table)
    // SAFETY: two slices of the lengths given; nothing is kept.
    match unsafe { CompareStringOrdinal(a.as_ptr(), a_len, b.as_ptr(), b_len, 1) } {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_EQUAL => Ordering::Equal,
        _ => Ordering::Greater,
    }
}

/// The environment block of ENTRIES, `NAME=VALUE` in Lisp's order: a name's
/// first entry wins, names compared as Windows compares them; sorted as
/// Windows wants; NUL-terminated entries and a final NUL.
fn environment(entries: &[Vec<u8>]) -> io::Result<Vec<u16>> {
    let mut kept: Vec<(Vec<u16>, Vec<u16>)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let entry = units(entry).filter(|e| !e.contains(&0)).ok_or_else(|| refused("an environment entry is not text Windows can take"))?;
        let Some(at) = entry.iter().skip(1).position(|&unit| unit == u16::from(b'=')).map(|at| at + 1) else { continue };
        kept.push((entry[..at].to_vec(), entry[at + 1..].to_vec()));
    }
    // A stable sort keeps a name's entries in Lisp's order, so the first of
    // each run is the one Lisp's precedence keeps.
    kept.sort_by(|a, b| compare_names(&a.0, &b.0));
    kept.dedup_by(|later, first| compare_names(&later.0, &first.0) == Ordering::Equal);
    let mut block = Vec::new();
    for (name, value) in kept {
        block.extend(name);
        block.push(u16::from(b'='));
        block.extend(value);
        block.push(0);
    }
    if block.is_empty() { block.push(0); }
    block.push(0);
    Ok(block)
}

/// An inheritable duplicate of HANDLE, for one spawn.
fn inheritable(handle: &OwnedHandle) -> io::Result<OwnedHandle> {
    let mut duplicate: HANDLE = std::ptr::null_mut();
    // UNSAFE(std duplicates a handle only without inheritance)
    // SAFETY: this process's pseudo-handle twice, an open handle, and a handle to fill.
    let ok = unsafe { DuplicateHandle(GetCurrentProcess(), handle.as_raw_handle(), GetCurrentProcess(), &raw mut duplicate, 0, 1, DUPLICATE_SAME_ACCESS) };
    if ok == 0 { return Err(io::Error::last_os_error()); }
    // UNSAFE(std owns a handle only from a raw one)
    // SAFETY: a handle DuplicateHandle returned, owned from here.
    Ok(unsafe { OwnedHandle::from_raw_handle(duplicate) })
}

/// The window flag: none when this process has a console, which the child
/// then shares (Ctrl-Break reaches it); else a hidden console of its own.
fn console_flag() -> u32 {
    if console_attached() { 0 } else { CREATE_NO_WINDOW }
}

/// Whether this process is attached to a console: what a child shares, and
/// what carries Ctrl-Break to it.
pub(super) fn console_attached() -> bool {
    let mut ids = [0u32; 4];
    // UNSAFE(std does not say whether a console is attached)
    // SAFETY: a buffer of four ids; the count is all that is read.
    unsafe { GetConsoleProcessList(ids.as_mut_ptr(), 4) > 0 }
}

/// An attribute list: the handles to inherit, and the job to join; deleted
/// on drop. What it names must outlive the call that reads it.
struct Attributes {
    buffer: Vec<usize>,
    handles: [HANDLE; 3],
    /// The job to join, null for none: the attribute reads a bare `HANDLE`,
    /// which an `Option` of one is not.
    job: HANDLE,
}

impl Attributes {
    fn new(stdio: &[OwnedHandle; 3], job: Option<&OwnedHandle>) -> io::Result<Box<Self>> {
        let count = if job.is_some() { 2 } else { 1 };
        let mut size = 0usize;
        // UNSAFE(std has no attribute list)
        // SAFETY: the documented size query: a null list and a size to fill.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &raw mut size) };
        let handles = [stdio[0].as_raw_handle(), stdio[1].as_raw_handle(), stdio[2].as_raw_handle()];
        let job = job.map_or(std::ptr::null_mut(), AsRawHandle::as_raw_handle);
        let mut list = Box::new(Self { buffer: vec![0; size.div_ceil(size_of::<usize>())], handles, job });
        // UNSAFE(std has no attribute list)
        // SAFETY: a buffer of at least SIZE bytes, aligned for pointers.
        if unsafe { InitializeProcThreadAttributeList(list.list(), count, 0, &raw mut size) } == 0 {
            list.buffer.clear();
            return Err(io::Error::last_os_error());
        }
        let handles = (&raw const list.handles).cast();
        list.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles, size_of::<[HANDLE; 3]>())?;
        if !list.job.is_null() {
            let job = (&raw const list.job).cast();
            list.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, job, size_of::<HANDLE>())?;
        }
        Ok(list)
    }
    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buffer.as_mut_ptr().cast()
    }
    fn set(&mut self, attribute: u32, value: *const core::ffi::c_void, size: usize) -> io::Result<()> {
        // UNSAFE(std has no attribute list)
        // SAFETY: an initialized list; VALUE is a field of this boxed list,
        // which outlives the call that reads it.
        if unsafe { UpdateProcThreadAttribute(self.list(), 0, attribute as usize, value, size, std::ptr::null_mut(), std::ptr::null()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Attributes {
    /// Deletes the list, once initialized.
    // HOST(pure): frees a list in this process's memory
    fn drop(&mut self) {
        if self.buffer.is_empty() { return; }
        // UNSAFE(std has no attribute list)
        // SAFETY: initialized in `new`, not deleted before.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// One `CreateProcessW` call's buffers, alive across it.
struct Call<'a> {
    application: &'a [u16],
    line: &'a mut Vec<u16>,
    dir: &'a [u16],
    block: &'a [u16],
    stdio: &'a [OwnedHandle; 3],
}

impl Call<'_> {
    /// Create the child with ATTRIBUTES, running.
    fn create(self, attributes: &mut Attributes, flags: u32) -> io::Result<(OwnedHandle, u32)> {
        self.start(attributes, flags).map(|(process, _, pid)| (process, pid))
    }

    /// `CreateProcessW` with ATTRIBUTES and FLAGS: process, primary thread, id.
    fn start(self, attributes: &mut Attributes, flags: u32) -> io::Result<(OwnedHandle, OwnedHandle, u32)> {
        let mut info = STARTUPINFOEXW::default();
        info.StartupInfo.cb = u32::try_from(size_of::<STARTUPINFOEXW>()).map_err(io::Error::other)?;
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.StartupInfo.hStdInput = self.stdio[0].as_raw_handle();
        info.StartupInfo.hStdOutput = self.stdio[1].as_raw_handle();
        info.StartupInfo.hStdError = self.stdio[2].as_raw_handle();
        info.lpAttributeList = attributes.list();
        let flags = flags | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_PROCESS_GROUP | console_flag();
        let mut process = PROCESS_INFORMATION::default();
        // UNSAFE(std's Command inherits every inheritable handle and names no job)
        // SAFETY: NUL-terminated application name and directory, a mutable
        // NUL-terminated line, a terminated block and an initialized list,
        // all alive across the call; bInheritHandles is TRUE for the list,
        // which names exactly the three duplicates.
        let ok = unsafe {
            CreateProcessW(self.application.as_ptr(), self.line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 1, flags,
                           self.block.as_ptr().cast(), self.dir.as_ptr(), &raw const info.StartupInfo, &raw mut process)
        };
        if ok == 0 { return Err(io::Error::last_os_error()); }
        // UNSAFE(std owns a handle only from a raw one)
        // SAFETY: handles CreateProcessW returned, owned from here.
        let (handle, thread) = unsafe { (OwnedHandle::from_raw_handle(process.hProcess), OwnedHandle::from_raw_handle(process.hThread)) };
        Ok((handle, thread, process.dwProcessId))
    }
}

#[cfg(test)]
#[path = "spawn_tests.rs"]
mod tests;
