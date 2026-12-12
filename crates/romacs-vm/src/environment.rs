use crate::Vm;

pub(super) fn snapshot() -> Vec<Vec<u8>> {
    crate::host::env_snapshot().into_iter().map(|(name, value)| {
        let mut entry = crate::host::os_bytes(&name);
        entry.push(b'=');
        entry.extend(crate::host::os_bytes(&value));
        entry
    }).collect()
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
