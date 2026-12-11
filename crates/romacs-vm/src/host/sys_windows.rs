//! The Windows calls the host makes that std has no name for: `sys.rs`'s
//! place on Windows. Each is a small safe function around one unsafe call,
//! declared with its reason. What Windows has no answer to is an error or
//! None, never a number made up for it.
//!
//! These name nothing of the VM, so that a small program can ask them on
//! Windows (`host.rs` records, refuses and counts).
use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem;
use windows_sys::Win32::System::{ProcessStatus, SystemInformation, Threading};

/// A Windows call's nonzero-or-error result.
fn status(result: i32) -> io::Result<()> {
    if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Close this process's standard stream FD: refused. std reads the streams
/// anew at each use, so one closed would be another handle's number next.
pub(super) fn close(_: i32) -> io::Result<()> {
    Err(super::unavailable("Closing a standard stream is"))
}

/// End this process now with CODE: no destructor, atexit handler or
/// buffered output of it runs.
pub(super) fn exit_at_once(code: i32) -> ! {
    signal_hook::low_level::exit(code)
}

// Files.

/// PATH as a call takes it: absolute, and, when it is long, in the form
/// whose length Windows does not limit, as std writes it.
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    /// What a directory's name may take, the least of Windows's limits.
    const LIMIT: usize = 247;
    let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
    let mut name: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().collect();
    if name.contains(&0) { return Err(super::error::c_error(libc::EINVAL)); }
    if name.len() > LIMIT && !name.starts_with(&units(r"\\?\")) && !name.starts_with(&units(r"\\.\")) {
        // `\\server\share' is `\\?\UNC\server\share'.
        let (form, rest) = if name.starts_with(&units(r"\\")) { (r"\\?\UNC\", 2) } else { (r"\\?\", 0) };
        name = [units(form), name.split_off(rest)].concat();
    }
    name.push(0);
    Ok(name)
}

/// What makes a file or directory with the rules of DESCRIPTOR, and gives
/// its handle to no child.
fn attributes(descriptor: &mut [u32]) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_mut_ptr().cast(),
        bInheritHandle: 0,
    }
}

/// A file made at PATH where nothing is, not even a link, with the access
/// rules of DESCRIPTOR (`identity::private_rules`), open for RIGHTS, others
/// having SHARE meanwhile.
pub(super) fn create_new(path: &Path, rights: u32, share: u32, descriptor: &mut [u32]) -> io::Result<File> {
    let (name, rules) = (wide(path)?, attributes(descriptor));
    let flags = FileSystem::FILE_ATTRIBUTE_NORMAL | FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    // UNSAFE(std makes a file with its directory's rules alone: CreateFileW takes others)
    // SAFETY: NAME ends in NUL; RULES names DESCRIPTOR, a whole one that outlives the call; a null template asks for none.
    let handle = unsafe { FileSystem::CreateFileW(name.as_ptr(), rights, share, &rules, FileSystem::CREATE_NEW, flags, std::ptr::null_mut()) };
    if handle == INVALID_HANDLE_VALUE { return Err(io::Error::last_os_error()); }
    // UNSAFE(a handle Windows returned is owned by what from_raw_handle makes of it)
    // SAFETY: HANDLE was just opened, is a file's, and nothing else owns it.
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// A directory made at PATH with the access rules of DESCRIPTOR.
pub(super) fn create_dir(path: &Path, descriptor: &mut [u32]) -> io::Result<()> {
    let (name, rules) = (wide(path)?, attributes(descriptor));
    // UNSAFE(std makes a directory with its parent's rules alone: CreateDirectoryW takes others)
    // SAFETY: NAME ends in NUL; RULES names DESCRIPTOR, a whole one that outlives the call.
    status(unsafe { FileSystem::CreateDirectoryW(name.as_ptr(), &rules) })
}

/// FROM renamed TO, where nothing may be; never to another volume.
pub(super) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (wide(from)?, wide(to)?);
    // UNSAFE(std's rename replaces: MoveFileExW without its flags does not)
    // SAFETY: both names end in NUL and are only read.
    status(unsafe { FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0) })
}

/// Delete the open FILE or empty directory, opened with the right to: it
/// itself, when its last handle closes, whatever has its name by then.
pub(super) fn delete(file: &File) -> io::Result<()> {
    let gone = FileSystem::FILE_DISPOSITION_INFO { DeleteFile: true };
    let size = size_of_val(&gone) as u32;
    // UNSAFE(std deletes by name: SetFileInformationByHandle is a system call)
    // SAFETY: FILE keeps its handle open; GONE is a live local of the size given, only read.
    status(unsafe { FileSystem::SetFileInformationByHandle(file.as_raw_handle(), FileSystem::FileDispositionInfo, (&raw const gone).cast(), size) })
}

/// The bytes this user may still take of the volume DIR is on, all of it,
/// and what is free.
pub(super) fn disk_space(dir: &Path) -> io::Result<[u64; 3]> {
    let name = wide(dir)?;
    let [mut available, mut total, mut free] = [0; 3];
    // UNSAFE(std has no free space: GetDiskFreeSpaceExW is a system call)
    // SAFETY: NAME ends in NUL; the three are live locals the call fills.
    status(unsafe { FileSystem::GetDiskFreeSpaceExW(name.as_ptr(), &mut available, &mut total, &mut free) })?;
    Ok([available, total, free])
}

/// Close HANDLE, with the error dropping it discards.
pub(super) fn close_owned(handle: OwnedHandle) -> io::Result<()> {
    // UNSAFE(std closes a handle and discards the error: CloseHandle is a system call)
    // SAFETY: into_raw_handle gave its one owner's handle up, so it is closed here once.
    status(unsafe { CloseHandle(handle.into_raw_handle()) })
}

// Clocks and meters.

/// A FILETIME that counts a time taken, in 100 ns, as that time.
fn span(time: FILETIME) -> Duration {
    let ticks = u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100)
}

/// What a FILETIME counts in a second.
pub(super) const TICKS_PER_SECOND: u64 = 10_000_000;

/// The user and system time this process has used, counted by Windows in
/// steps of its clock interrupt (about 16 ms).
pub(super) fn self_usage() -> io::Result<(Duration, Duration)> {
    let [mut made, mut ended, mut system, mut user] = [FILETIME::default(); 4];
    // UNSAFE(std has no process times: GetProcessTimes is a system call)
    // SAFETY: the pseudo handle names this process and needs no closing; the four are live locals the call fills.
    status(unsafe { Threading::GetProcessTimes(Threading::GetCurrentProcess(), &mut made, &mut ended, &mut system, &mut user) })?;
    Ok((span(user), span(system)))
}

/// The processor time the calling thread has used, in the same steps.
pub(super) fn thread_cpu_time() -> io::Result<Duration> {
    let [mut made, mut ended, mut system, mut user] = [FILETIME::default(); 4];
    // UNSAFE(std has no thread times: GetThreadTimes is a system call)
    // SAFETY: the pseudo handle names this thread and needs no closing; the four are live locals the call fills.
    status(unsafe { Threading::GetThreadTimes(Threading::GetCurrentThread(), &mut made, &mut ended, &mut system, &mut user) })?;
    Ok(span(user) + span(system))
}

/// The time since Windows started, sleep included, in steps of its clock
/// interrupt.
pub(super) fn boot_clock() -> Duration {
    // UNSAFE(std has no time since the start: GetTickCount64 is a system call)
    // SAFETY: it takes nothing and returns a number.
    Duration::from_millis(unsafe { SystemInformation::GetTickCount64() })
}

/// The calling thread's number.
pub(super) fn thread_id() -> u32 {
    // UNSAFE(std's ThreadId is its own count, not the system's number)
    // SAFETY: it takes nothing and returns a number.
    unsafe { Threading::GetCurrentThreadId() }
}

// The machine.

/// RAM in all and free, then the page files' size and what is free of it,
/// in bytes. Not the commit limit, which Windows reports as "page file":
/// it counts RAM too.
pub(super) fn memory_info() -> io::Result<[u64; 4]> {
    let mut memory = SystemInformation::MEMORYSTATUSEX { dwLength: size_of::<SystemInformation::MEMORYSTATUSEX>() as u32, ..Default::default() };
    // UNSAFE(std has no memory figures: GlobalMemoryStatusEx is a system call)
    // SAFETY: MEMORY is a live local of the length it says, which the call fills.
    status(unsafe { SystemInformation::GlobalMemoryStatusEx(&mut memory) })?;
    let page = page_size();
    let [total, used] = page_files()?.map(|pages| pages * page);
    Ok([memory.ullTotalPhys, memory.ullAvailPhys, total, total.saturating_sub(used)])
}

/// The pages of every page file, and those in use.
fn page_files() -> io::Result<[u64; 2]> {
    /// One page file, added to the two sums CONTEXT names.
    extern "system" fn add(context: *mut core::ffi::c_void, file: *mut ProcessStatus::ENUM_PAGE_FILE_INFORMATION, _: *const u16) -> i32 {
        // UNSAFE(K32EnumPageFilesW gives its callback raw pointers)
        // SAFETY: CONTEXT is `page_files`'s local, which waits for the call and touches nothing meanwhile; FILE is Windows's for this call.
        let (sums, file) = unsafe { (&mut *context.cast::<[u64; 2]>(), &*file) };
        sums[0] += file.TotalSize as u64;
        sums[1] += file.TotalInUse as u64;
        1
    }
    let mut sums = [0u64; 2];
    // UNSAFE(std has no page files: K32EnumPageFilesW is a system call)
    // SAFETY: `add` has the callback's type and gets SUMS, a live local, back as it is given; the call ends before SUMS is read.
    status(unsafe { ProcessStatus::K32EnumPageFilesW(Some(add), (&raw mut sums).cast()) })?;
    Ok(sums)
}

/// The bytes of a page.
pub(super) fn page_size() -> u64 {
    let mut system = SystemInformation::SYSTEM_INFO::default();
    // UNSAFE(std has no page size: GetNativeSystemInfo is a system call)
    // SAFETY: SYSTEM is a live local the call fills; it cannot fail.
    unsafe { SystemInformation::GetNativeSystemInfo(&mut system) };
    system.dwPageSize.into()
}

/// The processors this process may run on by its affinity, None when it
/// says nothing: its threads are in more than one group of 64.
pub(super) fn processors_allowed() -> Option<u64> {
    let (mut process, mut system) = (0, 0);
    // UNSAFE(std counts the processors of a group, whatever the affinity)
    // SAFETY: the pseudo handle names this process; the two are live locals the call fills.
    status(unsafe { Threading::GetProcessAffinityMask(Threading::GetCurrentProcess(), &mut process, &mut system) }).ok()?;
    Some(u64::from(process.count_ones())).filter(|&count| count > 0)
}

/// The processors of the machine that are on, of every group.
pub(super) fn processors_active() -> Option<u64> {
    // UNSAFE(std counts the processors of one group)
    // SAFETY: it takes a number and returns one, 0 when it fails.
    Some(unsafe { Threading::GetActiveProcessorCount(Threading::ALL_PROCESSOR_GROUPS) }.into()).filter(|&count| count > 0)
}

/// Windows's version, "10.0.BUILD": the kernel's own answer, where
/// `GetVersionEx` tells a program with no manifest an older one.
pub(super) fn os_release() -> Option<String> {
    let mut version = SystemInformation::OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<SystemInformation::OSVERSIONINFOW>() as u32, ..Default::default() };
    // UNSAFE(std has no system version: RtlGetVersion is a system call)
    // SAFETY: VERSION is a live local of the size it says, which the call fills when it returns 0.
    let told = unsafe { windows_sys::Wdk::System::SystemServices::RtlGetVersion(&mut version) };
    (told == 0).then(|| format!("{}.{}.{}", version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber))
}

/// This machine's DNS host name. An error when Windows gives none or an
/// empty one: no name stands for "unknown", as two machines would share it
/// (a file lock judges by it whose process to look for).
pub(super) fn host_name() -> io::Result<String> {
    let mut name = vec![0u16; 64];
    loop {
        let mut length = name.len() as u32;
        // UNSAFE(std has no host name: GetComputerNameExW is a system call)
        // SAFETY: NAME is a live buffer of LENGTH units, of which the call fills LENGTH and says so there.
        let told = unsafe { SystemInformation::GetComputerNameExW(SystemInformation::ComputerNameDnsHostname, name.as_mut_ptr(), &mut length) };
        if told != 0 {
            name.truncate(length as usize);
            return host_name_of(&name);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) || length as usize <= name.len() { return Err(error); }
        name.resize(length as usize, 0);
    }
}

/// UNITS as a host name: some text.
fn host_name_of(units: &[u16]) -> io::Result<String> {
    String::from_utf16(units).ok().filter(|name| !name.trim().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Windows gives this machine no host name"))
}

/// BYTES filled from the system's random source.
pub(super) fn random(bytes: &mut [u8]) -> io::Result<()> {
    getrandom::fill(bytes).map_err(|error| error.raw_os_error().map_or_else(|| io::Error::other(error.to_string()), io::Error::from_raw_os_error))
}

// Signals: Windows delivers none to a thread.

/// F: there is nothing to block.
pub(super) fn with_signals_blocked<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// No signal has a text.
pub(super) fn signal_text(_: i32) -> Option<String> {
    None
}

// The user database, which is by number on Unix. Windows numbers no
// account, and who runs this process is `identity::own_account`'s answer.

/// An account's fields on Unix. Windows gives none of these: UID has no
/// counterpart there.
pub struct Passwd {
    pub uid: u32,
    pub name: Option<Vec<u8>>,
    pub gecos: Vec<u8>,
    pub dir: Option<Vec<u8>>,
}

/// 0, "no such entry", for a number, which names no account here, and
/// ENOSYS for a name, which may name one: nothing looks it up yet.
pub(super) fn passwd(key: Result<u32, &CStr>, _: usize) -> Result<Passwd, i32> {
    Err(if key.is_ok() { 0 } else { libc::ENOSYS })
}

/// As `passwd`, of a group.
pub(super) fn group(key: Result<u32, &CStr>, _: usize) -> Result<(Option<Vec<u8>>, u32), i32> {
    Err(if key.is_ok() { 0 } else { libc::ENOSYS })
}

/// None known: what Lisp's `system-groups' and `system-users' say of a
/// system that cannot list them.
pub(super) fn account_names(_: bool) -> Vec<Vec<u8>> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_counts_hundreds_of_nanoseconds() {
        let time = |high, low| span(FILETIME { dwHighDateTime: high, dwLowDateTime: low });
        assert_eq!(time(0, 1), Duration::from_nanos(100));
        assert_eq!(time(0, 10_000_000), Duration::from_secs(1));
        assert_eq!(time(1, 0), Duration::from_nanos(100) * 0x8000_0000 * 2);
    }

    /// No name is an error, and never a name two machines could share.
    #[test]
    fn no_host_name_is_an_error() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        assert_eq!(host_name_of(&units("here")).unwrap(), "here");
        for none in [units(""), units(" "), vec![0xd800]] {
            assert!(host_name_of(&none).is_err());
        }
    }

    /// A name may name an account, so it is not said to name none.
    #[test]
    fn an_account_not_looked_up_is_not_missing() {
        assert_eq!(passwd(Ok(0), 64).err(), Some(0));
        assert_eq!(passwd(Err(c"someone"), 64).err(), Some(libc::ENOSYS));
        assert_eq!(group(Err(c"Users"), 64).err(), Some(libc::ENOSYS));
    }
}
