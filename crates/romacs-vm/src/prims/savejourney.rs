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
    let path = cx.file_name_path(expanded)?;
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
    use std::os::unix::ffi::OsStrExt;
    let target = crate::host::read_link(path).ok()?;
    Some(cx.file_name_value(target.as_os_str().as_bytes()))
}

/// The host half of one entry. A named lookup can itself block on NSS.
pub(super) struct Attributes {
    metadata: std::fs::Metadata,
    link: Option<std::path::PathBuf>,
    user: Option<Vec<u8>>,
    group: Option<Vec<u8>>,
}

/// PATH's row, not following a symlink; NAMES looks up both account names.
pub(super) fn read_attributes(path: &std::path::Path, names: bool, stop: &dyn Fn() -> bool) -> Option<Attributes> {
    let metadata = crate::host::symlink_metadata(path).ok()?;
    let link = if metadata.file_type().is_symlink() { Some(crate::host::read_link(path).ok()?) } else { None };
    let mut row = Attributes { metadata, link, user: None, group: None };
    if names { row.lookup_names(stop); }
    Some(row)
}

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
    let path = cx.file_name_path(filename)?;
    Ok(Step::Done(symlink_target(cx, &path).unwrap_or(Value::NIL)))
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
    let start = bytes.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1);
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
        if i < last && out.last() != Some(&b'/') { out.push(b'/'); }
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
    else if bytes.last() != Some(&b'/') { bytes.push(b'/'); }
    Ok(Step::Done(cx.make_string(bytes, multibyte)))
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
    if !(bytes.len() == 2 && bytes[0] == b'/') {
        while bytes.len() > 1 && bytes.last() == Some(&b'/') { bytes.pop(); }
    }
    Ok(Step::Done(cx.make_string(bytes, multibyte)))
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
    let Some(end) = bytes.iter().rposition(|&b| b == b'/') else {
        return Ok(Step::Done(Value::NIL));
    };
    let bytes = bytes[..=end].to_vec();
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
    let path = cx.file_name_path(expanded)?;
    Ok(Step::Done(Value::from_bool(folds_case(&path))))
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

// macOS asks the filesystem, as GNU does there (fileio.c, DARWIN_OS).
#[cfg(target_os = "macos")]
fn folds_case(path: &std::path::Path) -> bool {
    containing_directory(path).is_some_and(|directory| crate::host::case_sensitive(&directory).is_ok_and(|sensitive| !sensitive))
}

/// PATH when it is a directory, else the directory its name is in: the
/// nearest that exists, as GNU's walk up the tree finds on trouble.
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
