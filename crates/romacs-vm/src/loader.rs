//! UTF-8/Latin-1 source loading. Feature state lives in the Lisp `features`
//! variable, not a shadow Rust set. Unsupported coding/compiled files fail closed.
use super::{Arc, Form, Known, LocalSpecials, NameSet, Primitive, Result, Value, Vm, eval_depth, hash, prim, threaded};
use crate::brand::{Gc, Mx};
use crate::gc::RootFrame;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

mod cookie;
mod source;
pub(crate) use source::find_source;
mod history;
pub(crate) mod toplevel;
pub(crate) mod forms;
mod file;
use file::{OpenFile, Origin};
use toplevel::eval_toplevel;
/// What a readevalloop sets for its forms, as it was: `Vm::enter_regime`.
#[derive(romacs_snapshot::Snapshot)]
struct SourceRegime {
    interpreting: bool,
    dynamic: bool,
    expansion: ExpansionState,
}

/// A nested load saves the outer compiler's policy and recursion guards.
#[derive(romacs_snapshot::Snapshot)]
struct ExpansionState {
    lazy: bool,
    defer: bool,
    /// The outer compile's runaway count.
    expansions: usize,
    expanded_symbols: Option<NameSet<String>>,
}

/// A load's native continuation, apart from the session's load report.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(super) struct LoadActive {
    pub(super) propagate: usize,
    paths: Vec<PathBuf>,
    /// How many compiled loads are running their units.
    in_artifact: usize,
    /// What each readevalloop in progress (a source load's, an
    /// `eval-buffer` form's) set for its forms, saved.
    regimes: Vec<SourceRegime>,
    /// The outer file's `(defvar X)`s, saved by each load in progress.
    file_specials: Vec<LocalSpecials>,
}

#[derive(Default, romacs_snapshot::Snapshot)]
pub(super) struct Loader {
    pub(super) active: LoadActive,
    /// Every file a step was entered in, once, in first-step order.
    pub(super) files: Vec<PathBuf>,
    /// O(1) lookup for `files`, rebuilt lazily after snapshot restore.
    #[snapshot(fresh)]
    file_indices: HashMap<PathBuf, usize>,
    /// Steps still in progress, in entry order across turns.
    entered: Vec<Entered>,
    /// Steps entered so far: the next one's token.
    tokens: usize,
    /// Whether `steps` records every step (`Vm::record_load_steps`).
    record: bool,
    /// Every step entered while `record` is on, in order.
    steps: Vec<Step>,
    completed_files: usize,
    completed_forms: usize,
    /// Each compiled load's file (an index in `files`) and the artifact
    /// it ran (`compiled_lisp`), in load order.
    compiled: Vec<(usize, PathBuf)>,
    /// The last compiled load's local specials memo, with the slots its
    /// names resolve to: another load's units start a memo of their own.
    pub(super) specials: Option<(Arc<Vec<usize>>, crate::function_codec::SpecialsMemo)>,
}
impl Loader {
    /// PATH's index in `files`, added at the end when new.
    fn file_index(&mut self, path: &Path) -> usize {
        if self.file_indices.len() < self.files.len() {
            self.file_indices.clear();
            for (i, existing) in self.files.iter().enumerate() {
                self.file_indices.insert(existing.clone(), i);
            }
        }
        if let Some(&index) = self.file_indices.get(path) {
            return index;
        }
        let index = self.files.len();
        let owned = path.to_owned();
        self.files.push(owned.clone());
        self.file_indices.insert(owned, index);
        index
    }
    /// A form's step, entered: its token, by which `finish_step` finishes it.
    fn enter_step(&mut self, file: usize, ordinal: usize, byte: usize, line: usize) -> usize {
        let recorded = self.record.then(|| {
            self.steps.push(Step { file, ordinal, byte, line, status: StepStatus::Entered, error: None, source: None });
            self.steps.len() - 1
        });
        let token = self.tokens;
        self.tokens += 1;
        self.entered.push(Entered { token, recorded, file, ordinal, byte, line });
        token
    }
    /// Completed steps can arrive out of order across turns.
    fn finish_step(&mut self, token: usize, failure: Option<(String, String)>) {
        if failure.is_none() { self.completed_forms += 1; }
        let entered = match self.entered.last() {
            Some(last) if last.token == token => self.entered.pop(),
            _ => self.entered.iter().rposition(|e| e.token == token).map(|at| self.entered.remove(at)),
        };
        let Some(step) = entered.and_then(|e| e.recorded).and_then(|i| self.steps.get_mut(i)) else { return };
        if let Some((error, source)) = failure {
            step.status = StepStatus::Error;
            step.error = Some(error);
            step.source = Some(source);
        } else {
            step.status = StepStatus::Ok;
        }
    }
}
/// A step entered and not yet finished: its token (`enter_step`), its
/// place in `steps` when recorded, and its form's place.
#[derive(romacs_snapshot::Snapshot)]
struct Entered {
    token: usize,
    recorded: Option<usize>,
    file: usize,
    ordinal: usize,
    byte: usize,
    line: usize,
}
/// One top-level form the loader read, as the load report tells it: the
/// file (`Vm::load_step_file`), the form's place and what became of it.
/// A form that signalled keeps its error and its text; a completed one
/// keeps neither, so a session's record stays small.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub struct Step {
    file: usize,
    /// 1-based, in its file.
    pub ordinal: usize,
    /// Byte offset of the form in its file.
    pub byte: usize,
    /// 1-based line of the form.
    pub line: usize,
    pub status: StepStatus,
    pub error: Option<String>,
    pub source: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub enum StepStatus {
    /// Read and entered, not yet finished.
    Entered,
    Ok,
    Error,
}
impl StepStatus {
    fn name(self) -> &'static str {
        match self { StepStatus::Entered => "entered", StepStatus::Ok => "ok", StepStatus::Error => "error" }
    }
}
#[derive(Clone, Copy)]
enum Provision {
    Bootstrap,
    Public,
}

impl Vm {
    /// The loader's record as JSON: the counters and every recorded step
    /// (`record_load_steps`), with a failed step's `error` and `source`.
    pub fn load_report(&self) -> serde_json::Value {
        let steps: Vec<serde_json::Value> = self.loader.steps.iter().map(|step| {
            let mut json = serde_json::json!({"file": self.load_step_file(step), "ordinal": step.ordinal, "byte": step.byte,
                                              "line": step.line, "status": step.status.name()});
            if let Some(error) = &step.error { json["error"] = error.clone().into(); }
            if let Some(source) = &step.source { json["source"] = source.clone().into(); }
            json
        }).collect();
        let compiled: Vec<serde_json::Value> = self.loader.compiled.iter()
            .map(|(file, artifact)| serde_json::json!({"file": self.loader.files[*file], "artifact": artifact}))
            .collect();
        serde_json::json!({"completed_files":self.loader.completed_files,"completed_forms":self.loader.completed_forms,"steps":steps,
                           "compiled":compiled})
    }
    /// Every top-level form the loader has read while recording
    /// (`record_load_steps`), in order.
    pub fn load_steps(&self) -> &[Step] {
        &self.loader.steps
    }
    /// Whether the loader records every step it enters, for a caller that
    /// reads them back (`load_steps`, `load_report`): off by default, so a
    /// session keeps no record that grows with each form it loads. Turning
    /// it off drops the record.
    pub fn record_load_steps(&mut self, on: bool) {
        self.loader.record = on;
        if !on {
            self.loader.steps = Vec::new();
            self.loader.entered.iter_mut().for_each(|e| e.recorded = None);
        }
    }
    /// Whether the loader records its steps (`record_load_steps`).
    pub fn recording_load_steps(&self) -> bool {
        self.loader.record
    }
    /// The steps entered and not yet finished, in entry order across turns, as
    /// (FILE LINE ORDINAL BYTE).
    pub(crate) fn loads_entered(&self) -> impl Iterator<Item = (&Path, usize, usize, usize)> {
        self.loader.entered.iter().map(|e| (self.loader.files[e.file].as_path(), e.line, e.ordinal, e.byte))
    }
    /// The file STEP's form is in.
    pub fn load_step_file(&self, step: &Step) -> &Path {
        &self.loader.files[step.file]
    }
    /// fns.c Fprovide up to its load hooks: record FEATURE (always noting it
    /// for the autoload queue) and SUBFEATURES.
    pub(crate) fn provide_feature(&mut self, feature: Value, subfeature: Value) -> std::result::Result<(), prim::Fault> {
        self.symbol_plist(feature).map_err(|_| prim::Fault::Wrong("symbolp", feature))?;
        if subfeature != Value::NIL && subfeature.tag() != 3 {
            return Err(prim::Fault::Wrong("listp", subfeature));
        }
        self.record_provide(feature, subfeature, Provision::Public).map_err(prim::Fault::Error)
    }

    fn record_provide(&mut self, feature: Value, subfeature: Value, origin: Provision) -> Result<()> {
        let present = self.feature_present(feature)?;
        // fns.c:3751: the queue and history record even a repeated provide.
        self.autoload_note_provide();
        if !present {
            forms::note_provide(self, feature);
            let slot = self.slot("features");
            let cell = self.alloc_cons(feature, self.var(slot));
            self.set_var(slot, cell);
            if matches!(origin, Provision::Public) { self.live_image_feature_loaded(); }
        }
        if subfeature != Value::NIL {
            let key = self.intern("subfeatures");
            self.put_symbol_property(feature, key, subfeature)?;
        }
        let provide = self.intern("provide");
        let entry = self.alloc_cons(provide, feature);
        self.attach_load_history(entry)
    }

    fn feature_present(&mut self, feature: Value) -> Result<bool> {
        if !feature.tag_is(7) && feature != Value::NIL && feature != Value::TRUE {
            return Err("symbol required".into());
        }
        let Some(&slot) = self.names.get("features") else {
            return Ok(self.specials.unmade.contains("features") && self.names.get("emacs").is_some_and(|&s| Value::reference(s + 1, 7) == feature));
        };
        self.features_member(self.var(slot), feature)
    }
    // Fmember's equal comparison and FOR_EACH_TAIL semantics. This read-only
    // helper is also used to recover a typed fault at the legacy call boundary.
    pub(super) fn feature_subfeature_matches(&self, feature: Value, query: Value)
        -> std::result::Result<bool, prim::Fault>
    {
        use prim::Fault;
        let Some(&slot) = self.names.get("subfeatures") else { return Ok(false); };
        let key = Value::reference(slot + 1, 7);
        let list = self.symbol_property(feature, key).map_err(|_| Fault::Wrong("symbolp", feature))?;
        let mut walk = crate::tails::TailWalk::new(list);
        let mut tail = list;
        while let Some((item, rest)) = self.cons_pair_if(tail) {
            if self.equal(query, item).map_err(|e| match e {
                hash::HashFault::Wrong(p, v) => Fault::Wrong(p, v),
                hash::HashFault::Error("circular-list", Some(v)) => Fault::Circular(v),
                hash::HashFault::Error(m, _) => Fault::Error(m.into()),
                _ => Fault::Error("equal failed".into()),
            })? { return Ok(true); }
            tail = rest;
            if walk.cycle(tail) { return Err(Fault::Circular(tail)); }
        }
        if tail != Value::NIL { return Err(Fault::Wrong("listp", list)); }
        Ok(false)
    }
    /// `featurep`, and the bootstrap's `#:vm2-provide`: data only, so no Lisp
    /// runs (the `provide` Lisp calls runs `after-load-alist` as a continuation,
    /// prims/provide.rs).
    pub(super) fn feature_primitive(&mut self, p: Primitive, args: &[Value]) -> Result<Value> {
        if args.is_empty() || args.len() > 2 {
            return Err("wrong primitive arity".into());
        }
        // Match GNU's CHECK_SYMBOL then CHECK_LIST before inspecting features.
        self.symbol_plist(args[0])?;
        let subfeature = args.get(1).copied().unwrap_or(Value::NIL);
        if p == Primitive::Provide && subfeature != Value::NIL && subfeature.tag() != 3 {
            return Err("provide subfeatures list required".into());
        }
        if p == Primitive::Provide {
            self.record_provide(args[0], subfeature, Provision::Bootstrap)?;
            return Ok(args[0]);
        }
        let found = self.feature_present(args[0])? && (subfeature == Value::NIL
            || self.feature_subfeature_matches(args[0], subfeature)
                .map_err(|_| "featurep subfeature fault".to_owned())?);
        Ok(if found { Value::TRUE } else { Value::NIL })
    }

    pub(super) fn loader_primitive(&mut self, p: Primitive, args: &[Value]) -> Result<Value> {
        match p {
            Primitive::MakeInterpretedClosure => self.interpreted_closure_values(p, args),
            // REENTRY(eval_primitive, clean): ARGS are not used after the evaluation
            Primitive::Eval => self.eval_primitive(args),
            // REENTRY(macroexpand_primitive, clean): ARGS are not used after the expansion
            Primitive::Macroexpand => self.macroexpand_primitive(args),
            Primitive::FormatModeLine => self.format_mode_line(args),
            _ => unreachable!(),
        }
    }
    /// `load`'s target: the file and whether a suffix was added to its name, or
    /// None when NOERROR found none.
    fn load_target(&mut self, args: &RootFrame) -> Result<Option<(PathBuf, bool)>> {
        let args = self.rooted_values(args);
        if args.is_empty() || args.len() > 5 {
            return Err("wrong primitive arity".into());
        }
        let name = self.source_string(args[0])?.to_owned();
        let noerror = args.get(1).is_some_and(|v| *v != Value::NIL);
        let nosuffix = args.get(3).is_some_and(|v| *v != Value::NIL);
        let mustsuffix = args.get(4).is_some_and(|v| *v != Value::NIL);
        let Some((path, suffixed)) = self.source_path(&name, nosuffix)? else {
            return if noerror { Ok(None) } else { Err(format!("file missing: {name}")) };
        };
        if mustsuffix && path.extension().is_none() {
            return Err("load mustsuffix requires a source suffix".into());
        }
        Ok(Some((path, suffixed)))
    }
    /// `require` up to its load: the file, rooted, and NOERROR and MUST-SUFFIX
    /// (fns.c Frequire: `load_with_autoload_queue (FILE, NOERROR, Qt, Qnil,
    /// NILP (FILENAME))`, so a failed load is undone), or None with the feature
    /// already in OUT.
    fn require_target(&mut self, args: &RootFrame, out: Out<'_>) -> Result<Option<(RootFrame, bool, bool)>> {
        let args = self.rooted_values(args);
        if args.is_empty() || args.len() > 3 {
            return Err("wrong primitive arity".into());
        }
        let requested = args[0];
        let filename = args.get(1).copied().filter(|v| *v != Value::NIL);
        if self.feature_slot(requested).is_some_and(|slot| self.turn_claims.held_by_peer(romacs_core::ClaimKey::Feature(slot))) {
            return Err("Another turn is loading this feature".into());
        }
        let feature = self.sympos_bare(requested);
        let noerror = args.get(2).is_some_and(|v| *v != Value::NIL);
        if self.symbol_plist(feature).is_ok() { self.attach_require(feature)?; }
        if self.feature_present(feature)? {
            self.set_rooted(out.0, out.1, requested);
            return Ok(None);
        }
        let file = match filename {
            Some(file) => file,
            None => self.literal(&Form::String(self.display(feature)?))?,
        };
        Ok(Some((self.root_frame(&[file]), noerror, filename.is_none())))
    }
    /// `require` after its load of PATH, the empty path when none was found.
    fn require_finished(&mut self, args: &RootFrame, out: Out<'_>, path: &Path) -> Result<()> {
        let feature = self.sympos_bare(self.rooted(args, 0));
        if path.as_os_str().is_empty() {
            self.set_rooted(out.0, out.1, Value::NIL);
            return Ok(());
        }
        if !self.feature_present(feature)? {
            return Err(format!("feature was not provided: {} by {}", self.display(feature)?, crate::host::lisp_text(path.as_os_str())));
        }
        self.set_rooted(out.0, out.1, self.rooted(args, 0));
        Ok(())
    }
    /// Enter macroexp.el internal-macroexpand-for-load's `condition-case` clause
    /// `(debug error)`, for what expands a top-level form: the debugger is
    /// considered as GNU's would, and no handler around the load sees an error
    /// the expansion signals, which `eager_expansion_failure` wraps. The mark
    /// for `Self::leave_load_expansion`.
    fn enter_load_expansion(&mut self) -> usize {
        let mark = self.mutator.signal_handlers.len();
        let choices = self.known_symbol(crate::known::Known::Error);
        self.mutator.signal_handlers.push(threaded::SignalHandler::Condition { choices, debug: true });
        mark
    }
    fn leave_load_expansion(&mut self, mark: usize) {
        self.mutator.signal_handlers.truncate(mark);
    }
    /// A `(defvar NAME)` a top-level form has just declared:
    /// `macroexpand--all-toplevel` records it in the file's `macroexp--dynvars`
    /// (macroexp.el), which macros such as `eval-and-compile` hand to `eval` as its
    /// lexical environment.
    /// The variable's slot and its new value, rooted, for the watchers' write;
    /// None when this file had declared it.
    fn declared_file_special(&mut self, name: &str) -> Result<Option<(usize, RootFrame)>> {
        if !self.mutator.file_specials.insert(name.to_owned()) {
            return Ok(None);
        }
        let symbol = self.intern(name);
        let dynvars = self.slot("macroexp--dynvars");
        let declared = self.variable_value(dynvars)?;
        let declared = self.keymap_cons(symbol, declared);
        Ok(Some((dynvars, self.root_frame(&[declared]))))
    }
    /// SYMBOL's name as interned, or None for a non-symbol.
    pub(crate) fn symbol_name_of(&self, symbol: Value) -> Option<String> {
        let slot = symbol.index_if(7).and_then(|i| i.checked_sub(1))?;
        self.symbol_names.get(slot).cloned()
    }
    /// macroexp.el internal-macroexpand-for-load: an error that expanding a
    /// top-level form signals reaches the loader's caller as (error "Eager
    /// macro-expansion failure: ERR"), ERR printed as `%S` prints it. A quit
    /// or another signal that is no error passes as it is, as does a throw
    /// to a catch outside the load.
    fn eager_expansion_failure(&mut self, error: String) -> String {
        let (condition, object) = match self.mutator.propagated_escape {
            Some(threaded::Escape::Signal(condition, data)) => {
                let cons = self.alloc_cons(condition, data);
                (condition, cons)
            }
            Some(threaded::Escape::Error { condition, object, .. }) => (condition, object),
            _ => return error,
        };
        let error_symbol = self.intern("error");
        if !self.condition_matches(condition, error_symbol) {
            return error;
        }
        let Ok(printed) = self.print_render(object, true, Value::NIL, false) else { return error };
        let message = format!("Eager macro-expansion failure: {printed}");
        let Ok(text) = self.literal(&Form::String(message.clone())) else { return error };
        let data = self.list_value(&[text]);
        self.mutator.propagated_escape = Some(threaded::Escape::Signal(error_symbol, data));
        message
    }
    /// Whether a load, or an `eval-buffer` form, is being evaluated.
    pub(super) fn source_load_active(&self) -> bool {
        !self.loader.active.paths.is_empty() || !self.loader.active.regimes.is_empty()
    }

    /// The embedder's load of PATH, read as its name says: the last form's value.
    pub(crate) fn load_file_raw(&mut self, path: &Path) -> Result<Value> {
        let out = self.root_frame(&[Value::NIL]);
        let outcome = threaded::toplevel(self, (path, &out), |mut m, gc, (path, out)| load_file(&mut m, gc, path, Origin::Embedder, (out, 0)));
        let [value] = self.release_frame(out);
        outcome.map(|()| value)
    }
    /// `loadhist_initialize` (lread.c:1031): `load` binds `current-load-list` to
    /// (FILE), so `LOADHIST_ATTACH` conses this file's definitions before its name
    /// and `macroexp-file-name` finds the file being loaded. `macroexp--dynvars`
    /// binds to its own value.
    fn load_history_values(&mut self, values: &RootFrame) -> Result<()> {
        let dynvars = self.slot("macroexp--dynvars");
        let dynvars = self.variable_value(dynvars)?;
        self.set_rooted(values, LOAD_DYNVARS, dynvars);
        let file = self.rooted(values, LOAD_FILE);
        let history = self.list_value(&[file]);
        self.set_rooted(values, LOAD_HISTORY, history);
        Ok(())
    }
    /// Enter PATH's source regime, restored by `Self::leave_regime`.
    fn enter_source_regime(&mut self, path: &Path, explicit: bool, dynamic: bool) {
        self.loader.active.paths.push(path.to_owned());
        // GNU readevalloop (src/lread.c:2183-2188) decides ONCE per load:
        // forms are eagerly macroexpanded only if `internal-macroexpand-for-
        // load' (macroexp.el) is already fbound. Otherwise each form goes
        // through eval_sub, which expands a form only when it is reached and
        // leaves closure bodies unexpanded (R215). Romacs compiles eagerly in
        // the first regime and lazily in the second.
        let expander = self.slot("internal-macroexpand-for-load");
        let lazy = matches!(self.slots[expander].function, f if f == Value::UNBOUND || f == Value::NIL);
        // GNU's readevalloop interprets a file it reads as source: its
        // `let's decide as they bind (VM2-LATE-SPECIAL1).
        let interpreting = self.gnu_interprets(path, explicit);
        self.enter_regime(lazy, interpreting, dynamic);
    }
    /// Enter a readevalloop's regime: LAZY when its forms are not expanded
    /// eagerly, INTERPRETING when GNU interprets them, DYNAMIC for dynamic
    /// binding. `Self::leave_regime` puts back what it replaces.
    fn enter_regime(&mut self, lazy: bool, interpreting: bool, dynamic: bool) {
        let saved_lazy = std::mem::replace(&mut self.mutator.lazy_regime, lazy);
        let defer = std::mem::replace(&mut self.mutator.defer_expansion_errors, lazy);
        let interpreting = std::mem::replace(&mut self.mutator.interpreting_source, interpreting);
        let dynamic = std::mem::replace(&mut self.mutator.dynamic_scope, dynamic);
        // readevalloop binds `internal-interpreter-environment' once for the
        // file, so a top-level `(defvar NAME)' reaches every LATER form of
        // this file and no other file (VM2-FILESPECIAL1 in ledger/divergences).
        self.enter_file_specials();
        // A macro can load a file while an outer compilation is suspended.
        // Child compilations must not erase its nonconstant-macro guards.
        let expansions = std::mem::take(&mut self.macro_record.expansions);
        let expanded_symbols = std::mem::take(&mut self.mutator.expanded_symbols);
        let expansion = ExpansionState { lazy: saved_lazy, defer, expansions, expanded_symbols };
        self.loader.active.regimes.push(SourceRegime { interpreting, dynamic, expansion });
    }
    /// Enter `eval_toplevel_primitive`'s regime; its FORM stays in ARGS.
    fn enter_toplevel_form(&mut self, args: &RootFrame) -> Result<()> {
        let [_, environment, eager] = self.rooted_values(args) else { return Err("wrong primitive arity".into()) };
        let (environment, eager) = (*environment, *eager);
        let declared = self.environment_specials(environment);
        self.enter_regime(eager == Value::NIL, true, environment == Value::NIL);
        self.mutator.file_specials = declared.into();
        Ok(())
    }
    /// The names a readevalloop ENVIRONMENT declares special: every symbol
    /// in it but its `t`.
    fn environment_specials(&self, environment: Value) -> NameSet<String> {
        self.list_prefix(environment).filter(|&v| v != Value::TRUE)
            .filter_map(|v| self.symbol_name_of(v)).collect()
    }
    /// Leave `enter_toplevel_form`'s regime; OUT's value becomes (VALUE .
    /// ENVIRONMENT), the names the form declared consed on a lexical one.
    fn leave_toplevel_form(&mut self, (args, out): (&RootFrame, Out<'_>)) {
        let declared = std::mem::take(&mut self.mutator.file_specials);
        self.leave_regime();
        let mut environment = self.rooted(args, 1);
        if environment != Value::NIL {
            let known = self.environment_specials(environment);
            let mut added: Vec<&String> = declared.iter().filter(|name| !known.contains(*name)).collect();
            added.sort_unstable();
            for name in added {
                let symbol = self.intern(name);
                environment = self.alloc_cons(symbol, environment);
                self.set_rooted(args, 1, environment);
            }
        }
        let value = self.rooted(out.0, out.1);
        let result = self.alloc_cons(value, environment);
        self.set_rooted(out.0, out.1, result);
    }
    /// A load's own set of `(defvar X)`s, empty; `Self::leave_file_specials` puts
    /// the outer file's back.
    fn enter_file_specials(&mut self) {
        let outer = std::mem::take(&mut self.mutator.file_specials);
        self.loader.active.file_specials.push(outer);
    }
    fn leave_file_specials(&mut self) {
        self.mutator.file_specials = self.loader.active.file_specials.pop().expect("a load's saved specials");
    }
    fn leave_regime(&mut self) {
        let saved = self.loader.active.regimes.pop().expect("a readevalloop's regime");
        self.mutator.lazy_regime = saved.expansion.lazy;
        self.mutator.defer_expansion_errors = saved.expansion.defer;
        self.mutator.interpreting_source = saved.interpreting;
        self.mutator.dynamic_scope = saved.dynamic;
        self.leave_file_specials();
        self.macro_record.expansions = saved.expansion.expansions;
        self.mutator.expanded_symbols = saved.expansion.expanded_symbols;
    }
}
/// Where a value goes: a root frame's slot.
pub(crate) type Out<'f> = (&'f RootFrame, usize);
/// A request's value stored at OUT, or its failure.
fn stored(vm: &mut Vm, out: Out<'_>, value: Result<Value>) -> Result<()> {
    value.map(|value| vm.set_rooted(out.0, out.1, value))
}
// A load's values (`OpenFile::enter`), each bound from its slot.
const LOAD_NIL: usize = 0;
const LOAD_T: usize = 1;
const LOAD_FILE: usize = 2;
const LOAD_SHORTHANDS: usize = 3;
const LOAD_DYNVARS: usize = 4;
const LOAD_HISTORY: usize = 5;

/// Whether `load_primitive` runs P.
pub(crate) fn loads(p: Primitive) -> bool {
    matches!(p, Primitive::Load | Primitive::Require | Primitive::AutoloadDoLoad | Primitive::EvalToplevel)
}
/// `load`, `require`, `autoload-do-load` or `romacs--eval-toplevel` on ARGS, rooted; the value goes to OUT,
/// which holds nil.
/// A load's orchestration from here down holds the permission and no Value
/// (`crate::brand`): each request's value goes straight to a leaf.
pub(crate) fn load_primitive<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, p: Primitive, args: &RootFrame, out: Out<'_>) -> Result<()> {
    match p {
        Primitive::Load => load(m, gc, args, out),
        Primitive::Require => require(m, gc, args, out),
        Primitive::AutoloadDoLoad => autoload_do_load_primitive(m, gc, args, out),
        Primitive::EvalToplevel => eval_toplevel_primitive(m, gc, args, out),
        _ => unreachable!("a primitive that loads"),
    }
}
fn load<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, args: &RootFrame, out: Out<'_>) -> Result<()> {
    let Some((path, suffixed)) = m.leaf(args, Vm::load_target)? else { return Ok(()) };
    load_discarding(m, gc, &path, suffixed)?;
    m.leaf(out, |vm, out| vm.set_rooted(out.0, out.1, Value::TRUE));
    Ok(())
}
fn require<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, args: &RootFrame, out: Out<'_>) -> Result<()> {
    let Some((file, noerror, must_suffix)) = m.leaf((args, out), |vm, (args, out)| vm.require_target(args, out))? else { return Ok(()) };
    let path = crate::autoload::queued_load(m, gc, (&file, 0), noerror, must_suffix);
    m.leaf(file, Vm::drop_frame);
    let path = path?;
    m.leaf((args, out, path.as_path()), |vm, (args, out, path)| vm.require_finished(args, out, path))
}
fn autoload_do_load_primitive<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, args: &RootFrame, out: Out<'_>) -> Result<()> {
    let frame = m.leaf(args, |vm, args| vm.autoload_frame(args, vm.rooted_values(args).len()))?;
    let outcome = crate::autoload::do_load(m, gc, &frame);
    m.leaf((frame, outcome, out), |vm, (frame, outcome, out)| {
        let value = vm.autoload_result(frame, outcome);
        stored(vm, out, value)
    })
}
/// `(romacs--eval-toplevel FORM ENVIRONMENT EAGER)`, one form of prelude.el's
/// `romacs--readevalloop` (`eval-buffer`, `eval-region`): lread.c
/// `readevalloop_eager_expand_eval`, run as a source load runs a top-level form
/// (`eval_toplevel`), so both loops expand and compile alike. The regime is
/// the loop's: eager when EAGER, interpreted, dynamic binding when
/// ENVIRONMENT is nil, else lexical with ENVIRONMENT (t) and, consed on
/// it, each NAME a `(defvar NAME)` among the forms before declared. OUT gets (VALUE . ENVIRONMENT),
/// this form's new names consed on.
fn eval_toplevel_primitive<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, args: &RootFrame, out: Out<'_>) -> Result<()> {
    m.leaf(args, Vm::enter_toplevel_form)?;
    // FORM is the loop's datum, which macroexp.el's expansion would have
    // handed on: it converts as an expansion does.
    let evaluated = eval_toplevel(m, gc, (args, 0), false, out);
    m.leaf((args, out), Vm::leave_toplevel_form);
    evaluated
}
/// A load of PATH for its effects, `suffixed` when its name was found by adding
/// `.el`: the load is compiled when the file has a compiled form (`compiled_lisp`),
/// else the `.el` was named.
pub(crate) fn load_discarding<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, path: &Path, suffixed: bool) -> Result<()> {
    let out = m.leaf((), |vm, ()| vm.root_frame(&[Value::NIL]));
    let result = load_file(m, gc, path, Origin::lisp(suffixed), (&out, 0));
    m.leaf(out, Vm::drop_frame);
    result
}
/// Load PATH, the last form's value going to OUT. The load, its after-load forms included, is a
/// detached scope of the macro record: what it expands is no part of a
/// compile that triggered it.
fn load_file<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, path: &Path, origin: Origin, out: Out<'_>) -> Result<()> {
    let forms::Admission::Ready((file, input)) = OpenFile::enter(m, gc.by_ref(), path, origin)? else {
        return Err("Another turn is loading this file".into());
    };
    let result = forms::run(m, gc.by_ref(), &file.path, input, file.history, out);
    let result = file.finish_forms(m, gc.by_ref(), result).and_then(|()| after_load(m, gc.by_ref(), &file.named));
    file.leave(m, gc, result)
}

/// A form's entry has a single owner, as `eval`'s does: its code goes as it
/// returns. The definitions and closures it made stay while reachable; only those
/// count toward a code collection.
fn run_form<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, entry: usize, out: Out<'_>) -> Result<()> {
    m.leaf((), |vm, ()| vm.mutator.propagate_next |= vm.loader.active.propagate != 0);
    crate::threaded::run_function(m, gc, entry, (entry, out), |vm, (entry, out), outcome| {
        vm.release_request_entry(entry);
        stored(vm, out, outcome)
    })
}

/// lread.c:1538: the eval-after-load forms for the file NAMED.
fn after_load<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, named: &str) -> Result<()> {
    let Some(call) = m.leaf(named, after_load_form)? else { return Ok(()) };
    let evaluated = eval_toplevel(m, gc, (&call, 0), false, (&call, 1));
    m.leaf(call, Vm::drop_frame);
    evaluated
}
fn after_load_form(vm: &mut Vm, named: &str) -> Result<Option<RootFrame>> {
    let slot = vm.slot("do-after-load-evaluation");
    if matches!(vm.slots[slot].function, Value::UNBOUND | Value::NIL) { return Ok(None); }
    let head = vm.known_symbol(Known::DoAfterLoadEvaluation);
    let name = vm.literal(&Form::String(named.to_owned()))?;
    let tail = vm.alloc_cons(name, Value::NIL);
    let call = vm.alloc_cons(head, tail);
    Ok(Some(vm.root_frame(&[call, Value::NIL])))
}

/// `load-with-code-conversion`'s `read-symbol-shorthands` for SOURCE (mule.el),
/// stored at OUT: what `hack-read-symbol-shorthands-function` finds with the
/// file's text in a temporary buffer, nil while that function is unset. A file
/// that never names the variable has none, so it is not copied into a buffer.
fn file_shorthands<'b>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, source: &[u8], out: Out<'_>) -> Result<()> {
    let frame = m.leaf(source, |vm, source| {
        let slot = vm.slot("hack-read-symbol-shorthands-function");
        let function = vm.variable_value(slot).unwrap_or(Value::NIL);
        if matches!(function, Value::NIL | Value::UNBOUND) || !source.windows(22).any(|w| w == b"read-symbol-shorthands") {
            return None;
        }
        let text = vm.make_lisp_string(source.to_vec(), true);
        Some(vm.root_frame(&[Value::NIL, text, Value::NIL]))
    });
    let Some(frame) = frame else { return Ok(()) };
    let found = shorthands_in_text(m, gc, &frame, out);
    m.leaf(frame, Vm::drop_frame);
    found
}
/// FRAME holds a slot for the reader, the text, and a slot for the function.
fn shorthands_in_text<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, frame: &RootFrame, out: Out<'_>) -> Result<()> {
    crate::threaded::eval_text(m, gc.by_ref(), "(lambda (source function) (let ((buffer (get-buffer-create (generate-new-buffer-name \" *load-shorthands*\") t))) (unwind-protect (save-current-buffer (set-buffer buffer) (insert source) (funcall function)) (kill-buffer buffer))))",
        (frame, 0), stored)?;
    m.leaf(frame, |vm, frame| {
        let slot = vm.slot("hack-read-symbol-shorthands-function");
        vm.variable_value(slot).map(|function| vm.set_rooted(frame, 2, function))
    })?;
    crate::threaded::call_frame(m, gc, frame, out, stored)
}
/// Bind each (NAME, its value in VALUES) in order as `let` does. A watcher's
/// signal leaves the bindings made so far for the caller to unwind.
fn bind_named<'b>(m: &mut Mx<'_, 'b, Vm>, mut gc: Gc<'_, 'b>, values: &RootFrame, bindings: &[(&str, usize)]) -> Result<()> {
    for &(name, value) in bindings {
        let slot = m.leaf(name, Vm::slot);
        crate::threaded::bind_from(m, gc.by_ref(), slot, values, value)?;
    }
    Ok(())
}
/// Leave a region that finished with RESULT, popping its bindings down to MARK:
/// unbind on normal completion, unwind under an escape.
pub(crate) fn leave_bindings<'b, T>(m: &mut Mx<'_, 'b, Vm>, gc: Gc<'_, 'b>, mark: usize, result: Result<T>) -> Result<T> {
    match result {
        Ok(value) => crate::threaded::unbind_to(m, gc, mark).map(|()| value),
        Err(error) => {
            crate::threaded::unwind_to(m, gc, mark);
            Err(error)
        }
    }
}
