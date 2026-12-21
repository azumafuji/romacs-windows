//! Set up special variables and materialize lazy defaults on first use.
//! An image keeps the values it already made, except for process-specific
//! values that startup resets here.

use super::builtins::CharTableInit;
use super::{C_SPECIALS, C_VARIABLES, Forwarded, Fwd, Init, Kind, NOT_SPECIAL, specials};
use crate::{Localness, Value, Vm, data, expand, prim};

impl Vm {
    /// Decode the process directory when the first buffer needs it, before
    /// startup.el runs. Keep ASCII and invalid UTF-8 as raw bytes.
    /// No file name handler exists yet when the first buffer is made, so
    /// `init_buffer`'s `/:` quoting never applies.
    pub(crate) fn startup_directory_value(&mut self) -> Value {
        // init_buffer starts from emacs_wd, a symlinked PWD's spelling kept.
        match crate::environment::startup_directory() {
            Some(dir) => {
                let mut bytes = dir.to_vec();
                if bytes.last() != Some(&b'/') { bytes.push(b'/'); }
                let decoded = !bytes.is_ascii() && std::str::from_utf8(&bytes).is_ok();
                self.make_lisp_string(bytes, decoded)
            }
            None => Value::NIL,
        }
    }

    /// GNU `init_editfns`, at each process's start: `system-name` names this
    /// process's host, read again at its next read. An image keeps the host
    /// it was built on only as `emacs-build-system`.
    pub(crate) fn forget_system_name(&mut self) {
        if let Some(Fwd::Obj(i)) = Forwarded::lookup("system-name") {
            self.forwarded.objects[i as usize] = Value::UNBOUND;
        }
    }
    /// `source-directory` made again from this process's environment on
    /// its next read (`host::source_directory`), as a restored VM must.
    pub(crate) fn forget_source_directory(&mut self) {
        if let Some(Fwd::Obj(i)) = Forwarded::lookup("source-directory") {
            self.forwarded.objects[i as usize] = Value::UNBOUND;
        }
    }

    pub(crate) fn declare_fileio_specials(&mut self) {
        self.declare_special_raw("change-major-mode-hook", Value::NIL);
        self.declare_special_raw("create-lockfiles", Value::TRUE);
        // GNU coding.c:12084-12088, before Lisp selects a locale coding.
        self.declare_special_raw("locale-coding-system", Value::NIL);
        // cmds.c and undo.c, read by self-insert-command and record_point.
        self.declare_special_raw("post-self-insert-hook", Value::NIL);
        self.declare_special_raw("undo-inhibit-record-point", Value::NIL);
        for (name, _gnu) in FILEIO_SPECIALS {
            if !self.special_name(name) {
                self.declare_special_raw(name, Value::NIL);
            }
        }
    }

    /// Install a `C_SPECIALS` variable when its symbol is first interned.
    pub(crate) fn initialize_c_special(&mut self, name: &str, slot: usize) {
        #[cfg(windows)]
        match name {
            "exec-suffixes" => {
                let suffixes: Vec<Value> = [".exe", ".com", ".bat", ".cmd", ".btm", ""]
                    .iter()
                    .map(|s| self.make_lisp_string(s.as_bytes().to_vec(), false))
                    .collect();
                let suffixes = self.list_value(&suffixes);
                self.set_var(slot, suffixes);
                self.declare_special_slot(slot, true);
                return;
            }
            "shell-command-switch" if crate::host::per_process_env("SHELL").is_none() => {
                let switch = self.make_lisp_string(b"/c".to_vec(), false);
                self.set_var(slot, switch);
                self.declare_special_slot(slot, true);
                return;
            }
            _ => {}
        }
        let Some(kind) = specials::initial_kind(name) else { return; };
        let value = match kind {
            Kind::Lisp(init) => self.materialize(init),
            Kind::Bool(b) => Value::from_bool(b),
            Kind::Int(n) => Value::integer(n).expect("C initial value is a fixnum"),
            Kind::PerBuffer { .. } | Kind::Stream(_) => unreachable!("C_SPECIALS holds no per-buffer or stream variables"),
        };
        self.set_var(slot, value);
        if !NOT_SPECIAL.contains(&name) {
            self.declare_special_slot(slot, true);
        }
        // GNU's syms_of_* call Fmake_variable_buffer_local on these.
        if specials::AUTOMATICALLY_LOCAL.contains(&name) {
            self.declare_local(slot, Localness::Automatic);
        }
    }
    /// The C variables GNU sets from the environment at every start
    /// (`Init::Getenv`: `init_callproc`'s `shell-file-name`), set from this
    /// process's environment after a restore.
    pub(crate) fn reseed_environment_variables(&mut self) {
        for variable in C_SPECIALS {
            if let Kind::Lisp(init @ Init::Getenv(..)) = variable.kind && let Some(&slot) = self.names.get(variable.name) {
                let cell_value = self.materialize(init);
                self.set_var(slot, cell_value);
            }
        }
    }

    /// GNU `build_string` produces a unibyte string for ASCII.
    fn initial_string(&mut self, text: &str) -> Value {
        self.make_lisp_string(text.as_bytes().to_vec(), !text.is_ascii())
    }

    fn materialize(&mut self, init: Init) -> Value {
        match init {
            Init::Nil => Value::NIL,
            Init::True => Value::TRUE,
            Init::Fixnum(n) => Value::integer(n).expect("C initial value is a fixnum"),
            Init::Symbol(name) => self.intern(name),
            Init::Str(text) => self.initial_string(text),
            Init::Float(x) => self.allocate_object(data::Object::Float(x)),
            Init::GcElapsed => self.allocate_object(data::Object::Float(self.gc.elapsed_seconds())),
            Init::Getenv(name, fallback) => {
                #[cfg(windows)]
                if name == "SHELL" && crate::host::per_process_env("SHELL").is_none() {
                    let shell = crate::host::per_process_env("ComSpec")
                        .map_or_else(|| b"cmd.exe".to_vec(), |path| crate::host::lisp_name(&path));
                    let multibyte = !shell.is_ascii();
                    return self.make_lisp_string(shell, multibyte);
                }
                let text = crate::host::per_process_env(name).and_then(|v| v.into_string().ok()).unwrap_or_else(|| fallback.to_owned());
                self.initial_string(&text)
            }
            Init::SystemName => prim::prims::sysname::initial_value(self),
            Init::SourceDirectory => match crate::host::source_directory()
                .and_then(|dir| crate::host::exact_text(dir.as_os_str()).ok())
                .map(|d| format!("{}/", d.trim_end_matches('/')))
            {
                Some(text) => self.initial_string(&text),
                None => Value::NIL,
            },
            Init::List(items) => {
                let values: Vec<Value> = items.iter().map(|&i| self.materialize(i)).collect();
                self.list_value(&values)
            }
            Init::Vector(items) => {
                let values: Vec<Value> = items.iter().map(|&i| self.materialize(i)).collect();
                self.allocate_object(data::Object::Vector(values))
            }
            Init::BooleanVars => {
                let names = C_SPECIALS.iter().chain(C_VARIABLES).filter(|v| matches!(v.kind, Kind::Bool(_))).map(|v| v.name);
                let values: Vec<Value> = names.map(|name| self.intern(name)).collect();
                self.list_value(&values)
            }
            Init::OsRelease => self.initial_string(&crate::host::os_release()),
            Init::CommandLineMax => Value::integer(crate::host::command_line_max()).expect("a length is a fixnum"),
            Init::RuntimeFile(name, slash) => {
                let root = crate::host::runtime_root().join(name);
                let text = format!("{}{}", crate::host::lisp_text(root.as_os_str()), if slash { "/" } else { "" });
                self.initial_string(&text)
            }
            Init::Invocation(name) => self.initial_string(&invocation(name)),
            Init::UserIdentity(name) => prim::prims::user_identity::initial_value(self, name),
            Init::NilVector(n) => self.allocate_object(data::Object::Vector(vec![Value::NIL; n])),
            Init::Cons(car, cdr) => {
                let car = self.materialize(*car);
                let cdr = self.materialize(*cdr);
                self.keymap_cons(car, cdr)
            }
            Init::CharTable(spec) => self.materialize_char_table(spec),
        }
    }

    fn materialize_char_table(&mut self, spec: &CharTableInit) -> Value {
        let purpose = spec.purpose.map_or(Value::NIL, |name| self.intern(name));
        let init = self.materialize(spec.init);
        let mut table = crate::char_table::CharTable::new(purpose);
        table.initialize(spec.extras.len(), init).expect("small char-table");
        for (slot, &extra) in spec.extras.iter().enumerate() {
            let extra = self.materialize(extra);
            table.set_extra(slot, extra);
        }
        for &(from, to, value) in spec.ranges {
            let value = self.materialize(value);
            table.set_range(from as usize, to as usize, value).expect("C initial range");
        }
        self.allocate_object(data::Object::CharTable(Box::new(table)))
    }

    pub(super) fn forwarded_object(&mut self, i: u16) -> Value {
        let value = self.forwarded.objects[i as usize];
        if value != Value::UNBOUND {
            return value;
        }
        let Kind::Lisp(init) = C_VARIABLES[self.forwarded.object_vars[i as usize]].kind else { unreachable!() };
        let value = self.materialize(init);
        self.forwarded.objects[i as usize] = value;
        value
    }
    /// GNU's private Qunbound symbol, exposed by the pinned permanent-hook fault.
    pub(crate) fn forwarded_unbound_symbol(&mut self) -> Value {
        if self.forwarded.unbound_symbol == Value::UNBOUND {
            let symbol = self.generated_symbol(expand::generated_id());
            self.symbol_names[symbol.index(7).unwrap() - 1] = "unbound".into();
            self.forwarded.unbound_symbol = symbol;
        }
        self.forwarded.unbound_symbol
    }
    pub(super) fn per_buffer_initial(&mut self, i: u16) -> Value {
        let variable = &C_VARIABLES[self.forwarded.buffer_vars[i as usize]];
        if variable.name == "mode-name" {
            if self.forwarded.fundamental_mode_name == Value::UNBOUND {
                self.forwarded.fundamental_mode_name = self.materialize(Init::Str("Fundamental"));
            }
            self.forwarded.fundamental_mode_name
        } else {
            let Kind::PerBuffer { default, .. } = variable.kind else { unreachable!() };
            self.materialize(default)
        }
    }
    pub(super) fn per_buffer_default(&mut self, i: u16) -> Value {
        let value = self.forwarded.defaults[i as usize];
        if value != Value::UNBOUND {
            return value;
        }
        let Kind::PerBuffer { default, .. } = C_VARIABLES[self.forwarded.buffer_vars[i as usize]].kind else { unreachable!() };
        let value = self.materialize(default);
        self.forwarded.defaults[i as usize] = value;
        value
    }
}

/// The running executable's name or its directory with a trailing slash.
fn invocation(name: bool) -> String {
    let exe = crate::host::current_exe().unwrap_or_default();
    let bytes = if name {
        exe.file_name().map(crate::host::lisp_name).unwrap_or_default()
    } else {
        let mut dir = exe.parent().map(std::path::Path::as_os_str).map(crate::host::lisp_name).unwrap_or_default();
        if !dir.ends_with(b"/") { dir.push(b'/'); }
        dir
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The `DEFVAR_LISP` variables `insert-file-contents` and `write-region`
/// read start as nil. Their special bindings let the primitives see a
/// caller's `let` before the Lisp defaults load.
const FILEIO_SPECIALS: [(&str, &str); 17] = [
    ("first-change-hook", "buffer.c:5738"),
    ("inhibit-read-only", "buffer.c:5897"),
    ("before-change-functions", "buffer.c:5704"),
    ("after-change-functions", "buffer.c:5720"),
    ("coding-system-for-read", "coding.c:11971"),
    ("coding-system-for-write", "coding.c:11980"),
    ("last-coding-system-used", "coding.c:11994"),
    ("file-coding-system-alist", "coding.c:12030"),
    ("select-safe-coding-system-function", "coding.c:12152"),
    ("file-name-handler-alist", "fileio.c:6854"),
    ("inhibit-file-name-handlers", "fileio.c:6943"),
    ("inhibit-file-name-operation", "fileio.c:6948"),
    ("set-auto-coding-function", "fileio.c:6876"),
    ("after-insert-file-functions", "fileio.c:6889"),
    ("write-region-annotate-functions", "fileio.c:6899"),
    ("write-region-post-annotation-function", "fileio.c:6925"),
    // Initially nil; cus-start.el's delayed initializer chooses the default.
    // HOST(delayed-variable): declares the variable; reads no slot
    ("temporary-file-directory", "filelock.c:814"),
];
