//! Native GNU fileio.c primitives reached by the real file-visiting journey.
use super::{Fault, Leaf, Next, Out, Step, Value};

defsubr! { name = "get-truename-buffer", gnu = "buffer.c:524", effect = Global,
fn get_truename_buffer(cx, filename: Value) {
    let field = cx.intern("buffer-file-truename");
    if let Some(found) = cx.indexed_truename(field, filename)? { return Ok(found); }
    let mut buffers = cx.lifecycle_list();
    while let Some((buffer, rest)) = cx.pair(buffers) {
        buffers = rest;
        if !cx.lifecycle_live_p(buffer) { continue; }
        let truename = cx.buffer_local_read(field, buffer)?;
        let Ok(actual) = cx.string_view(truename) else { continue; };
        // A symbol's name as `symbol-name' gives it, never its escaped key.
        if cx.with_text(filename, |name| (name.bytes, name.chars) == (&actual.bytes[..], actual.chars))? { return Ok(buffer); }
    }
    Ok(Value::NIL)
}}

#[cfg(unix)]
fn file_mode_string(mode: u32) -> Vec<u8> {
    let mut out = b"----------".to_vec();
    // POSIX's S_IF* values, the same on Linux and macOS (whose libc types them u16).
    out[0] = match mode & 0o170_000 { 0o040_000 => b'd', 0o120_000 => b'l', 0o020_000 => b'c', 0o060_000 => b'b', 0o010_000 => b'p', 0o140_000 => b's', _ => b'-' };
    for (i, (mask, letter)) in [(0o400,b'r'),(0o200,b'w'),(0o100,b'x'),(0o040,b'r'),(0o020,b'w'),(0o010,b'x'),(0o004,b'r'),(0o002,b'w'),(0o001,b'x')].into_iter().enumerate() {
        if mode & mask != 0 { out[i + 1] = letter; }
    }
    for (index, mask, lower, upper) in [(3,0o4000,b's',b'S'),(6,0o2000,b's',b'S'),(9,0o1000,b't',b'T')] {
        if mode & mask != 0 { out[index] = if out[index] == b'x' { lower } else { upper }; }
    }
    out
}

defsubr! { name = "file-attributes", gnu = "dired.c:953", effect = Global,
fn file_attributes(cx, filename: Value; optional id_format: Value) -> Next {
    // dired.c:974: internal_condition_case_2 (Fexpand_file_name, FILENAME,
    // Qnil, Qt, Fidentity): any condition, a handler's among them, is the
    // value, and a value that is not a string answers nil.
    match super::expand_file_name::expand(cx, filename, Value::NIL) {
        Ok(Some(expanded)) => attributes_expanded(cx, expanded, &[id_format, filename]),
        Ok(None) => {
            let form = catching_expansion(cx, filename);
            Ok(Step::Call { f: cx.intern("eval"), args: vec![form, Value::TRUE], then: attributes_expanded, saved: vec![id_format, filename] })
        }
        Err(_) => Ok(Step::Done(Value::NIL)),
    }
}}

/// (condition-case err (expand-file-name 'NAME nil) (t err))
fn catching_expansion(cx: &mut Leaf<'_>, name: Value) -> Value {
    let quote = cx.intern("quote");
    let quoted = cx.list(&[quote, name]);
    let expand = cx.intern("expand-file-name");
    let call = cx.list(&[expand, quoted, Value::NIL]);
    let err = cx.intern("err");
    let catch_all = cx.list(&[Value::TRUE, err]);
    let condition_case = cx.intern("condition-case");
    cx.list(&[condition_case, err, call, catch_all])
}

fn attributes_expanded(cx: &mut Leaf<'_>, expanded: Value, saved: &[Value]) -> Next {
    if !matches!(cx.kind(expanded), crate::prim::leaf::Kind::String | crate::prim::leaf::Kind::Bytes) {
        return Ok(Step::Done(Value::NIL));
    }
    let id_format = saved[0];
    let operation = cx.intern("file-attributes");
    let handler = super::fileio::find_file_name_handler(cx, expanded, operation)?;
    if handler != Value::NIL {
        if cx.is_native_remote_handler(handler)? {
            return Ok(Step::Done(cx.remote_stat(expanded, false, id_format)?));
        }
        let mut args = vec![operation, expanded];
        if id_format != Value::NIL { args.push(id_format); }
        return Ok(Step::Call { f: handler, args, then: super::RETURNED, saved: vec![] });
    }
    let Some(path) = super::filename::host_path_opt(cx, expanded)? else { return Ok(Step::Done(Value::NIL)); };
    let named = id_format != Value::NIL && id_format != cx.intern("integer");
    // A Dired listing's account tables answer only its exact 'string call.
    let tables = if cx.symbol_key(id_format) == Some("string") { cx.file_attribute_name_tables(saved[1]) } else { None };
    let resolve_now = named && tables.is_none();
    if cx.can_park_file_io() {
        return super::directory::file_attributes(cx, path, resolve_now, tables);
    }
    attributes_read(cx, read_attributes(&path, resolve_now, &|| false), tables)
}

/// Decode a link target like any other file name, including raw bytes.
fn symlink_target(cx: &mut Leaf<'_>, path: &std::path::Path) -> Option<Value> {
    let target = crate::host::read_link(path).ok()?;
    Some(cx.file_name_value(crate::host::lisp_name(target.as_os_str())))
}

/// The host half of one entry on Windows (`host::facts`).
#[cfg(windows)]
pub(super) struct Attributes {
    facts: crate::host::Facts,
    link: Option<std::path::PathBuf>,
    user: Option<String>,
    group: Option<String>,
}

/// PATH's row on Windows, not following a link; NAMES looks up both account names.
#[cfg(windows)]
pub(super) fn read_attributes(path: &std::path::Path, names: bool, stop: &dyn Fn() -> bool) -> Option<Attributes> {
    let facts = crate::host::facts(path).ok()?;
    let link = if matches!(facts.kind, crate::host::FileKind::Link) {
        Some(crate::host::read_link(path).ok()?)
    } else { None };
    let mut row = Attributes { facts, link, user: None, group: None };
    if names { row.lookup_names(stop); }
    Some(row)
}

#[cfg(windows)]
impl Attributes {
    pub(super) fn lookup_names(&mut self, stop: &dyn Fn() -> bool) {
        if !stop() && self.user.is_none() { self.user = self.facts.owner.as_ref().and_then(crate::host::name_of); }
        if !stop() && self.group.is_none() { self.group = self.facts.group.as_ref().and_then(crate::host::name_of); }
    }
}

#[cfg(windows)]
pub(super) fn attributes_read(cx: &mut Leaf<'_>, entry: Option<Attributes>, tables: Option<(Value, Value)>) -> Next {
    let Some(mut row) = entry else { return Ok(Step::Done(Value::NIL)) };
    if tables.is_some() { row.lookup_names(&|| false); }
    Ok(Step::Done(attribute_list(cx, Some(row), None)?))
}

/// ENTRY as `file-attributes` answers it on Windows, nil for no row.
/// Owner and group are SIDs as text, or with a string ID-FORMAT the
/// accounts' names where they have one; `S-1-0-0`, nobody, when the rules
/// cannot be read. INODE is the file's whole 128-bit number, DEVICE its
/// volume's serial number, nil where the file system numbers no files.
/// CTIME is the last change of the file's data or facts, as Windows keeps
/// it. MODES is `host::facts`' (its `?` where a right cannot be told).
#[cfg(windows)]
pub(super) fn attribute_list(cx: &mut Leaf<'_>, entry: Option<Attributes>, _: Option<(Value, Value)>) -> Out {
    let Some(Attributes { facts, link, user, group }) = entry else { return Ok(Value::NIL) };
    let file_type = match facts.kind {
        crate::host::FileKind::Directory => Value::TRUE,
        crate::host::FileKind::File | crate::host::FileKind::Socket => Value::NIL,
        crate::host::FileKind::Link => match link {
            Some(target) => cx.file_name_value(crate::host::lisp_name(target.as_os_str())),
            None => return Ok(Value::NIL),
        },
    };
    let links = cx.bigint(facts.links.into());
    let uid = principal(cx, facts.owner.as_ref(), user.as_deref());
    let gid = principal(cx, facts.group.as_ref(), group.as_deref());
    let [accessed, modified, changed] = facts.times;
    let atime = cx.lisp_time(super::time_value::nanos(accessed.0, accessed.1))?;
    let mtime = cx.lisp_time(super::time_value::nanos(modified.0, modified.1))?;
    let ctime = cx.lisp_time(super::time_value::nanos(changed.0, changed.1))?;
    let size = cx.bigint(facts.size.into());
    let mode = cx.make_string(facts.modes.into_bytes(), false);
    let inode = facts.id.map_or(Value::NIL, |id| cx.bigint(id.number().into()));
    let device = facts.id.map_or(Value::NIL, |id| cx.bigint(id.volume().into()));
    let mut list = Value::NIL;
    for value in [file_type, links, uid, gid, atime, mtime, ctime, size, mode, Value::TRUE, inode, device].into_iter().rev() { list = cx.cons(value, list); }
    Ok(list)
}

/// An owner or group SID as `file-attributes` gives it on Windows: its text,
/// or NAME when resolved. One that cannot be told is `S-1-0-0`, Windows's
/// "nobody": a string, as GNU's contract has it, and never equal to any
/// user's `romacs-user-id`.
#[cfg(windows)]
fn principal(cx: &mut Leaf<'_>, sid: Option<&crate::host::Sid>, name: Option<&str>) -> Value {
    if let Some(name) = name { return cx.string(name); }
    let Some(sid) = sid else { return cx.string("S-1-0-0") };
    cx.string(&sid.to_string())
}

/// The host half of one entry. A named lookup can itself block on NSS.
#[cfg(unix)]
pub(super) struct Attributes {
    metadata: std::fs::Metadata,
    link: Option<std::path::PathBuf>,
    user: Option<Vec<u8>>,
    group: Option<Vec<u8>>,
}

/// PATH's row, not following a symlink; NAMES looks up both account names.
#[cfg(unix)]
pub(super) fn read_attributes(path: &std::path::Path, names: bool, stop: &dyn Fn() -> bool) -> Option<Attributes> {
    let metadata = crate::host::symlink_metadata(path).ok()?;
    let link = if metadata.file_type().is_symlink() { Some(crate::host::read_link(path).ok()?) } else { None };
    let mut row = Attributes { metadata, link, user: None, group: None };
    if names { row.lookup_names(stop); }
    Some(row)
}

#[cfg(unix)]
impl Attributes {
    /// Keep a listing's hits and resolve only the IDs it lacks.
    pub(super) fn lookup_names(&mut self, stop: &dyn Fn() -> bool) {
        use std::os::unix::fs::MetadataExt;
        if self.user.is_none() { self.user = Leaf::identity_name(self.metadata.uid(), false, stop); }
        if self.group.is_none() { self.group = Leaf::identity_name(self.metadata.gid(), true, stop); }
    }
}

/// Only the turn can consult Dired's tables. One job covers both misses,
/// carrying the original stat and any hit, with the tables on the turn.
#[cfg(unix)]
pub(super) fn attributes_read(cx: &mut Leaf<'_>, entry: Option<Attributes>, tables: Option<(Value, Value)>) -> Next {
    use std::os::unix::fs::MetadataExt;
    let Some(mut row) = entry else { return Ok(Step::Done(Value::NIL)) };
    let mut save = None;
    if let Some((users, groups)) = tables {
        row.user = cx.cached_identity(row.metadata.uid(), users);
        row.group = cx.cached_identity(row.metadata.gid(), groups);
        if row.user.is_none() || row.group.is_none() {
            let users = if row.user.is_none() { users } else { Value::NIL };
            let groups = if row.group.is_none() { groups } else { Value::NIL };
            if cx.can_park_file_io() {
                return super::directory::lookup_names(cx, row, [users, groups]);
            }
            row.lookup_names(&|| false);
            save = Some((users, groups));
        }
    }
    Ok(Step::Done(attribute_list(cx, Some(row), save)?))
}

/// ENTRY as `file-attributes` answers it, nil for no row. Only a table
/// that missed receives a name. An unresolved ID stays numeric.
#[cfg(unix)]
pub(super) fn attribute_list(cx: &mut Leaf<'_>, entry: Option<Attributes>, tables: Option<(Value, Value)>) -> Out {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let Some(Attributes { metadata, link, user, group }) = entry else { return Ok(Value::NIL) };
    let file_type = if metadata.file_type().is_dir() {
        Value::TRUE
    } else if let Some(target) = link {
        cx.file_name_value(target.as_os_str().as_bytes())
    } else {
        Value::NIL
    };
    let links = cx.bigint(metadata.nlink().into());
    let (users, groups) = tables.unwrap_or((Value::NIL, Value::NIL));
    let uid = cx.file_attribute_identity(metadata.uid(), user, users)?;
    let gid = cx.file_attribute_identity(metadata.gid(), group, groups)?;
    let atime = cx.lisp_time(super::time_value::nanos(metadata.atime(), metadata.atime_nsec()))?;
    let mtime = cx.lisp_time(super::time_value::nanos(metadata.mtime(), metadata.mtime_nsec()))?;
    let ctime = cx.lisp_time(super::time_value::nanos(metadata.ctime(), metadata.ctime_nsec()))?;
    let size = cx.bigint(metadata.size().into());
    let mode = cx.make_string(file_mode_string(metadata.mode()), false);
    let inode = cx.bigint(metadata.ino().into());
    let device = cx.bigint(metadata.dev().into());
    let mut list = Value::NIL;
    for value in [file_type, links, uid, gid, atime, mtime, ctime, size, mode, Value::TRUE, inode, device].into_iter().rev() { list = cx.cons(value, list); }
    Ok(list)
}

fn symlink_expanded(cx: &mut Leaf<'_>, filename: Value, _: &[Value]) -> Next {
    cx.string_bytes(filename)?;
    let operation = cx.intern("file-symlink-p");
    let handler = super::fileio::find_file_name_handler(cx, filename, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call { f: handler, args: vec![operation, filename], then: super::RETURNED, saved: vec![] });
    }
    let Some(path) = super::filename::host_path_opt(cx, filename)? else { return Ok(Step::Done(Value::NIL)); };
    Ok(Step::Done(symlink_target(cx, &path).unwrap_or(Value::NIL)))
}

/// Whether BYTE parts a file name: `/`, and on Windows `\` too.
fn separator(byte: u8) -> bool {
    if cfg!(windows) { crate::host::file_names::is_separator(byte) } else { byte == b'/' }
}

/// Where NAME's directory part ends, past its last separator; on Windows
/// also past a drive (`file_names::directory_end`).
fn directory_end(name: &[u8], nondirectory: bool) -> Option<usize> {
    if cfg!(windows) { crate::host::file_names::directory_end(name, nondirectory) } else { name.iter().rposition(|&b| b == b'/').map(|i| i + 1) }
}

/// NAME as the directory functions give it: on Windows with `/` for `\`
/// and a small drive letter, as GNU's do there.
fn shown(name: Vec<u8>) -> Vec<u8> {
    if cfg!(windows) { crate::host::file_names::lisp_form(&name) } else { name }
}

/// What `copy-file` keeps of FILE on its copy besides the bytes (fileio.c,
/// `Fcopy_file`).
pub(super) struct Kept {
    /// FILE's mode bits, those the copy was made with, and the umask.
    #[cfg_attr(windows, expect(dead_code, reason = "Unix mode bits: Windows's copy_modes copies the source's access rules instead"))]
    pub mode: u32,
    #[cfg_attr(windows, expect(dead_code, reason = "Unix mode bits: Windows's copy_modes copies the source's access rules instead"))]
    pub new_mask: u32,
    #[cfg_attr(windows, expect(dead_code, reason = "the Unix umask: Windows's copy_modes copies the source's access rules instead"))]
    pub realmask: u32,
    /// Whether the copy's name had a file, which keeps its own modes.
    pub existed: bool,
    /// PRESERVE-UID-GID, PRESERVE-PERMISSIONS.
    #[cfg_attr(windows, expect(dead_code, reason = "Windows never changes a copy's owner (Task 007-C Group 3), so copy_modes does not read it"))]
    pub owner: bool,
    pub permissions: bool,
}

/// `copy-file`'s owner and modes on the copy OUTPUT of a file STATUS
/// describes, as fileio.c has them; an error is its operation and cause.
#[cfg(unix)]
pub(super) fn copy_modes(output: &std::fs::File, status: &std::fs::Metadata, _: &crate::host::Input, _: [&std::path::Path; 2], kept: &Kept) -> std::result::Result<(), (&'static str, std::io::Error)> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mut preserved = kept.mode & 0o7777;
    let mut default = kept.mode & 0o777 & !kept.realmask;
    if kept.owner && crate::host::fchown(output, Some(status.uid()), Some(status.gid())).is_err() {
        if crate::host::fchown(output, None, Some(status.gid())).is_ok() {
            preserved &= !0o4000;
        } else {
            // The group is wrong: drop set-id bits, give group the other bits.
            preserved = (preserved & !0o6070) | ((preserved & 7) << 3);
            default = (default & !0o70) | ((default & 7) << 3);
        }
    }
    let mode = if kept.permissions {
        Some(preserved)
    } else if kept.existed || kept.new_mask & !kept.realmask == default {
        None
    } else {
        Some(default)
    };
    if let Some(mode) = mode {
        // HOST(escape): `write-region`'s mode on the file it wrote: metadata others see, with no inverse
        output.set_permissions(std::fs::Permissions::from_mode(mode)).map_err(|e| ("Copying permissions to", e))?;
    }
    Ok(())
}

/// `copy-file`'s streams and permissions on Windows. The named streams come
/// over (`host::copy_streams`; a volume that cannot keep them was refused
/// before, `host::streams_fit`); hidden and system marks do not, as Unix
/// has none. PRESERVE-PERMISSIONS puts SOURCE's
/// access rules on TARGET, just these, asked after (`host::set_access_rules`).
/// A new copy of a read-only file is read-only, as Unix carries its owner's
/// write bit over. Owner and group are this user's, who made the copy:
/// Windows gives nobody's file to another, and where PRESERVE-UID-GID asked
/// the copy was made private (`Kept::new_mask`), as Unix makes it.
#[cfg(windows)]
pub(super) fn copy_modes(output: &std::fs::File, status: &std::fs::Metadata, input: &crate::host::Input, [source, target]: [&std::path::Path; 2], kept: &Kept) -> std::result::Result<(), (&'static str, std::io::Error)> {
    // The named streams, as Windows's own copy carries them: the mark of a download stays with the copy.
    crate::host::copy_streams(input, source, output, target).map_err(|e| ("Copying named streams to", e))?;
    if kept.permissions {
        let rules = crate::host::access_rules(source).map_err(|e| ("Copying permissions from", e))?;
        crate::host::set_access_rules(target, &rules).map_err(|e| ("Copying permissions to", e))?;
    }
    if status.permissions().readonly() && (kept.permissions || !kept.existed) {
        let mut marked = crate::host::file_metadata(output).map_err(|e| ("Copying permissions to", e))?.permissions();
        marked.set_readonly(true);
        // HOST(escape): the copy's read-only mark, as Unix's mode on the file it wrote: metadata others see
        output.set_permissions(marked).map_err(|e| ("Copying permissions to", e))?;
    }
    Ok(())
}

/// `file-acl` on Windows: the access list of the file at PATH as text
/// (SDDL), all of it; no POSIX list is made of it.
#[cfg(windows)]
pub(super) fn rules_acl(cx: &mut Leaf<'_>, path: &std::path::Path, absname: Value) -> Next {
    match crate::host::access_rules(path) {
        Ok(text) => Ok(Step::Done(cx.string(&text))),
        Err(e) => super::filesave::acl_errno(cx, "Getting ACLs", absname, &e),
    }
}

/// `set-file-acl` on Windows: access rules as `file-acl` gives them, put
/// back exactly and asked after (`host::set_access_rules`); t, or nil for a
/// text Windows cannot read or a file system without rules.
#[cfg(windows)]
pub(super) fn set_rules_acl(cx: &mut Leaf<'_>, absname: Value, text: &str) -> Next {
    match crate::host::set_access_rules(&super::fileio::file_name_path(cx, absname)?, text) {
        Ok(()) => Ok(Step::Done(Value::TRUE)),
        Err(e) if matches!(crate::host::c_number(&e), Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)) => Ok(Step::Done(Value::NIL)),
        Err(e) => Err(super::file_error::errno(cx, "Setting ACL", &[absname], &e)),
    }
}

// (romacs-replace-file NEWNAME FILE &optional BACKUP READ-ONLY-OK): FILE
// replaced by NEWNAME, a plain file of this user's, so that FILE keeps its
// access rules, marks and named streams (Windows's ReplaceFileW): the old
// file goes to BACKUP, or to a name of its own that is removed after, by
// its identity. A FILE that is read-only, or that this user may not write,
// is replaced only with READ-ONLY-OK, and only where lifting its mark gives
// nobody else anything; the mark comes back. Another's FILE is never
// replaced, and NEWNAME must be beside FILE. Where there is no FILE, NEWNAME
// takes its name and its directory's rules. A failure is undone only where
// that is sure: the old file put back where it is, by its identity. Its
// error data ends in what is at FILE's name: `unchanged' (the old file, as
// before), `replaced' (the new text, something after it failed) or
// `elsewhere' (neither, or not known; the old file may be at BACKUP).
// Value: nil, or the name of a file that holds the old FILE and could not
// be removed. Windows only: elsewhere `rename-file' is the replacement.
defsubr! { name = "romacs-replace-file", gnu = "romacs:save", effect = Global,
fn romacs_replace_file(cx, newname: Value, file: Value; optional backup: Value, read_only_ok: Value) -> Next {
    let mut paths = Vec::new();
    for (at, name) in [newname, file, backup].into_iter().enumerate() {
        if at == 2 && name == Value::NIL { break; }
        if !matches!(cx.kind(name), crate::prim::leaf::Kind::String | crate::prim::leaf::Kind::Bytes) { return Err(Fault::Wrong("stringp", name)); }
        let Some(expanded) = super::expand_file_name::expand(cx, name, Value::NIL)? else {
            let error = std::io::Error::other("a name a file name handler serves is not replaced natively");
            return Err(replace_fault(cx, file, &crate::host::Failed { left: crate::host::Left::Unchanged, error }));
        };
        paths.push(super::fileio::file_name_path(cx, expanded)?);
    }
    let backup = paths.get(2).map(std::path::PathBuf::as_path);
    match crate::host::replace_file(&paths[0], &paths[1], backup, read_only_ok != Value::NIL) {
        Ok(None) => Ok(Step::Done(Value::NIL)),
        Ok(Some(left)) => Ok(Step::Done(cx.file_name_value(crate::host::lisp_name(left.as_os_str())))),
        Err(failed) => Err(replace_fault(cx, file, &failed)),
    }
}}

/// `romacs-replace-file`'s error: `file_errno`'s, its data ending in what
/// FAILED left at FILE's name.
fn replace_fault(cx: &mut Leaf<'_>, file: Value, failed: &crate::host::Failed) -> Fault {
    use crate::host::Left;
    let left = cx.intern(match failed.left { Left::Unchanged => "unchanged", Left::Replaced => "replaced", Left::Elsewhere => "elsewhere" });
    match super::file_error::file_errno(cx, "Replacing file", file, &failed.error) {
        Fault::Signal(condition, data) => {
            let (mut items, mut rest) = (Vec::new(), data);
            while let Some((item, next)) = cx.pair(rest) { items.push(item); rest = next; }
            let mut list = cx.cons(left, Value::NIL);
            for item in items.into_iter().rev() { list = cx.cons(item, list); }
            Fault::Signal(condition, list)
        }
        other => other,
    }
}

defsubr! { name = "file-symlink-p", gnu = "fileio.c:3162", effect = Global,
fn file_symlink_p(cx, filename: Value) -> Next {
    if cx.string_bytes(filename)?.contains(&0) {
        return Err(Fault::Wrong("filenamep", filename));
    }
    super::fileio::expanding(cx, filename, symlink_expanded, vec![])
}}

defsubr! { name = "file-name-nondirectory", gnu = "fileio.c:534", effect = Global,
fn file_name_nondirectory(cx, filename: Value) -> Next {
    cx.string_bytes(filename)?;
    let operation = cx.intern("file-name-nondirectory");
    let handler = super::fileio::find_file_name_handler(cx, filename, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call { f: handler, args: vec![operation, filename], then: directory_file_returned, saved: vec![] });
    }
    let multibyte = cx.string_view(filename)?.is_multibyte();
    let bytes = cx.string_bytes(filename)?;
    let start = directory_end(&bytes, true).unwrap_or(0);
    let bytes = bytes[start..].to_vec();
    Ok(Step::Done(cx.make_string(bytes, multibyte)))
}}

defsubr! { name = "file-name-concat", gnu = "fileio.c:846", effect = Pure,
fn file_name_concat(cx, directory: Value; rest components) {
    // nil and "" are skipped; each part but the last gets a slash unless it
    // ends in one. Multibyte when any part is non-ASCII multibyte, a
    // unibyte non-ASCII part then converted as string-to-multibyte does.
    let mut parts = Vec::new();
    for &arg in std::iter::once(&directory).chain(components) {
        if arg == Value::NIL { continue; }
        let view = cx.string_view(arg).map_err(|_| Fault::Wrong("stringp", arg))?;
        if view.len() == 0 { continue; }
        parts.push((view.bytes().to_vec(), view.is_multibyte()));
    }
    let multibyte = parts.iter().any(|(bytes, multibyte)| *multibyte && !bytes.is_ascii());
    let mut out = Vec::new();
    let last = parts.len().saturating_sub(1);
    for (i, (bytes, part_multibyte)) in parts.into_iter().enumerate() {
        if multibyte && !part_multibyte {
            for b in bytes {
                let mut raw = [0; 5];
                let code = if b < 0x80 { u32::from(b) } else { crate::lstring::BYTE8_OFFSET + u32::from(b) };
                let n = crate::lstring::char_string(code, &mut raw);
                out.extend_from_slice(&raw[..n]);
            }
        } else {
            out.extend_from_slice(&bytes);
        }
        if i < last && !out.last().is_some_and(|&b| separator(b)) { out.push(b'/'); }
    }
    Ok(cx.make_string(out, multibyte))
}}

defsubr! { name = "file-name-as-directory", gnu = "fileio.c:634", effect = Global,
fn file_name_as_directory(cx, file: Value) -> Next {
    cx.string_bytes(file)?;
    let operation = cx.intern("file-name-as-directory");
    let handler = super::fileio::find_file_name_handler(cx, file, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call { f: handler, args: vec![operation, file], then: directory_file_returned, saved: vec![] });
    }
    let multibyte = cx.string_view(file)?.is_multibyte();
    let mut bytes = cx.string_bytes(file)?;
    if bytes.is_empty() { bytes.extend_from_slice(b"./"); }
    else if !bytes.last().is_some_and(|&b| separator(b)) { bytes.push(b'/'); }
    Ok(Step::Done(cx.make_string(shown(bytes), multibyte)))
}}

fn directory_file_returned(cx: &mut Leaf<'_>, value: Value, _: &[Value]) -> Next {
    if cx.is_readable_string(value) { Ok(Step::Done(value)) }
    else { Err(Fault::Error("Invalid handler in ‘file-name-handler-alist’".into())) }
}

defsubr! { name = "directory-file-name", gnu = "fileio.c:727", effect = Global,
fn directory_file_name(cx, directory: Value) -> Next {
    cx.string_bytes(directory)?;
    let operation = cx.intern("directory-file-name");
    let handler = super::fileio::find_file_name_handler(cx, directory, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call { f: handler, args: vec![operation, directory], then: directory_file_returned, saved: vec![] });
    }
    let multibyte = cx.string_view(directory)?.is_multibyte();
    let mut bytes = cx.string_bytes(directory)?;
    // On Windows the slash after a drive stays: `c:/`, not `c:`.
    let drive_root = |bytes: &[u8]| cfg!(windows) && bytes.len() > 2 && bytes[bytes.len() - 2] == b':';
    if !(bytes.len() == 2 && separator(bytes[0])) {
        while bytes.len() > 1 && !drive_root(&bytes) && bytes.last().is_some_and(|&b| separator(b)) { bytes.pop(); }
    }
    Ok(Step::Done(cx.make_string(shown(bytes), multibyte)))
}}

const DIRECTORY_RETURNED: super::Then = |cx, value, _| {
    Ok(Step::Done(if cx.is_readable_string(value) { value } else { Value::NIL }))
};

defsubr! { name = "file-name-directory", gnu = "fileio.c:509", effect = Global,
fn file_name_directory(cx, filename: Value) -> Next {
    cx.string_bytes(filename)?;
    let operation = cx.intern("file-name-directory");
    let handler = super::fileio::find_file_name_handler(cx, filename, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call { f: handler, args: vec![operation, filename], then: DIRECTORY_RETURNED, saved: vec![] });
    }
    let view = cx.string_view(filename)?;
    let multibyte = view.is_multibyte();
    let bytes = cx.string_bytes(filename)?;
    let Some(end) = directory_end(&bytes, false) else {
        return Ok(Step::Done(Value::NIL));
    };
    let bytes = shown(bytes[..end].to_vec());
    Ok(Step::Done(cx.make_string(bytes, multibyte)))
}}

/// A unibyte non-ASCII NAME is an encoded file name (`ENCODE_FILE`'s output,
/// which `set-auto-coding-function` receives). Romacs file names are UTF-8, so
/// its bytes name the same file as the multibyte string they spell.
fn decoded_name(cx: &mut Leaf<'_>, name: Value) -> std::result::Result<Value, Fault> {
    let view = cx.string_view(name)?;
    if view.is_multibyte() || view.bytes().is_ascii() { return Ok(name); }
    let bytes = view.bytes().to_vec();
    super::filename::utf8_file_names(cx, "file-name-case-insensitive-p")?;
    // DECODE_FILE: bytes that are not UTF-8 are raw-byte characters.
    Ok(cx.file_name_value(&bytes))
}

defsubr! { name = "file-name-case-insensitive-p", gnu = "fileio.c:2688", effect = Global,
fn file_name_case_insensitive_p(cx, filename: Value) -> Next {
    cx.string_bytes(filename)?;
    let filename = decoded_name(cx, filename)?;
    super::fileio::expanding(cx, filename, case_expanded, vec![])
}}

fn case_expanded(cx: &mut Leaf<'_>, expanded: Value, _: &[Value]) -> Next {
    let operation = cx.intern("file-name-case-insensitive-p");
    let handler = super::fileio::find_file_name_handler(cx, expanded, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call { f: handler, args: vec![operation, expanded], then: super::RETURNED, saved: vec![] });
    }
    Ok(Step::Done(Value::from_bool(case_insensitive_for(cx, expanded)?)))
}

fn case_insensitive_for(cx: &Leaf<'_>, expanded: Value) -> std::result::Result<bool, Fault> {
    if let Some(path) = super::filename::host_path_opt(cx, expanded)? {
        return Ok(folds_case(&path));
    }
    // Windows cannot represent the full name (for example " *temp*"): walk
    // back to the nearest representable ancestor and ask its case rule.
    let bytes = cx.file_name_bytes(expanded)?;
    let mut prefix = bytes.as_slice();
    while let Some(cut) = prefix.iter().rposition(|&b| separator(b)) {
        let candidate = if cut == 0 || (cfg!(windows) && cut == 2 && prefix[1] == b':') {
            &prefix[..=cut]
        } else {
            &prefix[..cut]
        };
        if let Ok(path) = crate::host::file_path(candidate.to_vec()) {
            return Ok(folds_case(&path));
        }
        if candidate.len() == prefix.len() { break; }
        prefix = candidate;
    }
    Ok(cfg!(windows))
}

// Deliberately differs from pinned GNU, whose GNU/Linux answer is nil by
// platform assumption (fileio.c `file_name_case_insensitive_err'): the
// filesystem is measured, by its type and its directory's casefold flag. No
// directory is listed, so its size cannot matter, and every failure answers
// GNU's nil.
#[cfg(target_os = "linux")]
fn folds_case(path: &std::path::Path) -> bool {
    let Some(directory) = containing_directory(path) else { return false };
    classify_case(crate::host::filesystem_type(&directory).ok(), || crate::host::directory_flags(&directory))
}

// On Windows the directory is asked whether it tells names apart by case
// (`host::case_sensitive`); most do not, and a failure answers GNU's t.
#[cfg(windows)]
fn folds_case(path: &std::path::Path) -> bool {
    containing_directory(path).is_none_or(|directory| !crate::host::case_sensitive(&directory).unwrap_or(false))
}

// macOS asks the filesystem, as GNU does there (fileio.c, DARWIN_OS).
#[cfg(target_os = "macos")]
fn folds_case(path: &std::path::Path) -> bool {
    containing_directory(path).is_some_and(|directory| crate::host::case_sensitive(&directory).is_ok_and(|sensitive| !sensitive))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn folds_case(_: &std::path::Path) -> bool {
    false
}

/// PATH when it is a directory, else the directory its name is in: the
/// nearest that exists, as GNU's walk up the tree finds on trouble.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn containing_directory(mut path: &std::path::Path) -> Option<std::path::PathBuf> {
    loop {
        match crate::host::entry_type(path) {
            Ok(t) if std::fs::FileType::is_dir(&t) => return Some(path.to_owned()),
            Ok(_) => return path.parent().map(std::path::Path::to_owned),
            Err(_) => path = path.parent()?,
        }
    }
}

/// Linux's answer: by the filesystem's type, and for some types by the
/// directory's casefold flag.
#[cfg(target_os = "linux")]
mod case_magic {
    // Filesystem magic numbers (statfs(2); linux/magic.h, else the driver).
    pub(super) const MSDOS_SUPER_MAGIC: u32 = 0x4d44; // vfat and msdos
    pub(super) const EXFAT_SUPER_MAGIC: u32 = 0x2011_bab0;
    pub(super) const NTFS_SB_MAGIC: u32 = 0x5346_544e; // fs/ntfs, case-insensitive unless case_sensitive=yes
    pub(super) const HFS_SUPER_MAGIC: u32 = 0x4244;
    pub(super) const HFSPLUS_SUPER_MAGIC: u32 = 0x482b;
    pub(super) const EXT4_SUPER_MAGIC: u32 = 0xef53; // ext2, ext3 and ext4
    pub(super) const F2FS_SUPER_MAGIC: u32 = 0xf2f5_2010;
    pub(super) const TMPFS_MAGIC: u32 = 0x0102_1994; // casefold since Linux 6.13
    /// linux/fs.h: "case-insensitive name lookup" on this directory.
    pub(super) const FS_CASEFOLD_FL: u32 = 0x4000_0000;

    /// Whether a filesystem of type `FS_TYPE` folds case: by its type, or, where
    /// folding is a per-directory attribute, by the directory's FLAGS, asked
    /// only there. Any error answers nil, as GNU does when it cannot tell.
    pub(super) fn classify_case(fs_type: Option<u32>, flags: impl FnOnce() -> std::io::Result<u32>) -> bool {
        match fs_type {
            Some(MSDOS_SUPER_MAGIC | EXFAT_SUPER_MAGIC | NTFS_SB_MAGIC | HFS_SUPER_MAGIC | HFSPLUS_SUPER_MAGIC) => true,
            Some(EXT4_SUPER_MAGIC | F2FS_SUPER_MAGIC | TMPFS_MAGIC) => flags().is_ok_and(|f| f & FS_CASEFOLD_FL != 0),
            _ => false,
        }
    }
}
#[cfg(target_os = "linux")]
use case_magic::classify_case;

#[cfg(all(test, target_os = "linux"))]
mod case_tests {
    use super::case_magic::{
        EXFAT_SUPER_MAGIC, EXT4_SUPER_MAGIC, F2FS_SUPER_MAGIC, FS_CASEFOLD_FL, HFS_SUPER_MAGIC,
        HFSPLUS_SUPER_MAGIC, MSDOS_SUPER_MAGIC, NTFS_SB_MAGIC, TMPFS_MAGIC, classify_case,
    };
    fn error(errno: i32) -> std::io::Result<u32> { Err(std::io::Error::from_raw_os_error(errno)) }
    fn unasked() -> std::io::Result<u32> { panic!("flags asked of a filesystem without casefold") }

    #[test]
    fn a_folding_filesystem_type_answers_t_without_flags() {
        for magic in [MSDOS_SUPER_MAGIC, EXFAT_SUPER_MAGIC, NTFS_SB_MAGIC, HFS_SUPER_MAGIC, HFSPLUS_SUPER_MAGIC] {
            assert!(classify_case(Some(magic), unasked), "{magic:#x}");
        }
    }

    #[test]
    fn other_filesystem_types_answer_nil_without_flags() {
        // btrfs, xfs, ntfs3 (case-sensitive unless mounted nocase), CIFS,
        // SMB2 (the server and mount options decide), FUSE.
        for magic in [0x9123_683e, 0x5846_5342, 0x7366_746e, 0xff53_4d42, 0xfe53_4d42, 0x6573_5546] {
            assert!(!classify_case(Some(magic), unasked), "{magic:#x}");
        }
    }

    #[test]
    fn a_casefold_capable_filesystem_answers_from_the_directory_flag() {
        for magic in [EXT4_SUPER_MAGIC, F2FS_SUPER_MAGIC, TMPFS_MAGIC] {
            assert!(classify_case(Some(magic), || Ok(FS_CASEFOLD_FL | 0x80000)), "{magic:#x}");
            assert!(!classify_case(Some(magic), || Ok(0x80000)), "{magic:#x}");
            for errno in [libc::ENOTTY, libc::EPERM, libc::EACCES, libc::ELOOP] {
                assert!(!classify_case(Some(magic), || error(errno)), "{magic:#x} {errno}");
            }
        }
    }

    #[test]
    fn a_statfs_error_answers_nil() {
        for errno in [libc::EACCES, libc::ENOENT, libc::ENOSYS] {
            assert!(!classify_case(error(errno).ok(), unasked), "{errno}");
        }
    }
}

#[cfg(all(test, windows))]
mod windows_invalid_name_tests {
    fn eval_show(vm: &mut crate::Vm, src: &str) -> String {
        let value = vm.eval_source_raw(src).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        vm.display(value).unwrap_or_else(|e| panic!("display {src}: {e:?}"))
    }

    #[test]
    fn invalid_windows_names_answer_nil_for_readonly_predicates_and_dispatch_handlers() {
        let mut vm = crate::Vm::new();
        for expr in [
            "(file-exists-p \" *temp*\")",
            "(file-readable-p \" *temp*\")",
            "(file-writable-p \" *temp*\")",
            "(file-executable-p \" *temp*\")",
            "(file-regular-p \" *temp*\")",
            "(file-directory-p \" *temp*\")",
            "(file-accessible-directory-p \" *temp*\")",
            "(file-symlink-p \" *temp*\")",
            "(file-attributes \" *temp*\")",
            "(file-modes \" *temp*\")",
            "(file-exists-p \"foo\\nbar\")",
            "(file-exists-p \"foo\\\"bar\")",
            "(file-exists-p \"foo:bar\")",
            "(file-exists-p \"//./bad\")",
        ] {
            assert_eq!(eval_show(&mut vm, expr), "nil", "{expr}");
        }
        assert_eq!(eval_show(&mut vm, "(file-name-case-insensitive-p \" *temp*\")"), "t");
        assert_eq!(eval_show(&mut vm, "(file-name-case-insensitive-p \"c:/bad:dir/ *temp*\")"), "t");
        assert_eq!(
            eval_show(&mut vm, "(file-newer-than-file-p \" *temp*\" \"c:/Windows\")"),
            "nil"
        );
        assert_eq!(
            eval_show(&mut vm, "(file-newer-than-file-p \"c:/Windows\" \" *temp*\")"),
            "t"
        );
        let handler = "(let ((file-name-handler-alist \
            (list (cons \"^/ssh:\" (lambda (op &rest args) \
                (if (eq op 'expand-file-name) (car args) (list 'handled op))))))) \
            (file-attributes \"/ssh:host:path\"))";
        assert_eq!(eval_show(&mut vm, handler), "(handled file-attributes)");
        let writable_handler = "(let ((file-name-handler-alist \
            (list (cons \"^/ssh:\" (lambda (op &rest args) \
                (if (eq op 'expand-file-name) (car args) (list 'handled op))))))) \
            (file-writable-p \"/ssh:host:path\"))";
        assert_eq!(eval_show(&mut vm, writable_handler), "(handled file-writable-p)");
        let mkdir_err = vm.eval_source_raw("(make-directory-internal \" *bad*\")");
        assert!(mkdir_err.is_err(), "make-directory-internal must still signal on invalid name");
    }
}
