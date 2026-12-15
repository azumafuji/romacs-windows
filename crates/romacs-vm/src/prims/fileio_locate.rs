//! Search a load path, trying suffixes and Lisp predicates in GNU order.
//! GNU's files.el supplies the public `locate-file` wrapper.
use super::{Fault, Leaf, Next, Step, Value, expand_file_name};
use super::fileio::{find_file_name_handler, open_for_reading};
use crate::prim::Then;
use crate::quit::Steps;

defsubr! { name = "locate-file-internal", gnu = "lread.c:1590", effect = Global,
fn locate_file_internal(cx, filename: Value, path: Value; optional suffixes: Value, predicate: Value) -> Next {
    cx.string_shape(filename)?;
    let roots = Items::read(cx, path)?;
    let suffixes = if suffixes == Value::NIL { Items::Native(vec![cx.string("")]) } else { Items::read(cx, suffixes)? };
    // A nil PATH tries NAME itself. A nil element expands against the buffer directory.
    let start = if path == Value::NIL { Start::Expanded(filename) } else { Start::Root };
    Search { filename, predicate, roots, suffixes, root: 0 }.run(cx, start)
}}

/// Snapshot the input list spines once, stopping at a dot or a repeated
/// cons. Only a call to Lisp moves these values into traced vectors.
enum Items {
    Native(Vec<Value>),
    Saved(Value),
}

impl Items {
    fn read(cx: &mut Leaf<'_>, mut tail: Value) -> Result<Self, Fault> {
        let mut elements = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut steps = Steps::default();
        while let Some((element, rest)) = cx.pair(tail) {
            if !seen.insert(tail.0) { break; }
            if steps.tick() { cx.quittable(Leaf::native_poll)?; }
            elements.push(element);
            tail = rest;
        }
        Ok(Self::Native(elements))
    }

    fn get(&self, cx: &Leaf<'_>, index: usize) -> Option<Value> {
        let elements = match self {
            Self::Native(values) => values.as_slice(),
            Self::Saved(vector) => cx.vector_slots(*vector)?,
        };
        elements.get(index).copied()
    }

    fn take(&mut self, cx: &mut Leaf<'_>) -> Value {
        match self {
            Self::Native(values) => cx.vector_from(std::mem::take(values)),
            Self::Saved(vector) => *vector,
        }
    }
}

struct Search {
    filename: Value,
    predicate: Value,
    roots: Items,
    suffixes: Items,
    root: usize,
}

enum Start {
    Root,
    Expanded(Value),
    Suffix(Value, usize),
}

impl Search {
    fn save(&mut self, cx: &mut Leaf<'_>) -> Vec<Value> {
        vec![self.filename, self.predicate, self.roots.take(cx), self.suffixes.take(cx), Value::expect_fixnum(self.root)]
    }

    fn resume(saved: &[Value]) -> Self {
        Self { filename: saved[0], predicate: saved[1], roots: Items::Saved(saved[2]),
               suffixes: Items::Saved(saved[3]), root: saved[4].saved_index() }
    }

    fn run(mut self, cx: &mut Leaf<'_>, mut start: Start) -> Next {
        let mut steps = Steps::default();
        loop {
            if steps.tick() { cx.quittable(Leaf::native_poll)?; }
            start = match start {
                Start::Root => {
                    let Some(root) = self.roots.get(cx, self.root) else { return Ok(Step::Done(Value::NIL)) };
                    self.root += 1;
                    let Some(name) = expand_file_name::expand(cx, self.filename, root)? else {
                        let saved = self.save(cx);
                        return Ok(expand_file_name::recurse(cx, self.filename, root, expanded, saved));
                    };
                    Start::Expanded(name)
                }
                Start::Expanded(name) if cx.string_char(name, 0)? != Some(u32::from('/')) => {
                    let dir = cx.variable_or_nil("default-directory")?;
                    let Some(name) = expand_file_name::expand(cx, name, dir)? else {
                        let saved = self.save(cx);
                        return Ok(expand_file_name::recurse(cx, name, dir, absolute, saved));
                    };
                    Start::Suffix(name, 0)
                }
                Start::Expanded(name) => Start::Suffix(name, 0),
                Start::Suffix(name, index) => {
                    if let Some(step) = self.try_suffixes(cx, name, index, &mut steps)? { return Ok(step); }
                    Start::Root
                }
            };
        }
    }

    fn try_suffixes(&mut self, cx: &mut Leaf<'_>, name: Value, mut index: usize, steps: &mut Steps) -> Result<Option<Step>, Fault> {
        if cx.string_char(name, 0)? != Some(u32::from('/')) { return Ok(None); }
        let multibyte = cx.string_shape(self.filename)?.1;
        let mut path = cx.string_text(name)?;
        let base = path.len();
        let prefix = if path.starts_with("/:") && base > 2 { 2 } else { 0 };
        while let Some(suffix) = self.suffixes.get(cx, index) {
            if steps.tick() { cx.quittable(Leaf::native_poll)?; }
            let view = cx.string_ref(suffix).ok_or(Fault::Wrong("stringp", suffix))?;
            path.push_str(view.as_str().ok_or(Fault::NotUnicode(suffix))?);
            let result = probe(cx, &path[prefix..], multibyte, self.predicate)?;
            path.truncate(base);
            index += 1;
            match result {
                Candidate::Miss => (),
                Candidate::Found(value) => return Ok(Some(Step::Done(value))),
                Candidate::Call(f, then, value) => {
                    let mut saved = self.save(cx);
                    saved.extend([cx.make_string(path.into_bytes(), true), Value::expect_fixnum(index), value]);
                    return Ok(Some(Step::Call { f, args: vec![value], then, saved }));
                }
            }
        }
        Ok(None)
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
        let accessible = i32::try_from(mode).is_ok_and(|mode| Leaf::filesave_access(std::ffi::OsStr::new(path), mode).is_ok());
        return Ok(if accessible && !crate::host::probe(crate::host::Probe::IsDir, path) {
            Candidate::Found(candidate(cx))
        } else { Candidate::Miss });
    }
    let value = candidate(cx);
    if predicate != Value::NIL && predicate != Value::TRUE {
        return Ok(Candidate::Call(predicate, predicate_result, value));
    }
    let exists = cx.intern("file-exists-p");
    if find_file_name_handler(cx, value, exists)? != Value::NIL {
        return Ok(Candidate::Call(cx.intern("file-readable-p"), verdict, value));
    }
    let readable = crate::host::probe(crate::host::Probe::IsFile, path) && open_for_reading(std::path::Path::new(path)).is_ok();
    Ok(if readable { Candidate::Found(value) } else { Candidate::Miss })
}

fn expanded(cx: &mut Leaf<'_>, name: Value, saved: &[Value]) -> Next {
    Search::resume(saved).run(cx, Start::Expanded(name))
}

fn absolute(cx: &mut Leaf<'_>, name: Value, saved: &[Value]) -> Next {
    Search::resume(saved).run(cx, Start::Suffix(name, 0))
}

/// A non-nil predicate result accepts a file. A directory needs `dir-ok`.
fn predicate_result(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    if result == Value::NIL || result == cx.intern("dir-ok") { return verdict(cx, result, saved); }
    Ok(Step::Call { f: cx.intern("file-directory-p"), args: vec![saved[7]], then: not_directory, saved: saved.to_vec() })
}

fn not_directory(cx: &mut Leaf<'_>, directory: Value, saved: &[Value]) -> Next {
    verdict(cx, Value::from_bool(directory == Value::NIL), saved)
}

fn verdict(cx: &mut Leaf<'_>, result: Value, saved: &[Value]) -> Next {
    if result != Value::NIL { return Ok(Step::Done(saved[7])); }
    Search::resume(saved).run(cx, Start::Suffix(saved[5], saved[6].saved_index()))
}
