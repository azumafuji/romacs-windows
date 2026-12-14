//! Pick GNU commands or their stand-ins, then show the resulting bindings.
use super::{Started, lisp_string};
use romacs_vm::Vm;
use std::fmt::Write as _;

/// Every romacs stand-in: (key, GNU's command for it in GNU's global map,
/// romacs's command). After loadup, a key gets GNU's command only if loadup
/// DEFINED it (it was unbound, or bound to something else, before loadup ran
/// GNU's files); otherwise the romacs command, which names itself
/// `romacs-...` in every command reply so it can never read as GNU's.
pub const STAND_INS: [(&str, &str, &str); 13] = [
    ("[14]", "next-line", "romacs-gui-next-line"),
    ("[down]", "next-line", "romacs-gui-next-line"),
    ("[16]", "previous-line", "romacs-gui-previous-line"),
    ("[up]", "previous-line", "romacs-gui-previous-line"),
    ("[24 50]", "split-window-below", "romacs-gui-split-below"),
    ("[24 51]", "split-window-right", "romacs-gui-split-right"),
    ("[24 48]", "delete-window", "romacs-gui-delete-window"),
    ("[24 49]", "delete-other-windows", "romacs-gui-delete-other-windows"),
    ("[24 111]", "other-window", "romacs-gui-other-window"),
    ("[24 3]", "save-buffers-kill-terminal", "romacs-gui-quit"),
    ("[24 5]", "eval-last-sexp", "romacs-gui-eval-last-sexp"),
    ("[21]", "universal-argument", "romacs-universal-argument"),
    // Without files.el, romacs-gui-save-buffer uses `write-region'.
    ("[24 19]", "save-buffer", "romacs-gui-save-buffer"),
];

/// Which command each stand-in key ended up with.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub key: &'static str,
    pub gnu: &'static str,
    /// True: GNU's command, defined by GNU's Lisp during loadup.
    pub gnu_defined: bool,
}

/// Snapshot, before GNU's files load, what each GNU command name meant, so
/// "loadup defined it" is decided by identity, not by `fboundp` (Romacs defines
/// some GNU names natively, and those are not GNU's Lisp).
pub(super) fn snapshot_gnu_commands(vm: &mut Vm) -> Result<(), String> {
    // No mapcar: Romacs's Lisp prelude is not installed yet in this order.
    let entries: Vec<String> = STAND_INS.iter()
        .map(|s| format!("(cons '{0} (and (fboundp '{0}) (symbol-function '{0})))", s.1)).collect();
    vm.eval_source(&format!("(setq romacs-gui--before-loadup (list {}))", entries.join(" ")))?;
    Ok(())
}

/// Bind every stand-in key: GNU's command where loadup defined it, else
/// romacs's. Calls the preloaded `romacs-gui--bind-journey-keys` helper when
/// present so GUI launches avoid compiling a per-key form.
pub(super) fn bind_journey_keys(vm: &mut Vm, after_loadup: bool) -> Result<Vec<Binding>, String> {
    let specs: Vec<String> = STAND_INS.iter()
        .map(|&(key, gnu, romacs)| format!("({key} {gnu} {romacs})")).collect();
    let after = if after_loadup { "t" } else { "nil" };
    let bytes = vm.eval_source(&format!("(romacs-gui--bind-journey-keys '({}) {after})", specs.join(" ")))?.bytes()?.to_vec();
    if !after_loadup {
        vm.eval_source("(let ((m (current-global-map))) \
            (define-key m [24 107] 'romacs-gui-kill-buffer) (define-key m [24 6] 'find-file) \
            (define-key m [24 98] 'switch-to-buffer) (define-key m [24 100] 'dired) \
            (define-key m [27 120] 'execute-extended-command) (define-key m [134217848] 'execute-extended-command))")?;
    }
    Ok(STAND_INS.iter().enumerate().map(|(i, &(key, gnu, _))| Binding {
        key, gnu, gnu_defined: after_loadup && bytes.get(i) == Some(&b'1'),
    }).collect())
}

/// Forms inserting the launch's status into the current buffer: per key,
/// whether GNU or romacs runs it, with HELP after the status.
pub(super) fn screen_text(started: &Started, help: &str) -> String {
    let mut by_gnu: Vec<String> = vec![];
    let mut stand_in: Vec<String> = vec![];
    for b in &started.bindings {
        let entry = format!("{} {}", key_label(b.key), b.gnu);
        if b.gnu_defined { by_gnu.push(entry) } else { stand_in.push(entry) }
    }
    by_gnu.dedup();
    stand_in.dedup();
    let list = |items: &[String]| if items.is_empty() { "  (none)\n".to_owned() } else {
        let mut text = String::new();
        for item in items { let _ = writeln!(text, "  {item}"); }
        text
    };
    format!(
        r#"(romacs-gui-line "romacs / VM" 'font-lock-function-name-face)
  (romacs-gui-line {status} 'romacs-comment)
  (insert {help})
  (romacs-gui-line "GNU COMMANDS (C in GNU, Rust here)" 'font-lock-function-name-face)
  (insert "C-f C-b  char      C-a C-e  line      C-d  delete\n\n")
  (romacs-gui-line "GNU'S LISP COMMANDS, LOADED BY LOADUP" 'font-lock-function-name-face)
  (insert {by_gnu} "\n")
  (romacs-gui-line "ROMACS STAND-INS (GNU'S COMMAND DID NOT LOAD)" 'font-lock-function-name-face)
  (insert {stand_in} "  DEL  delete back (delete-backward-char)\n\n")
  (romacs-gui-line "FILES AND BUFFERS" 'font-lock-function-name-face)
  (insert "C-x C-f  find local file       C-x b  switch buffer\n")
  (insert "M-x  run interactive command by name     C-x d  browse directory\n")
  (insert "TAB completes; M-p/M-n history; C-g cancels. Local UTF-8 paths.\n")
  (insert "Dired: n/p move, RET open, ^ parent, g refresh, q return.\n\n")
  (romacs-gui-line "NOT YET" 'font-lock-function-name-face)
  (insert "M-< M->: need simple.el.\n")
  (insert "Errors show GNU's message below; the session survives.\n\n")"#,
        status = lisp_string(&started.status()),
        help = lisp_string(help),
        by_gnu = lisp_string(&list(&by_gnu)),
        stand_in = lisp_string(&list(&stand_in)),
    )
}

fn key_label(key: &str) -> String {
    let inner = key.trim_matches(|c| c == '[' || c == ']');
    inner.split(' ').map(|k| match k.parse::<u32>() {
        Ok(n) if n < 32 => format!("C-{}", char::from_u32(n + 96).unwrap_or('?')),
        Ok(n) => char::from_u32(n).map(String::from).unwrap_or_default(),
        Err(_) => format!("<{k}>"),
    }).collect::<Vec<_>>().join(" ")
}
