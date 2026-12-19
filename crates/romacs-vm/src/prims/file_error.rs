//! Lisp conditions for filesystem errors. Directory and lock operations
//! always name their operation. GNU `report_file_errno` omits it for EEXIST.
use super::{Fault, Leaf, Value};
use std::io;

/// Read and write primitives report the system message for the saved errno.
pub(super) fn file_errno(cx: &mut Leaf<'_>, operation: &str, name: Value, error: &io::Error) -> Fault {
    let saved = crate::host::c_number(error).map_or_else(
        || io::Error::new(error.kind(), crate::host::words(error)),
        crate::host::c_error,
    );
    errno(cx, operation, &[name], &saved)
}

pub(super) fn errno(cx: &mut Leaf<'_>, operation: &str, paths: &[Value], error: &io::Error) -> Fault {
    let operation = (crate::host::c_number(error) != Some(libc::EEXIST)).then_some(operation);
    signal(cx, operation, paths, error)
}

pub(super) fn io_fault(cx: &mut Leaf<'_>, operation: &str, file: Value, error: &io::Error) -> Fault {
    signal(cx, Some(operation), &[file], error)
}

fn signal(cx: &mut Leaf<'_>, operation: Option<&str>, paths: &[Value], error: &io::Error) -> Fault {
    let condition = match crate::host::c_number(error) {
        Some(libc::EEXIST) if operation.is_none() => "file-already-exists",
        Some(libc::ENOENT) => "file-missing",
        Some(libc::EACCES) => "permission-denied",
        _ => "file-error",
    };
    file_condition(cx, condition, operation, paths, &crate::host::words(error))
}

/// Assemble the common (OPERATION MESSAGE PATH ...) data after the caller
/// chose the condition, including for errors with no system errno.
pub(super) fn file_condition(
    cx: &mut Leaf<'_>, condition: &str, operation: Option<&str>, paths: &[Value], message: &str,
) -> Fault {
    let mut data = cx.list(paths);
    let message = cx.string(message);
    data = cx.cons(message, data);
    if let Some(operation) = operation {
        let name = cx.string(operation);
        data = cx.cons(name, data);
    }
    Fault::Signal(cx.intern(condition), data)
}
