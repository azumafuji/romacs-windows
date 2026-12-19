//! VM construction, built-in primitive registration, and startup special declarations.
use crate::{
    CALL_OBSERVING, CALL_PROFILER, HashSet, PRIMITIVES,
    Primitive, Result, Value, Vm, buffer_order, cell_pairs,
    change_hold, char_table, charset, command_loop, command_set, display, environment, file_watch,
    forwarded, frozen, functions, gc_image, gc_mark, handle, isolate, known, loader, macro_record,
    mutator, names, prim, process_jobs, profiler, properties, random, regexp, request_code, slots,
    source_cache, store_val, subprocess, threaded, treesit, typing, window, world,
};
#[cfg(test)]
use crate::TestStats;

impl Vm {
    /// Build a cold machine in symbol-slot order, before loading Lisp.
    #[must_use]
    pub fn new() -> Self {
        // Capture emacs_wd when the machine starts.
        let _ = environment::startup_directory();
        let mut vm = Self::empty();
        vm.register_builtins();
        vm.declare_core_specials();
        vm.capture_symbol_slots();
        vm.declare_editor_specials();
        vm.declare_search_specials();
        vm.initialize_conditions();
        vm.declare_output_specials();
        vm.declare_command_specials();
        vm.initialize_forwarded_symbols();
        vm.finish_initialization()
    }

    // SMELL(long-function): the VM's initial field values, one per line
    fn empty() -> Self {
        Self {
            charsets: charset::Registry::default(),
            json_empty_vector: Value::NIL,
            print_number_index: 0,
            display_state: display::DisplayState::default(),
            window_state: window::WindowState::default(),
            world_version: 1,
            call_flags: 0,
            #[cfg(test)]
            test_stats: TestStats::default(),
            mutator: mutator::Mutator::new(),
            mutator_rest: mutator::MutatorRest::default(),
            owner_turns: crate::owner_turn::Turns::default(),
            turn_claims: crate::turn_claims::TurnClaims::default(),
            treesit_queries: treesit::query_memo::Memo::default(),
            file_name_patterns: regexp::FileNamePatterns::default(),
            flat_tables: char_table::FlatTables::default(),
            string_pool: Vec::new(),
            store_pool: store_val::StorePool::default(),
            anchor_ids: crate::text_access::AnchorIds::default(),
            images: crate::graphics::ImageCache::default(),
            lambda_lists: std::collections::HashMap::new(),
            lambda_list_writes: crate::HashSet::default(),
            pane_headers: crate::display::HeaderParts::default(),
            loader: loader::Loader::default(),
            source_cache: source_cache::SourceCache::default(),
            macros_inhibited: false,
            profiler: profiler::Profiler::default(),
            typing: typing::Typing::default(),
            ui: crate::ui::Ui::default(),
            deferred_escapes: 0,
            keymap_generation: 0,
            process_jobs: process_jobs::Jobs::default(),
            subprocesses: subprocess::Table::default(),
            environment_snapshot: Some(environment::snapshot()),
            trapped: HashSet::default(),
            doc_file: None,
            terminal_bindings: crate::terminal::binding::TerminalRegistry::default(),
            buffer_order: buffer_order::BufferOrder::default(),
            buffer_suffixes: crate::buffer::suffixes::Suffixes::default(),
            macro_record: macro_record::MacroRecord::default(),
            regions: frozen::Regions::default(),
            isolates: isolate::Isolates::default(),
            keeper: None,
            live_image: world::save::Saver::default(),
            inotify: None,
            file_watch: file_watch::FileWatch::default(),
            remote: std::sync::Arc::new(romacs_remote::client::RemoteManager::default()),
            agent_logs: prim::AgentLogs::default(),
            directory_jobs: crate::worker_jobs::JobTickets::default(),
            temp_file_jobs: crate::worker_jobs::JobTickets::default(),
            scan_ids: crate::syntax_index::ScanIds::default(),
            variable_redirects: Vec::new(),
            forwarded: forwarded::Forwarded::default(),
            streams: command_loop::Streams::default(),
            reads: command_loop::Reads::default(),
            gc: crate::gc::Accounting::new(),
            world_image: gc_image::WorldImage::default(),
            allocation: crate::gc::Allocation::default(),
            names: names::Names::default(),
            symbol_names: vec![],
            char_table_writes: 0,
            list_indexes: crate::list_index::ListIndexes::default(),
            slots: slots::Slots::default(),
            specials: crate::local_specials::Declarations::default(),
            functions: functions::Functions::default(),
            request_code: request_code::RequestCode::default(),
            reader_trampolines: Vec::new(),
            closures: crate::table::Table::default(),
            cells: crate::table::Table::default(),
            cell_pairs: cell_pairs::CellPairs::default(),
            random: random::Random::from_entropy(),
            tracking: None,
            map_cursors: crate::map_keymap::Cursors::default(),
            time_zone: prim::prims::time_zone::TimeZone::default(),
            recent_keys: crate::command::RecentKeys::default(),
            conses: crate::table::Table::default(),
            objects: crate::table::Table::default(),
            standard_cases: char_table::StandardCaseTables::EMPTY,
            referrers: None,
            completion_walks: prim::CompletionWalks::default(),
            command_set: command_set::CommandSet::default(),
            aftermath: crate::gc::Aftermath::default(),
            rooted: handle::RootSet::default(),
            settle: gc_mark::ArenaSettle,
        }
    }

    fn register_builtins(&mut self) {
        // The built-in property keys are the first symbols, each at its
        // place among them: Rust names them as constants.
        for (index, name) in properties::Key::BUILTIN.iter().enumerate() {
            assert_eq!(self.slot(name), index, "the built-in property key `{name}' is not symbol {index}");
        }
        for &(name, primitive) in PRIMITIVES {
            let slot = self.slot(name);
            self.slots[slot].function = primitive.value();
        }
        self.register_generated();
        let not = self.slot("not");
        self.slots[not].function = Primitive::Null.value();
    }

    fn declare_core_specials(&mut self) {
        self.declare_special_raw("#:vm2-current-buffer", Value::NIL);
        self.declare_special_raw(change_hold::HOLD, Value::NIL);
        self.declare_special_raw("enable-multibyte-characters", Value::TRUE);
        self.declare_special_raw(
            "most-positive-fixnum",
            Value::expect_fixnum(Value::MAX_FIXNUM),
        );
        self.declare_special_raw(
            "most-negative-fixnum",
            Value::expect_fixnum(Value::MIN_FIXNUM),
        );
        self.initialize_loader();
        self.initialize_autoload();
        self.declare_fileio_specials();
        // HOST(slot:exec-path, slot:initial-environment, slot:process-environment): declares the
        // environment specials by name; reads no slot
        for name in ["process-environment", "initial-environment", "exec-path"] { self.declare_special_name(name); }
        // C specials are special before their symbols are first interned, so
        // already-read forms compile their bindings dynamically.
        for name in forwarded::C_SPECIALS.iter().map(|v| v.name).filter(|name| !forwarded::NOT_SPECIAL.contains(name)) {
            self.declare_special_name(name);
        }
    }

    fn declare_editor_specials(&mut self) {
        self.declare_special_raw("inhibit-eol-conversion", Value::NIL);
        self.declare_special_raw("text-quoting-style", Value::NIL);
        self.declare_special_raw("internal--text-quoting-flag", Value::TRUE);
        self.declare_text_property_specials();
        self.declare_special_raw("font-lock-defaults", Value::NIL);
        // callproc.c's exec-suffixes, which GNU's bindings.el sets on each
        // system: the workspace loads no bindings.el, so Windows's list is
        // given here for `romacs--find-program`; loadup's setq keeps it.
        #[cfg(windows)]
        {
            let suffixes: Vec<Value> = [".exe", ".com", ".bat", ".cmd", ".btm", ""].iter().map(|s| self.make_lisp_string(s.as_bytes().to_vec(), false)).collect();
            let suffixes = self.list_value(&suffixes);
            self.declare_special_raw("exec-suffixes", suffixes);
            // init_callproc's shell is SHELL, else /bin/sh (forwarded.rs).
            // With no SHELL, Windows names its command interpreter in
            // ComSpec, else cmd.exe found on `exec-path`; such a system
            // shell takes `/c`, the first value of `shell-command-switch`,
            // which simple.el's defcustom keeps. A SHELL set keeps both.
            if crate::host::per_process_env("SHELL").is_none() {
                let shell = crate::host::per_process_env("ComSpec").map_or_else(|| b"cmd.exe".to_vec(), |path| crate::host::lisp_name(&path));
                let multibyte = !shell.is_ascii();
                let shell = self.make_lisp_string(shell, multibyte);
                self.declare_special_raw("shell-file-name", shell);
                let switch = self.make_lisp_string(b"/c".to_vec(), false);
                self.declare_special_raw("shell-command-switch", switch);
            }
        }
        // keyboard.c:13843: the command that entered the innermost
        // minibuffer, which read_minibuf binds (lisp/vm/minibuf.el).
        self.declare_special_raw("current-minibuffer-command", Value::NIL);
        for name in [
            "kill-ring",
            "kill-buffer-hook",
            "kill-buffer-query-functions",
            "kill-ring-yank-pointer",
            "yank-undo-function",
            // minibuf.c's DEFVAR that call-interactively adds to
            // (callint.c:792-795). The command variables it saves and
            // restores are input-stream cells (forwarded.rs, Fwd::Stream).
            "command-history",
            // minibuf.c / buffer.c DEFVARs read by call-interactively's
            // add-to-history fallback and `*' code (VM2-CALLINT1).
            "history-delete-duplicates",
            "buffer-read-only",
            "inhibit-read-only",
            "inhibit-mouse-event-check",
        ] {
            self.declare_special_raw(name, Value::NIL);
        }
        self.declare_special_raw("kill-ring-max", Value::expect_fixnum(120));
        // minibuf.c: DEFVAR_LISP ("history-length", ...) = make_fixnum (100).
        self.declare_special_raw("history-length", Value::expect_fixnum(100));
    }

    fn declare_search_specials(&mut self) {
        self.declare_special_raw("case-fold-search", Value::TRUE);
        self.declare_special_raw("completion-ignore-case", Value::NIL);
        self.declare_special_raw("completion-regexp-list", Value::NIL);
        self.declare_special_raw("case-symbols-as-words", Value::NIL);
        // Declared automatically local at its first lookup (`Vm::binding`).
        self.declare_special_raw("inhibit-changing-match-data", Value::NIL);
        self.declare_special_raw("#:vm2-match-buffer", Value::NIL);
        self.declare_special_raw("#:vm2-standard-syntax", Value::NIL);
        self.declare_special_raw("parse-sexp-lookup-properties", Value::NIL);
    }

    fn declare_output_specials(&mut self) {
        for name in ["float-output-format", "print-gensym", "print-continuous-numbering", "print-number-table", "print-integers-as-characters", "print-unreadable-function", "print-charset-text-property", "print-symbols-bare"] {
            self.declare_special_raw(name, Value::NIL);
        }
        self.declare_special_raw("print-quoted", Value::TRUE);
        self.declare_special_raw("standard-output", Value::TRUE);
        // xdisp.c: GNU ERT uses the native log limit when collecting results.
        self.declare_special_raw("message-log-max", Value::expect_fixnum(1000));
    }

    fn declare_command_specials(&mut self) {
        self.declare_special_raw("meta-prefix-char", Value::expect_fixnum(27));
        let command_error_default = self.intern("command-error-default-function");
        self.declare_special_raw("command-error-function", command_error_default);
        let ignore = self.intern("ignore");
        self.declare_special_raw("pre-redisplay-function", ignore);
        self.declare_special_raw("this-command-keys-shift-translated", Value::NIL);
        // HOST(delayed-variable): declares the variable; reads no slot
        self.declare_special_raw("transient-mark-mode", Value::NIL);
        self.declare_special_raw("standard-input", Value::TRUE);
        for name in ["print-length", "print-level", "print-escape-nonascii", "print-escape-multibyte", "print-escape-control-characters", "print-circle", "print-escape-newlines", "menu-bar-mode", "truncate-lines"] {
            self.declare_special_raw(name, Value::NIL);
        }
        self.declare_special_raw("buffer-list-update-hook", Value::NIL);
        self.declare_special_raw("macroexp--dynvars", Value::NIL);
        self.declare_special_raw("menu-bar-lines", Value::expect_fixnum(0));
        self.declare_special_name("major-mode");
    }

    fn initialize_forwarded_symbols(&mut self) {
        // GNU's DEFVAR macros mark every built-in variable special.
        for name in forwarded::Forwarded::names() {
            self.declare_special_name(name);
        }
        for k in [known::Known::KeyNull, known::Known::KeyFalse] {
            let slot = self.known_slot(k);
            self.set_var(slot, Value::reference(slot + 1, 7));
        }
    }

    /// The specials that say how text properties are read and yanked
    /// (textprop.c, subr.el), and the slots `get-text-property` reads.
    fn declare_text_property_specials(&mut self) {
        self.declare_special_raw("default-text-properties", Value::NIL);
        self.declare_special_raw("char-property-alias-alist", Value::NIL);
        for name in ["text-property-default-nonsticky", "yank-excluded-properties", "yank-handled-properties"] {
            self.declare_special_name(name);
        }
    }

    fn finish_initialization(mut self) -> Self {
        // Code-image loading reuses this constructor before replacing the
        // symbol catalog. Intrinsic redirects must therefore start cold too;
        // retaining Plain here would mask an image's already-interned plist.
        self.variable_redirects.clear();
        self.slots.clear_written_since_restore();
        self
    }

    /// The symbols the VM reads by slot from its first form on, interned in
    /// this order: the quit polls', the face primitives', `debug-on-event`'s
    /// and the user signals', the echo guard's public functions, then a
    /// syntax table's purpose and a macro cell's head, whatever their names
    /// are later interned as (GNU's DEFSYMs).
    fn capture_symbol_slots(&mut self) {
        use known::Known as K;

        for k in crate::quit::QUIT_NAMES { self.known_slot(k); }
        self.display_state.faces.keys = crate::prim::FaceKeys::new(self);
        for k in [
            K::CurrentBuffer, K::ChangeHold, K::EnableMultibyteCharacters, K::SymbolsWithPosEnabled,
            K::MostPositiveFixnum, K::MostNegativeFixnum, K::CharPropertyAliasAlist,
            K::DefaultTextProperties, K::CaseSymbolsAsWords, K::TruncateLines, K::CaseFoldSearch,
            K::PermanentLocal, K::PermanentLocalHook, K::ChangeMajorModeHook, K::OverridingPlistEnvironment,
            K::DebugOnEvent, K::Sigusr2, K::Sigusr1, K::CurrentMessage, K::MinibufferDepth,
            K::TimerList, K::TimerIdleList, K::RomacsTimerPassBudget, K::UnreadCommandEvents,
            K::InternalTimerStartIdle, K::RomacsTimerRun, K::SyntaxTable, K::Macro,
        ] {
            self.known_slot(k);
        }
        for k in crate::prim::prims::process_wait::WAIT_NAMES { self.known_slot(k); }
    }

    /// Embedder pacing in place of `gc-cons-threshold' and
    /// `gc-cons-percentage': collect once the heap holds at least OBJECTS and
    /// twice what the last collection retained. Hosts and tests use it to
    /// force or defer collection. Checked only at strand wait points; not a
    /// hard memory limit.
    pub fn set_collection_floor(&mut self, objects: usize) {
        self.gc.floor = Some(objects.max(1));
    }

    /// The collector's measure of the heap: private objects plus the
    /// weight of the frozen regions attached (`frozen.rs`).
    pub fn heap_objects(&self) -> usize {
        self.private_objects() + self.regions.weight()
    }

    pub(crate) fn private_objects(&self) -> usize {
        self.conses.live() + self.cells.live() + self.closures.live() + self.objects.live()
    }

    /// Recompute the call fast path when a hook or the running stack changes,
    /// including when a restored world starts with an idle profiler.
    pub(crate) fn sync_call_flags(&mut self) {
        self.call_flags = self.computed_call_flags();
    }

    pub(crate) fn computed_call_flags(&self) -> u8 {
        (u8::from(self.needs_call_hooks()) * CALL_PROFILER)
            | (u8::from(self.mutator.backtrace.observing()) * CALL_OBSERVING)
    }

    /// Execute a live zero-argument function. Invalid or retired IDs return an
    /// `"invalid function"` error; IDs returned by `compile` remain live.
    pub(crate) fn execute_raw(&mut self, function: usize) -> Result<Value> {
        // REENTRY(execute_rooted, clean): no roots
        self.execute_rooted(function, &mut [])
    }

    /// Keep embedder-held Values alive and rewrite them across automatic GC.
    /// Values omitted here must not be used after a collecting execution.
    pub(crate) fn execute_rooted(&mut self, function: usize, roots: &mut [Value]) -> Result<Value> {
        self.request_code.require_live(function)?;
        let f = &self.functions[function];
        if f.arity != 0 || f.captures != 0 {
            return Err("entry function needs arguments or captures".into());
        }
        let frame = self.root_frame(roots);
        // REENTRY(execute, rooted): ROOTS are a frame, written back after
        let outcome = threaded::execute(self, function);
        for (i, root) in roots.iter_mut().enumerate() {
            *root = self.rooted(&frame, i);
        }
        self.drop_frame(frame);
        outcome
    }
}
