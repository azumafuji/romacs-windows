//! Walk source forms in the compile process and publish one artifact per file.

use super::{Config, Configured, Json, Path, PathBuf, codec, compile_report, configured, host, json, store, unit};
use crate::{Form, NameSet, Result, Value, Vm};

type Unit = (usize, usize, usize, usize, Vec<u8>);

fn emission_index(value: Value) -> Result<usize> {
    let n = value.as_integer()?;
    usize::try_from(n).map_err(|_| format!("romacs-compile--next: invalid source index {n}"))
}

fn observed_inputs(config: &Config, source: &Path, records: Vec<Json>) -> Vec<Json> {
    records.into_iter()
        .filter(|r| {
            let path = r["path"].as_str().map(Path::new);
            !path.is_some_and(|p| p.starts_with(&config.store) || p == source)
        })
        .filter(|r| r["kind"] != "env" || r["name"].as_str().is_some_and(|name| config.inherited.contains(&name)))
        .map(|r| store::rooted(&r, config.root.as_deref()))
        .collect()
}

/// A refusal is reported like a failed compile, but is no failure.
fn report_status(source: &Path, status: &store::Status) -> Option<String> {
    match status {
        store::Status::Compiled => return None,
        store::Status::Source(reason) | store::Status::Error(reason) => compile_report(source, reason),
    }
    if let store::Status::Error(reason) = status { Some(reason.clone()) } else { None }
}

type Walk = Result<Result<Vec<Unit>>>;

impl Configured {
    fn publish(&self, source: &Path, key: &[u8; 32], names: &unit::Names, records: Vec<Json>, walked: Walk)
        -> Result<(PathBuf, bool, Option<String>)> {
        let config = &self.config;
        let root = config.root.as_deref();
        let mut inputs = observed_inputs(config, source, records);
        let (status, units) = match walked {
            Ok(Ok(units)) => (store::Status::Compiled, units),
            Ok(Err(reason)) => (store::Status::Source(reason), vec![]),
            Err(reason) => (store::Status::Error(reason), vec![]),
        };
        let failure = report_status(source, &status);
        // A unit that kept a path of the tree (`macroexp-file-name' under
        // `eval-when-compile', say), as a string or as a symbol's name in the
        // artifact's name table, holds this tree's name: it serves this tree
        // only (`store::root_record').
        let captured = units.iter().map(|u| u.4.as_slice()).chain(names.names.iter().map(String::as_bytes));
        if let Some(record) = store::root_record(root, captured) {
            inputs.push(record);
        }
        let (bytes, inputs_digest) = store::encode(&status, &store::rooted_path(root, source), &inputs, &names.names, &units);
        let path = store::publish(&config.store, key, &inputs_digest, &bytes).map_err(|e| e.to_string())?;
        if !self.no_prune
            && let Ok(removed) = store::prune(&config.store, store::BUDGET, &std::collections::HashSet::new())
            && !removed.is_empty()
        {
            host::event_line("romacs-compile", &json!({"pruned": removed.len()}));
        }
        Ok((path, false, failure))
    }
}

impl Vm {
    /// The compile process: compile SOURCE, publish its artifact in the
    /// configured store and say where on standard output, with whether an
    /// artifact whose inputs hold was there already (then nothing compiles),
    /// and why its compile failed, if it did. Why it loads as source is said
    /// on standard error, a held artifact's as a fresh one's. The walk's
    /// refusals and errors make a source-only artifact, so the next load
    /// reads source without compiling again until an input changes.
    ///
    /// # Errors
    ///
    /// Missing configuration, an unreadable source, an invalid load path
    /// or failure to publish the artifact.
    pub fn compile_lisp_file(&mut self, source: &Path) -> Result<(PathBuf, bool, Option<String>)> {
        let configured = configured().ok_or("compiled Lisp is not configured in this process")?;
        let config = &configured.config;
        let identity = configured.identity().ok_or("no compile world")?;
        let source = host::canonicalize(source).map_err(|e| format!("{}: {e}", source.display()))?;
        let load_path = self.compile_load_path()?;
        if let Ok(Some((held, artifact))) = configured.stored(&source, &load_path, |name, nosuffix| self.source_path_with_roots(&load_path, name, nosuffix).ok()) {
            return Ok((held, true, report_status(&source, &artifact.status)));
        }
        let digest = store::source_digest(&config.store, &source).map_err(|e| e.to_string())?;
        let key = store::key(identity, config.root.as_deref(), &source, &digest);
        host::enter_record();
        let mut names = unit::Names::default();
        // REENTRY(compile_walk, clean): the source, key and names are Rust data; nothing heap is used after the walk
        let walked = self.compile_walk(&source, &mut names);
        let records = host::leave_record();
        configured.publish(&source, &key, &names, records, walked)
    }

    /// Compile SOURCE's units, distinguishing a refusal (Ok(Err)) from a failed compile.
    fn compile_walk(&mut self, source: &Path, names: &mut unit::Names) -> Walk {
        // REENTRY(eval_source_raw, clean): each call's value is used before the next call; :eof is in the initial obarray, whose symbols are never reclaimed
        self.eval_source_raw("(require 'romacs-compile)")?;
        let file = serde_json::to_string(&source.to_string_lossy()).map_err(|e| e.to_string())?;
        // REENTRY(eval_source_raw, clean): each call's value is used before the next call; :eof is in the initial obarray, whose symbols are never reclaimed
        let begun = self.eval_source_raw(&format!("(romacs-compile--begin {file})"))?;
        if begun != Value::NIL {
            return Ok(Err(self.source_string(begun).unwrap_or("not compiled").to_owned()));
        }
        let eof = self.intern(":eof");
        let mut units = vec![];
        loop {
            // REENTRY(eval_source_raw, clean): each call's value is used before the next call; :eof is in the initial obarray, whose symbols are never reclaimed
            let next = self.eval_source_raw("(romacs-compile--next)")?;
            if next == eof {
                break;
            }
            // Every emission becomes Rust data before anything compiles:
            // compiling can run Lisp, which may move the heap.
            let mut emitted = vec![];
            for emission in self.list_values(next)? {
                let parts = self.list_values(emission)?;
                let [form, byte, end, line, ordinal, specials] = parts.as_slice() else {
                    return Err("romacs-compile--next: malformed emission".into());
                };
                let form = self.expansion_form(*form, 0)?;
                let numbers = [*byte, *end, *line, *ordinal].map(emission_index);
                let specials = self.emitted_symbols(*specials)?.collect();
                emitted.push((form, numbers, specials));
            }
            for (form, [byte, end, line, ordinal], specials) in emitted {
                let saved = std::mem::replace(&mut self.mutator.compiling_unit, true);
                // REENTRY(compile_unit, clean): each emission is a Rust form before any unit compiles; :eof is in the initial obarray, whose symbols are never reclaimed
                let unit = self.compile_unit(&form, specials, names);
                self.mutator.compiling_unit = saved;
                let data = match unit {
                    Ok(data) => data,
                    // A constant a unit cannot keep: the file is source by design.
                    Err(reason) if reason.starts_with(unit::UNSERIALISABLE) => return Ok(Err(format!("line {}: {reason}", line?))),
                    Err(reason) => return Err(format!("line {}: {reason}", line?)),
                };
                units.push((ordinal?, byte?, end?, line?, data));
            }
        }
        // REENTRY(eval_source_raw, clean): each call's value is used before the next call; :eof is in the initial obarray, whose symbols are never reclaimed
        let report = self.eval_source_raw("(romacs-compile--end)")?;
        let symbols = self.list_values(report)?.get(1).copied().unwrap_or(Value::NIL);
        let not_inlined: Vec<_> = self.emitted_symbols(symbols)?.collect();
        if !not_inlined.is_empty() {
            compile_report(source, &json!({"not-inlined": not_inlined}));
        }
        Ok(Ok(units))
    }

    fn emitted_symbols(&self, list: Value) -> Result<impl Iterator<Item = String> + '_> {
        Ok(self.list_values(list)?.into_iter().filter_map(|s| self.symbol_name_of(s)))
    }

    /// Compile FORM with the file's SPECIALS. Artifacts keep byte-code call order.
    pub(super) fn compile_unit(&mut self, form: &Form, specials: NameSet<String>, names: &mut unit::Names) -> Result<Vec<u8>> {
        let saved = (std::mem::replace(&mut self.mutator.file_specials, specials.into()),
                     std::mem::replace(&mut self.mutator.lazy_regime, false),
                     std::mem::replace(&mut self.mutator.defer_expansion_errors, false));
        self.mutator.seed_file_specials = true;
        // REENTRY(compile_request, clean): FORM is Rust data; the result is a function id the encoder reads afterwards
        let compiled = self.compile_request(form);
        self.mutator.seed_file_specials = false;
        (self.mutator.file_specials, self.mutator.lazy_regime, self.mutator.defer_expansion_errors) = saved;
        let (entry, _) = compiled?;
        let mut out = codec::Writer::default();
        let encoded = unit::Encoder::new(self, names).unit(entry, &mut out);
        self.release_request_entry(entry);
        encoded.map(|()| out.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_emission_cannot_wrap_a_negative_byte_offset() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        vm.eval_source("(provide 'romacs-compile)
            (defun romacs-compile--begin (_) nil)
            (setq emission '((42 -1 2 1 1 nil)))
            (defun romacs-compile--next () (prog1 emission (setq emission :eof)))
            (defun romacs-compile--end () nil)").unwrap();
        let result = vm.compile_walk(Path::new("negative-offset.el"), &mut unit::Names::default());
        assert_eq!(result, Err("romacs-compile--next: invalid source index -1".into()));
    }
}
