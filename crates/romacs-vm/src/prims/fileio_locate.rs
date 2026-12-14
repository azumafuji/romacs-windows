//! Search a load path, trying suffixes and Lisp predicates in GNU order.
use super::{Leaf, Next, Step, Value};
use super::fileio::{find_file_name_handler, open_for_reading};

// GNU defines `locate-file' in Lisp (lisp/files.el:1113) and only
// `locate-file-internal' in C (src/lread.c:1590), so only the C entry point
// belongs in the native substrate: GNU's own Lisp must supply the wrapper once
// files.el loads. A native `locate-file' is a stand-in for GNU Lisp.
defsubr! { name = "locate-file-internal", gnu = "lread.c:1590", effect = Global,
fn locate_file_internal(cx, filename: Value, path: Value; optional suffixes: Value, predicate: Value) -> Next {
    cx.string_view(filename)?;
    // openp: nil or t opens the file for reading; a natural number is an
    // access(2) mode tested with AT_EACCESS; anything else is a function
    // called on each candidate.
    let mut roots = safe_elements(cx, path);
    let nil_path = if path == Value::NIL { Value::TRUE } else { Value::NIL };
    if path == Value::NIL { roots.push(Value::NIL); }
    let roots = fresh_list(cx, roots);
    let suffixes = if suffixes == Value::NIL {
        let empty = cx.make_string(Vec::new(), cx.string_view(filename)?.is_multibyte());
        cx.cons(empty, Value::NIL)
    } else {
        let suffixes = safe_elements(cx, suffixes);
        fresh_list(cx, suffixes)
    };
    locate_next(cx, &[filename, roots, suffixes, predicate, nil_path])
}}

/// `FOR_EACH_TAIL_SAFE`: LIST's elements up to a cycle or dotted end.
fn safe_elements(cx: &mut Leaf<'_>, list: Value) -> Vec<Value> {
    let mut elements = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut tail = list;
    while let Some((element, rest)) = cx.pair(tail) {
        if !seen.insert(tail.0) { break; }
        elements.push(element);
        tail = rest;
    }
    elements
}

/// A fresh proper list of ELEMENTS, which the continuations can carry.
fn fresh_list(cx: &mut Leaf<'_>, elements: Vec<Value>) -> Value {
    elements.into_iter().rev().fold(Value::NIL, |list, element| cx.cons(element, list))
}

// Continuations share SAVED = [FILENAME ROOTS SUFFIXES PREDICATE NIL-PATH],
// ROOTS being the elements not yet tried after the current one, and while
// one root's suffixes are tried, [... BASE SUFFIXES-LEFT] after them.

/// openp's next PATH element: NAME itself for a nil PATH, else
/// (expand-file-name NAME ROOT).
fn locate_next(cx: &mut Leaf<'_>, saved: &[Value]) -> Next {
    let Some((root, rest)) = cx.pair(saved[1]) else { return Ok(Step::Done(Value::NIL)) };
    let mut saved = saved.to_vec();
    saved[1] = rest;
    if saved[4] != Value::NIL { return locate_expanded(cx, saved[0], &saved); }
    super::expand_file_name::expanding(cx, saved[0], root, locate_expanded, saved)
}

/// A result still relative expands against the buffer's directory.
fn locate_expanded(cx: &mut Leaf<'_>, expanded: Value, saved: &[Value]) -> Next {
    if cx.string_bytes(expanded)?.first() == Some(&b'/') { return locate_absolute(cx, expanded, saved); }
    let directory = cx.variable_or_nil("default-directory")?;
    super::expand_file_name::expanding(cx, expanded, directory, locate_absolute, saved.to_vec())
}

/// Try each suffix on an absolute EXPANDED; skip an element left relative.
fn locate_absolute(cx: &mut Leaf<'_>, expanded: Value, saved: &[Value]) -> Next {
    if cx.string_bytes(expanded)?.first() != Some(&b'/') { return locate_next(cx, saved); }
    // openp drops a leading `/:' before trying the suffixes.
    let text = cx.string_text(expanded)?;
    let base = match text.strip_prefix("/:") { Some(rest) if text.len() > 2 => rest.to_owned(), _ => text };
    let base = cx.make_string(base.into_bytes(), true);
    let mut saved = saved[..5].to_vec();
    saved.extend([base, saved[2]]);
    locate_suffix(cx, &saved)
}

/// The next suffix of SAVED's root, or the next root once none is left.
fn locate_suffix(cx: &mut Leaf<'_>, saved: &[Value]) -> Next {
    let Some((suffix, rest)) = cx.pair(saved[6]) else { return locate_next(cx, &saved[..5]) };
    let mut saved = saved.to_vec();
    saved[6] = rest;
    let (filename, predicate) = (saved[0], saved[3]);
    let multibyte = cx.string_view(filename)?.is_multibyte();
    let candidate = format!("{}{}", cx.string_text(saved[5])?, cx.string_text(suffix)?);
    let candidate_value = cx.make_string(candidate.as_bytes().to_vec(), multibyte || !candidate.is_ascii());
    let access_mode = predicate.integer_value().filter(|&n| n >= 0);
    if predicate != Value::NIL && predicate != Value::TRUE && access_mode.is_none() {
        saved.push(candidate_value);
        return Ok(Step::Call { f: predicate, args: vec![candidate_value], then: locate_predicate_result, saved });
    }
    // lread.c openp selects after suffix concatenation, even for an
    // absolute filename; with a handler, `file-readable-p' decides. A
    // natural-number predicate tests access(2) without handlers.
    if access_mode.is_none() {
        let exists = cx.intern("file-exists-p");
        if find_file_name_handler(cx, candidate_value, exists)? != Value::NIL {
            saved.push(candidate_value);
            return Ok(Step::Call { f: cx.intern("file-readable-p"), args: vec![candidate_value], then: locate_verdict, saved });
        }
    }
    let found = match access_mode {
        None => crate::host::probe(crate::host::Probe::IsFile, &candidate) && open_for_reading(std::path::Path::new(&candidate)).is_ok(),
        Some(mode) => i32::try_from(mode).is_ok_and(|mode| Leaf::filesave_access(std::ffi::OsStr::new(&candidate), mode).is_ok())
            && !crate::host::probe(crate::host::Probe::IsDir, &candidate),
    };
    if found { return Ok(Step::Done(candidate_value)); }
    locate_suffix(cx, &saved)
}

/// openp's verdict on a function PREDICATE's RESULT for the candidate last
/// in SAVED: nil rejects it, and a directory (`file-directory-p') needs
/// `dir-ok'.
fn locate_predicate_result(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    if result == Value::NIL { return locate_suffix(cx, &saved[..7]); }
    if result == cx.intern("dir-ok") { return Ok(Step::Done(saved[7])); }
    let directoryp = cx.intern("file-directory-p");
    Ok(Step::Call { f: directoryp, args: vec![saved[7]], then: locate_not_directory, saved: saved.to_vec() })
}

fn locate_not_directory(cx: &mut Leaf<'_>, directory: Value, saved: &[Value]) -> Next {
    locate_verdict(cx, if directory == Value::NIL { Value::TRUE } else { Value::NIL }, saved)
}

/// The candidate last in SAVED is found when VERDICT is non-nil.
fn locate_verdict(cx: &mut Leaf<'_>, verdict: Value, saved: &[Value]) -> Next {
    if verdict != Value::NIL { return Ok(Step::Done(saved[7])); }
    locate_suffix(cx, &saved[..7])
}
