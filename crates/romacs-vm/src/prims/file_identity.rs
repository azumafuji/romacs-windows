//! GNU get-file-buffer is expanded-name equality, NOT inode equality.
//! The GUI's stronger visit lookup is deliberately separately named.
use super::*;
use super::fileio::find_file_name_handler;

defsubr! { name = "get-file-buffer", gnu = "buffer.c:493", effect = Global,
fn get_file_buffer(cx, filename: Value) -> Step {
    super::fileio::expanding(cx, filename, file_buffer_expanded, vec![])
}}

fn file_buffer_expanded(cx: &mut Leaf<'_>, expanded: Value, _: &[Value]) -> Next {
    let operation = cx.intern("get-file-buffer");
    let f = find_file_name_handler(cx, expanded, operation)?;
    if f != Value::NIL {
        return Ok(Step::Call { f, args: vec![operation, expanded], then: handled_buffer, saved: vec![] });
    }
    let path = super::fileio::file_name_bytes(cx, expanded)?;
    Ok(Step::Done(cx.file_visits().into_iter().find(|(_, name, _, _)| *name == path)
        .map_or(Value::NIL, |(buffer, _, _, _)| buffer)))
}

/// buffer.c:509: a handler's value that is not a buffer is nil.
fn handled_buffer(cx: &mut Leaf<'_>, value: Value, _: &[Value]) -> Next {
    Ok(Step::Done(if matches!(cx.kind(value), crate::prim::leaf::Kind::Buffer | crate::prim::leaf::Kind::ByteBuffer) { value } else { Value::NIL }))
}

/// Whether a visit may be found by its file's number: `files.el`'s
/// `buffer-file-numbers-unique`, as GNU's Lisp asks before it looks. Void
/// (`files.el` not loaded), its default there: t, but nil on Windows.
fn numbers_unique(cx: &mut Leaf<'_>) -> std::result::Result<bool, Fault> {
    let symbol = cx.intern("buffer-file-numbers-unique");
    Ok(cx.variable_value(symbol)?.map_or(cfg!(unix), |value| value != Value::NIL))
}
/// Whether GNU would call a handler of NAME for OPERATION.
fn selected(cx: &mut Leaf<'_>, name: Value, operation: &str) -> std::result::Result<bool, Fault> {
    let operation = cx.intern(operation);
    Ok(find_file_name_handler(cx, name, operation)? != Value::NIL)
}

/// files.el `find-buffer-visiting' natively where no file name handler
/// applies to the operations it would ask; GNU's own Lisp where one does.
// (romacs-file-private-p FILE): t when FILE, links followed, is this user's
// alone, asked of the one open file: owned by the user `romacs-user-id'
// names and open to nobody else (on Unix no group or other bits and no
// access list beyond them; on Windows rules that let in nobody but the
// user, SYSTEM and Administrators). nil when it is not. When it cannot be
// told (missing, its rules unreadable) it signals `file-error', so an
// unknown is never taken for private. Who owns it alone is not asked here.
defsubr! { name = "romacs-file-private-p", gnu = "romacs:identity", effect = Global,
fn romacs_file_private_p(cx, filename: Value) -> Step {
    super::fileio::expanding(cx, filename, private_expanded, vec![])
}}

fn private_expanded(cx: &mut Leaf<'_>, expanded: Value, _: &[Value]) -> Next {
    let path = super::fileio::file_name_path(cx, expanded)?;
    match crate::host::private_file(&path) {
        Ok(private) => Ok(Step::Done(if private { Value::TRUE } else { Value::NIL })),
        Err(error) => Err(super::fileio::file_errno(cx, "Asking whether a file is private", expanded, &error)),
    }
}

defsubr! { name = "romacs-find-buffer-visiting", gnu = "files.el:2354", effect = Global,
fn find_buffer_visiting(cx, filename: Value) -> Step {
    let lisp = |cx: &mut Leaf<'_>| Ok(Step::Call { f: cx.intern("find-buffer-visiting"), args: vec![filename],
                                                  then: super::fileio::returned, saved: vec![] });
    let Some(expanded) = super::expand_file_name::expand(cx, filename, Value::NIL)? else { return lisp(cx) };
    // Visits are compared as host bytes (ENCODE_FILE): a raw-named visit
    // is found by its raw name.
    let bytes = super::fileio::file_name_bytes(cx, expanded)?;
    let path = super::fileio::file_name_path(cx, expanded)?;
    if selected(cx, expanded, "get-file-buffer")? { return lisp(cx); }
    let visits = cx.file_visits();
    if let Some((buffer, _, _, _)) = visits.iter().find(|(_, name, _, _)| *name == bytes) {
        return Ok(Step::Done(*buffer));
    }
    if selected(cx, expanded, "file-truename")? { return lisp(cx); }
    // GNU files.el checks the saved truename before the inode fallback.
    let truename = crate::host::lisp_name(crate::host::canonicalize(&path).unwrap_or_else(|_| path.clone()).as_os_str());
    let true_value = super::fileio::file_name_value(cx, &truename);
    for operation in ["file-truename", "abbreviate-file-name", "file-attributes"] {
        if selected(cx, true_value, operation)? { return lisp(cx); }
    }
    // A visit's name as the host path, and its true name as Lisp's bytes.
    let as_path = |bytes: &[u8]| crate::host::file_path(bytes.to_vec()).ok();
    let true_of = |bytes: &[u8]| as_path(bytes).and_then(|path| crate::host::canonicalize(path).ok())
        .map_or_else(|| bytes.to_vec(), |path| crate::host::lisp_name(path.as_os_str()));
    if let Some((buffer, _, _, _)) = visits.iter().find(|(_, name, _, saved)| {
        saved.as_deref() == Some(&truename[..]) && true_of(name) == truename
    }) {
        return Ok(Step::Done(*buffer));
    }
    if !numbers_unique(cx)? { return Ok(Step::Done(Value::NIL)); }
    let identity = crate::forwarded::file_identity(&path);
    for (buffer, name, visited, saved) in visits {
        if identity.is_some() && visited == identity {
            let candidate = super::fileio::file_name_value(cx, &name);
            let saved = super::fileio::file_name_value(cx, saved.as_deref().unwrap_or(&name));
            if selected(cx, candidate, "file-exists-p")? || selected(cx, saved, "file-attributes")? { return lisp(cx); }
            if as_path(&name).and_then(crate::forwarded::file_identity) == identity { return Ok(Step::Done(buffer)); }
        }
    }
    Ok(Step::Done(Value::NIL))
}}
