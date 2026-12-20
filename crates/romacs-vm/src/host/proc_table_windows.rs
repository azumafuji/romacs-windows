//! Windows process table for `list-system-processes` and `process-attributes`
//! (`prims/system_process.rs`). Uses `ToolHelp` snapshots so PIDs are matched
//! exactly (avoiding `OpenProcess`'s low-2-bit masking), verifies liveness, and
//! enriches openable processes with times, memory, token owner/group, and
//! command line via `NtQueryInformationProcess`.
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, FILETIME, INVALID_HANDLE_VALUE, STILL_ACTIVE, UNICODE_STRING,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenPrimaryGroup, TokenUser};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    WaitForSingleObject,
};

use super::identity::{Sid, name_of};

/// `FILETIME` ticks (100 ns) between 1601-01-01 and 1970-01-01.
const EPOCH_DIFF_TICKS: i128 = 116_444_736_000_000_000;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32.cast_signed();
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32.cast_signed();
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005_u32.cast_signed();

/// Snapshot and runtime details for a single live Windows process.
#[derive(Debug)]
pub struct WindowsProcessRecord {
    pub euid: Option<u32>,
    pub user: Option<String>,
    pub egid: Option<u32>,
    pub group: Option<String>,
    pub comm: String,
    pub state: &'static str,
    pub ppid: i64,
    pub thcount: i64,
    pub pri: i64,
    pub start_nanos: Option<i128>,
    pub utime_nanos: Option<i128>,
    pub stime_nanos: Option<i128>,
    pub vsize_kb: Option<u64>,
    pub rss_kb: Option<u64>,
    pub majflt: Option<u64>,
    pub total_mem_kb: Option<u64>,
    pub args: Option<String>,
}

struct Snapshot(OwnedHandle);

impl Snapshot {
    fn open() -> io::Result<Self> {
        // UNSAFE(std has no process snapshot API: CreateToolhelp32Snapshot is a system call)
        // SAFETY: TH32CS_SNAPPROCESS takes pid 0 and returns an owned handle or INVALID_HANDLE_VALUE.
        let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // UNSAFE(wrap the newly created snapshot handle in OwnedHandle)
        // SAFETY: handle is valid and exclusively owned here.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    fn for_each(&self, mut f: impl FnMut(&PROCESSENTRY32W) -> bool) -> io::Result<()> {
        let dw_size = u32::try_from(size_of::<PROCESSENTRY32W>())
            .map_err(|_| io::Error::other("PROCESSENTRY32W size overflow"))?;
        let mut entry = PROCESSENTRY32W { dwSize: dw_size, ..Default::default() };
        // UNSAFE(std has no process enumeration: Process32FirstW fills a live local struct)
        // SAFETY: self.0 is a valid snapshot handle and entry has dwSize initialized.
        let mut ok = unsafe { Process32FirstW(self.0.as_raw_handle(), &raw mut entry) } != 0;
        while ok {
            if !f(&entry) {
                break;
            }
            // UNSAFE(Process32NextW continues iteration into the same live local struct)
            // SAFETY: self.0 is a valid snapshot handle and entry has dwSize initialized.
            ok = unsafe { Process32NextW(self.0.as_raw_handle(), &raw mut entry) } != 0;
        }
        Ok(())
    }
}

/// Every live Windows process ID that fits in a positive `i32`.
///
/// # Errors
/// Returns an I/O error if the `ToolHelp` snapshot cannot be opened.
// HOST(pure): a query of the system's process table
pub fn process_ids() -> io::Result<Vec<i32>> {
    let snap = Snapshot::open()?;
    let mut pids = Vec::new();
    snap.for_each(|entry| {
        if let Ok(pid) = i32::try_from(entry.th32ProcessID)
            && pid > 0
        {
            pids.push(pid);
        }
        true
    })?;
    Ok(pids)
}

/// Snapshot and runtime attributes for live process `pid`, or `None` if absent
/// or already exited.
// HOST(pure): a query of the system's process table
#[must_use]
pub fn process_record(pid: i32) -> Option<WindowsProcessRecord> {
    let pid_u32 = u32::try_from(pid).ok().filter(|&p| p > 0)?;
    let snap = Snapshot::open().ok()?;
    let mut found = None;
    snap.for_each(|entry| {
        if entry.th32ProcessID == pid_u32 {
            found = Some(*entry);
            return false;
        }
        true
    })
    .ok()?;
    let entry = found?;
    let mut record = base_record(&entry);
    match open_live(pid_u32) {
        OpenOutcome::Live(handle) => {
            enrich(&handle, &mut record);
            Some(record)
        }
        OpenOutcome::AccessDenied => Some(record),
        OpenOutcome::Gone => None,
    }
}

fn base_record(entry: &PROCESSENTRY32W) -> WindowsProcessRecord {
    let end = entry
        .szExeFile
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(entry.szExeFile.len());
    WindowsProcessRecord {
        euid: None,
        user: None,
        egid: None,
        group: None,
        comm: String::from_utf16_lossy(&entry.szExeFile[..end]),
        state: "R",
        ppid: i64::from(entry.th32ParentProcessID),
        thcount: i64::from(entry.cntThreads),
        pri: i64::from(entry.pcPriClassBase),
        start_nanos: None,
        utime_nanos: None,
        stime_nanos: None,
        vsize_kb: None,
        rss_kb: None,
        majflt: None,
        total_mem_kb: None,
        args: None,
    }
}

enum OpenOutcome {
    Live(OwnedHandle),
    AccessDenied,
    Gone,
}

fn open_process_raw(pid: u32, rights: u32) -> io::Result<OwnedHandle> {
    // UNSAFE(std opens no process by PID: OpenProcess is a system call)
    // SAFETY: plain integer arguments; returned non-null handle is exclusively owned.
    let handle = unsafe { OpenProcess(rights, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // UNSAFE(wrap the newly opened process handle)
    // SAFETY: handle is valid and exclusively owned here.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn open_live(pid: u32) -> OpenOutcome {
    let denied = |e: &io::Error| e.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed());
    let (handle, can_wait) = match open_process_raw(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
        Ok(h) => (h, true),
        Err(e) if denied(&e) => match open_process_raw(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
            Ok(h) => (h, false),
            Err(e2) if denied(&e2) => return OpenOutcome::AccessDenied,
            Err(_) => return OpenOutcome::Gone,
        },
        Err(_) => return OpenOutcome::Gone,
    };
    if !is_exact_and_alive(&handle, pid, can_wait) {
        return OpenOutcome::Gone;
    }
    OpenOutcome::Live(handle)
}

fn is_exact_and_alive(handle: &OwnedHandle, pid: u32, can_wait: bool) -> bool {
    let raw = handle.as_raw_handle();
    // UNSAFE(GetProcessId checks exact PID because OpenProcess masks low 2 bits)
    // SAFETY: handle is live for the duration of the call.
    if unsafe { GetProcessId(raw) } != pid {
        return false;
    }
    if can_wait {
        // UNSAFE(zero-timeout WaitForSingleObject checks whether the process exited)
        // SAFETY: handle was opened with PROCESS_SYNCHRONIZE and is live.
        return unsafe { WaitForSingleObject(raw, 0) } != WAIT_OBJECT_0;
    }
    let mut code = 0_u32;
    // UNSAFE(GetExitCodeProcess checks whether the process is still active)
    // SAFETY: handle is live and code is a valid writable local u32.
    if unsafe { GetExitCodeProcess(raw, &raw mut code) } != 0 {
        return code == STILL_ACTIVE.cast_unsigned();
    }
    true
}

fn enrich(handle: &OwnedHandle, record: &mut WindowsProcessRecord) {
    fill_times(handle, record);
    fill_memory(handle, record);
    fill_owner(handle, record);
    record.args = command_line(handle).or_else(|| image_path(handle));
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn fill_times(handle: &OwnedHandle, record: &mut WindowsProcessRecord) {
    let (mut creation, mut exit, mut kernel, mut user) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // UNSAFE(std has no GetProcessTimes wrapper)
    // SAFETY: handle is live and all four FILETIME locals are valid writable structs.
    let ok = unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &raw mut creation,
            &raw mut exit,
            &raw mut kernel,
            &raw mut user,
        )
    };
    if ok != 0 {
        record.start_nanos = Some((i128::from(filetime_to_u64(creation)) - EPOCH_DIFF_TICKS) * 100);
        record.utime_nanos = Some(i128::from(filetime_to_u64(user)) * 100);
        record.stime_nanos = Some(i128::from(filetime_to_u64(kernel)) * 100);
    }
}

fn fill_memory(handle: &OwnedHandle, record: &mut WindowsProcessRecord) {
    let mut pmc = PROCESS_MEMORY_COUNTERS::default();
    let Ok(pmc_size) = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()) else {
        return;
    };
    // UNSAFE(std has no GetProcessMemoryInfo wrapper)
    // SAFETY: handle is live and pmc is a valid writable PROCESS_MEMORY_COUNTERS of pmc_size bytes.
    if unsafe { GetProcessMemoryInfo(handle.as_raw_handle(), &raw mut pmc, pmc_size) } != 0 {
        record.vsize_kb = Some(pmc.PagefileUsage as u64 / 1024);
        record.rss_kb = Some(pmc.WorkingSetSize as u64 / 1024);
        record.majflt = Some(u64::from(pmc.PageFaultCount));
    }
    let mut status = MEMORYSTATUSEX::default();
    if let Ok(len) = u32::try_from(size_of::<MEMORYSTATUSEX>()) {
        status.dwLength = len;
        // UNSAFE(std has no GlobalMemoryStatusEx wrapper)
        // SAFETY: status is a live writable local with dwLength initialized.
        if unsafe { GlobalMemoryStatusEx(&raw mut status) } != 0 && status.ullTotalPhys > 0 {
            record.total_mem_kb = Some(status.ullTotalPhys / 1024);
        }
    }
}

fn fill_owner(handle: &OwnedHandle, record: &mut WindowsProcessRecord) {
    let mut token_raw = std::ptr::null_mut();
    // UNSAFE(std has no OpenProcessToken wrapper)
    // SAFETY: handle is live; token_raw is a valid writable handle slot.
    if unsafe { OpenProcessToken(handle.as_raw_handle(), TOKEN_QUERY, &raw mut token_raw) } == 0 {
        return;
    }
    // UNSAFE(wrap the newly opened process token)
    // SAFETY: token_raw is valid and exclusively owned here.
    let token = unsafe { OwnedHandle::from_raw_handle(token_raw) };
    if let Some(sid) = query_token_sid(&token, TokenUser) {
        record.euid = sid_rid(&sid);
        record.user = name_of(&sid);
    }
    if let Some(sid) = query_token_sid(&token, TokenPrimaryGroup) {
        record.egid = sid_rid(&sid);
        record.group = name_of(&sid);
    }
}

fn query_token_sid(token: &OwnedHandle, class: i32) -> Option<Sid> {
    let mut words = [0_u64; 16];
    let mut needed = 0_u32;
    let size = u32::try_from(size_of_val(&words)).ok()?;
    // UNSAFE(std has no GetTokenInformation wrapper)
    // SAFETY: token is live; words is an aligned 128-byte buffer and needed is writable.
    let ok = unsafe {
        GetTokenInformation(token.as_raw_handle(), class, words.as_mut_ptr().cast(), size, &raw mut needed)
    };
    if ok == 0 {
        return None;
    }
    #[expect(clippy::cast_possible_truncation, reason = "PSID pointer at offset 0 fits in usize")]
    let sid_ptr = words[0] as usize;
    let offset = sid_ptr.checked_sub(words.as_ptr() as usize)?;
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
    Sid::read(bytes.get(offset..)?)
}

fn sid_rid(sid: &Sid) -> Option<u32> {
    let bytes = sid.bytes();
    let parts = usize::from(*bytes.get(1)?);
    if parts == 0 || bytes.len() < 8 + 4 * parts {
        return None;
    }
    let tail = bytes.get(bytes.len() - 4..)?;
    Some(u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]))
}

fn command_line(handle: &OwnedHandle) -> Option<String> {
    let mut words = vec![0_u64; 256];
    for _ in 0..3 {
        let len = u32::try_from(size_of_val(words.as_slice())).ok()?;
        let mut needed = 0_u32;
        // UNSAFE(std has no ProcessCommandLineInformation query)
        // SAFETY: handle is live; words is aligned and writable for len bytes.
        let status = unsafe {
            NtQueryInformationProcess(
                handle.as_raw_handle(),
                ProcessCommandLineInformation,
                words.as_mut_ptr().cast(),
                len,
                &raw mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH
            || status == STATUS_BUFFER_TOO_SMALL
            || status == STATUS_BUFFER_OVERFLOW
        {
            let target = needed.max(len.saturating_mul(2));
            words.resize(target.div_ceil(8) as usize, 0);
            continue;
        }
        if status < 0 {
            return None;
        }
        return decode_unicode_string(&words);
    }
    None
}

fn decode_unicode_string(words: &[u64]) -> Option<String> {
    let byte_len = size_of_val(words);
    if byte_len < size_of::<UNICODE_STRING>() {
        return None;
    }
    // UNSAFE(interpret aligned buffer header as UNICODE_STRING returned by NtQueryInformationProcess)
    // SAFETY: words is 8-byte aligned and at least size_of::<UNICODE_STRING>() bytes.
    let us = unsafe { words.as_ptr().cast::<UNICODE_STRING>().read() };
    let buf_start = words.as_ptr() as usize;
    let buf_end = buf_start.checked_add(byte_len)?;
    let ptr = us.Buffer as usize;
    let str_bytes = usize::from(us.Length);
    if str_bytes == 0 || !str_bytes.is_multiple_of(2) || ptr < buf_start || ptr.checked_add(str_bytes)? > buf_end {
        return None;
    }
    let units = str_bytes / 2;
    // UNSAFE(read UTF-16 slice bounded inside words)
    // SAFETY: ptr..ptr+str_bytes is verified within words and properly aligned for u16.
    let slice = unsafe { std::slice::from_raw_parts(us.Buffer, units) };
    Some(String::from_utf16_lossy(slice))
}

fn image_path(handle: &OwnedHandle) -> Option<String> {
    let mut buf = vec![0_u16; 1024];
    let mut len = u32::try_from(buf.len()).ok()?;
    // UNSAFE(std has no QueryFullProcessImageNameW for arbitrary PIDs)
    // SAFETY: handle is live; buf is writable for len UTF-16 code units.
    let ok = unsafe { QueryFullProcessImageNameW(handle.as_raw_handle(), 0, buf.as_mut_ptr(), &raw mut len) };
    if ok == 0 || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(buf.get(..len as usize)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_ids_contains_current_and_only_positive_values() {
        let me = i32::try_from(std::process::id()).unwrap();
        let pids = process_ids().unwrap();
        assert!(pids.contains(&me), "missing own pid {me}");
        assert!(pids.iter().all(|&pid| pid > 0));
    }

    #[test]
    fn process_record_returns_current_and_rejects_invalid_or_masked_pids() {
        let me = i32::try_from(std::process::id()).unwrap();
        let rec = process_record(me).expect("current process must have a record");
        assert_eq!(rec.state, "R");
        assert!(!rec.comm.is_empty());
        assert!(rec.thcount >= 1);
        assert!(rec.start_nanos.is_some());
        assert!(rec.rss_kb.is_some());
        assert!(rec.args.is_some());
        assert!(process_record(-1).is_none());
        assert!(process_record(0).is_none());
        // Low-2-bit masking check: Windows OpenProcess accepts pid+1, our snapshot rejects it.
        assert!(process_record(me + 1).is_none());
    }

    #[test]
    fn exited_child_has_no_record() {
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "exit", "0"])
            .spawn()
            .unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(process_record(pid).is_none());
    }
}
