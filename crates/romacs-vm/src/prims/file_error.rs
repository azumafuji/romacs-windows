//! Lisp conditions for filesystem errors. Directory and lock operations
//! always name their operation. GNU report_file_errno omits it for EEXIST.
use super::{Fault, Leaf, Value};
use std::io;

/// Read and write primitives report the system message for the saved errno.
pub(super) fn file_errno(cx: &mut Leaf<'_>, operation: &str, name: Value, error: &io::Error) -> Fault {
    errno(cx, operation, &[name], &io::Error::from_raw_os_error(error.raw_os_error().unwrap_or(0)))
}

pub(super) fn errno(cx: &mut Leaf<'_>, operation: &str, paths: &[Value], error: &io::Error) -> Fault {
    let operation = (error.raw_os_error() != Some(libc::EEXIST)).then_some(operation);
    signal(cx, operation, paths, error)
}

pub(super) fn io_fault(cx: &mut Leaf<'_>, operation: &str, file: Value, error: &io::Error) -> Fault {
    signal(cx, Some(operation), &[file], error)
}

fn signal(cx: &mut Leaf<'_>, operation: Option<&str>, paths: &[Value], error: &io::Error) -> Fault {
    let condition = match error.raw_os_error() {
        Some(libc::EEXIST) if operation.is_none() => "file-already-exists",
        Some(libc::ENOENT) => "file-missing",
        Some(libc::EACCES) => "permission-denied",
        _ => "file-error",
    };
    let mut data = cx.list(paths);
    let message = cx.string(&io_text(error));
    data = cx.cons(message, data);
    if let Some(operation) = operation {
        let name = cx.string(operation);
        data = cx.cons(name, data);
    }
    Fault::Signal(cx.intern(condition), data)
}

/// Keep the system message without the suffix Rust adds for an OS error.
pub(super) fn io_text(error: &io::Error) -> String {
    let mut text = error.to_string();
    if let Some(end) = text.rfind(" (os error ") {
        text.truncate(end);
    }
    text
}
