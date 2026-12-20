//! Session libraries and the GNU forms needed even without a complete loadup.
use super::{Launch, bundled_load_path, load_lisp, mark_phase, runtime_load_path};
use romacs_vm::Vm;

/// Romacs's Lisp a `--loadup` launch takes from its runtime tree before the
/// chain, on the VM's own `defun`: the session's startup steps and its
/// install command. Every library here and below is named as `load` names
/// it on the runtime tree's load path.
pub(super) const CHAIN_LISP: [&str; 2] = ["romacs-startup", "romacs-install-command"];

/// Romacs's layers after the chain that only define, in order, each group
/// where its Lisp test holds (None: always): icomplete, which its completion
/// defaults build on, and the session's command libraries.
const SESSION_DEFINITIONS: [(Option<&str>, &[&str]); 7] = [
    // GNU's icomplete, which lisp/completion/romacs-completion-defaults.el
    // requires and whose own require signals when a runtime lacks it. The
    // orderless and fzf completion styles, matched natively; styles any
    // init can name in `completion-styles', where the runtime has GNU's
    // completion.
    (Some("(require 'icomplete nil t)"), &["romacs-completion-candidates", "romacs-orderless", "romacs-fzf"]),
    // The session's command log is one each interactive process starts
    // itself (`romacs-usage-log-start').
    (None, &["romacs-buffer-switch", "romacs-key-hint", "romacs-term", "romacs-term-events", "vm/process",
             "romacs-usage-log"]),
    // Compiled Lisp made ahead while the session is idle, so a first
    // `require' finds its artifact (`romacs-precompile-start').
    (Some("(fboundp 'add-hook)"), &["romacs-precompile"]),
    // Layers are child frames, which GNU's frame.el makes. Pane chrome,
    // applied to the frame once the session is on its display
    // (romacs-gui-loadup.el), and the chrome colours layers use; the
    // renderer's options (cursor appearance); a bar where
    // text goes in, a block where it does not; Romacs's menus over layers
    // (one look, motion and keyboard model); its icons, in dired and
    // ibuffer too, and each pane's header, off until
    // `romacs-pane-header-mode' is enabled.
    (Some("(fboundp 'make-frame)"), &["romacs-chrome", "romacs-effects", "romacs-cursor", "romacs-layer",
                                      "romacs-popup", "romacs-icons", "romacs-icons-surfaces", "romacs-pane-header"]),
    // Vertical completion with the minibuffer in a layer, off until
    // `romacs-complete-mode' is enabled; evaluation results in a chip after
    // the sexp, off until `romacs-eval-chip-mode' is enabled.
    (Some("(and (fboundp 'make-frame) (featurep 'minibuffer))"), &["romacs-complete", "romacs-eval-chip"]),
    // The scheduler for animations drawn in buffer text, and the startup
    // screen's logo, its first client, where the chain gave them the GNU
    // Lisp they use (simple.el, nadvice.el, timer.el).
    (Some("(and (fboundp 'buffer-disable-undo) (fboundp 'add-function) (fboundp 'run-at-time) (fboundp 'make-composed-keymap))"),
     &["romacs-animate", "romacs-landing"]),
    // Romacs's interactive defaults and the GNU libraries they set, which
    // [`super::before_init`] turns on, where the chain's tree has those libraries
    // (elec-pair, the first, standing for them; a test's scratch tree may not).
    (Some("(require 'elec-pair nil t)"), &["romacs-defaults"]),
];

/// Romacs's editing commands and the libraries they visit and fontify
/// with, among the session's definitions, so a world holds them as its
/// own: the command loop's native dispatch asks that of
/// `romacs-delete-selection-before-command` (`command_loop/dispatch.rs`).
const EDITING_LISP: [&str; 4] = ["romacs-find-file", "romacs-editing", "romacs-project", "romacs-treesit"];

/// The standalone workspace has no GNU load path for transitive requires.
pub(super) const FONTIFY_LISP: [&str; 3] = ["romacs-fontify-setup", "romacs-fontify-worker", "romacs-fontify"];

/// Every file of Romacs's Lisp a `--loadup` launch loads from its tree but
/// the session's own (`start_session`), which a test's scratch tree stands
/// in for.
#[cfg(test)]
pub(super) fn launch_lisp() -> impl Iterator<Item = &'static str> {
    CHAIN_LISP.into_iter().chain(SESSION_DEFINITIONS.into_iter().flat_map(|(_, paths)| paths.iter().copied()))
        .chain(EDITING_LISP).chain(FONTIFY_LISP)
}

/// Romacs's layers after the chain that only define ([`SESSION_DEFINITIONS`]),
/// and its editing commands ([`EDITING_LISP`]). They read and set nothing of the process, so a world holds them with the
/// chain (world.rs); a source boot takes them after it. Dired is GNU's
/// dired.el here: the workspace's browser would shadow its autoloads and
/// its `defvar` of `dired-mode-map` would keep GNU's keys out.
///
/// # Errors
/// Returns an error if a library predicate signals, a missing GNU definition
/// cannot be recovered, or the VM cannot record a library error.
pub fn install_session_definitions(vm: &mut Vm, launch: Launch, dir: &std::path::Path) -> Result<(), String> {
    if launch != Launch::Loadup {
        return Ok(());
    }
    let own = bundled_load_path(dir)?;
    for (test, names) in SESSION_DEFINITIONS {
        let held = match test { None => true, Some(test) => vm.eval_source(test)? != romacs_vm::Fixed::NIL };
        if held {
            for name in names { load_lisp(vm, &own, name)?; }
        }
    }
    for name in EDITING_LISP.into_iter().chain(FONTIFY_LISP) { load_lisp(vm, &own, name)?; }
    // A chain that stopped short leaves GNU editing functions romacs-editing.el
    // calls undefined: each comes from the GNU file on the session's load
    // path that defines it, GNU's original tree's first.
    define_gnu_editing(vm, &runtime_load_path(dir)?)?;
    // Preload GUI startup definitions into the world (`romacs--dumping' skips
    // running `romacs-gui-loadup-start') so restored launches skip parsing them.
    if vm.eval_source("(and (fboundp 'romacs--dumping) (romacs--dumping) (fboundp 'normal-top-level))")? != romacs_vm::Fixed::NIL {
        load_lisp(vm, &own, "romacs-gui-loadup")?;
    }
    mark_phase("session-definitions");
    Ok(())
}

/// The workspace's editing commands, and the GNU functions they call from
/// the GNU files on the tree's load path SEARCH, which the workspace runs
/// none of.
pub(super) fn initialize_editing(vm: &mut Vm, search: &[std::path::PathBuf]) -> Result<(), String> {
    load_lisp(vm, search, "romacs-editing")?;
    define_gnu_editing(vm, search)
}

/// GNU's editing functions romacs-editing.el calls, by the GNU library that
/// defines each.
pub(super) const GNU_EDITING: [(&str, &[&str]); 3] = [
    ("subr", &["zerop", "plusp", "add-to-history", "ignore", "string=", "event-modifiers", "undefined"]),
    ("files", &["files--ensure-directory", "make-directory"]),
    ("simple", &["mark", "set-mark", "push-mark", "pop-mark", "push-mark-command", "pop-to-mark-command",
                    "set-mark-command", "beginning-of-buffer", "kill-new", "current-kill", "backward-word",
                    "kill-word", "backward-kill-word"]),
];

/// Spans of top-level forms, as `crate::loadup::form_spans` gives them.
type Spans = std::rc::Rc<Vec<crate::loadup::Span>>;

fn unique_form<'a>(
    source: &'a str, spans: &[crate::loadup::Span], heads: &[impl AsRef<str>],
) -> Option<&'a str> {
    let mut matching = spans.iter().map(|&(start, end, _)| &source[start..end]).filter(|form| {
        heads.iter().any(|head| form.strip_prefix(head.as_ref())
            .is_some_and(|tail| tail.starts_with(char::is_whitespace)))
    });
    let form = matching.next()?;
    matching.next().is_none().then_some(form)
}

/// Define each function of [`GNU_EDITING`] this VM lacks from its library
/// on SEARCH ([`gnu_source`]), read only for a library one is missing from.
/// A function is missing when unbound; the kill ring's also while it is
/// still the VM's native function, which GNU's replace, and `undefined'
/// while it is keyboard.el's stand-in (`romacs--undefined-stand-in').
pub(super) fn define_gnu_editing(vm: &mut Vm, search: &[std::path::PathBuf]) -> Result<(), String> {
    for (library, names) in GNU_EDITING {
        let mut missing = Vec::new();
        for name in names {
            let test = if matches!(*name, "kill-new" | "current-kill") {
                format!("(or (not (fboundp '{name})) (subrp (symbol-function '{name})))")
            } else if *name == "undefined" {
                "(or (not (fboundp 'undefined)) (eq (symbol-function 'undefined) romacs--undefined-stand-in))".to_owned()
            } else {
                format!("(not (fboundp '{name}))")
            };
            if vm.eval_source(&test)? != romacs_vm::Fixed::NIL { missing.push(*name); }
        }
        if missing.is_empty() { continue; }
        let (source, spans) = gnu_source(search, library)?;
        for name in missing {
            let prefixes = [format!("(defun {name}"), format!("(defvar {name}"), format!("(defalias '{name}")];
            let definition = unique_form(&source, &spans, &prefixes)
                .ok_or_else(|| format!("Expected one GNU editing definition: {name}"))?;
            vm.eval_source(definition)?;
        }
    }
    Ok(())
}

/// The GNU library LIBRARY where `load` finds it on SEARCH, as the file
/// holds it now, read through the host (a world built with it goes stale
/// when it changes), with its
/// top-level forms' spans (`crate::loadup::form_spans`): scanned again only
/// when its text differs from the last scan's on this thread, as editing
/// and coding take forms from the same large files (subr.el, files.el) for
/// every workspace.
pub(super) fn gnu_source(search: &[std::path::PathBuf], library: &str) -> Result<(std::rc::Rc<String>, Spans), String> {
    type Scans = std::collections::HashMap<std::path::PathBuf, (std::rc::Rc<String>, Spans)>;
    thread_local! { static SCANS: std::cell::RefCell<Scans> = std::cell::RefCell::default(); }
    let path = crate::lisp_layout::locate(search, library).ok_or_else(|| format!("{library}: no such library on the load path"))?;
    let source = romacs_vm::host::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let scanned = SCANS.with(|scans| scans.borrow().get(&path).filter(|(text, _)| **text == source).cloned());
    if let Some(scanned) = scanned { return Ok(scanned); }
    let source = std::rc::Rc::new(source);
    let spans = std::rc::Rc::new(crate::loadup::form_spans(&source)?);
    SCANS.with(|scans| scans.borrow_mut().insert(path, (source.clone(), spans.clone())));
    Ok((source, spans))
}

const CODING_FORMS: &[(&str, &[&str])] = &[
    ("byte-run", &[
        "(defalias 'function-put", "(defalias 'byte-run--set-speed",
        "(defmacro eval-and-compile", "(defmacro defsubst",
    ]),
    ("subr", &[
        "(defun caar", "(defmacro ignore-errors", "(defsubst string-match-p", "(defun ensure-list",
    ]),
    ("files", &[
        "(defvar find-file-literally", "(put 'find-file-literally",
        "(defvar inhibit-local-variables-regexps", "(defvar inhibit-local-variables-suffixes",
        "(defvar inhibit-local-variables-ignore-case", "(defun inhibit-local-variables-p",
        "(defvar file-name-version-regexp", "(defun file-name-sans-versions",
        "(defvar file-auto-mode-skip", "(defun set-auto-mode-1",
    ]),
    ("mule-util", &["(defmacro with-coding-priority"]),
    ("mule", &[
        "(defun define-coding-system", "(defun coding-system-type",
        "(defun coding-system-category", "(defun coding-system-get", "(defun coding-system-equal",
        "(defvar-local buffer-file-coding-system-explicit",
        "(defcustom auto-coding-alist", "(defcustom auto-coding-regexp-alist",
        "(defun auto-coding-regexp-alist-lookup", "(defvar auto-coding-file-name",
        "(defcustom auto-coding-functions", "(defvar set-auto-coding-for-load",
        "(defun auto-coding-alist-lookup",
        "(put 'enable-character-translation 'permanent-local",
        "(put 'enable-character-translation 'safe-local-variable",
        "(defun find-auto-coding", "(defun set-auto-coding", "(setq set-auto-coding-function",
        "(defun after-insert-file-set-coding", "(defun find-new-buffer-file-coding-system",
        "(defun sgml-xml-auto-coding-function", "(defun sgml-html-meta-auto-coding-function",
    ]),
    ("mule-conf", &[
        "(define-coding-system-alias 'binary", "(define-coding-system-alias 'unix",
        "(define-coding-system-alias 'dos", "(define-coding-system-alias 'mac",
        "(define-coding-system 'prefer-utf-8", "(define-coding-system 'raw-text",
        "(define-coding-system 'no-conversion-multibyte", "(define-coding-system 'iso-latin-1",
        "(define-coding-system-alias 'iso-8859-1", "(define-coding-system-alias 'latin-1",
        "(define-coding-system 'utf-8", "(define-coding-system 'utf-8-with-signature",
        "(define-coding-system 'utf-8-auto", "(define-coding-system-alias 'mule-utf-8",
        "(define-coding-system-alias 'cp65001", "(define-coding-system 'utf-8-emacs",
        "(define-coding-system-alias 'emacs-internal",
        "(aset latin-extra-code-table ?\\221", "(aset latin-extra-code-table ?\\222",
        "(aset latin-extra-code-table ?\\223", "(aset latin-extra-code-table ?\\224",
        "(aset latin-extra-code-table ?\\225", "(aset latin-extra-code-table ?\\226",
    ]),
    ("mule-cmds", &[
        "(defun coding-system-change-eol-conversion", "(defun coding-system-change-text-conversion",
        "(defvar sort-coding-systems-predicate", "(defun sort-coding-systems",
        "(defun find-coding-systems-region", "(defvar last-coding-system-specified",
        "(defvar select-safe-coding-system-accept-default-p",
        "(defun select-safe-coding-system", "(setq select-safe-coding-system-function",
        "(defvar language-info-alist", "(defun get-language-info",
        "(defcustom current-language-environment",
    ]),
];

/// The workspace's file coding: without loadup only coding.c's built-in
/// systems exist, so a visit of UTF-8 text would find nothing. Evaluate,
/// verbatim from the pinned mirror, mule.el's `define-coding-system` and
/// visit bookkeeping and mule-conf.el's fundamental, Latin-1 and UTF-8
/// definitions. Visiting and saving then choose codings as GNU does:
/// mule.el's `set-auto-coding` (BOM signatures, `coding:` cookies and
/// `auto-coding-functions`) is `set-auto-coding-function`, and mule-cmds.el's
/// `select-safe-coding-system` is `select-safe-coding-system-function`, with
/// the byte-run.el, subr.el, files.el and mule-util.el helpers they call. Finally
/// romacs-coding.el sets the state GNU's locale startup reaches. Each head
/// names exactly one top-level form of its library on SEARCH.
pub(super) fn initialize_coding(vm: &mut Vm, search: &[std::path::PathBuf]) -> Result<(), String> {
    for &(library, heads) in CODING_FORMS {
        let (source, spans) = gnu_source(search, library)?;
        for head in heads {
            let form = unique_form(&source, &spans, &[*head])
                .ok_or_else(|| format!("Expected one GNU coding form: {head}"))?;
            vm.eval_source(form)?;
        }
    }
    load_lisp(vm, search, "romacs-coding")
}
