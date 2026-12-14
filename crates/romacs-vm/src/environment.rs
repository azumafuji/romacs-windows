use crate::Vm;

pub(super) fn snapshot() -> Vec<Vec<u8>> {
    let entries = crate::host::env_snapshot().into_iter().map(|(name, value)| {
        let mut entry = crate::host::os_bytes(&name);
        entry.push(b'=');
        entry.extend(crate::host::os_bytes(&value));
        entry
    }).collect();
    if cfg!(windows) { with_home(entries) } else { entries }
}

/// Windows: ENTRIES with `HOME` added when Windows started Romacs without
/// one, set to USERPROFILE's bytes when they name a home
/// ([`names_home_directory`]). So `(getenv "HOME")`, `~` and a child's
/// environment then name the one home `~` already meant, as GNU's w32.c
/// and Neomacs add a HOME there too. A HOME that is set is the user's and
/// is kept: one set to nothing stays empty for `getenv` and a child, as
/// GNU keeps it, while `~` reads it as absent and means USERPROFILE (Task
/// 007-C); one set to no directory makes `~` signal. Nothing is added when
/// USERPROFILE names no home. Only Romacs's own environment changes, not
/// the process's or the system's.
fn with_home(mut entries: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    if variable(&entries, b"HOME").is_some() { return entries; }
    let Some(profile) = variable(&entries, b"USERPROFILE").filter(|profile| names_home_directory(profile)) else { return entries };
    let mut home = b"HOME=".to_vec();
    home.extend_from_slice(profile);
    entries.push(home);
    entries
}

/// Windows: whether VALUE can name a home directory: not empty, no NUL, and
/// a drive's or a share's absolute name, as `expand-file-name` requires of
/// HOME and USERPROFILE.
pub(crate) fn names_home_directory(value: &[u8]) -> bool {
    use crate::host::file_names::{Kind, kind};
    !value.is_empty() && !value.contains(&0) && matches!(kind(value), Kind::Drive | Kind::Unc | Kind::VerbatimDrive | Kind::VerbatimUnc)
}

/// callproc.c init_callproc_1: decode_env_path ("PATH", default_PATH, false).
/// An unset or empty PATH uses the Linux default; an empty component is ".".
/// GNU appends its own libexec helper directory; Romacs installs none.
/// On Windows PATH is parted by `;', has no default, and each directory is
/// written as Lisp writes names (`file_names::lisp_form`).
fn exec_path(path: Option<&[u8]>) -> Vec<Vec<u8>> {
    let windows = cfg!(windows);
    let path = path.filter(|p| !p.is_empty()).unwrap_or(if windows { b"" } else { b"/bin:/usr/bin" });
    if path.is_empty() { return Vec::new(); }
    let separator = if windows { b';' } else { b':' };
    path.split(|&b| b == separator).map(|d| match d {
        [] => b".".to_vec(),
        d if windows => crate::host::file_names::lisp_form(d),
        d => d.to_vec(),
    }).collect()
}

/// The value of the variable NAME in ENTRIES, `NAME=VALUE` each: the last
/// such, as the environment Romacs started with has it. On Windows names
/// are compared without regard to the case of ASCII letters, as Windows
/// compares them.
fn variable<'a>(entries: &'a [Vec<u8>], name: &[u8]) -> Option<&'a [u8]> {
    entries.iter().rev().find_map(|entry| {
        let (key, value) = entry.split_at_checked(name.len())?;
        let same = if cfg!(windows) { key.eq_ignore_ascii_case(name) } else { key == name };
        value.strip_prefix(b"=").filter(|_| same)
    })
}

pub(crate) fn multibyte(bytes: &[u8]) -> bool {
    if bytes.is_ascii() { return false; }
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let Some((code, width)) = crate::lstring::decode_char(remaining) else { return false; };
        if code > crate::lstring::MAX_5_BYTE_CHAR { return false; }
        remaining = &remaining[width..];
    }
    true
}

impl Vm {
    /// Lisp's string for the file name BYTES, as DECODE_FILE makes it:
    /// unibyte when ASCII, else multibyte with each byte that is no UTF-8 a
    /// raw-byte character (`prims::fileio::file_name_value`). No byte is
    /// lost, so the name finds the file it came from.
    pub(crate) fn file_name_string(&mut self, bytes: Vec<u8>) -> crate::Value {
        if bytes.is_ascii() { return self.make_lisp_string(bytes, false); }
        let (internal, _) = crate::text::octets_as_multibyte(&bytes);
        self.make_lisp_string(internal, true)
    }

    pub(super) fn initialize_environment_slot(&mut self, name: &str) {
        if !matches!(name, "process-environment" | "initial-environment" | "exec-path") { return; }
        let Some(entries) = self.environment_snapshot.take() else { return; };
        let path = variable(&entries, b"PATH").map(<[u8]>::to_vec);
        let values = entries.into_iter().rev().map(|bytes| {
            let multibyte = multibyte(&bytes);
            self.make_lisp_string(bytes, multibyte)
        }).collect::<Vec<_>>();
        let process = self.list_value(&values);
        let initial = self.list_value(&values);
        self.declare_special_raw("process-environment", process);
        self.declare_special_raw("initial-environment", initial);
        let directories = exec_path(path.as_deref()).into_iter().map(|bytes| {
            let multibyte = multibyte(&bytes);
            self.make_lisp_string(bytes, multibyte)
        }).collect::<Vec<_>>();
        let exec = self.list_value(&directories);
        self.declare_special_raw("exec-path", exec);
    }
}

/// GNU's emacs_wd, as glibc's get_current_dir_name gives it at startup:
/// PWD when it names the same file as ".", so a directory reached through a
/// symlink keeps its spelling, else getcwd. Captured once, by the first
/// `Vm::new` as the host starts; VM2 never changes the process working
/// directory. None when it cannot be determined, or names an unreachable
/// directory (a leading `(', emacs_get_current_dir_name).
///
/// On Windows it is the working directory as Lisp writes it: PWD there is
/// a Unix shell's spelling, of another system's names.
pub(crate) fn startup_directory() -> Option<&'static [u8]> {
    static DIRECTORY: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    DIRECTORY.get_or_init(|| {
        if cfg!(unix)
            && let Some(pwd) = crate::host::getenv("PWD")
            && crate::host::names_working_directory(std::path::Path::new(&pwd))
        {
            return Some(crate::host::os_bytes(&pwd));
        }
        crate::host::current_dir().ok().map(|dir| crate::host::lisp_name(dir.as_os_str()))
    }).as_deref().filter(|dir| dir.first() != Some(&b'('))
}

#[cfg(test)]
mod tests {
    use super::{names_home_directory, with_home};

    fn entries(list: &[&str]) -> Vec<Vec<u8>> {
        list.iter().map(|entry| entry.as_bytes().to_vec()).collect()
    }

    #[test]
    fn a_missing_home_is_the_profile() {
        let given = entries(&["USERPROFILE=C:\\Users\\someone", "PATH=x"]);
        let want = entries(&["USERPROFILE=C:\\Users\\someone", "PATH=x", "HOME=C:\\Users\\someone"]);
        assert_eq!(with_home(given), want);
        let share = entries(&["USERPROFILE=//server/share/someone"]);
        assert_eq!(with_home(share).last().map(Vec::as_slice), Some(&b"HOME=//server/share/someone"[..]));
    }

    #[test]
    fn a_home_the_user_set_is_kept() {
        for home in ["HOME=D:\\home", "HOME=", "HOME=relative"] {
            let given = entries(&[home, "USERPROFILE=C:\\Users\\someone"]);
            assert_eq!(with_home(given.clone()), given);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_home_is_found_whatever_its_case_on_windows() {
        let given = entries(&["Home=D:\\home", "USERPROFILE=C:\\Users\\someone"]);
        assert_eq!(with_home(given.clone()), given);
    }

    #[test]
    fn nothing_is_added_without_a_profile_that_names_a_home() {
        for profile in [&[][..], &["USERPROFILE="][..], &["USERPROFILE=relative\\dir"][..], &["USERPROFILE=C:"][..]] {
            let given = entries(profile);
            assert_eq!(with_home(given.clone()), given);
        }
    }

    #[test]
    fn a_home_directory_is_a_drives_or_a_shares() {
        for name in ["C:\\Users\\someone", "c:/Users/someone", "//server/share/someone", "\\\\?\\C:\\Users"] {
            assert!(names_home_directory(name.as_bytes()), "{name}");
        }
        for name in ["", "relative", "C:relative", "C:", "/rooted", "~/home", "C:\\a\0b"] {
            assert!(!names_home_directory(name.as_bytes()), "{name:?}");
        }
    }
}
