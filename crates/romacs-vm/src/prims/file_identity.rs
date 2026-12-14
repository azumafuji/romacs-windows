//! GNU get-file-buffer is expanded-name equality, NOT inode equality.
//! The GUI's stronger visit lookup is deliberately separately named.
use super::{Fault, Leaf, Next, Step, Value};
use super::fileio::find_file_name_handler;
use crate::prim::leaf::Kind;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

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
    Ok(Step::Done(cx.file_visits().into_iter().find(|(_, name, _, _)| *name == path)
        .map_or(Value::NIL, |(buffer, _, _, _)| buffer)))
}

fn as_path(bytes: &[u8]) -> &Path {
    Path::new(std::ffi::OsStr::from_bytes(bytes))
}

/// Whether GNU would call a handler of NAME for OPERATION.
fn selected(cx: &mut Leaf<'_>, name: Value, operation: &str) -> std::result::Result<bool, Fault> {
    let operation = cx.intern(operation);
    Ok(find_file_name_handler(cx, name, operation)? != Value::NIL)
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
    let path = cx.file_name_path(expanded)?;
    let bytes = path.as_os_str().as_bytes();
    if selected(cx, expanded, "get-file-buffer")? { return lisp(cx); }
    let visits = cx.file_visits();
    if let Some((buffer, _, _, _)) = visits.iter().find(|(_, name, _, _)| *name == bytes) {
        return Ok(Step::Done(*buffer));
    }
    if selected(cx, expanded, "file-truename")? { return lisp(cx); }
    // GNU files.el checks the saved truename before the inode fallback.
    let truename = crate::host::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let true_value = cx.file_name_value(truename.as_os_str().as_bytes());
    for operation in ["file-truename", "abbreviate-file-name", "file-attributes"] {
        if selected(cx, true_value, operation)? { return lisp(cx); }
    }
    if let Some((buffer, _, _, _)) = visits.iter().find(|(_, name, _, saved)| {
        saved.as_deref().map(as_path) == Some(truename.as_path())
            && crate::host::canonicalize(as_path(name)).as_deref().unwrap_or_else(|_| as_path(name)) == truename
    }) {
        return Ok(Step::Done(*buffer));
    }
    let identity = crate::forwarded::file_identity(&path);
    for (buffer, name, visited, saved) in visits {
        if identity.is_some() && visited == identity {
            let candidate = cx.file_name_value(&name);
            let saved = cx.file_name_value(saved.as_deref().unwrap_or(&name));
            if selected(cx, candidate, "file-exists-p")? || selected(cx, saved, "file-attributes")? { return lisp(cx); }
            if crate::forwarded::file_identity(as_path(&name)) == identity { return Ok(Step::Done(buffer)); }
        }
    }
    Ok(Step::Done(Value::NIL))
}}
