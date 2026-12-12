//! Integration proposal: install as src/prim/leaf/filelock.rs, then `mod filelock;`
//! alongside `mod fileio;` in prim.rs. Never executes Lisp or collects.
use super::*;
impl Leaf<'_> {
    #[cfg(unix)]
    pub(crate) fn filelock_process_exists(&self, pid: i32) -> bool {
        // Positive validated process ID only; signal zero cannot send a signal.
        crate::host::kill(pid, 0).map_or_else(|e| e.raw_os_error() == Some(libc::EPERM), |()| true)
    }
    #[cfg(unix)]
    pub(crate) fn filelock_login_name(&mut self) -> Vec<u8> {
        let uid = crate::host::euid();
        crate::host::user_by_uid(uid, 16384).map_or_else(|_| b"unknown".to_vec(), |entry| entry.name.unwrap_or_default())
    }
    /// The account's name, without its domain, as Linux gives its password
    /// entry's: `unknown` when it cannot be read. A lock's user is told to
    /// people, never trusted.
    #[cfg(windows)]
    pub(crate) fn filelock_login_name(&mut self) -> Vec<u8> {
        crate::host::own_account().map_or_else(|_| b"unknown".to_vec(), |account| account.name.into_bytes())
    }
    #[cfg(unix)]
    pub(crate) fn filelock_create_nonce(&mut self, path: &std::path::Path) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
        let parent = path.parent().unwrap_or(std::path::Path::new("."));
        crate::host::temp_file(&parent.join(".#-emacsXXXXXX"))
    }
}
