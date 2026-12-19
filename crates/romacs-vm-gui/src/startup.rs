//! Choose the standalone workspace or load GNU Lisp. `--loadup` shares
//! the batch runner's bootstrap (lisp/session/romacs-loadup-bootstrap.el)
//! and supplies stand-ins for missing commands. `--gnu-lisp` runs GNU's
//! loadup.el alone.
use romacs_vm::Vm;
use std::fmt::Write as _;

mod arguments;
mod commands;
mod definitions;
mod phases;
mod runtime;

use arguments::{take_queued, visit_startup_files};
use commands::{bind_journey_keys, screen_text, snapshot_gnu_commands};
use definitions::{CHAIN_LISP, initialize_coding, initialize_editing};
pub use arguments::{StartupOption, lisp_string, visit_at_startup, visit_files};
pub use commands::{Binding, STAND_INS};
pub use definitions::install_session_definitions;
pub use phases::{Phases, begin_phases, mark_phase};
pub use runtime::{
    LOADUP_BOOTSTRAP, bundled_autoloads, bundled_load_path, cache_dir, lisp_dir, lisp_root, lisp_subdirs_recipe,
    load_gui_extensions, loadup_bootstrap, own_lisp, runtime_load_path, runtime_of,
};

/// How the GUI starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Launch {
    /// `--loadup`: the batch package runner's GNU-loadup chain
    /// ([`drive_loadup`]), the bundled packages' autoloads, the interactive
    /// session (lisp/session/romacs-gui-loadup.el), Romacs's completion defaults
    /// (lisp/completion/romacs-completion-defaults.el), then a romacs stand-in for each
    /// journey key whose GNU command the chain did not define, then the Rum
    /// workspace. Not the default: see main.rs.
    Loadup,
    /// `--gnu-lisp`: GNU's `loadup.el` and nothing romacs adds: no stand-ins,
    /// no Rum faces, no workspace. Shows what GNU's Lisp alone gives today.
    /// The boot ends before `normal-top-level`; the session then takes GNU's
    /// own steps of it before the command line ([`GNU_SESSION_STEPS`]), under
    /// its own HOME and locale, and none of `command-line`.
    GnuOnly,
    /// Standalone default (`--no-gnu-lisp`). Use every stand-in.
    Workspace,
}

/// What the launch did, for the status line and the log.
#[derive(Debug)]
pub struct Started {
    pub launch: Launch,
    pub loadup: Option<crate::loadup::Loadup>,
    pub bindings: Vec<Binding>,
    /// True when loadup replaced `mode-line-format`'s buffer.c default "%-",
    /// with nil or any other value, which is left alone; false when the
    /// workspace shows the labelled [`STAND_IN_MODE_LINE`] (or, under
    /// --gnu-lisp, GNU's bare "%-").
    pub gnu_mode_line: bool,
    /// --loadup's file arguments, which [`finish_loadup`] visits once the
    /// user's init has run, where startup.el `command-line-1` visits them.
    pub files: Vec<std::path::PathBuf>,
}

impl Started {
    #[must_use]
    pub fn status(&self) -> String {
        let mut text = match &self.loadup {
            Some(l) => l.status(),
            None => "GNU Lisp not loaded (the default; --loadup runs loadup.el); every journey key is a romacs stand-in".into(),
        };
        if let Some(stop) = self.loadup.as_ref().and_then(super::loadup::Loadup::gnu_would_stop) {
            let _ = write!(text, "; GNU's own dump would have stopped at {stop}");
        }
        if self.launch != Launch::GnuOnly {
            let gnu = self.bindings.iter().filter(|b| b.gnu_defined).count();
            let _ = write!(text, "; journey keys: {gnu} GNU, {} romacs stand-in", self.bindings.len() - gnu);
        }
        text
    }
}

/// How many leaf windows, from the selected one on, in the GUI's own window
/// order: the host's paint reads it to find the selected window's snapshot.
pub const SELECTED_TAIL: &str = "(length (memq (selected-window) (romacs-gui-leaves (romacs-gui-root))))";

/// `--loadup`'s GNU Lisp (and `--loadup-report`'s): the batch package
/// runner's chain, one file for both, on the path that runner gives it:
/// GNU's installed load-path, then the bundled Lisp the chain's own Romacs
/// layers come from.
///
/// # Errors
/// Fails if the tree or search path is unavailable, the bootstrap driver
/// cannot run, or the VM cannot record the errors encountered during the drive.
pub fn drive_loadup(vm: &mut Vm, dir: &std::path::Path) -> Result<crate::loadup::Loadup, String> {
    let dir = &dir.canonicalize().map_err(|e| format!("GNU lisp directory {}: {e}", dir.display()))?;
    let path: Vec<_> = crate::loadup::installed_load_path(dir)?.into_iter().chain(bundled_load_path(dir)?).collect();
    // GNU preloads in batch (`temacs --batch -l loadup`), and so does the
    // batch runner: files.el, startup.el and others decide by
    // `noninteractive' while they load.  The interactive session begins
    // after the chain (lisp/session/romacs-gui-loadup.el).
    vm.eval_source("(setq noninteractive t)")?;
    let loadup = crate::loadup::drive_bootstrap(vm, &loadup_bootstrap(dir)?, &path)?;
    // A file of the chain that signalled, which the chain goes on past
    // where GNU's dump would stop, is noted as one of Romacs's Lisp is.
    for failure in chain_failures(vm, &loadup, &path) {
        note_lisp_error(vm, &failure)?;
    }
    Ok(loadup)
}

/// LOADUP's failures in the loader's words (`FILE: line N form K:
/// MESSAGE`), in the order they ran, a form's load sites before the form:
/// each site that signalled, at its file as SEARCH resolves it and the
/// form the loader recorded failing there, and each top-level form of the
/// chain that did, at that form.
fn chain_failures(vm: &mut Vm, loadup: &crate::loadup::Loadup, search: &[std::path::PathBuf]) -> Vec<String> {
    use crate::loadup::Outcome;
    let mut failures = vec![];
    for row in &loadup.rows {
        let Outcome::Partial { failed, line, error, .. } = &row.outcome else { continue };
        let message = site_message(vm, row.site.index).unwrap_or_else(|| error.clone());
        // Line 0: no form of the file failed (its after-load hooks did, say),
        // so the place is the site's call in the bootstrap.
        let place = if *line == 0 {
            placed(&message, &loadup.loadup, row.site.line, row.site.form + 1)
        } else {
            let file = crate::loadup::resolve(search, &row.site.name).unwrap_or_else(|| row.site.name.clone().into());
            placed(&message, &file, *line, *failed)
        };
        failures.push((row.site.form, place));
    }
    // A form's own failure: the error that escaped it, after its first line,
    // as the loader says a form's (which preloaded file it loads, here).
    failures.extend(loadup.form_failures.iter().map(|f| {
        let head = f.source.trim().lines().next().unwrap_or_default();
        (f.form, placed(&format!("{head}: {}", f.error), &loadup.loadup, f.line, f.form + 1))
    }));
    failures.sort_by_key(|(form, _)| *form);
    failures.into_iter().map(|(_, failure)| failure).collect()
}

/// MESSAGE placed at FILE, LINE and FORM in the loader's words, which
/// [`lisp_error_fields`] reads back: the place is the drive's data, never
/// one the message's text names.
fn placed(message: &str, file: &std::path::Path, line: usize, form: usize) -> String {
    format!("{}: line {line} form {form}: {message}", file.display())
}

/// What the condition the chain's load site SITE signalled says
/// (`error-message-string'), when the drive's wrapper logged one
/// (`romacs-loadup--log', src/loadup.rs) and it can be read.
fn site_message(vm: &mut Vm, site: usize) -> Option<String> {
    let message = vm.eval_source(&format!(
        "(let ((e (cdr (assq {site} romacs-loadup--log)))) (and (eq (car-safe e) 'error) (error-message-string (cdr e))))"
    )).ok()?;
    if message == romacs_vm::Fixed::NIL {
        return None;
    }
    message.bytes().ok().map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

const GUI_SUPPORT: &str = "(setq romacs-gui-quit-requested nil)
(fset 'romacs-gui--window-child (symbol-function 'window-child))
(defun romacs-gui-root ()
  (let ((w (selected-window))) (while (window-parent w) (setq w (window-parent w))) w))
(defun romacs-gui-leaves (w)
  (if (window-live-p w) (list w)
    (let ((child (romacs-gui--window-child w)) (leaves nil))
      (while child
        (setq leaves (append leaves (romacs-gui-leaves child)))
        (setq child (window-next-sibling child)))
      leaves)))";

/// Set up the bare workspace (`--no-gnu-lisp`) with its faces, editing
/// commands and initial buffers. The host sets frame geometry first,
/// then checks `romacs-gui-quit-requested` after each command.
/// The command line (`romacs FILE...`, `-l`, `-f`, `--eval`) is kept in
/// `Started::files` for [`finish_workspace`], after the user's init.
///
/// # Errors
/// Fails if the runtime tree cannot be resolved or workspace setup fails.
pub fn initialize(vm: &mut Vm) -> Result<Started, String> {
    let args = take_queued();
    let started = set_up_workspace(vm, &own_lisp(&lisp_root(&lisp_dir())?), args.is_empty())?;
    Ok(Started { files: args, ..started })
}

/// The command line [`initialize`] kept, run once the user's init has, as
/// startup.el `command-line-1` runs it.
///
/// # Errors
/// Propagates [`visit_files`] errors while running the saved command line.
pub fn finish_workspace(vm: &mut Vm, started: &Started) -> Result<(), String> {
    visit_files(vm, &started.files)
}

/// [`initialize`] visiting FILES (`romacs FILE...`) instead of the queue.
///
/// # Errors
/// Fails if the runtime cannot be located or [`initialize_files_from_sources`] fails.
pub fn initialize_files(vm: &mut Vm, files: &[std::path::PathBuf]) -> Result<Started, String> {
    initialize_files_from_sources(vm, files, &own_lisp(&lisp_root(&lisp_dir())?))
}

/// [`initialize_files`] with Romacs's Lisp tree ROOT, whatever it is named
/// (`--batch DIR`): Romacs's files and GNU's forms both come from it.
///
/// # Errors
/// Returns an error if workspace setup fails or [`visit_files`] cannot run the arguments.
pub fn initialize_files_from_sources(vm: &mut Vm, files: &[std::path::PathBuf], root: &std::path::Path) -> Result<Started, String> {
    let started = set_up_workspace(vm, root, files.is_empty())?;
    visit_files(vm, files)?;
    Ok(started)
}

/// The stock look where there is no Custom, the workspace: romacs-theme.el
/// declares the `default' theme's faces as the faces' own specs. A launch
/// with Custom enables the theme itself, at the end of its chain
/// (romacs-loadup-bootstrap.el); `--gnu-lisp' shows GNU's Lisp alone.
fn declare_stock_theme(vm: &mut Vm, dir: &std::path::Path, search: &[std::path::PathBuf]) -> Result<(), String> {
    load_lisp(vm, search, "romacs-theme")?;
    for theme in ["romacs-theme-rum.el", "default-theme.el"] {
        load_source(vm, &dir.join("../etc/themes").join(theme))?;
    }
    Ok(())
}

/// The workspace with its showcase when SHOWCASE, before any file is
/// visited: Romacs's Lisp and the GNU forms it uses, from the Lisp tree DIR
/// (its load path, `lisp_layout::own_load_path`).
fn set_up_workspace(vm: &mut Vm, dir: &std::path::Path, showcase: bool) -> Result<Started, String> {
    let search = crate::lisp_layout::own_load_path(dir)?;
    // Romacs's own runtime (its Lisp-written primitives), as every GUI path installs.
    vm.install_lisp_prelude()?;
    load_lisp(vm, &search, "romacs-startup")?;
    declare_stock_theme(vm, dir, &search)?;
    load_lisp(vm, &search, "romacs-find-file")?;
    load_lisp(vm, &search, "romacs-buffer-switch")?;
    initialize_editing(vm, &search)?;
    // No GNU minibuffer.el here: the workspace's own readers.
    load_lisp(vm, &search, "romacs-workspace-completion")?;
    initialize_coding(vm, &search)?;
    for name in WORKSPACE_LISP.into_iter().chain(definitions::FONTIFY_LISP) { load_lisp(vm, &search, name)?; }
    crate::eval_last_sexp::define(vm)?;
    let bindings = bind_journey_keys(vm, false)?;
    let started = Started { launch: Launch::Workspace, loadup: None, bindings, gnu_mode_line: false, files: vec![] };
    workspace(vm, &started, showcase)?;
    load_gui_extensions(vm, &lisp_dir())?;
    Ok(started)
}

/// Romacs's Lisp the workspace takes after its file coding, in order, as
/// `load` names it on the tree's load path.
const WORKSPACE_LISP: [&str; 7] = ["romacs-dired", "romacs-key-hint", "romacs-term", "romacs-term-events",
                                   "vm/process", "romacs-install-command", "romacs-project"];

/// `--loadup` and `--gnu-lisp`: run GNU's Lisp (the shared chain, or
/// loadup.el). `font` is the launch font's native `defface default` source,
/// declared before GNU's Lisp, so GNU's own `defface` leaves it, and the Rum
/// faces, alone. `--gnu-lisp`'s loadup.el drive excludes GNU's Custom and face
/// files instead (loadup.rs, deviation 2).
///
/// # Errors
/// Propagates runtime discovery, bootstrap and session errors from [`initialize_loadup_from`].
pub fn initialize_loadup(vm: &mut Vm, launch: Launch, font: Option<&str>) -> Result<Started, String> {
    initialize_loadup_from(vm, launch, font, &lisp_dir())
}

/// [`initialize_loadup`] with GNU's Lisp from `dir`.
///
/// # Errors
/// Fails if the Lisp tree is inaccessible, the chain cannot be installed or
/// the interactive session or workspace cannot be opened.
pub fn initialize_loadup_from(vm: &mut Vm, launch: Launch, font: Option<&str>, dir: &std::path::Path) -> Result<Started, String> {
    let files = take_queued();
    let dir = &lisp_root(dir)?;
    let loadup = initialize_chain(vm, launch, font, dir)?;
    install_session_definitions(vm, launch, dir)?;
    let session = start_session(vm, launch, loadup, dir)?;
    open_workspace(vm, session, &files, dir)
}

/// The launch up to the end of the GNU-loadup chain and the bundled
/// packages' autoloads: what a world of this launch holds.
///
/// # Errors
/// Returns an error if the VM cannot install support forms, select the
/// load path, run the loadup driver or load bundled autoloads.
pub fn initialize_chain(vm: &mut Vm, launch: Launch, font: Option<&str>, dir: &std::path::Path) -> Result<crate::loadup::Loadup, String> {
    // Plain functions only, defined with Romacs's own `defun` before GNU's
    // byte-run.el replaces it; the host's paint and quit checks read them.
    vm.eval_source(GUI_SUPPORT)?;
    if launch == Launch::Loadup {
        let own = bundled_load_path(dir)?;
        for name in CHAIN_LISP { load_lisp(vm, &own, name)?; }
        crate::eval_last_sexp::define(vm)?;
    }
    if let Some(font) = font { vm.eval_source(font)?; }
    snapshot_gnu_commands(vm)?;
    let loadup = if launch == Launch::Loadup { drive_loadup(vm, dir)? } else {
        // A runtime tree's loadup.el runs on that tree's load path.  GNU's
        // original tree's loadup.el and subdirs.el step (done by the drive)
        // compute GNU's own load-path, which the runtime tree's follows.
        let loadup = crate::loadup::drive(vm, dir)?;
        let bundled: Vec<String> = if crate::lisp_layout::gnu_original(dir) {
            bundled_load_path(dir)?.iter().map(|p| lisp_string(&p.to_string_lossy())).collect()
        } else { vec![] };
        if !bundled.is_empty() {
            vm.eval_source(&format!("(setq load-path (append load-path (list {})))", bundled.join(" ")))?;
        }
        loadup
    };
    // The bundled packages are installed, not preloaded: their autoloads
    // come next, as `package-activate-all' runs before site and user init.
    // --gnu-lisp, like `emacs -Q', activates no packages.
    if launch == Launch::Loadup && let Some(autoloads) = bundled_autoloads(dir)? {
        vm.load_file(&autoloads).map_err(|e| format!("{}: {e}", autoloads.display()))?;
    }
    Ok(loadup)
}

/// A launch restored from its world (`world::Carry`) from the chain's end on.
///
/// # Errors
/// Returns an error if the runtime is unavailable or the restored VM cannot
/// start a session or open the workspace.
pub fn resume_loadup(vm: &mut Vm, launch: Launch, loadup: crate::loadup::Loadup) -> Result<Started, String> {
    let files = take_queued();
    let dir = lisp_root(&lisp_dir())?;
    let session = start_session(vm, launch, loadup, &dir)?;
    let started = open_workspace(vm, session, &files, &dir);
    mark_phase("workspace");
    started
}

/// `--gnu-lisp`'s session steps, GNU's own forms of startup.el
/// `normal-top-level` (startup.el:584-592, 640-668), taken at session time
/// under the session's HOME and environment: the boot ends before them
/// (loadup.rs, deviation 3), and `--gnu-lisp` has no startup of Romacs's.
/// The command line is processed once, the per-user directory, Unix's
/// end-of-line mnemonics and the locale. Not the rest of `command-line`.
/// A chain that never defined GNU's startup has none of them to take.
const GNU_SESSION_STEPS: &str = r#"(when (fboundp 'normal-top-level)
  (setq command-line-processed t)
  (setq startup--xdg-config-home-emacs
        (let ((xdg-config-home (getenv-internal "XDG_CONFIG_HOME")))
          (if xdg-config-home
              (concat xdg-config-home "/emacs/")
            startup--xdg-config-default)))
  (setq user-emacs-directory
        (startup--xdg-or-homedot startup--xdg-config-home-emacs nil))
  (setq eol-mnemonic-dos "(DOS)"
        eol-mnemonic-mac "(Mac)")
  (set-locale-environment nil))"#;

/// Load the library NAME where `load` finds it on SEARCH, the load path of
/// Romacs's Lisp tree ([`bundled_load_path`] for a launch of GNU's Lisp;
/// the tree it was given for a workspace, `--batch DIR`); a library SEARCH
/// lacks is noted as a file that signals is. See [`load_source`].
fn load_lisp(vm: &mut Vm, search: &[std::path::PathBuf], name: &str) -> Result<(), String> {
    match crate::lisp_layout::locate(search, name) {
        Some(file) => load_source(vm, &file),
        None => note_lisp_error(vm, &format!("file missing: {name}: no such library on the runtime tree's load path")),
    }
}

/// Load FILE of Romacs's Lisp tree as `load' does: a world build records
/// what it read, so an edited file builds the world again, a source boot
/// reads the file as it is now, and `load-history' names it, as GNU's
/// preloaded files are named. A launch never runs a copy of the tree
/// compiled into this executable. A file that signals keeps what it
/// defined before the error, and the launch goes on, as the chain goes on
/// past a GNU file that signals: its error, naming the file and line, is
/// noted for [`report_lisp_errors`].
fn load_source(vm: &mut Vm, file: &std::path::Path) -> Result<(), String> {
    match vm.load_file(file) {
        Ok(_) => Ok(()),
        Err(error) => note_lisp_error(vm, &error),
    }
}

/// The Lisp variable holding the errors of Romacs's Lisp this launch noted,
/// newest first: a world keeps those of its build, which each session
/// restored from it reports as its own.
const LISP_ERRORS: &str = "romacs--startup-lisp-errors";

/// The errors of Romacs's Lisp this launch noted ([`load_lisp`]), in the
/// order they happened, each as [`lisp_error_fields`] gives it: what a
/// world build tells whoever prepares it.
///
/// # Errors
///
/// The VM's error when it cannot serialize the notes.
pub fn noted_lisp_errors(vm: &mut Vm) -> Result<Vec<serde_json::Value>, String> {
    let json = vm.eval_source(&format!("(if (and (boundp '{LISP_ERRORS}) {LISP_ERRORS})
                                            (json-serialize (vconcat (reverse {LISP_ERRORS})))
                                          \"[]\")"))?;
    let errors: Vec<String> = serde_json::from_slice(json.bytes()?).map_err(|e| format!("noted Lisp errors: {e}"))?;
    Ok(errors.iter().map(String::as_str).map(lisp_error_fields).collect())
}

/// Say on stderr each error of Romacs's Lisp a restored world's build
/// noted, as a boot from source says them while it boots.
///
/// # Errors
///
/// The VM's error when it cannot read the notes.
pub fn say_noted_lisp_errors(vm: &mut Vm) -> Result<(), String> {
    for error in noted_lisp_errors(vm)? {
        eprintln!("romacs: {}", error["error"].as_str().unwrap_or_default());
    }
    Ok(())
}

/// A noted error of Romacs's Lisp as JSON: its file and line where the
/// loader's message names them (`FILE: line N form M: ...`, at the first
/// such whole delimiter, which a file's name may hold part of), and the
/// message.
#[must_use]
pub fn lisp_error_fields(error: &str) -> serde_json::Value {
    let number = |text: &str| -> Option<(u64, usize)> {
        let digits = text.chars().take_while(char::is_ascii_digit).count();
        Some((text[..digits].parse().ok()?, digits))
    };
    let place = error.match_indices(": line ").find_map(|(at, delimiter)| {
        let rest = &error[at + delimiter.len()..];
        let (line, digits) = number(rest)?;
        let form = rest[digits..].strip_prefix(" form ")?;
        let (_, digits) = number(form)?;
        form[digits..].starts_with(": ").then_some((&error[..at], line))
    });
    match place {
        Some((file, line)) => serde_json::json!({"file": file, "line": line, "error": error}),
        None => serde_json::json!({"error": error}),
    }
}

thread_local! {
    /// The first error of Romacs's Lisp this thread's startup noted.
    static FIRST_NOTED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The first error of Romacs's Lisp the startup on this thread noted and
/// went on past ([`load_lisp`]): often the cause of a failure after it,
/// so a failed start's screen and a degraded session show it first.
#[must_use]
pub fn first_noted_lisp_error() -> Option<String> {
    FIRST_NOTED.with(|first| first.borrow().clone())
}

/// Note ERROR for [`report_lisp_errors`] (the first for
/// [`first_noted_lisp_error`]), and say it on stderr.
fn note_lisp_error(vm: &mut Vm, error: &str) -> Result<(), String> {
    eprintln!("romacs: {error}");
    FIRST_NOTED.with(|first| { first.borrow_mut().get_or_insert_with(|| error.to_owned()); });
    vm.eval_source(&format!("(progn (defvar {LISP_ERRORS} nil) (setq {LISP_ERRORS} (cons {} {LISP_ERRORS})))",
                            lisp_string(error))).map(drop)
}

/// Show each error of Romacs's Lisp this launch noted ([`load_lisp`]), once:
/// in *Messages*, in the usage log and in a warning the first frame shows,
/// as an init's error is shown, in the order they happened (the session's
/// first frame echoes the first, [`first_noted_lisp_error`]). The form
/// calls only what is defined, since
/// the Lisp that failed may be what would show it, and a way of showing
/// one that signals keeps none of the others from being shown.
///
/// # Errors
///
/// The VM's error when it cannot evaluate the report itself.
pub fn report_lisp_errors(vm: &mut Vm) -> Result<(), String> {
    vm.eval_source(&format!("(when (boundp '{LISP_ERRORS})
       (let ((errors (reverse {LISP_ERRORS})))
         (setq {LISP_ERRORS} nil)
         (while errors
           (let ((error (car errors)))
             (condition-case nil (message \"Romacs Lisp failed: %s\" error) (error nil))
             (condition-case nil
                 (when (fboundp 'romacs-usage-log-note) (romacs-usage-log-note \"lisp-error\" :error error))
               (error nil))
             (condition-case nil
                 (when (fboundp 'display-warning) (display-warning 'romacs (concat \"Romacs Lisp failed: \" error) :error))
               (error nil)))
           (setq errors (cdr errors)))))")).map(drop)
}

/// A session restored from a world: the oldest error of Romacs's Lisp its
/// build noted (the world keeps them) becomes [`first_noted_lisp_error`],
/// before any startup step of this process can fail or note its own.
///
/// # Errors
///
/// The VM's error when it cannot read the notes.
pub fn first_noted_from_world(vm: &mut Vm) -> Result<(), String> {
    let oldest = vm.eval_source(&format!("(and (boundp '{LISP_ERRORS}) (car (reverse {LISP_ERRORS})))"))?;
    if oldest != romacs_vm::Fixed::NIL {
        let oldest = String::from_utf8_lossy(oldest.bytes()?).into_owned();
        FIRST_NOTED.with(|first| { first.borrow_mut().get_or_insert(oldest); });
    }
    Ok(())
}

/// The interactive session, after the chain and
/// [`install_session_definitions`]: this process's startup steps on this
/// display, Romacs's defaults for GNU's minibuffer completion, which the
/// user's init may override, the layers that set a delayed variable or
/// enable a mode (what a world build refuses), and the journey keys, up to
/// the workspace.
///
/// # Errors
/// Returns an error when the VM cannot initialize the display session,
/// run GNU startup steps or bind the interactive keys.
pub fn start_session(vm: &mut Vm, launch: Launch, loadup: crate::loadup::Loadup, dir: &std::path::Path) -> Result<Started, String> {
    if launch == Launch::Loadup {
        vm.open_display();
        let own = bundled_load_path(dir)?;
        if vm.eval_source("(fboundp 'romacs-gui-loadup-start)")? == romacs_vm::Fixed::NIL {
            load_lisp(vm, &own, "romacs-gui-loadup")?;
        } else {
            vm.eval_source("(romacs-gui-loadup-start)")?;
        }
        mark_phase("romacs-gui-loadup.el");
        load_lisp(vm, &own, "romacs-completion-defaults")?;
        mark_phase("romacs-completion-defaults.el");
    }
    // buffer.c's default is "%-" until bindings.el replaces it.
    let gnu_mode_line = vm.eval_source("(not (equal (default-value 'mode-line-format) \"%-\"))")? != romacs_vm::Fixed::NIL;
    if launch == Launch::GnuOnly {
        vm.eval_source(GNU_SESSION_STEPS)?;
        return Ok(Started { launch, loadup: Some(loadup), bindings: vec![], gnu_mode_line, files: vec![] });
    }
    let bindings = bind_journey_keys(vm, true)?;
    mark_phase("journey-keys");
    Ok(Started { launch, loadup: Some(loadup), bindings, gnu_mode_line, files: vec![] })
}

/// The launch after [`start_session`]: the GUI's extensions and the
/// mode line, with FILES kept for [`finish_loadup`], which visits them
/// and shows the startup screen once the user's init has run.
///
/// # Errors
/// Rejects file arguments in GNU-only mode and propagates errors from
/// extensions, the mode line or the scratch buffer setup.
pub fn open_workspace(vm: &mut Vm, started: Started, files: &[std::path::PathBuf], dir: &std::path::Path) -> Result<Started, String> {
    if started.launch == Launch::GnuOnly {
        if !files.is_empty() {
            return Err("FILE arguments need romacs's visiting command, which --gnu-lisp does not install".into());
        }
        vm.eval_source(&format!(
            "(progn (set-buffer (get-buffer-create \"*scratch*\")) (erase-buffer)
                    (insert {} \"\\n\\n\" {} \"\\n\\nNo romacs stand-ins (--gnu-lisp). Close the window to quit.\\n\\n\")
                    (set-window-buffer (selected-window) (current-buffer)) (goto-char (point-max))
                    (set-window-point (selected-window) (point)))",
            lisp_string(&started.status()), lisp_string(&mode_line_note(started.gnu_mode_line)),
        ))?;
        return Ok(started);
    }
    load_gui_extensions(vm, dir)?;
    // Without bindings.el's `mode-line-format' every buffer shows the
    // labelled stand-in, which the user's init may replace; with it, a
    // visited file keeps GNU's.
    vm.eval_source(&format!("(setq romacs-gui-preserve-mode-line {})", if started.gnu_mode_line { "t" } else { "nil" }))?;
    if !started.gnu_mode_line {
        vm.eval_source(&format!("(set-default 'mode-line-format (append {STAND_IN_MODE_LINE} '(\"   Rum / VM\")))"))?;
    }
    Ok(Started { files: files.to_vec(), ..started })
}

/// startup.el `command-line`'s -Q (startup.el:1416): no init file, no site
/// file, no X resources, so no startup screen.  Evaluated before the
/// user's init would load, by the GUI's --loadup and the batch session.
pub const QUICK_START: &str = "(progn (setq init-file-user nil site-run-file nil inhibit-x-resources t)
  (put 'site-run-file 'standard-value '(nil)))";

/// What a session that is not -Q takes instead of [`QUICK_START`]: the
/// system's site-lisp directories before `load-path`, each with its
/// subdirs.el, as GNU's startup has them (lisp/session/romacs-site-lisp.el).
pub const SITE_LISP_START: &str = "(progn (require 'romacs-site-lisp) (romacs-site-lisp-start))";

/// A --loadup session's last steps before the user's init: -Q's settings
/// ([`QUICK_START`]) or else the site-lisp ([`SITE_LISP_START`]), then the
/// session's start of lisp/session/romacs-defaults.el:
/// its libraries' per-user files, and Romacs's interactive defaults unless
/// -Q, which keeps GNU's values; the init may override them or turn them
/// off with `romacs-defaults-mode`.
///
/// # Errors
/// Propagates signals from site Lisp, defaults or pre-init forms.
pub fn before_init(vm: &mut Vm, launch: Launch, quick: bool) -> Result<(), String> {
    if launch == Launch::Loadup {
        vm.eval_source(if quick { QUICK_START } else { SITE_LISP_START })?;
        vm.eval_source(&format!("(when (fboundp 'romacs-defaults-start) (romacs-defaults-start {}))",
                                if quick { "t" } else { "nil" }))?;
        vm.eval_source("(when (fboundp 'romacs-gui-loadup-before-init) (romacs-gui-loadup-before-init))")?;
    }
    Ok(())
}

/// The buffer --loadup shows where GNU shows its "*GNU Emacs*" startup
/// screen.  *scratch* stays GNU's: `initial-scratch-message` and whatever
/// the user's init wrote.
pub const STARTUP_SCREEN: &str = "*Romacs*";

/// --loadup's startup once the user's init has loaded, in startup.el's
/// order (lisp/session/romacs-gui-loadup.el): `command-line`'s end with
/// `after-init-hook`, `command-line-1` visiting the file arguments,
/// resolving `initial-buffer-choice`, showing the buffers and then the
/// startup screen, here [`STARTUP_SCREEN`], and `normal-top-level`'s
/// frame settings and startup hooks.
///
/// # Errors
/// Returns an error when a startup hook signals or the VM cannot visit
/// the arguments, select buffers or show the startup screen.
pub fn finish_loadup(vm: &mut Vm, started: &Started) -> Result<(), String> {
    vm.eval_source("(romacs-gui-loadup-after-init)")?;
    visit_startup_files(vm, &started.files)?;
    match vm.eval_source("(romacs-gui-loadup-command-line-1)")?.display()?.as_str() {
        "nil" => {}
        screen => startup_screen(vm, started, screen == "concise")?,
    }
    vm.eval_source("(romacs-gui-loadup-normal-top-level)")?;
    Ok(())
}

/// GNU startup.el's `display-startup-screen` (startup.el:2708): once, a
/// read-only [`STARTUP_SCREEN`] with the launch's status, shown as GNU
/// shows its screen, beside the visited buffers when CONCISE.  The screen
/// is `romacs-gui-loadup-startup-buffer`'s, which `romacs-landing-show`
/// brings back later.  The launch's status line goes to *Messages*.
fn startup_screen(vm: &mut Vm, started: &Started, concise: bool) -> Result<(), String> {
    let name = lisp_string(STARTUP_SCREEN);
    if vm.eval_source(&format!("(get-buffer {name})"))? != romacs_vm::Fixed::NIL {
        return Ok(());
    }
    vm.eval_source(&format!(
        "(progn
           (message \"%s\" {status})
           (romacs-gui-loadup-startup-screen (romacs-gui-loadup-startup-buffer {name}) {concise}))",
        status = lisp_string(&started.status()),
        concise = if concise { "t" } else { "nil" },
    ))?;
    Ok(())
}

fn mode_line_note(gnu: bool) -> String {
    if gnu { "Mode line: GNU's mode-line-format.".into() } else {
        "Mode line: mode-line-format is still buffer.c's \"%-\" after loadup (bindings.el did not reach it), so --gnu-lisp draws that.".into()
    }
}

/// The mode line used when `mode-line-format` keeps buffer.c's default
/// after loadup: the default launch loads no GNU Lisp, and under `--loadup`
/// bindings.el can stop before its default (see ledger/divergences GUI-ML1). Built from GNU's own
/// %-constructs in GNU's order (coding, modified, remote, buffer name,
/// position, line) and expanded by GNU's `display_mode_element`/`decode_mode_spec`;
/// the label says on screen that bindings.el did not load. [`workspace`] gives
/// each of its buffers its own copy with that buffer's tag appended.
pub const STAND_IN_MODE_LINE: &str =
    r#"'("-" "%z%*%+%@" "  " "%12b" "   " "%p L%l" "   " "[stand-in: no bindings.el]")"#;

/// The scratch buffer lists the commands bound at startup. SHOWCASE adds
/// an evaluations buffer beside it. A file argument gets the whole window.
fn workspace(vm: &mut Vm, started: &Started, showcase: bool) -> Result<(), String> {
    vm.eval_source(&format!("(setq romacs-gui-preserve-mode-line {})", if started.gnu_mode_line { "t" } else { "nil" }))?;
    let mode_line = if started.gnu_mode_line { "nil" } else { "t" };
    vm.eval_source(&format!(
        r#"(progn
  (set-buffer (get-buffer-create "*scratch*"))
  (erase-buffer)
  {screen}
  (setq romacs-gui-scratch-start (point))
  (when {mode_line}
    (set-default 'mode-line-format (append @STAND_IN_MODE_LINE@ '("   Rum / VM")))
    (make-local-variable 'mode-line-format)
    (setq mode-line-format (append @STAND_IN_MODE_LINE@ '("   Rum / VM"))))
  (set-window-buffer nil (current-buffer))
  (setq romacs-gui-welcome-window (selected-window))
  (set-window-point romacs-gui-welcome-window romacs-gui-scratch-start))"#,
        screen = screen_text(started, "\nType below; multibyte text works.\n\n"),
    ).replace("@STAND_IN_MODE_LINE@", STAND_IN_MODE_LINE))?;
    if !showcase {
        return Ok(());
    }
    show_evaluations(vm, started.launch, mode_line)
}

fn show_evaluations(vm: &mut Vm, launch: Launch, mode_line: &str) -> Result<(), String> {
    vm.eval_source(&format!(
        r#"(progn
  (setq romacs-gui-results-window (romacs-gui-split t))
  (set-buffer (get-buffer-create "*VM evaluations*"))
  (erase-buffer)
  (when {mode_line}
    (make-local-variable 'mode-line-format)
    (setq mode-line-format (append @STAND_IN_MODE_LINE@ '("   evaluated at startup"))))
  (romacs-gui-line "Evaluated by VM" 'font-lock-function-name-face)
  (insert "\n")
  (set-window-buffer romacs-gui-results-window (current-buffer)))"#,
    ).replace("@STAND_IN_MODE_LINE@", STAND_IN_MODE_LINE))?;
    for source in [
        "(+ 20 22)",
        "(let ((n 7)) (list (* n n) (+ n 1) (- n 1)))",
        "(substring \"Hello, κόσμε!\" 0)",
        "(progn (defun romacs-demo-sum (xs) (if xs (+ (car xs) (romacs-demo-sum (cdr xs))) 0)) (romacs-demo-sum '(3 5 8 13)))",
    ] {
        // Convert immediately to Rust-owned text. No unrooted Value survives an
        // allocation or another evaluation, including under a small GC floor.
        // The default launch aborts on a failing showcase form, as before
        // this lane; after loadup a form may reach GNU code the VM cannot
        // run yet, and the window shows the error instead.
        let printed = match vm.eval_source(source) {
            Ok(result) => format!("=> {}", result.display()?),
            Err(error) if launch != Launch::Workspace => format!("=> error: {error}"),
            Err(error) => return Err(format!("showcase evaluation {source}: {error}")),
        };
        let label = if source.starts_with("(progn") {
            "(romacs-demo-sum '(3 5 8 13))"
        } else {
            source
        };
        vm.eval_source(&format!(
            "(progn (romacs-gui-line {} 'romacs-code) (romacs-gui-line {} 'romacs-result) (insert \"\\n\"))",
            lisp_string(label), lisp_string(&printed),
        ))?;
    }
    let stats = vm.heap_stats();
    let sample = format!(
        "Heap sample after evaluation\n  {} live objects / {} bytes\n  {} allocations / {} collections\n",
        stats.live_objects, stats.live_bytes, stats.allocations, stats.collections,
    );
    vm.eval_source(&format!(
        "(progn (romacs-gui-line {} 'romacs-comment) (goto-char 1) (set-window-point romacs-gui-results-window 1) (select-window romacs-gui-welcome-window) (set-buffer (window-buffer (selected-window))) (goto-char romacs-gui-scratch-start) (set-window-point romacs-gui-welcome-window romacs-gui-scratch-start))",
        lisp_string(&sample),
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests;
