//! GNU get-file-buffer is expanded-name equality, NOT inode equality.
//! The GUI's stronger visit lookup is deliberately separately named.
use super::{Fault, Leaf, Next, Step, Value};
use super::fileio::find_file_name_handler;
use crate::prim::leaf::Kind;
use crate::forwarded::VisitKey;

defsubr! { name = "get-file-buffer", gnu = "buffer.c:493", effect = Global,
fn get_file_buffer(cx, filename: Value) -> Next {
    super::fileio::expanding(cx, filename, file_buffer_expanded, vec![])
}}

fn file_buffer_expanded(cx: &mut Leaf<'_>, expanded: Value, _: &[Value]) -> Next {
    let operation = cx.intern("get-file-buffer");
    let f = find_file_name_handler(cx, expanded, operation)?;
    if f != Value::NIL {
        // GNU ignores any handler result other than a buffer.
        return Ok(Step::Call {
            f, args: vec![operation, expanded], saved: vec![],
            then: |cx, value, _| Ok(Step::Done(match cx.kind(value) {
                Kind::Buffer | Kind::ByteBuffer => value,
                _ => Value::NIL,
            })),
        });
    }
    let path = cx.file_name_bytes(expanded)?;
    cx.file_buffer(&VisitKey::Name(path)).map(Step::Done)
}

// A buffer or nil on an indexed lookup. Return t to retain find-buffer's
// Lisp loop for general values, defaults, void locals and advised readers.
defsubr! { name = "romacs--file-number-buffer", gnu = "buffer.c:541", effect = Reads,
fn file_number_buffer(cx, variable: Value, value: Value) {
    cx.file_number_buffer(variable, value)
}}

fn as_path(bytes: &[u8]) -> Option<std::path::PathBuf> {
    crate::host::file_path(bytes.to_vec()).ok()
}

/// Whether a visit may be found by its file's number: `files.el`'s
/// `buffer-file-numbers-unique`, as GNU's Lisp asks before it looks. Void
/// (`files.el` not loaded), its default: t, since the host identifies a
/// file by its volume and file number on every system.
fn numbers_unique(cx: &mut Leaf<'_>) -> std::result::Result<bool, Fault> {
    let symbol = cx.intern("buffer-file-numbers-unique");
    Ok(cx.variable_value(symbol)?.map_or(true, |value| value != Value::NIL))
}
/// Whether GNU would call a handler of NAME for OPERATION.
fn selected(cx: &mut Leaf<'_>, name: Value, operation: &str) -> std::result::Result<bool, Fault> {
    let operation = cx.intern(operation);
    Ok(find_file_name_handler(cx, name, operation)? != Value::NIL)
}

// (romacs-file-private-p FILE): t when FILE, links followed, is this user's
// alone, asked of the one open file: owned by the user `romacs-user-id'
// names and open to nobody else (on Unix no group or other bits and no
// access list beyond them; on Windows rules that let in nobody but the
// user, SYSTEM and Administrators). nil when it is not. When it cannot be
// told (missing, its rules unreadable) it signals `file-error', so an
// unknown is never taken for private. Who owns it alone is not asked here.
defsubr! { name = "romacs-file-private-p", gnu = "romacs:identity", effect = Global,
fn romacs_file_private_p(cx, filename: Value) -> Next {
    super::fileio::expanding(cx, filename, private_expanded, vec![])
}}

fn private_expanded(cx: &mut Leaf<'_>, expanded: Value, _: &[Value]) -> Next {
    let path = super::fileio::file_name_path(cx, expanded)?;
    match crate::host::private_file(&path) {
        Ok(private) => Ok(Step::Done(if private { Value::TRUE } else { Value::NIL })),
        Err(error) => Err(super::file_error::file_errno(cx, "Asking whether a file is private", expanded, &error)),
    }
}

// files.el `find-buffer-visiting' natively where no file name handler
// applies to the operations it would ask; GNU's own Lisp where one does.
defsubr! { name = "romacs-find-buffer-visiting", gnu = "files.el:2354", effect = Global,
fn find_buffer_visiting(cx, filename: Value) -> Next {
    let lisp = |cx: &mut Leaf<'_>| Ok(Step::Call { f: cx.intern("find-buffer-visiting"), args: vec![filename],
                                                  then: super::RETURNED, saved: vec![] });
    let Some(expanded) = super::expand_file_name::expand(cx, filename, Value::NIL)? else { return lisp(cx) };
    // Visits are compared as host bytes (ENCODE_FILE): a raw-named visit
    // is found by its raw name.
    let bytes = cx.file_name_bytes(expanded)?;
    let path = super::fileio::file_name_path(cx, expanded)?;
    if selected(cx, expanded, "get-file-buffer")? { return lisp(cx); }
    let buffer = cx.file_buffer(&VisitKey::Name(bytes))?;
    if buffer != Value::NIL { return Ok(Step::Done(buffer)); }
    if selected(cx, expanded, "file-truename")? { return lisp(cx); }
    // GNU files.el checks the saved truename before the inode fallback.
    let truename = crate::host::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let true_value = cx.file_name_value(crate::host::lisp_name(truename.as_os_str()));
    for operation in ["file-truename", "abbreviate-file-name", "file-attributes"] {
        if selected(cx, true_value, operation)? { return lisp(cx); }
    }
    for buffer in cx.visit_candidates(&VisitKey::Saved(truename.clone()))? {
        cx.quittable(Leaf::native_poll)?;
        let Some(name) = cx.visit_name(buffer) else { continue };
        let resolved = as_path(&name).map(|p| crate::host::canonicalize(&p).unwrap_or(p));
        if resolved.as_deref() == Some(truename.as_path()) {
            return Ok(Step::Done(buffer));
        }
    }
    if !numbers_unique(cx)? { return Ok(Step::Done(Value::NIL)); }
    let Some(identity) = crate::forwarded::file_identity(&path) else { return Ok(Step::Done(Value::NIL)) };
    for buffer in cx.visit_candidates(&VisitKey::Identity(identity))? {
        cx.quittable(Leaf::native_poll)?;
        let Some(name) = cx.visit_name(buffer) else { continue };
        let candidate = cx.file_name_value(&name);
        let saved = cx.visit_truename(buffer);
        let saved = cx.file_name_value(saved.as_deref().unwrap_or(&name));
        if selected(cx, candidate, "file-exists-p")? || selected(cx, saved, "file-attributes")? { return lisp(cx); }
        if as_path(&name).and_then(|p| crate::forwarded::file_identity(&p)) == Some(identity) { return Ok(Step::Done(buffer)); }
    }
    Ok(Step::Done(Value::NIL))
}}
