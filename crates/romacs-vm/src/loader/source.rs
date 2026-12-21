//! Resolving a library, admitting its load, and reading the source or artifact.
use crate::{Form, Result, Value, Vm, data, threaded};
use std::path::{Path, PathBuf};

fn source_text(object: &data::Object) -> std::result::Result<&str, &'static str> {
    match object {
        data::Object::String(s) => Ok(s.as_str()),
        data::Object::Bytes(b) if b.is_ascii() => std::str::from_utf8(b).map_err(|_| "not-unicode-string"),
        data::Object::RawString(_) | data::Object::Bytes(_) => Err("not-unicode-string"),
        _ => Err("string required"),
    }
}

impl Vm {
    pub(crate) fn source_string_if(&self, v: Value) -> Option<&str> {
        source_text(self.object_if(v)?).ok()
    }

    pub(crate) fn source_string(&self, v: Value) -> Result<&str> {
        source_text(self.object(v)?).map_err(String::from)
    }

    pub(crate) fn initialize_loader(&mut self) {
        self.declare_special_name("features");
        for name in [
            "load-path",
            "load-prefer-newer",
            "dump-mode",
            "command-line-args",
        ] {
            self.declare_special_raw(name, Value::NIL);
        }
    }
    /// Replace the search path for Lisp libraries.
    ///
    /// # Errors
    ///
    /// Returns an error if a directory cannot be made into a Lisp string.
    pub fn set_load_path(&mut self, paths: &[PathBuf]) -> Result<()> {
        let values = paths
            .iter()
            .map(|p| self.literal(&Form::String(crate::host::exact_text(p.as_os_str())?)))
            .collect::<Result<Vec<_>>>()?;
        let value = self.list_value(&values);
        let slot = self.slot("load-path");
        self.set_var(slot, value);
        Ok(())
    }
    /// NAME's source file on `load-path`, and whether it was found by adding `.el`: a
    /// load GNU would satisfy with an `.elc` first when there is one
    /// (lread.c openp over `load-suffixes`).
    pub(crate) fn source_path(&mut self, name: &str, nosuffix: bool) -> Result<Option<(PathBuf, bool)>> {
        self.record_source_resolution(name, nosuffix, |vm| vm.resolve_source(name, nosuffix))
    }

    /// As `source_path`, reusing an already-compiled `load-path` slice.
    pub(crate) fn source_path_with_roots(
        &mut self,
        roots: &[String],
        name: &str,
        nosuffix: bool,
    ) -> Result<Option<(PathBuf, bool)>> {
        self.record_source_resolution(name, nosuffix, |vm| vm.resolve_source_with_roots(roots, name, nosuffix))
    }

    fn record_source_resolution(
        &mut self,
        name: &str,
        nosuffix: bool,
        resolve: impl FnOnce(&mut Self) -> Result<Option<(PathBuf, bool)>>,
    ) -> Result<Option<(PathBuf, bool)>> {
        // A compile process records each resolution, not its probes: a
        // load of its artifact resolves the name again on the `load-path'
        // then in force (`compiled_lisp').
        if crate::host::mode() != crate::host::Mode::Record {
            return resolve(self);
        }
        let found = crate::host::unrecorded(|| resolve(self))?;
        crate::host::record("resolved", serde_json::json!({"name": name, "nosuffix": nosuffix,
            "path": found.as_ref().map(|(p, _)| crate::host::exact_text(p.as_os_str()))}));
        Ok(found)
    }
    /// The directories `load-path` names, as a load searches them (lread.c
    /// openp expands the name against each entry): an entry under `~`
    /// through the user's home, nil and a relative entry against
    /// `default-directory`, expanded; an absolute one as written. A compile
    /// gets these, so it searches what this session would, and an
    /// artifact's library resolutions are checked against the same names.
    ///
    /// # Errors
    ///
    /// A malformed path list, an invalid name or an unavailable default directory.
    pub fn compile_load_path(&mut self) -> Result<Vec<String>> {
        let slot = self.names["load-path"];
        let entries = self.list_values(self.var(slot))?;
        let mut roots = Vec::with_capacity(entries.len());
        let mut directory = None;
        for entry in entries {
            if entry != Value::NIL {
                let dir = self.source_string(entry)?.to_owned();
                let dir = self.expand_home_name(&dir)?.unwrap_or(dir);
                if Path::new(&dir).is_absolute() {
                    roots.push(dir);
                    continue;
                }
            }
            let directory = if let Some(directory) = directory {
                directory
            } else {
                let slot = self.slot("default-directory");
                *directory.insert(self.variable_value(slot)?)
            };
            let name = if entry == Value::NIL { directory } else { entry };
            // A name only a file name handler expands is kept as written.
            let expanded = self.expand_file_name_legacy(name, directory).unwrap_or_else(|_| {
                self.mutator.propagated_escape = None;
                name
            });
            roots.push(self.source_string(expanded)?.to_owned());
        }
        Ok(roots)
    }
    fn resolve_source(&mut self, name: &str, nosuffix: bool) -> Result<Option<(PathBuf, bool)>> {
        // lread.c openp: a name under `~' is absolute, expanded through
        // the user's home, never looked up along `load-path'.
        let expanded = self.expand_home_name(name)?;
        let name = expanded.as_deref().unwrap_or(name);
        let path = Path::new(name);
        let roots = if path.is_absolute() { Vec::new() } else { self.compile_load_path()? };
        Ok(find_source(&roots, path, nosuffix))
    }

    fn resolve_source_with_roots(
        &mut self,
        roots: &[String],
        name: &str,
        nosuffix: bool,
    ) -> Result<Option<(PathBuf, bool)>> {
        let expanded = self.expand_home_name(name)?;
        let name = expanded.as_deref().unwrap_or(name);
        let path = Path::new(name);
        let search = if path.is_absolute() { &[] } else { roots };
        Ok(find_source(search, path, nosuffix))
    }
    /// The name and resolved path of a load of PATH. GNU names the file as openp
    /// found it, expanded but not resolved through symlinks (`hist_file_name`,
    /// lread.c:1452): that name is `load-file-name`, its `load-history` entry and
    /// the after-load argument. The canonical path detects recursion and reads.
    pub(super) fn admitted_load(&mut self, path: &Path) -> Result<(String, PathBuf, Option<usize>)> {
        if path.extension().is_some_and(|s| s == "elc") {
            return Err("compiled .elc input is not supported".into());
        }
        let named = expanded_path(path)?;
        let path = crate::host::canonicalize(&named)
            .map_err(|e| format!("file missing: {}: {e}", crate::host::lisp_text(path.as_os_str())))?;
        if self.loader.active.paths.len() >= 128 {
            return Err(format!("recursive source load: {}", crate::host::lisp_text(path.as_os_str())));
        }
        // The signal lists the canonical file and every active load, innermost first.
        if self.loader.active.paths.iter().filter(|active| **active == path).nth(3).is_some() {
            let mut data = vec![self.literal(&Form::String("Recursive load".into()))?,
                                self.literal(&Form::String(crate::host::exact_text(path.as_os_str())?))?];
            for i in (0..self.loader.active.paths.len()).rev() {
                let name = crate::host::exact_text(self.loader.active.paths[i].as_os_str())?;
                data.push(self.literal(&Form::String(name))?);
            }
            let condition = self.intern("error");
            let data = self.list_value(&data);
            self.mutator.propagated_escape = Some(threaded::Escape::Signal(condition, data));
            return Err(format!("Recursive load: {}", crate::host::lisp_text(path.as_os_str())));
        }
        let busy = self.loading_file(&path);
        Ok((named, path, busy))
    }
    /// What a load of PATH runs: its compiled form, when COMPILED lets it
    /// have one and there is one, else its source text. A load that could
    /// run compiled Lisp is counted by its route once its input is in hand
    /// (`compiled_lisp::note_load`): an artifact chosen, or its source read.
    pub(super) fn load_input(&mut self, (path, compiled): (&Path, bool)) -> Result<(Option<crate::compiled_lisp::Compiled>, Vec<u8>)> {
        if !compiled { return Ok((None, self.source_for_load(path)?)); }
        let (route, artifact) = self.compiled_load(path)?;
        let source = if let Some(compiled) = &artifact {
            if crate::host::mode() == crate::host::Mode::Record {
                note_loaded(path);
                compiled.inherit_inputs();
            }
            Vec::new()
        } else {
            self.source_for_load(path)?
        };
        crate::compiled_lisp::note_load(path, route);
        Ok((artifact, source))
    }
    /// PATH's text as GNU internal multibyte bytes.
    fn source_for_load(&mut self, path: &Path) -> Result<Vec<u8>> {
        let bytes = crate::host::read_file(path).map_err(|e| format!("file error: {}: {e}", crate::host::lisp_text(path.as_os_str())))?;
        if crate::host::mode() == crate::host::Mode::Record {
            note_loaded(path);
        }
        match decode_source(&bytes).map_err(|e| format!("{}: {e}", crate::host::lisp_text(path.as_os_str())))? {
            Some(source) => Ok(source),
            None => self.detected_source(&bytes).map_err(|e| format!("{}: {e}", crate::host::lisp_text(path.as_os_str()))),
        }
    }
}

/// In a compile process, record that it loaded PATH, with its digest
/// (`compiled_lisp`): a change to it changes what the compile saw.
fn note_loaded(path: &Path) {
    if let Some(store) = crate::compiled_lisp::store_dir()
        && let Ok(digest) = crate::compiled_lisp::store::source_digest(store, path)
    {
        crate::host::record("loaded", serde_json::json!({"path": crate::host::exact_text(path.as_os_str()),
            "sha256": crate::compiled_lisp::store::hex(&digest)}));
    }
}

/// The library PATH (absolute, or relative to each of ROOTS in turn) as a
/// load finds it (lread.c openp): `PATH.el`, then PATH unless NOSUFFIX,
/// and whether the suffix was added.
pub(crate) fn find_source(roots: &[String], path: &Path, nosuffix: bool) -> Option<(PathBuf, bool)> {
    let probe = |base: PathBuf| {
        if !nosuffix {
            let suffixed = PathBuf::from(format!("{}.el", base.display()));
            if crate::host::probe(crate::host::Probe::IsFile, &suffixed) { return Some((suffixed, true)); }
        }
        crate::host::probe(crate::host::Probe::IsFile, &base).then_some((base, false))
    };
    if path.is_absolute() { return probe(path.to_owned()); }
    roots.iter().find_map(|root| probe(Path::new(root).join(path)))
}

/// An absolute file name with `.' and `..' resolved lexically, as
/// expand-file-name would leave openp's result.
fn expanded_path(path: &Path) -> Result<String> {
    let absolute = crate::host::absolute(path).map_err(|e| format!("file missing: {}: {e}", crate::host::lisp_text(path.as_os_str())))?;
    let mut parts: Vec<std::path::Component> = vec![];
    for part in absolute.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => { if parts.len() > 1 { parts.pop(); } }
            other => parts.push(other),
        }
    }
    Ok(crate::host::lisp_text(parts.iter().collect::<std::path::PathBuf>().as_os_str()))
}
/// Source text as GNU internal multibyte bytes, or None when it names no
/// coding system and is not UTF-8, so the coding priority must decide.
pub(super) fn decode_source(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let end = memchr::memchr_iter(b'\n', bytes).nth(1).map_or(bytes.len(), |at| at + 1);
    let header = String::from_utf8_lossy(&bytes[..end]);
    let coding = header.find("coding:").map(|at| {
        header[at + 7..]
            .trim_start()
            .split(|c: char| c.is_whitespace() || c == ';')
            .next()
            .unwrap_or("")
    });
    let name = coding.unwrap_or("utf-8");
    let base = name
        .strip_suffix("-unix")
        .or_else(|| name.strip_suffix("-dos"))
        .or_else(|| name.strip_suffix("-mac"))
        .unwrap_or(name);
    let mut source = match base {
        // GNU's utf-8 and utf-8-emacs share decode_coding_utf_8.
        "utf-8" | "utf-8-emacs" => {
            let (text, raw) = utf_8_decode(bytes);
            // Without a cookie GNU detects the coding system
            // (load-with-code-conversion); its UTF-8 detector accepts
            // exactly what this decodes without a raw byte.
            if raw && coding.is_none() { return Ok(None) }
            text
        }
        "latin-1" | "iso-latin-1" | "iso-8859-1" => bytes.iter().map(|b| char::from(*b)).collect::<String>().into_bytes(),
        "us-ascii" if bytes.is_ascii() => bytes.to_vec(),
        _ => return Err(format!("unsupported source coding system: {name}")),
    };
    // CR and LF are single bytes in every internal character sequence.
    if name.ends_with("-dos") {
        let mut out = Vec::with_capacity(source.len());
        for (i, &b) in source.iter().enumerate() {
            if !(b == b'\r' && source.get(i + 1) == Some(&b'\n')) { out.push(b); }
        }
        source = out;
    }
    if name.ends_with("-mac") {
        for b in &mut source { if *b == b'\r' { *b = b'\n'; } }
    }
    Ok(Some(source))
}

/// coding.c `decode_coding_utf_8`, which utf-8 and utf-8-emacs share: the
/// internal encoding (characters up to `MAX_CHAR`, beyond Unicode included),
/// every byte that starts no valid character becoming a raw-byte
/// character. As in coding.c, the internal 2-byte raw-byte forms (C0/C1
/// leads) and surrogate codes are not characters in a file. Also says
/// whether any raw byte was made.
fn utf_8_decode(bytes: &[u8]) -> (Vec<u8>, bool) {
    let mut out = Vec::with_capacity(bytes.len());
    let mut raw_seen = false;
    let mut at = 0;
    while at < bytes.len() {
        // Standard UTF-8 is internal text as it stands: copy a valid run
        // whole, and decode one character where it stops.
        let valid = match std::str::from_utf8(&bytes[at..]) {
            Ok(_) => bytes.len() - at,
            Err(error) => error.valid_up_to(),
        };
        out.extend_from_slice(&bytes[at..at + valid]);
        at += valid;
        if at == bytes.len() {
            break;
        }
        let decoded = crate::lstring::decode_char(&bytes[at..])
            .filter(|_| bytes[at] < 0x80 || bytes[at] > 0xc1)
            .filter(|&(code, _)| !(0xd800..=0xdfff).contains(&code));
        if let Some((_, width)) = decoded {
            out.extend_from_slice(&bytes[at..at + width]);
            at += width;
        } else {
            let mut raw = [0; 5];
            let n = crate::lstring::char_string(crate::lstring::BYTE8_OFFSET + u32::from(bytes[at]), &mut raw);
            out.extend_from_slice(&raw[..n]);
            raw_seen = true;
            at += 1;
        }
    }
    (out, raw_seen)
}

#[cfg(test)]
mod tests {
    use super::utf_8_decode;

    fn raw(byte: u8) -> Vec<u8> {
        let mut out = [0; 5];
        let n = crate::lstring::char_string(crate::lstring::BYTE8_OFFSET + u32::from(byte), &mut out);
        out[..n].to_vec()
    }

    /// Valid runs pass whole; each byte that starts no character becomes a
    /// raw-byte character where it stands, and decoding goes on after it.
    #[test]
    fn source_utf_8_keeps_valid_runs_and_makes_raw_bytes() {
        assert_eq!(utf_8_decode("a\u{e9}\u{1F600}b".as_bytes()), ("a\u{e9}\u{1F600}b".as_bytes().to_vec(), false));
        let mut want = b"a".to_vec();
        want.extend(raw(0xff));
        want.extend("\u{e9}".as_bytes());
        // A surrogate's and an overlong form's bytes are each raw.
        for byte in [0xed, 0xa0, 0x80, 0xc0, 0x80] { want.extend(raw(byte)); }
        want.extend(b"z");
        assert_eq!(utf_8_decode(b"a\xff\xc3\xa9\xed\xa0\x80\xc0\x80z"), (want, true));
    }

    #[test]
    fn search_checks_both_names_in_each_directory_before_the_next() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let roots = [first.path(), second.path()].map(|path| path.display().to_string());
        let name = std::path::Path::new("pkg");
        let bare = first.path().join(name);
        let suffixed = bare.with_extension("el");
        let later = second.path().join("pkg.el");
        std::fs::write(&later, "").unwrap();
        assert_eq!(super::find_source(&roots, name, false), Some((later, true)));
        assert_eq!(super::find_source(&roots, name, true), None);
        std::fs::write(&bare, "").unwrap();
        assert_eq!(super::find_source(&roots, name, false), Some((bare.clone(), false)));
        std::fs::write(&suffixed, "").unwrap();
        assert_eq!(super::find_source(&roots, name, false), Some((suffixed.clone(), true)));
        assert_eq!(super::find_source(&[], &bare, false), Some((suffixed, true)));
        assert_eq!(super::find_source(&roots, name, true), Some((bare, false)));
    }

    #[cfg(unix)]
    #[test]
    fn recursion_counts_canonical_files_and_reports_the_innermost_first() {
        let mut vm = crate::Vm::new();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("pkg.el");
        let alias = dir.path().join("alias.el");
        std::fs::write(&source, "").unwrap();
        std::os::unix::fs::symlink(&source, &alias).unwrap();
        let path = source.canonicalize().unwrap();
        vm.loader.active.paths = vec![path.clone(); 3];
        assert_eq!(vm.admitted_load(&alias).unwrap().1, path);
        vm.loader.active.paths.extend(["outer".into(), path.clone(), "inner".into()]);
        let active = vm.loader.active.paths.clone();
        let file = path.to_str().unwrap();
        assert_eq!(vm.admitted_load(&alias).unwrap_err(), format!("Recursive load: {file}"));
        let Some(crate::threaded::Escape::Signal(_, data)) = vm.mutator.propagated_escape else { panic!("no recursive load signal") };
        let names = vm.list_values(data).unwrap().into_iter().map(|v| vm.source_string(v).unwrap()).collect::<Vec<_>>();
        assert_eq!(names, ["Recursive load", file, "inner", file, "outer", file, file, file]);
        assert_eq!(vm.loader.active.paths, active);
    }
}
