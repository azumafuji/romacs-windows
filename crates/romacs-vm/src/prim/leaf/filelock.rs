//! File lock ownership checks and nonce creation for the file primitives.
use super::Leaf;
impl Leaf<'_> {
    #[cfg(unix)]
    pub(crate) fn filelock_process_exists(pid: i64) -> bool {
        // Only positive local PIDs. Signal zero checks existence and permission.
        let Ok(pid @ 1..) = i32::try_from(pid) else { return false };
        crate::host::kill(pid, 0).map_or_else(|e| e.raw_os_error() == Some(libc::EPERM), |()| true)
    }
    #[cfg(unix)]
    pub(crate) fn filelock_login_name() -> Vec<u8> {
        let uid = crate::host::euid();
        crate::host::user_by_uid(uid, 16384).map_or_else(|_| b"unknown".to_vec(), |entry| entry.name.unwrap_or_default())
    }
    /// The account's name, without its domain, as Linux gives its password
    /// entry's: `unknown` when it cannot be read. A lock's user is told to
    /// people, never trusted.
    #[cfg(windows)]
    pub(crate) fn filelock_login_name() -> Vec<u8> {
        crate::host::own_account().map_or_else(|_| b"unknown".to_vec(), |account| account.name.into_bytes())
    }
    #[cfg(unix)]
    pub(crate) fn filelock_create_nonce(path: &std::path::Path) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
        let parent = path.parent().unwrap_or(std::path::Path::new("."));
        crate::host::temp_file(&parent.join(".#-emacsXXXXXX"))
    }
}

#[cfg(unix)]
#[test]
fn invalid_lock_pids_never_probe_a_process_group_or_wrap_to_a_live_pid() {
    let own = i64::from(crate::host::pid());
    for pid in [i64::MIN, -1, 0, 1 + i64::from(i32::MAX), (1 << 32) + own, i64::MAX] {
        assert!(!Leaf::filelock_process_exists(pid), "{pid}");
    }
}
