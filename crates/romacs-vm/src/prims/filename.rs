//! GNU dired.c:379 and fileio.c:2046, C-owned filename operations.
//! Lisp file-name handlers and substitute-env-in-file-name stay Lisp-owned.
use super::{Fault, Kind, Leaf, Next, Step, Value};
use super::directory::{Completion, POLL, complete_directory, completion_entries, list_directory};
use super::file_error::io_fault;
use crate::prim::leaf::Span;
use std::path::Path;

/// VALUE as the host path: a name with raw-byte characters names the file
/// whose name has those bytes. On Windows a name no Windows file can have
/// (`file_names::to_windows`) signals `file-error` with why, and never
/// stands for another file.
pub(super) fn host_path(cx: &mut Leaf<'_>, value: Value) -> std::result::Result<std::path::PathBuf, Fault> {
    let bytes = cx.file_name_bytes(value)?;
    crate::host::file_path(bytes).map_err(|why| {
        let why = cx.string(&why.to_string());
        let data = cx.cons(value, Value::NIL);
        let data = cx.cons(why, data);
        let what = cx.string("Invalid file name");
        let data = cx.cons(what, data);
        Fault::Signal(cx.intern("file-error"), data)
    })
}

/// VALUE as the host path, or `None` when the host cannot represent the name
/// (e.g. Windows names with `*`, `"`, `:`, `\n`). Read-only predicates and
/// `file-name-case-insensitive-p` use this so nonexistent unrepresentable names
/// answer `nil` (or check a valid ancestor) instead of signaling `file-error`.
pub(super) fn host_path_opt(cx: &Leaf<'_>, value: Value) -> std::result::Result<Option<std::path::PathBuf>, Fault> {
    let bytes = cx.file_name_bytes(value)?;
    Ok(crate::host::file_path(bytes).ok())
}

/// The directory a missing PATH would be made in, as GNU's
/// `file-writable-p` asks of it: up to PATH's last slash; on Windows its
/// parent.
pub(super) fn containing(path: &std::path::Path) -> std::borrow::Cow<'_, std::path::Path> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        let slash = bytes.iter().rposition(|&b| b == b'/').unwrap_or(0);
        std::borrow::Cow::Borrowed(std::path::Path::new(std::ffi::OsStr::from_bytes(&bytes[..=slash])))
    }
    #[cfg(windows)]
    { std::borrow::Cow::Borrowed(path.parent().unwrap_or(path)) }
}

/// Whether what MODE asks of PATH holds of its name too: on Windows a file
/// is run only when named as a program is (`host::runs_by_name`), as GNU's
/// `is_exec` there; a directory is passed. On Unix the right alone says it.
pub(super) fn runs(path: &std::path::Path, mode: i32) -> bool {
    #[cfg(windows)]
    { mode != crate::host::X_OK || crate::host::runs_by_name(path) || crate::host::probe(crate::host::Probe::IsDir, path) }
    #[cfg(unix)]
    { let _ = (path, mode); true }
}

/// File names decode as UTF-8 only; other file-name codings are refused.
pub(super) fn utf8_file_names(cx: &mut Leaf<'_>, operation: &str) -> std::result::Result<(), Fault> {
    for variable in ["file-name-coding-system", "default-file-name-coding-system"] {
        let coding = cx.variable_or_nil(variable)?;
        if coding != Value::NIL && !cx.symbol_name(coding).is_ok_and(|name| matches!(name.as_str(), "utf-8" | "utf-8-unix" | "undecided" | "undecided-unix")) {
            return Err(Fault::unsupported(format_args!("{operation} non-UTF-8 filename coding")));
        }
    }
    Ok(())
}

defsubr! { name = "directory-files", gnu = "dired.c:379", effect = Global,
fn directory_files(cx, directory: Value; optional full: Value, pattern: Value, nosort: Value, count: Value) -> Next {
    if cx.string_bytes(directory)?.contains(&0) { return Err(Fault::Wrong("filenamep", directory)); }
    super::fileio::expanding(cx, directory, files_expanded, vec![full, pattern, nosort, count, Value::NIL, Value::NIL])
}}

// Each entry with its attributes in ID-FORMAT: (NAME . ATTRIBUTES).
defsubr! { name = "directory-files-and-attributes", gnu = "dired.c:407", effect = Global,
fn directory_files_and_attributes(cx, directory: Value; optional full: Value, pattern: Value, nosort: Value,
                                  id_format: Value, count: Value) -> Next {
    if cx.string_bytes(directory)?.contains(&0) { return Err(Fault::Wrong("filenamep", directory)); }
    super::fileio::expanding(cx, directory, files_expanded, vec![full, pattern, nosort, count, Value::TRUE, id_format])
}}

/// dired.c:404-411 and 440-450: the expanded DIRECTORY's handler lists,
/// else `directory_files_internal`, whose `Fdirectory_file_name` calls its own.
/// SAVED: FULL PATTERN NOSORT COUNT ATTRS ID-FORMAT.
fn files_expanded(cx: &mut Leaf<'_>, directory: Value, saved: &[Value]) -> Next {
    let [full, pattern, nosort, count, attrs, id_format] = saved[..6] else { unreachable!() };
    let call = if attrs == Value::NIL {
        super::fileio::handler(cx, directory, "directory-files", vec![directory, full, pattern, nosort, count])?
    } else {
        super::fileio::handler(cx, directory, "directory-files-and-attributes", vec![directory, full, pattern, nosort, id_format, count])?
    };
    if let Some(call) = call { return call; }
    match super::savejourney::directory_file_name(cx, directory)? {
        Step::Done(file) => list_directory(cx, directory, file, saved),
        Step::Call { f, args, .. } => {
            let saved = saved.iter().copied().chain([directory]).collect();
            Ok(Step::Call { f, args, then: files_dir_named, saved })
        }
        _ => unreachable!("directory-file-name returns or calls its handler"),
    }
}

fn files_dir_named(cx: &mut Leaf<'_>, file: Value, saved: &[Value]) -> Next {
    list_directory(cx, saved[6], file, &saved[..6])
}

// Ffile_name_all_completions: the entries of DIRECTORY that begin with FILE
// (ignoring case under `completion-ignore-case') and match every
// `completion-regexp-list' regexp, a directory's name ending in a slash, in
// reverse enumeration order. "./" and "../" are entries too.
defsubr! { name = "file-name-all-completions", gnu = "dired.c:486", effect = Global,
fn file_name_all_completions(cx, file: Value, directory: Value) -> Next {
    completion_expanding(cx, directory, vec![file])
}}

// Ffile_name_completion: the longest common prefix of the completions of FILE
// in DIRECTORY, t for a sole exact match, nil for none. The scan is here;
// file_name_completion's loop over the matches, which calls PREDICATE with
// `default-directory' bound to DIRECTORY, is Lisp (lisp/vm/dired.el).
defsubr! { name = "file-name-completion", gnu = "dired.c:451", effect = Global,
fn file_name_completion(cx, file: Value, directory: Value; optional predicate: Value) -> Next {
    completion_expanding(cx, directory, vec![file, predicate])
}}

fn finish_try_completion(cx: &mut Leaf<'_>, args: &[Value], candidates: Vec<Candidate>) -> Next {
    let [directory, file, fold, predicate] = args[..4] else { unreachable!() };
    let file_bytes = cx.string_bytes(file)?.len();
    let mut entries = vec![];
    for (i, candidate) in candidates.into_iter().enumerate() {
        if i.is_multiple_of(POLL) { cx.native_poll()?; }
        let excludable = excludable(cx, &candidate, file_bytes, &args[4..], fold != Value::NIL)?;
        let name = candidate.value;
        entries.push(cx.vector(&[name, Value::from_bool(excludable), Value::from_bool(candidate.regexps), Value::from_bool(candidate.directoryp)]));
    }
    let mut list = Value::NIL;
    for (i, entry) in entries.into_iter().rev().enumerate() {
        if i.is_multiple_of(POLL) { cx.native_poll()?; }
        list = cx.cons(entry, list);
    }
    let args = vec![file, directory, list, predicate];
    let helper = cx.intern(COMPLETION_LOOP);
    if cx.symbol_function(helper)? != Value::NIL {
        return Ok(Step::Call { f: helper, args, then: super::RETURNED, saved: vec![] });
    }
    let form = super::lisp_half(cx, "vm/dired.el")?;
    Ok(Step::Call {
        f: cx.intern("eval"), args: vec![form, Value::TRUE], saved: args,
        then: |cx, _, args| Ok(Step::Call { f: cx.intern(COMPLETION_LOOP), args: args.to_vec(), then: super::RETURNED, saved: vec![] }),
    })
}

const COMPLETION_LOOP: &str = "romacs--file-name-completion";

/// SAVED holds FILE and, only for `file-name-completion`, PREDICATE.
fn completion_expanding(cx: &mut Leaf<'_>, directory: Value, saved: Vec<Value>) -> Next {
    if cx.string_bytes(directory)?.contains(&0) { return Err(Fault::Wrong("filenamep", directory)); }
    super::fileio::expanding(cx, directory, completion_expanded, saved)
}

/// The expanded directory's handler precedes the file's. Only the local
/// scan can park, with its Lisp arguments kept on the waiting turn.
fn completion_expanded(cx: &mut Leaf<'_>, directory: Value, saved: &[Value]) -> Next {
    let file = saved[0];
    let predicate = saved.get(1).copied();
    let operation = if predicate.is_some() { "file-name-completion" } else { "file-name-all-completions" };
    let mut path = cx.file_name_bytes(directory)?;
    let symbol = cx.intern(operation);
    for name in [directory, file] {
        cx.string_view(name)?;
        let handler = super::fileio::find_file_name_handler(cx, name, symbol)?;
        if handler != Value::NIL {
            let args = [symbol, file, directory].into_iter().chain(predicate).collect();
            return Ok(Step::Call { f: handler, args, then: super::RETURNED, saved: vec![] });
        }
    }
    utf8_file_names(cx, operation)?;
    let fold = cx.variable_or_nil("completion-ignore-case")?;
    let mut args = vec![directory, file, fold];
    if let Some(predicate) = predicate {
        args.push(predicate);
        let mut tail = cx.variable_or_nil("completion-ignored-extensions")?;
        while let Some((element, rest)) = cx.pair(tail) {
            if cx.is_readable_string(element) { args.push(element); }
            tail = rest;
        }
    }
    // A root keeps its slash: `/`, and on Windows `c:/` and `//s/h/`.
    let root = path == b"/" || (cfg!(windows) && crate::host::file_names::root_length(&path) + 1 >= path.len());
    if !root && path.last() == Some(&b'/') { path.pop(); }
    let path = crate::host::file_path(path).map_err(|e| io_fault(cx, "Opening directory", directory, &e))?;
    let prefix = cx.file_name_bytes(file)?;
    // A nonempty folded prefix needs the buffer's case table before
    // probing a possible symlink. An empty prefix always matches.
    if (prefix.is_empty() || fold == Value::NIL) && cx.can_park_file_io() {
        return complete_directory(cx, path, prefix, &args);
    }
    let entries = completion_entries(&path).map_err(|e| io_fault(cx, "Opening directory", directory, &e))?;
    cx.quittable(|cx| complete_names(cx, &args, &path, &prefix, entries))
}

/// A directory entry that begins with the file being completed.
struct Candidate {
    /// The decoded name as GNU's internal bytes and as a string.
    name: Vec<u8>,
    value: Value,
    directoryp: bool,
    /// It matches every `completion-regexp-list` regexp.
    regexps: bool,
}

/// ARGS: directory, file, fold, then for try-completion its predicate and
/// ignored extensions. The worker has already applied the byte prefix and
/// resolved links. In place, do both as each name arrives.
pub(super) fn complete_names(cx: &mut Leaf<'_>, args: &[Value], path: &Path, prefix: &[u8],
                             entries: impl IntoIterator<Item = std::io::Result<Completion>>) -> Next {
    let [directory, file, fold] = args[..3] else { unreachable!() };
    let fold = fold != Value::NIL;
    let prefix_chars = cx.string_shape(file)?.0;
    let regexps = cx.variable_or_nil("completion-regexp-list")?;
    // Compiled at the first entry that reaches them, as GNU checks them.
    let mut matcher = None;
    let mut candidates = vec![];
    let mut all = Value::NIL;
    for (i, entry) in entries.into_iter().enumerate() {
        if i.is_multiple_of(POLL) { cx.native_poll()?; }
        let mut entry = entry.map_err(|e| io_fault(cx, "Reading directory", directory, &e))?;
        if entry.raw.len() < prefix.len() || (!fold && !entry.raw.starts_with(prefix)) { continue; }
        let value = cx.file_name_value(entry.raw.as_slice());
        if fold && !prefix.is_empty() && super::string_compare::prefix(cx, value, file, prefix_chars, true)?.0 != std::cmp::Ordering::Equal {
            continue;
        }
        let directoryp = entry.is_directory(path);
        let accepted = regexps == Value::NIL || {
            let compiled = if let Some(compiled) = &mut matcher {
                compiled
            } else {
                let (mut tail, mut patterns) = (regexps, vec![]);
                while let Some((pattern, rest)) = cx.pair(tail) { patterns.push(pattern); tail = rest; }
                matcher.insert(cx.completion_matcher(&patterns, fold, true, None)?)
            };
            match compiled {
                Some(compiled) => cx.completion_matches(compiled, value)?,
                None => regexps_match(cx, value, fold, regexps)?,
            }
        };
        if args.len() > 3 {
            candidates.push(Candidate { name: cx.string_bytes(value)?, value, directoryp, regexps: accepted });
        } else if accepted {
            let shown = if directoryp {
                entry.raw.push(b'/');
                cx.file_name_value(entry.raw)
            } else { value };
            all = cx.cons(shown, all);
        }
    }
    if args.len() > 3 { finish_try_completion(cx, args, candidates) } else { Ok(Step::Done(all)) }
}

/// Whether VALUE matches every `completion-regexp-list` regexp, each
/// compiled for it alone.
fn regexps_match(cx: &mut Leaf<'_>, value: Value, fold: bool, mut regexps: Value) -> std::result::Result<bool, Fault> {
    while let Some((regexp, rest)) = cx.pair(regexps) {
        if !cx.file_completion_regexp_match(regexp, value, fold)? { return Ok(false); }
        regexps = rest;
    }
    Ok(true)
}

/// Whether `file_name_completion` may leave CANDIDATE out when anything
/// else matches: "." and "..", and a longer name than FILE's `FILE_BYTES`
/// that ends in one of the IGNORED extensions (a directory's ending in "/").
fn excludable(cx: &mut Leaf<'_>, candidate: &Candidate, file_bytes: usize, ignored: &[Value], fold: bool)
    -> std::result::Result<bool, Fault> {
    if candidate.directoryp && matches!(candidate.name.as_slice(), b"." | b"..") { return Ok(true); }
    if candidate.name.len() <= file_bytes { return Ok(false); }
    let name = super::string_compare::chars(cx, candidate.value)?;
    for &extension in ignored {
        let bytes = cx.string_bytes(extension)?;
        // Only an extension ending in a slash names directories.
        if candidate.directoryp && (bytes.len() < 2 || bytes[bytes.len() - 1] != b'/') { continue; }
        let chars = super::string_compare::chars(cx, extension)? - usize::from(candidate.directoryp);
        let length = bytes.len() - usize::from(candidate.directoryp);
        if candidate.name.len() < length { continue; }
        let tail = if fold {
            let Some(skip) = name.checked_sub(chars) else { continue };
            let (tail, extension) = (Span { text: candidate.value, start: skip, end: name }, Span { text: extension, start: 0, end: chars });
            cx.compare_text(tail, extension, true)?.0 == std::cmp::Ordering::Equal
        } else {
            candidate.name[candidate.name.len() - length..] == bytes[..length]
        };
        if tail { return Ok(true); }
    }
    Ok(false)
}

defsubr! { name = "substitute-in-file-name", gnu = "fileio.c:2046", effect = Global,
fn substitute_in_file_name(cx, filename: Value) -> Next {
    let multibyte = cx.string_view(filename)?.is_multibyte();
    let operation = cx.intern("substitute-in-file-name");
    let handler = super::fileio::find_file_name_handler(cx, filename, operation)?;
    if handler != Value::NIL {
        return Ok(Step::Call {
            f: handler, args: vec![operation, filename],
            then: substituted_by_handler, saved: vec![],
        });
    }
    // GNU strips embedded absolute names before calling the Lisp helper.
    let filename = strip_embedded_absolute(cx, filename, multibyte)?;
    let helper = cx.intern("substitute-env-in-file-name");
    if cx.fboundp(helper) {
        return Ok(Step::Call {
            f: helper,
            args: vec![filename],
            then: substituted_environment,
            saved: vec![filename, Value::integer(multibyte).unwrap()],
        });
    }
    Ok(Step::Done(filename))
}}

fn substituted_by_handler(cx: &mut Leaf<'_>, result: Value, _: &[Value]) -> Next {
    if !matches!(cx.kind(result), Kind::String | Kind::Bytes) {
        return Err(Fault::Error("Invalid handler in `file-name-handler-alist'".into()));
    }
    Ok(Step::Done(result))
}

fn substituted_environment(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    cx.string_view(result)?;
    // GNU does not re-enter the helper (or handlers) after substitution.
    let result = if result == saved[0] {
        result
    } else {
        strip_embedded_absolute(cx, result, saved[1].integer_value() == Some(1))?
    };
    Ok(Step::Done(result))
}

fn strip_embedded_absolute(
    cx: &mut Leaf<'_>,
    filename: Value,
    multibyte: bool,
) -> std::result::Result<Value, Fault> {
    let bytes = cx.string_bytes(filename)?;
    if cfg!(windows) {
        // As GNU there: `/' for `\', a small drive letter, then the search.
        let shown = crate::host::file_names::lisp_form(&bytes);
        let start = crate::host::file_names::embedded_start(&shown).map_err(|()| Fault::unsupported("named-user embedded filename lookup"))?;
        return Ok(if shown[start..] == bytes[..] { filename } else { cx.make_string(shown[start..].to_vec(), multibyte) });
    }
    let mut start = 0;
    for i in 1..bytes.len() {
        if bytes[i - 1] != b'/' {
            continue;
        }
        if bytes[i] == b'/' || (bytes[i] == b'~' && (i + 1 == bytes.len() || matches!(bytes[i + 1], b'/' | 0)))
        {
            start = i;
        } else if bytes[i] == b'~' {
            return Err(Fault::unsupported("named-user embedded filename lookup"));
        }
    }
    if start == 0 {
        return Ok(filename);
    }
    Ok(cx.make_string(bytes[start..].to_vec(), multibyte))
}

defsubr! { name = "file-name-absolute-p", gnu = "fileio.c:2967", effect = Reads,
fn file_name_absolute_p(cx, filename: Value) {
    let bytes = cx.string_bytes(filename)?;
    // SSDATA is read as a C string.
    let name = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
    Ok(Value::from_bool(absolute(name)))
}}

/// GNU `file_name_absolute_p`: NAME starts with `/`, `~` alone or before a
/// slash, or `~` and a login with an absolute home. On Windows also with
/// `\\` or a drive and a separator (`file_names::absolute`), not `c:x`.
pub(super) fn absolute(name: &[u8]) -> bool {
    let separator = |b: &u8| *b == b'/' || (cfg!(windows) && *b == b'\\');
    match name {
        [b'~'] => true,
        [b'~', next, ..] if separator(next) => true,
        [b'~', rest @ ..] => {
            let login = rest.split(|&b| b == b'/' || (cfg!(windows) && b == b'\\')).next().unwrap_or_default();
            #[cfg(windows)]
            { super::expand_file_name::own_login(login) }
            #[cfg(unix)]
            { user_home(login).is_some() }
        }
        _ if cfg!(windows) => crate::host::file_names::absolute(name),
        [b'/', ..] => true,
        _ => false,
    }
}

/// GNU `user_homedir`: the absolute home of login NAME.
#[cfg(unix)]
pub(super) fn user_home(name: &[u8]) -> Option<Vec<u8>> {
    if name.is_empty() { return None; }
    let home = crate::user_db::by_name(std::str::from_utf8(name).ok()?)?.home?;
    home.starts_with('/').then(|| home.into_bytes())
}

defsubr! { name = "directory-name-p", gnu = "fileio.c:703", effect = Pure,
fn directory_name_p(cx, name: Value) {
    let view = cx.string_view(name).map_err(|_| Fault::Wrong("stringp", name))?;
    let separator = |b: &u8| *b == b'/' || (cfg!(windows) && *b == b'\\');
    Ok(if view.bytes().last().is_some_and(separator) { Value::TRUE } else { Value::NIL })
}}
