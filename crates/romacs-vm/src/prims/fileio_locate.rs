//! Search a load path, trying suffixes and Lisp predicates in GNU order.
//! GNU's files.el supplies the public `locate-file` wrapper.
use super::{Fault, Leaf, Next, Step, Value, expand_file_name};
use super::fileio::{find_file_name_handler, open_for_reading};
use crate::prim::Then;
use crate::quit::Steps;
use crate::tails::{next_tail, tail_poll_due};

defsubr! { name = "locate-file-internal", gnu = "lread.c:1590", effect = Global,
fn locate_file_internal(cx, filename: Value, path: Value; optional suffixes: Value, predicate: Value) -> Next {
    let absolute = complete_name(cx, filename)?;
    // GNU checks every suffix before expanding any root or calling a predicate.
    let mut walk = Cursor::new(suffixes);
    while let Some((suffix, _)) = cx.pair(walk.tail) {
        cx.string_shape(suffix)?;
        walk.advance(cx);
        if tail_poll_due(walk.steps) { cx.quittable(Leaf::native_poll)?; }
    }
    let suffixes = if suffixes == Value::NIL {
        let empty = cx.string("");
        cx.cons(empty, Value::NIL)
    } else { suffixes };
    // A nil PATH tries NAME itself. A nil element expands against the buffer directory.
    let start = if path == Value::NIL { Start::Expanded(filename) } else { Start::Root };
    Search { filename, absolute, predicate, roots: Cursor::new(path), suffixes }.run(cx, start)
}}

/// GNU openp's `complete_filename_p`: a rooted name. A leading tilde still needs expansion.
fn complete_name(cx: &Leaf<'_>, name: Value) -> Result<bool, Fault> {
    let view = cx.string_ref(name).ok_or_else(|| Fault::Wrong("stringp", name))?;
    Ok(expand_file_name::rooted(view.bytes()))
}

/// GNU `FOR_EACH_TAIL_SAFE`. Read the cdr after the loop body: a handler
/// or predicate can change either list while the search is suspended.
struct Cursor {
    tail: Value,
    tortoise: Value,
    steps: i64,
}

impl Cursor {
    fn new(tail: Value) -> Self {
        Self { tail, tortoise: tail, steps: 0 }
    }

    fn advance(&mut self, cx: &Leaf<'_>) {
        let next = cx.pair(self.tail).and_then(|(_, rest)| next_tail(rest, self.tortoise, self.steps));
        if let Some((tail, tortoise, steps)) = next {
            *self = Self { tail, tortoise, steps };
        } else {
            self.tail = Value::NIL;
        }
    }

    fn registers(&self) -> [Value; 3] {
        [self.tail, self.tortoise, Value::expect_fixnum(self.steps)]
    }

    fn resume(saved: &[Value]) -> Self {
        let Some(steps) = saved[2].integer_value() else { unreachable!("saved list walk count") };
        Self { tail: saved[0], tortoise: saved[1], steps }
    }
}

struct Search {
    filename: Value,
    absolute: bool,
    predicate: Value,
    roots: Cursor,
    suffixes: Value,
}

enum Start {
    Root,
    Expanded(Value),
    Suffix(Value, Cursor),
}

// The common search registers are followed, during a candidate call,
// by the private expanded name, the candidate and the suffix cursor.
const BASE: usize = 7;
const CANDIDATE: usize = BASE + 1;
const SUFFIX_CURSOR: usize = CANDIDATE + 1;

impl Search {
    fn save(&self) -> Vec<Value> {
        let mut saved = Vec::with_capacity(SUFFIX_CURSOR + 3);
        saved.extend([self.filename, self.predicate, self.suffixes, Value::from_bool(self.absolute)]);
        saved.extend(self.roots.registers());
        saved
    }

    fn resume(saved: &[Value]) -> Self {
        Self { filename: saved[0], predicate: saved[1], suffixes: saved[2], absolute: saved[3] != Value::NIL,
               roots: Cursor::resume(&saved[4..]) }
    }

    fn run(mut self, cx: &mut Leaf<'_>, mut start: Start) -> Next {
        let mut steps = Steps::default();
        loop {
            if steps.tick() { cx.quittable(Leaf::native_poll)?; }
            start = match start {
                Start::Root => {
                    let Some((root, _)) = cx.pair(self.roots.tail) else { return Ok(Step::Done(Value::NIL)) };
                    let Some(name) = expand_file_name::expand(cx, self.filename, root)? else {
                        return Ok(expand_file_name::recurse(cx, self.filename, root, expanded, self.save()));
                    };
                    Start::Expanded(name)
                }
                Start::Expanded(name) if !complete_name(cx, name)? => {
                    let dir = cx.variable_or_nil("default-directory")?;
                    let Some(name) = expand_file_name::expand(cx, name, dir)? else {
                        return Ok(expand_file_name::recurse(cx, name, dir, rebased, self.save()));
                    };
                    Start::Suffix(name, Cursor::new(self.suffixes))
                }
                Start::Expanded(name) => Start::Suffix(name, Cursor::new(self.suffixes)),
                Start::Suffix(name, walk) => {
                    if let Some(step) = self.try_suffixes(cx, name, walk, &mut steps)? { return Ok(step); }
                    self.roots.advance(cx);
                    Start::Root
                }
            };
        }
    }

    fn try_suffixes(&self, cx: &mut Leaf<'_>, name: Value, mut walk: Cursor, steps: &mut Steps) -> Result<Option<Step>, Fault> {
        if !complete_name(cx, name)? { return Ok(None); }
        let multibyte = cx.string_shape(self.filename)?.1;
        let mut path = cx.string_text(name)?;
        let base = path.len();
        let prefix = if path.starts_with("/:") && base > 2 { 2 } else { 0 };
        // On resumption NAME already holds a private copy of the base.
        let private = (walk.steps != 0).then_some(name);
        while let Some((suffix, _)) = cx.pair(walk.tail) {
            if steps.tick() { cx.quittable(Leaf::native_poll)?; }
            let view = cx.string_ref(suffix).ok_or_else(|| Fault::Wrong("stringp", suffix))?;
            path.push_str(view.as_str().ok_or_else(|| Fault::NotUnicode(suffix))?);
            let result = probe(cx, &path[prefix..], multibyte, self.predicate)?;
            path.truncate(base);
            match result {
                Candidate::Miss => walk.advance(cx),
                Candidate::Found(value) => return Ok(Some(Step::Done(value))),
                Candidate::Call(f, then, value) => {
                    let mut saved = self.save();
                    let base = private.unwrap_or_else(|| cx.make_string(path.into_bytes(), true));
                    saved.extend([base, value]);
                    saved.extend(walk.registers());
                    return Ok(Some(Step::Call { f, args: vec![value], then, saved }));
                }
            }
        }
        // An absolute input exhausts the search after the first complete
        // expansion, even if a callback changed the original string.
        Ok(self.absolute.then_some(Step::Done(Value::NIL)))
    }
}

enum Candidate {
    Miss,
    Found(Value),
    Call(Value, Then, Value),
}

/// A natural number requests access(2) without handlers. For nil and t,
/// select a handler on the suffixed name before trying the local file.
fn probe(cx: &mut Leaf<'_>, path: &str, multibyte: bool, predicate: Value) -> Result<Candidate, Fault> {
    let candidate = |cx: &mut Leaf<'_>| cx.make_string(path.as_bytes().to_vec(), multibyte || !path.is_ascii());
    if let Some(mode) = predicate.integer_value().filter(|&n| n >= 0) {
        let accessible = i32::try_from(mode).is_ok_and(|mode| {
            crate::host::file_path(path.as_bytes().to_vec()).is_ok_and(|file| {
                Leaf::filesave_access(file.as_os_str(), mode).is_ok()
                    && super::filename::runs(&file, mode)
                    && !crate::host::probe(crate::host::Probe::IsDir, &file)
            })
        });
        return Ok(if accessible { Candidate::Found(candidate(cx)) } else { Candidate::Miss });
    }
    let value = candidate(cx);
    if predicate != Value::NIL && predicate != Value::TRUE {
        return Ok(Candidate::Call(predicate, predicate_result, value));
    }
    let exists = cx.intern("file-exists-p");
    if find_file_name_handler(cx, value, exists)? != Value::NIL {
        return Ok(Candidate::Call(cx.intern("file-readable-p"), verdict, value));
    }
    let readable = crate::host::file_path(path.as_bytes().to_vec()).is_ok_and(|file| {
        crate::host::probe(crate::host::Probe::IsFile, &file) && open_for_reading(&file).is_ok()
    });
    Ok(if readable { Candidate::Found(value) } else { Candidate::Miss })
}

fn expanded(cx: &mut Leaf<'_>, name: Value, saved: &[Value]) -> Next {
    Search::resume(saved).run(cx, Start::Expanded(name))
}

fn rebased(cx: &mut Leaf<'_>, name: Value, saved: &[Value]) -> Next {
    let search = Search::resume(saved);
    let walk = Cursor::new(search.suffixes);
    search.run(cx, Start::Suffix(name, walk))
}

/// A non-nil predicate result accepts a file. A directory needs `dir-ok`.
fn predicate_result(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    if result == Value::NIL || result == cx.intern("dir-ok") { return verdict(cx, result, saved); }
    Ok(Step::Call { f: cx.intern("file-directory-p"), args: vec![saved[CANDIDATE]], then: not_directory, saved: saved.to_vec() })
}

fn not_directory(cx: &mut Leaf<'_>, directory: Value, saved: &[Value]) -> Next {
    verdict(cx, Value::from_bool(directory == Value::NIL), saved)
}

fn verdict(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    if result != Value::NIL { return Ok(Step::Done(saved[CANDIDATE])); }
    let mut walk = Cursor::resume(&saved[SUFFIX_CURSOR..]);
    walk.advance(cx);
    Search::resume(saved).run(cx, Start::Suffix(saved[BASE], walk))
}
