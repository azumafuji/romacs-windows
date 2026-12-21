//! A host error in C's numbers, which choose its Lisp condition (fileio.c
//! `get_file_errno_data`), and in words.
//!
//! On Unix an error's number is C's. On Windows std's errors carry Windows's
//! numbers, `GetLastError`'s and Winsock's: another list, in which 17 is
//! "another disk" where C's is "file exists". So shared code compares an
//! error with C's numbers through `c_number` alone, and makes one from a C
//! number with `c_error`, which never passes it off as Windows's. The error
//! itself goes on as it was made: its own number, its source and its kind.
#[cfg(windows)]
use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;
use std::io;

/// The C number ERROR stands for, None when it stands for none.
// HOST(pure): reads an error in memory
#[cfg(unix)]
#[must_use]
pub fn c_number(error: &io::Error) -> Option<i32> {
    error.raw_os_error()
}

/// The error C calls NUMBER, for a failure Romacs finds itself.
// HOST(pure): makes an error in memory
#[cfg(unix)]
#[must_use]
pub fn c_error(number: i32) -> io::Error {
    io::Error::from_raw_os_error(number)
}

/// The C number ERROR stands for, None when it stands for none: the one
/// `c_error` made it from, else the one that says what its Windows number
/// does. An error of no number, such as a refusal, stands for one only when
/// its kind has a Lisp condition of its own.
// HOST(pure): reads an error in memory
#[cfg(windows)]
#[must_use]
pub fn c_number(error: &io::Error) -> Option<i32> {
    if let Some(why) = error.get_ref().and_then(|source| source.downcast_ref::<CError>()) {
        return Some(why.number);
    }
    match error.raw_os_error() {
        Some(number) => of_windows(number),
        None => match error.kind() {
            io::ErrorKind::NotFound => Some(libc::ENOENT),
            io::ErrorKind::AlreadyExists => Some(libc::EEXIST),
            io::ErrorKind::PermissionDenied => Some(libc::EACCES),
            _ => None,
        },
    }
}

/// The error C calls NUMBER, for a failure Romacs finds itself. NUMBER is
/// the error's source, and no number of the system's.
// HOST(pure): makes an error in memory
#[cfg(windows)]
#[must_use]
pub fn c_error(number: i32) -> io::Error {
    io::Error::new(kind(number), CError { number, words: None })
}

/// The error C calls NUMBER, in the words WORDS, for a failure Romacs finds
/// itself: its kind and condition by NUMBER, its words for people.
// HOST(pure): makes an error in memory
#[cfg(windows)]
#[must_use]
pub(super) fn c_error_words(number: i32, words: &'static str) -> io::Error {
    io::Error::new(kind(number), CError { number, words: Some(words) })
}

/// ERROR in the words Lisp is given: its own, without std's number.
// HOST(pure): reads an error in memory
#[cfg(unix)]
#[must_use]
pub fn words(error: &io::Error) -> String {
    own_words(error)
}

/// ERROR in the words Lisp is given. Windows words its errors in the user's
/// language, so one with a condition of its own (missing, there already,
/// denied) has C's words, the same on every machine. Any other keeps
/// Windows's, which say more than C's. For people alone: what a program
/// decides by is `c_number`.
// HOST(pure): reads an error in memory
#[cfg(windows)]
#[must_use]
pub fn words(error: &io::Error) -> String {
    match c_number(error) {
        Some(number @ (libc::ENOENT | libc::EEXIST | libc::EACCES)) if error.get_ref().is_none() => error_text(number),
        _ => own_words(error),
    }
}

fn own_words(error: &io::Error) -> String {
    let text = error.to_string();
    text.rsplit_once(" (os error ").map_or(text.as_str(), |(words, _)| words).to_owned()
}

/// C's number NUMBER as an error's source, in its own words if given.
#[cfg(windows)]
#[derive(Debug)]
struct CError {
    number: i32,
    words: Option<&'static str>,
}

#[cfg(windows)]
impl std::fmt::Display for CError {
    // HOST(pure): writes a text in memory
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.words {
            Some(words) => f.write_str(words),
            None => f.write_str(&error_text(self.number)),
        }
    }
}

#[cfg(windows)]
impl std::error::Error for CError {}

/// What a Windows user may do when their token may not create a symbolic link.
#[cfg(windows)]
const SYMLINK_PRIVILEGE_WORDS: &str = "Creating symbolic links on Windows requires Developer Mode or the 'Create symbolic links' user right (SeCreateSymbolicLinkPrivilege). Enable Developer Mode in Windows Settings, grant the user right in Local Security Policy, or run Romacs elevated.";

/// ERROR as Lisp should hear it when Windows refuses a symbolic link for want
/// of privilege; any other error is left as Windows gave it.
// HOST(pure): makes an error in memory
#[cfg(windows)]
#[must_use]
pub(super) fn symlink_error(error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD.cast_signed()) {
        c_error_words(libc::EPERM, SYMLINK_PRIVILEGE_WORDS)
    } else {
        error
    }
}

/// The C number that says what Windows's NUMBER does, None where C has no
/// such error. Winsock's numbers, from 10004 up, map to their POSIX
/// counterparts for stream sockets.
#[cfg(windows)]
fn of_windows(number: i32) -> Option<i32> {
    Some(match number {
        // ERROR_FILE_NOT_FOUND, _PATH_NOT_FOUND, _INVALID_DRIVE, _BAD_NETPATH, _BAD_NET_NAME
        2 | 3 | 15 | 53 | 67 => libc::ENOENT,
        // ERROR_ACCESS_DENIED
        5 => libc::EACCES,
        // ERROR_FILE_EXISTS, _ALREADY_EXISTS
        80 | 183 => libc::EEXIST,
        // ERROR_NOT_SAME_DEVICE
        17 => libc::EXDEV,
        // ERROR_DIRECTORY, _DIRECTORY_NOT_SUPPORTED, _DIR_NOT_EMPTY
        267 => libc::ENOTDIR,
        336 => libc::EISDIR,
        145 => libc::ENOTEMPTY,
        // ERROR_INVALID_PARAMETER, _INVALID_NAME, _BAD_PATHNAME; _NOT_A_REPARSE_POINT, as readlink(2) of no link
        87 | 123 | 161 | 4390 => libc::EINVAL,
        // ERROR_FILENAME_EXCED_RANGE, _CANT_RESOLVE_FILENAME
        206 => libc::ENAMETOOLONG,
        1921 => libc::ELOOP,
        // ERROR_PRIVILEGE_NOT_HELD
        1314 => libc::EPERM,
        // ERROR_SHARING_VIOLATION, _LOCK_VIOLATION, _BUSY: another program has the file
        32 | 33 | 170 => libc::EBUSY,
        // ERROR_WRITE_PROTECT; _HANDLE_DISK_FULL, _DISK_FULL
        19 => libc::EROFS,
        39 | 112 => libc::ENOSPC,
        // ERROR_TOO_MANY_OPEN_FILES; _NOT_ENOUGH_MEMORY, _OUTOFMEMORY
        4 => libc::EMFILE,
        8 | 14 => libc::ENOMEM,
        // ERROR_BROKEN_PIPE, _NO_DATA; _TOO_MANY_LINKS
        109 | 232 => libc::EPIPE,
        1142 => libc::EMLINK,
        // ERROR_INVALID_FUNCTION, _NOT_SUPPORTED, _CALL_NOT_IMPLEMENTED: the file system cannot
        1 | 50 | 120 => libc::ENOSYS,
        _ => return of_winsock(number),
    })
}

/// Winsock error codes (WSA*) mapped to C errno values.
#[cfg(windows)]
fn of_winsock(number: i32) -> Option<i32> {
    Some(match number {
        10004 => libc::EINTR,
        10009 => libc::EBADF,
        10013 => libc::EACCES,
        10014 => libc::EFAULT,
        10022 => libc::EINVAL,
        10024 => libc::EMFILE,
        10035 => libc::EAGAIN,
        10036 => libc::EINPROGRESS,
        10037 => libc::EALREADY,
        10038 => libc::ENOTSOCK,
        10040 => libc::EMSGSIZE,
        10042 => libc::ENOPROTOOPT,
        10043 => libc::EPROTONOSUPPORT,
        10045 => libc::EOPNOTSUPP,
        10047 => libc::EAFNOSUPPORT,
        10048 => libc::EADDRINUSE,
        10049 => libc::EADDRNOTAVAIL,
        10050 => libc::ENETDOWN,
        10051 => libc::ENETUNREACH,
        10053 => libc::ECONNABORTED,
        10054 => libc::ECONNRESET,
        10055 => libc::ENOBUFS,
        10056 => libc::EISCONN,
        10057 => libc::ENOTCONN,
        10058 => libc::EPIPE,
        10060 => libc::ETIMEDOUT,
        10061 => libc::ECONNREFUSED,
        10063 => libc::ENAMETOOLONG,
        10065 => libc::EHOSTUNREACH,
        _ => return None,
    })
}

/// The kind std gives C's NUMBER on Unix.
#[cfg(windows)]
fn kind(number: i32) -> io::ErrorKind {
    use io::ErrorKind;
    match number {
        libc::ENOENT => ErrorKind::NotFound,
        libc::EEXIST => ErrorKind::AlreadyExists,
        libc::EACCES | libc::EPERM => ErrorKind::PermissionDenied,
        libc::EINVAL => ErrorKind::InvalidInput,
        libc::ENOTDIR => ErrorKind::NotADirectory,
        libc::EISDIR => ErrorKind::IsADirectory,
        libc::ENOTEMPTY => ErrorKind::DirectoryNotEmpty,
        libc::EXDEV => ErrorKind::CrossesDevices,
        libc::ENAMETOOLONG => ErrorKind::InvalidFilename,
        libc::EBUSY => ErrorKind::ResourceBusy,
        libc::EAGAIN => ErrorKind::WouldBlock,
        libc::EINTR => ErrorKind::Interrupted,
        libc::ETIMEDOUT => ErrorKind::TimedOut,
        libc::EPIPE => ErrorKind::BrokenPipe,
        libc::ECONNREFUSED => ErrorKind::ConnectionRefused,
        libc::ECONNRESET => ErrorKind::ConnectionReset,
        libc::ECONNABORTED => ErrorKind::ConnectionAborted,
        libc::ENOTCONN => ErrorKind::NotConnected,
        libc::EADDRINUSE => ErrorKind::AddrInUse,
        libc::EADDRNOTAVAIL => ErrorKind::AddrNotAvailable,
        libc::ENOSYS => ErrorKind::Unsupported,
        _ => ErrorKind::Other,
    }
}

/// The C library's text for the error ERRNO (`emacs_strerror`).
// HOST(pure): a process, user or system query
#[cfg(unix)]
#[must_use]
pub fn error_text(errno: i32) -> String {
    super::sys::error_text(errno)
}

/// glibc's text for C's NUMBER (`emacs_strerror`): Windows's C library words
/// some otherwise.
// HOST(pure): reads a table in memory
#[cfg(windows)]
#[must_use]
pub fn error_text(number: i32) -> String {
    TEXTS.iter().find(|(known, _)| *known == number)
        .map_or_else(|| format!("Unknown error {number}"), |(_, text)| (*text).to_owned())
}

/// glibc's words for the numbers Romacs makes or is given.
#[cfg(any(windows, test))]
const TEXTS: &[(i32, &str)] = &[
    (0, "Success"),
    (libc::EPERM, "Operation not permitted"),
    (libc::ENOENT, "No such file or directory"),
    (libc::ESRCH, "No such process"),
    (libc::EINTR, "Interrupted system call"),
    (libc::EIO, "Input/output error"),
    (libc::ENXIO, "No such device or address"),
    (libc::EBADF, "Bad file descriptor"),
    (libc::EAGAIN, "Resource temporarily unavailable"),
    (libc::ENOMEM, "Cannot allocate memory"),
    (libc::EACCES, "Permission denied"),
    (libc::EBUSY, "Device or resource busy"),
    (libc::EEXIST, "File exists"),
    (libc::EXDEV, "Invalid cross-device link"),
    (libc::ENOTDIR, "Not a directory"),
    (libc::EISDIR, "Is a directory"),
    (libc::EINVAL, "Invalid argument"),
    (libc::EMFILE, "Too many open files"),
    (libc::ENOSPC, "No space left on device"),
    (libc::EROFS, "Read-only file system"),
    (libc::EMLINK, "Too many links"),
    (libc::EPIPE, "Broken pipe"),
    (libc::ERANGE, "Numerical result out of range"),
    (libc::ENAMETOOLONG, "File name too long"),
    (libc::ENOSYS, "Function not implemented"),
    (libc::ENOTEMPTY, "Directory not empty"),
    (libc::ELOOP, "Too many levels of symbolic links"),
    (libc::ENOTSUP, "Operation not supported"),
    (libc::ECONNREFUSED, "Connection refused"),
    (libc::ECONNRESET, "Connection reset by peer"),
    (libc::ECONNABORTED, "Connection aborted"),
    (libc::ENOTCONN, "Transport endpoint is not connected"),
    (libc::ETIMEDOUT, "Connection timed out"),
    (libc::EADDRINUSE, "Address already in use"),
    (libc::EADDRNOTAVAIL, "Cannot assign requested address"),
    (libc::EHOSTUNREACH, "No route to host"),
    (libc::ENETUNREACH, "Network is unreachable"),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// On Unix the three are what their callers wrote out before.
    #[cfg(unix)]
    #[test]
    fn unix_errors_are_as_they_were() {
        for number in 0..=133 {
            let error = io::Error::from_raw_os_error(number);
            assert_eq!(c_number(&error), error.raw_os_error());
            assert_eq!((c_error(number).raw_os_error(), c_error(number).kind()), (Some(number), error.kind()));
            let text = error.to_string();
            assert_eq!(words(&error), text.rsplit_once(" (os error ").map_or(text.as_str(), |(t, _)| t));
        }
        let refusal = io::Error::other("no");
        assert_eq!((c_number(&refusal), words(&refusal).as_str()), (None, "no"));
    }

    /// The words kept here for Windows are the C library's where there is one to ask.
    #[cfg(unix)]
    #[test]
    fn the_texts_are_glibcs() {
        for &(number, text) in TEXTS {
            assert_eq!(error_text(number), text);
        }
    }

    /// No number of one list is read as the other's.
    #[cfg(windows)]
    #[test]
    fn a_number_stays_in_its_own_list() {
        let windows = io::Error::from_raw_os_error;
        assert_eq!(c_number(&windows(17)), Some(libc::EXDEV), "17 is `another disk', not EEXIST");
        assert_eq!(c_number(&windows(183)), Some(libc::EEXIST));
        assert_eq!(c_number(&windows(5)), Some(libc::EACCES), "denied, and never missing");
        assert_eq!(c_number(&windows(13)), None, "13 is `invalid data', not EACCES");
        assert_eq!(c_number(&windows(21)), None, "21 is `not ready', not EISDIR");
        assert_eq!(c_number(&windows(0)), None);
        assert_eq!(c_number(&windows(10061)), Some(libc::ECONNREFUSED));
        for number in 0..=140 {
            let error = c_error(number);
            assert_eq!((error.raw_os_error(), c_number(&error)), (None, Some(number)), "a C number is no system number");
        }
        assert_eq!(c_error(libc::EISDIR).to_string(), "Is a directory");
    }

    /// An error keeps its number, its kind and its source, whatever is asked of it.
    #[cfg(windows)]
    #[test]
    fn a_refusal_is_no_absence() {
        let refusal = io::Error::new(io::ErrorKind::Unsupported, "Processes are not available on Windows yet");
        assert_eq!((c_number(&refusal), words(&refusal).as_str()), (None, "Processes are not available on Windows yet"));
        let denied = io::Error::new(io::ErrorKind::PermissionDenied, "open to others");
        assert_eq!((c_number(&denied), words(&denied).as_str()), (Some(libc::EACCES), "open to others"), "its own words");
        assert_eq!(c_number(&io::ErrorKind::NotFound.into()), Some(libc::ENOENT));
        let used = io::Error::from_raw_os_error(32);
        assert_eq!((c_number(&used), used.raw_os_error()), (Some(libc::EBUSY), Some(32)));
        assert!(words(&used) != "Device or resource busy" && !words(&used).contains("os error"), "{}", words(&used));
        assert_eq!(words(&io::Error::from_raw_os_error(3)), "No such file or directory");
    }

    /// A symlink privilege refusal tells the user what to enable and still
    /// carries EPERM; other errors keep their own words.
    #[cfg(windows)]
    #[test]
    fn symlink_privilege_refusal_has_actionable_words() {
        let refused = symlink_error(io::Error::from_raw_os_error(ERROR_PRIVILEGE_NOT_HELD.cast_signed()));
        assert_eq!(c_number(&refused), Some(libc::EPERM));
        assert_eq!((refused.kind(), refused.raw_os_error()), (io::ErrorKind::PermissionDenied, None));
        assert_eq!(words(&refused), SYMLINK_PRIVILEGE_WORDS);
        assert_eq!(refused.to_string(), SYMLINK_PRIVILEGE_WORDS);
        assert!(SYMLINK_PRIVILEGE_WORDS.contains("Developer Mode"));
        assert!(SYMLINK_PRIVILEGE_WORDS.contains("SeCreateSymbolicLinkPrivilege"));
        let worded = c_error_words(libc::EACCES, "custom words");
        assert_eq!((c_number(&worded), words(&worded).as_str()), (Some(libc::EACCES), "custom words"));
        let missing = symlink_error(io::Error::from_raw_os_error(3));
        assert_eq!((c_number(&missing), words(&missing).as_str()), (Some(libc::ENOENT), "No such file or directory"));
    }
}
