//! World builds, the VM's side (DESIGN-M1 §5, §6): the recipe runs with
//! `host::Mode::Build`, and the VM marks where it is in the build and keeps
//! the P tracking.
//!
//! The tracking keeps the builder from computing anything from the values that
//! restore rebuilds (§6.2): the environment lists, `default-directory`, the
//! variables on the delayed list once startup has set them, and the random
//! state. Outside startup, a read or write of a tracked binding is noted as
//! not captured, naming the root and the site: what made it runs live. A `let` is exempt: it moves the
//! tracked value aside and back unread, and a binding it makes after the tracking
//! is the `let`'s own; the value it saved is still the root's (F2). So is
//! `boundp` of a bound root: that it is bound is no per-process fact.
//!
//! Root 6 keeps the startup re-run reading what the first run read (F1):
//! while startup runs, every variable it reads, every property it reads and
//! every function cell it calls through is recorded as an input, and after
//! it a write to an input is not captured, whatever value it stores. Reads
//! pass.
//! An in-place mutation has no write site, so the content of each input is
//! digested as startup ends and compared at the end of the recipe.
//!
//! A tracked variable's redirect becomes `Forwarded(Fwd::Tracked(slot))`, so
//! every access already takes the forwarded paths, whose `Tracking` arms check
//! the tracking and act through the redirect the tracking keeps. While startup
//! runs every variable is wrapped so, to observe its reads. No path of an
//! untracked variable changes. Calls are observed through the backtrace's
//! token counter (`Backtrace::observe`).
pub mod arena;
pub mod image;
#[cfg(unix)] pub mod store;
pub mod save;
pub mod safe;

mod content;
use crate::forwarded::Fwd;
use crate::{Value, VariableRedirect, Vm, host};
use serde_json::json;
type Digest = Result<String, &'static str>;

/// A tracked value's root (§6.2). `Observed` is no root: a variable startup
/// may read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Root {
    Observed = 0,
    Environment = 1,
    Directory = 2,
    Delayed = 3,
    Reseed = 4,
    Random = 5,
    Input = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    Write,
    /// Of the value a `let` saved.
    SavedRead,
    SavedWrite,
}

/// What startup read (root 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Input {
    Variable(usize),
    /// A symbol's property, by its key symbol's slot.
    Property(usize, usize),
    /// A symbol's whole plist, as `symbol-plist` reads it.
    Plist(usize),
    Function(usize),
}

/// The P tracking of a build.
#[derive(Default)]
pub(crate) struct Tracking {
    cells: rustc_hash::FxHashMap<usize, Cell>,
    random: bool,
    /// The roots not interned when the build began, tracked as they are.
    pending: Vec<(&'static str, Root)>,
    /// The delayed list as startup began. A later run can reuse it.
    delayed: Vec<usize>,
    /// Startup is running: variables are wrapped and reads are inputs.
    observing: bool,
    /// The inputs in first-read order, each once.
    inputs: Vec<Input>,
    seen: rustc_hash::FxHashSet<Input>,
    /// Each input with its digest, or the kind that prevented a digest.
    checks: Vec<(Input, Digest)>,
    /// Defaults to read at startup boundaries, in first-write order. A
    /// forwarded read can materialize lazy defaults or intern symbols.
    written: Vec<usize>,
}

/// A tracked variable: its root, the redirect the tracking keeps, and the
/// dynamic entries that bound it when it was tracked and are still bound. A
/// `let` of any other entry is newer than the tracking.
struct Cell {
    root: Root,
    redirect: Option<VariableRedirect>,
    older: Vec<usize>,
}

impl Input {
    fn json(self, names: &[String]) -> serde_json::Value {
        let name = |slot: usize| &names[slot];
        match self {
            Input::Variable(slot) => json!({"input": "variable", "symbol": name(slot)}),
            Input::Property(slot, key) => json!({"input": "property", "symbol": name(slot), "property": name(key)}),
            Input::Plist(slot) => json!({"input": "plist", "symbol": name(slot)}),
            Input::Function(slot) => json!({"input": "function", "symbol": name(slot)}),
        }
    }

    fn record(self, names: &[String], digest: &Digest) {
        let mut item = self.json(names);
        match digest {
            Ok(digest) => {
                item["digest"] = json!(digest);
                host::record("input", item);
            }
            Err(kind) => {
                item["object"] = json!(kind);
                host::note_uncaptured("undigestable", item);
            }
        }
    }
}

impl Tracking {
    fn observe_variable(&mut self, slot: usize, name: &str, read: bool) {
        if read {
            self.observe(Input::Variable(slot));
        } else if name != "last-coding-system-used" && !self.written.contains(&slot) {
            // The coding primitives report their own operation on every call.
            self.written.push(slot);
        }
    }

    fn observe(&mut self, input: Input) -> bool {
        if !self.seen.insert(input) { return false; }
        self.inputs.push(input);
        true
    }

    /// Follow a called symbol through its function aliases. Already seen
    /// symbols also stop a cycle.
    fn observe_function(&mut self, mut slot: usize, slots: &[crate::Slot]) {
        for _ in 0..slots.len() {
            if !self.observe(Input::Function(slot)) { return; }
            let Some(next) = slots[slot].function.index_if(7).and_then(|i| i.checked_sub(1)) else { return };
            slot = next;
        }
    }

    /// A read during startup becomes an input. Afterwards a whole-plist
    /// write overlaps any property read, and conversely.
    fn access_property(&mut self, slot: usize, key: Option<usize>, access: Access) -> bool {
        if self.observing {
            if access == Access::Read {
                self.observe(key.map_or(Input::Plist(slot), |key| Input::Property(slot, key)));
            }
            return false;
        }
        access == Access::Write && (self.seen.contains(&Input::Plist(slot)) || match key {
            Some(key) => self.seen.contains(&Input::Property(slot, key)),
            None => self.seen.iter().any(|&input| matches!(input, Input::Property(s, _) if s == slot)),
        })
    }

    fn release(&mut self, redirects: &mut [Option<VariableRedirect>], remove: impl Fn(Root) -> bool) {
        self.cells.retain(|&slot, cell| {
            if !remove(cell.root) { return true; }
            redirects[slot] = cell.redirect;
            false
        });
    }

    fn variable_root(&mut self, name: &str) -> Option<Root> {
        if let Some(at) = self.pending.iter().position(|(pending, _)| *pending == name) {
            Some(self.pending.swap_remove(at).1)
        } else {
            self.observing.then_some(Root::Observed)
        }
    }
}

impl Vm {
    /// The VM is made: the recipe starts, and per-process host facts may no
    /// longer be read outside startup. In build mode the environment lists,
    /// `shell-file-name` (each process's SHELL), `default-directory` and the
    /// random state are tracked. A no-op outside build mode.
    pub fn world_begin(&mut self) {
        if host::mode() == host::Mode::Build {
            self.tracking = Some(Box::default());
            // HOST(slot:initial-environment, slot:process-environment): tracks the environment
            // lists by name; reads no slot
            let roots = [("process-environment", Root::Environment), ("initial-environment", Root::Environment),
                         // HOST(slot:exec-path): tracks the environment lists by name; reads no
                         // slot
                         ("exec-path", Root::Environment), ("shell-file-name", Root::Environment),
                         ("default-directory", Root::Directory)];
            for (name, root) in roots {
                // A build interns nothing a source boot does not, or symbols
                // would number differently: a root not interned yet is
                // tracked as it is (`observe_new_variable`).
                match self.names.get(name) {
                    Some(&slot) => self.track_variable(slot, root),
                    None => self.tracking_mut().pending.push((name, root)),
                }
            }
            self.tracking_mut().random = true;
        }
        host::begin_recipe();
    }

    /// Lift the tracking once the build has checked it (§5 step 4): every
    /// tracked variable gets back the redirect the tracking kept, so no build
    /// redirect is ever captured.
    pub fn world_lift(&mut self) {
        let Some(tracking) = self.tracking.take() else { return };
        for (slot, cell) in tracking.cells {
            self.variable_redirects[slot] = cell.redirect;
        }
    }

    /// Drop the values restore rebuilds before the capture collection
    /// (§5 step 5): the environment lists, with the strings they share, and
    /// the lowered code, whose handlers are addresses in this executable;
    /// each function is lowered again at its first call.
    pub fn world_normalize(&mut self) {
        self.mutator_rest.execution = crate::threaded::Program::default();
        self.mutator_rest.spare_programs.clear();
        // Compiled patterns' SIMD searchers hold function pointers; each is
        // compiled again at its first search.
        self.mutator_rest.regexp_cache = crate::regexp::PatternCache::default();
        self.file_name_patterns = crate::regexp::FileNamePatterns::default();
        // Compiled queries are plain Rust data (`query::Program`), but the
        // memo is keyed by each grammar's `TSLanguage` address, which moves
        // with each process; each is compiled again at first use.
        self.treesit_queries = crate::treesit::query_memo::Memo::default();
        self.flat_tables.forget();
        self.string_pool.clear();
        self.lambda_lists.clear();
        self.lambda_list_writes.clear();
        // An escape deferred in the builder is that session's own.
        self.drop_deferred_escapes();
        self.pane_headers = crate::display::HeaderParts::default();
        self.ui.idle_since = None;
        // HOST(slot:exec-path, slot:initial-environment, slot:process-environment): clears the
        // environment lists before a world capture; restore rebuilds them
        for name in ["process-environment", "initial-environment", "exec-path"] {
            let slot = self.slot(name);
            self.set_var(slot, Value::NIL);
        }
        self.environment_snapshot = None;
        self.isolates.forget_claim();
    }

    /// A top-level form of a loaded file ends: a re-seed form's variable is
    /// tracked from here (root 4); the build host's form leaves `system-name`
    /// to be read again.
    pub(crate) fn world_form_done(&mut self) {
        if self.tracking.is_none() {
            return;
        }
        if let Some(name) = host::reseed_output() {
            let slot = self.slot(name);
            self.track_variable(slot, Root::Reseed);
        }
        // The build host is baked, unrecorded, into `emacs-build-system'
        // only: `system-name' does not keep it, so a later reader in the
        // build asks the host, and its read is keyed.
        if host::at_baked_host() {
            self.forget_system_name();
        }
    }

    /// `romacs--startup-phase`: the startup function's run begins (ON) or
    /// ends. While it runs, its reads are observed. At its end the variables
    /// then on the delayed list are tracked, and writes to its inputs are not captured.
    /// A no-op outside build mode.
    pub(crate) fn startup_phase(&mut self, on: bool) {
        if host::mode() != host::Mode::Build || !host::switch_startup(on) {
            return;
        }
        if on {
            // A later run supersedes the earlier: it computes the delayed
            // variables again and reads its own inputs, and restore takes
            // only it (`romacs-startup-function').
            if host::startups() > 1 {
                self.supersede_startup();
            }
            let slot = self.slot("custom-delayed-init-variables");
            let mut tail = self.variable_value(slot).unwrap_or(Value::NIL);
            let mut delayed = Vec::new();
            while let Ok((symbol, rest)) = self.cons_pair(tail) {
                if let Some(slot) = symbol.index_if(7).and_then(|i| i.checked_sub(1)) {
                    delayed.push(self.indirect_variable(slot));
                }
                tail = rest;
            }
            // Once the first run ends the list is t: a later run computes
            // the first run's variables.
            let tracking = self.tracking_mut();
            if !delayed.is_empty() {
                tracking.delayed = delayed;
            }
            tracking.observing = true;
            for slot in 0..self.variable_redirects.len() {
                if self.variable_redirects[slot].is_some() {
                    self.track_variable(slot, Root::Observed);
                }
            }
            self.mutator.backtrace.observe();
            self.sync_call_flags();
        } else {
            self.end_startup();
        }
    }

    /// A later startup run begins: the earlier run's delayed variables and
    /// inputs leave the tracking, which the later run tracks again as it ends.
    fn supersede_startup(&mut self) {
        let tracking = self.tracking_mut();
        tracking.inputs.clear();
        tracking.seen.clear();
        tracking.checks.clear();
        let written = std::mem::take(&mut tracking.written);
        self.read_startup_defaults(&written);
        let tracking = self.tracking.as_mut().expect("a build's tracking");
        tracking.release(&mut self.variable_redirects, |root| matches!(root, Root::Delayed | Root::Input));
    }

    fn read_startup_defaults(&mut self, written: &[usize]) {
        for &slot in written {
            let _ = self.untracked(slot, |vm| vm.default_value(slot));
        }
    }

    fn end_startup(&mut self) {
        let calls = self.mutator.backtrace.observed();
        self.sync_call_flags();
        let tracking = self.tracking.as_mut().expect("a build's tracking");
        tracking.observing = false;
        tracking.release(&mut self.variable_redirects, |root| root == Root::Observed);
        for slot in calls {
            tracking.observe_function(slot, &self.slots);
        }
        let delayed = std::mem::take(&mut tracking.delayed);
        let names: Vec<&str> = delayed.iter().map(|&slot| self.symbol_names[slot].as_str()).collect();
        host::record("delayed", json!({"symbols": names}));
        for &slot in &delayed {
            self.track_variable(slot, Root::Delayed);
        }
        self.tracking_mut().delayed = delayed;
        let inputs = std::mem::take(&mut self.tracking_mut().inputs);
        for &input in &inputs {
            if let Input::Variable(slot) = input {
                self.track_variable(slot, Root::Input);
            }
        }
        // Reading a forwarded default can itself record a host query.
        // Leave those queries before the first input in the build trace.
        let checks: Vec<_> = inputs.into_iter().map(|input| (input, self.input_digest(input))).collect();
        for (input, digest) in &checks {
            input.record(&self.symbol_names, digest);
        }
        self.tracking_mut().checks = checks;
        let written = std::mem::take(&mut self.tracking_mut().written);
        self.read_startup_defaults(&written);
        self.tracking_mut().written = written;
    }

    fn tracking_mut(&mut self) -> &mut Tracking {
        self.tracking.as_mut().expect("a build's tracking")
    }

    /// Put the variable at SLOT behind the tracking as ROOT; a tracked one keeps
    /// its root. A buffer-local variable cannot be tracked, which is noted
    /// as not captured; one is not observed.
    pub(crate) fn track_variable(&mut self, slot: usize, root: Root) {
        self.forwarding(slot);
        let redirect = self.variable_redirects.get(slot).copied().flatten();
        match (redirect, u32::try_from(slot)) {
            (Some(VariableRedirect::Forwarded(Fwd::Tracked(_))), _) => {}
            (Some(VariableRedirect::Plain | VariableRedirect::PlainWritable | VariableRedirect::Forwarded(_)), Ok(index)) => {
                // HOST(dynamic:saved): reads the bound variable, not the saved value
                let older = (0..self.mutator.dynamic.len()).filter(|&at| self.mutator.dynamic[at].0 == slot).collect();
                self.tracking_mut().cells.insert(slot, Cell { root, redirect, older });
                self.variable_redirects[slot] = Some(VariableRedirect::Forwarded(Fwd::Tracked(index)));
            }
            (_, Ok(_)) if root == Root::Observed => {}
            _ => host::note_uncaptured("untrackable", json!({"root": root as u8, "symbol": self.symbol_names[slot]})),
        }
    }

    /// While startup runs, a variable whose redirect is first resolved is
    /// observed too.
    pub(crate) fn observe_new_variable(&mut self, slot: usize) {
        if let Some(tracking) = &mut self.tracking && let Some(root) = tracking.variable_root(&self.symbol_names[slot]) {
            self.track_variable(slot, root);
        }
    }
}

fn access_name(access: Access) -> &'static str {
    match access {
        Access::Read => "read",
        Access::Write => "write",
        Access::SavedRead | Access::SavedWrite => "saved",
    }
}

impl Vm {
    /// Reclassify the plain write path after a watcher change, including the
    /// redirect a world build will put back when tracking ends.
    pub(super) fn refresh_plain_write_redirect(&mut self, slot: usize) {
        use VariableRedirect::{Plain, PlainWritable};
        let redirect = self.plain_write_redirect(slot);
        if let Some(live @ Some(Plain | PlainWritable)) = self.variable_redirects.get_mut(slot) {
            *live = Some(redirect);
        }
        if let Some(cell) = self.tracking.as_mut().and_then(|tracking| tracking.cells.get_mut(&slot))
            && matches!(cell.redirect, Some(Plain | PlainWritable))
        {
            cell.redirect = Some(redirect);
        }
    }

    fn tracked_cell(&self, slot: usize) -> Option<&Cell> {
        self.tracking.as_ref()?.cells.get(&slot)
    }

    /// SLOT's own redirect: the one the tracking keeps while it is tracked, else
    /// the one it has. The localness inspections ask this, so a tracked
    /// buffer-local variable (a tainted `defvar-local`) stays buffer-local
    /// to them.
    pub(crate) fn kept_redirect(&self, slot: usize) -> Option<VariableRedirect> {
        match self.tracked_cell(slot) {
            Some(cell) => cell.redirect,
            None => self.variable_redirects.get(slot).copied().flatten(),
        }
    }

    /// The forwarding the tracking keeps for SLOT, for the kind queries.
    pub(crate) fn tracked_forwarding(&self, slot: usize) -> Option<Fwd> {
        match self.tracked_cell(slot)?.redirect {
            Some(VariableRedirect::Forwarded(fwd)) => Some(fwd),
            _ => None,
        }
    }

    /// F on the variable at SLOT as its own redirect has it, unchecked. The
    /// redirect F leaves is the one the tracking keeps; one F made buffer-local
    /// (`make-local-variable`, already noted) leaves the tracking. Any other
    /// variable is F's as it is.
    pub(crate) fn untracked<T>(&mut self, slot: usize, f: impl FnOnce(&mut Vm) -> T) -> T {
        let Some(own) = self.tracked_cell(slot).map(|cell| cell.redirect) else {
            return f(self);
        };
        let tracked = std::mem::replace(&mut self.variable_redirects[slot], own);
        let result = f(self);
        let before = own;
        let own = self.variable_redirects[slot];
        // Made buffer-local by F: leaves the tracking. One tracked while
        // buffer-local already (a tainted `defvar-local`) stays.
        if own != before && matches!(own, Some(VariableRedirect::Localized | VariableRedirect::LocalizedForwarded(_))) {
            self.tracking_mut().cells.remove(&slot);
        } else {
            self.variable_redirects[slot] = tracked;
            if let Some(cell) = self.tracking.as_mut().and_then(|tracking| tracking.cells.get_mut(&slot)) {
                cell.redirect = own;
            }
        }
        result
    }

    /// Whether `boundp` of SLOT answers t without a read: its value is
    /// tracked, as the process's, but that it is bound is not. An unbound
    /// root is read through the tracking, and a read startup observes stays
    /// its input.
    pub(crate) fn tracked_and_bound(&mut self, slot: usize) -> bool {
        self.tracked_cell(slot).is_some_and(|cell| cell.root != Root::Observed)
            && self.untracked(slot, |vm| vm.variable_value(slot)).is_ok_and(|value| value != Value::UNBOUND)
    }

    /// An ACCESS to the tracked variable at SLOT, then F through its own
    /// redirect.
    pub(crate) fn tracked<T>(&mut self, slot: usize, access: Access, f: impl FnOnce(&mut Vm) -> T) -> T {
        let buffer = self.buffer_cell();
        self.tracked_access(slot, access, buffer);
        self.untracked(slot, f)
    }

    /// Note ACCESS to the tracked variable at SLOT in BUFFER as not captured, unless
    /// startup is running or a `let` newer than the tracking holds the binding
    /// (`default-directory`'s in BUFFER). A saved value is always the root's.
    /// An input notes writes only. While startup runs, a read of an
    /// observed variable makes it an input.
    pub(crate) fn tracked_access(&mut self, slot: usize, access: Access, buffer: Value) {
        let Some(cell) = self.tracked_cell(slot) else { return };
        let read = matches!(access, Access::Read | Access::SavedRead);
        if host::in_startup() {
            if cell.root == Root::Observed {
                let tracking = self.tracking.as_mut().expect("a build's tracking");
                tracking.observe_variable(slot, &self.symbol_names[slot], read);
            }
            return;
        }
        if (cell.root == Root::Input && read) || host::reseed_reads(&self.symbol_names[slot]) {
            return;
        }
        let per_buffer = matches!(cell.redirect, Some(VariableRedirect::Forwarded(Fwd::Buffer(_))));
        let saved = matches!(access, Access::SavedRead | Access::SavedWrite);
        // HOST(dynamic:saved): reads the bound variable, owner or flag, not the saved value
        let shadowed = !saved && self.mutator.dynamic.iter().enumerate().any(|(at, &(bound, _, owner, kind))|
            bound == slot && !cell.older.contains(&at) && (!per_buffer || kind == crate::Let::Default || owner == buffer)
                && self.binding_here(slot, owner));
        if !shadowed {
            let mut frames = self.backtrace_functions().take(8).map(|f| self.symbol_name_of(f));
            let within = frames.next().flatten();
            let calls: Vec<_> = within.iter().cloned().chain(frames.flatten()).collect();
            host::note_uncaptured("per-process", json!({"root": cell.root as u8, "access": access_name(access),
                                         "symbol": self.symbol_names[slot], "in": within, "calls": calls}));
        }
    }

    /// ACCESS to the value a `let` saved in dynamic entry AT, by
    /// `default-toplevel-value` and its kin. The oldest entry newer than the
    /// tracking saved the root's value.
    pub(crate) fn tracked_saved(&mut self, slot: usize, at: usize, access: Access) {
        if self.tracked_cell(slot).is_some_and(|cell| !cell.older.contains(&at)) {
            self.tracked_access(slot, access, Value::NIL);
        }
    }

    /// The tracked variable at SLOT lost its innermost binding, the dynamic
    /// entry past the stack's end.
    pub(crate) fn tracked_unbound(&mut self, slot: usize) {
        let at = self.mutator.dynamic.len();
        if let Some(cell) = self.tracking.as_mut().and_then(|tracking| tracking.cells.get_mut(&slot)) {
            cell.older.retain(|&older| older != at);
        }
    }

    /// A `let` of the tracked variable at SLOT is made or ends: its watchers
    /// would be handed the root's value, so outside startup a build does not
    /// capture a watched root. An input's value may be read.
    pub(crate) fn tracked_watched(&mut self, slot: usize) {
        if self.variable_trapped(slot) && !host::in_startup()
            && let Some(cell) = self.tracked_cell(slot)
            && !matches!(cell.root, Root::Observed | Root::Input)
        {
            host::note_uncaptured("per-process", json!({"root": cell.root as u8, "access": "watched",
                                         "symbol": self.symbol_names[slot]}));
        }
    }

    /// A backtrace's read of the binding of SLOT in dynamic entry AT,
    /// OWNER's, whether it is current or a newer `let` saved it. A binding
    /// older than the tracking holds the root's value.
    pub(crate) fn tracked_binding(&mut self, slot: usize, at: usize, owner: Value) {
        if self.tracked_cell(slot).is_some_and(|cell| cell.older.contains(&at)) {
            self.tracked_access(slot, Access::SavedRead, owner);
        }
    }

    /// While startup runs, `get` of SYMBOL's property KEY (None: its whole
    /// plist) is an input. After it, a write of one is not captured.
    pub(crate) fn tracked_property(&mut self, symbol: Value, key: Option<Value>, access: Access, _stored: Option<Value>) {
        let Some(tracking) = &mut self.tracking else { return };
        let Some(slot) = symbol.index_if(7).and_then(|i| i.checked_sub(1)) else { return };
        let key = key.and_then(|k| k.index_if(7)).map(|i| i - 1);
        if tracking.access_property(slot, key, access) {
            let property = key.map(|key| &self.symbol_names[key]);
            host::note_uncaptured("per-process", json!({"root": Root::Input as u8, "access": "write", "symbol": self.symbol_names[slot], "property": property}));
        }
    }

    /// A write of SLOT's function cell: an input's is not captured.
    pub(crate) fn tracked_function(&mut self, slot: usize) {
        if self.tracking.as_ref().is_some_and(|tracking| !tracking.observing && tracking.seen.contains(&Input::Function(slot))) {
            host::note_uncaptured("per-process", json!({"root": Root::Input as u8, "access": "write", "symbol": self.symbol_names[slot], "function": true}));
        }
    }

    /// The content check that canonicalize will make: each input whose
    /// content changed since startup ended is noted as not captured, naming it. A mutation in
    /// place (`setcar`, `puthash`) has no write site; this finds it.
    pub fn world_check_inputs(&mut self) {
        let Some(tracking) = &mut self.tracking else { return };
        let checks = std::mem::take(&mut tracking.checks);
        for (input, digest) in &checks {
            let Ok(digest) = digest else { continue };
            if self.input_digest(*input).as_ref() != Ok(digest) {
                let mut item = input.json(&self.symbol_names);
                item["access"] = json!("changed");
                item["root"] = json!(Root::Input as u8);
                host::note_uncaptured("per-process", item);
            }
        }
        self.tracking_mut().checks = checks;
    }

    fn input_digest(&mut self, input: Input) -> Digest {
        let value = match input {
            Input::Variable(slot) => self.untracked(slot, |vm| vm.default_value(slot)).unwrap_or(Value::UNBOUND),
            Input::Property(slot, key) => self.plist_lookup(self.slots[slot].plist, Value::reference(key + 1, 7)),
            Input::Plist(slot) => self.slots[slot].plist,
            Input::Function(slot) => self.slots[slot].function,
        };
        self.content_digest(value)
    }

    /// A use of the random state (root 5).
    pub(crate) fn track_random(&self) {
        if self.random_tracked() {
            host::note_uncaptured("per-process", json!({"root": Root::Random as u8, "access": "read", "symbol": "random state"}));
        }
    }

    /// Whether a use of the random state now is not captured (root 5).
    pub(crate) fn random_tracked(&self) -> bool {
        self.tracking.as_ref().is_some_and(|tracking| tracking.random) && !host::in_startup()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_observes_each_alias_once_even_in_cycles() {
        for len in 1..16 {
            let mut slots: Vec<_> = (0..len).map(|_| crate::Slot::new()).collect();
            for (i, slot) in slots.iter_mut().enumerate() {
                slot.function = Value::reference((i + 1) % len + 1, 7);
            }
            let mut tracking = Tracking::default();
            for i in 0..len {
                tracking.observe_function(i, &slots);
            }
            assert_eq!(tracking.inputs, (0..len).map(Input::Function).collect::<Vec<_>>());
        }
    }

    #[test]
    fn startup_property_reads_cover_only_overlapping_writes() {
        let keys = [None, Some(1), Some(2)];
        for read in keys {
            let mut tracking = Tracking { observing: true, ..Tracking::default() };
            assert!(!tracking.access_property(3, read, Access::Read));
            assert!(!tracking.access_property(3, read, Access::Write));
            tracking.observing = false;
            for write in keys {
                let overlaps = read.is_none() || write.is_none() || read == write;
                assert_eq!(tracking.access_property(3, write, Access::Write), overlaps);
                assert!(!tracking.access_property(4, write, Access::Write));
                assert!(!tracking.access_property(3, write, Access::Read));
            }
        }
    }
}
