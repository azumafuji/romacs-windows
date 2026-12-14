//! Romacs's interactive defaults (lisp/session/romacs-defaults.el, ledger/divergences
//! VM2-OOB-DEFAULTS) on the real --loadup chain with a window system: a
//! session turns them on before the user's init, as standard values, the
//! modes the first frame does not need before its first command (whose
//! prompt has the saved history) unless the init toggled them: typing
//! pairs delimiters, and C-x o o inserts o as in GNU (repeat-mode stays
//! off); `romacs-defaults-mode' off
//! gives every option GNU's standard value back but one the init set
//! itself; -Q never turns them on. Unsaved buffers are checkpointed when
//! idle instead of auto-saved (lisp/session/romacs-checkpoint.el): no
//! `#NAME#` file and no auto-save directory, until a buffer turns
//! `auto-save-mode' on.
use romacs_vm_gui::{command, fonts, grammars, presentation, startup};
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use std::collections::VecDeque;
#[path = "support/home.rs"]
mod home;

fn printed(vm: &mut Vm, source: &str) -> String {
    vm.eval_source(source).and_then(romacs_vm::Local::display).unwrap_or_else(|e| format!("VM-ERROR {e}"))
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

/// Type TEXT as the GUI's outer loop runs each key's command.
fn typed(vm: &mut Vm, text: &str) {
    let (mut commands, mut presentation) = (command::Commands::default(), presentation::Presentation::default());
    for c in text.chars() {
        presentation.command(vm, &mut commands, CommandEvent::Character(c as i64)).unwrap();
    }
}

/// The keys a prompt reads, as the GUI delivers them.
struct Keys(VecDeque<HostEvent>);
impl HostInput for Keys {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.0.pop_front().ok_or_else(|| "oob input exhausted".into())
    }
}

/// A --loadup session on a window system in a private HOME, whose saved
/// minibuffer history holds one command and recent files one file, up to
/// the user's init, started
/// with -Q when QUICK; and its HOME.
fn session(name: &str, quick: bool) -> (Vm, std::path::PathBuf) {
    grammars::register();
    let mut vm = Vm::new();
    vm.set_frame_geometry(1280, 800, 20, 10).unwrap();
    vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
    let home = home::private_home(&mut vm, &format!("oob-{name}"));
    std::fs::create_dir_all(home.join("config/romacs")).unwrap();
    std::fs::write(home.join("config/romacs/history"), "(setq extended-command-history '(\"oob-history-command\"))\n").unwrap();
    std::fs::write(home.join("config/romacs/recentf.eld"), "(setq recentf-list '(\"/oob/kept.txt\"))\n").unwrap();
    startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
    startup::before_init(&mut vm, startup::Launch::Loadup, quick).unwrap();
    (vm, home)
}

/// Each setting's option: whether it has the setting's value, and whether
/// that is its standard value.
const SETTINGS: &str = "(mapcar (lambda (setting)
    (let ((value (eval (cadr setting) t)))
      (list (car setting) (equal (default-value (car setting)) value)
            (equal (eval (car (get (car setting) 'standard-value)) t) value))))
  romacs-defaults-settings)";

/// The options that differ from their standard value, as the value.
const NOT_STANDARD: &str = "(delq nil (mapcar (lambda (setting)
    (unless (equal (default-value (car setting)) (eval (car (get (car setting) 'standard-value)) t))
      (cons (car setting) (default-value (car setting)))))
  romacs-defaults-settings))";

/// The modes and options a user sees, by name.
const SEEN: &str = "(list electric-pair-mode savehist-mode save-place-mode recentf-mode repeat-mode
  global-auto-revert-mode column-number-mode which-key-mode which-key-popup-type
  save-interprogram-paste-before-kill kill-do-not-save-duplicates read-extended-command-predicate
  imenu-auto-rescan imenu-flatten blink-cursor-mode)";

/// Whether buffers are auto-saved, whether they are checkpointed, and
/// whether a session's end settles its checkpoint.
const CHECKPOINTS: &str = "(list auto-save-default (bound-and-true-p romacs-checkpoint-mode)
  (and (memq 'romacs-checkpoint--at-exit kill-emacs-hook) t))";

fn pair(vm: &mut Vm, name: &str) -> String {
    vm.eval_source(&format!("(switch-to-buffer (get-buffer-create {}))", quoted(name))).unwrap();
    typed(vm, "(a");
    printed(vm, "(list (buffer-string) (point))")
}

/// C-x o o in two windows: whether the first window is selected again,
/// what the buffer holds, and any post-command-hook error logged.
fn repeat(vm: &mut Vm, name: &str) -> String {
    vm.eval_source(&format!("(progn (delete-other-windows) (switch-to-buffer (get-buffer-create {}))
        (split-window) (setq oob-first (selected-window)))", quoted(name))).unwrap();
    typed(vm, "\x18oo");
    printed(vm, "(list (eq (selected-window) oob-first) (buffer-string)
        (with-current-buffer \"*Messages*\" (save-excursion (goto-char (point-min))
          (and (search-forward \"Error in post-command-hook\" nil t) t))))")
}

#[test]
fn an_interactive_session_turns_the_defaults_on_and_the_switch_turns_them_off() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, home) = session("on", false);
        let config = format!("{}/", home.join("config/romacs").display());
        let mut report = vec![];
        report.push(printed(&mut vm, "(list window-system romacs-defaults-mode (eval (car (get 'romacs-defaults-mode 'standard-value)) t))"));
        // The init turns one of the modes the first frame does not need
        // off; none of them is on before the first command.
        vm.eval_source("(global-auto-revert-mode -1)").unwrap();
        // A file the command line visits before the first command.
        let visited = home.join("visited.txt");
        std::fs::write(&visited, "visited\n").unwrap();
        vm.eval_source(&format!("(find-file-noselect {})", quoted(&visited.display().to_string()))).unwrap();
        report.push(printed(&mut vm, "(list savehist-mode recentf-mode repeat-mode global-auto-revert-mode which-key-mode
            (mapcar #'car (reverse romacs-defaults--pending)))"));
        // The first command, M-x, already reads the saved history: M-p RET
        // runs the command it holds.
        vm.eval_source("(defun oob-history-command () (interactive) (setq oob-history-ran t))").unwrap();
        vm.set_host_input(Some(Box::new(Keys(VecDeque::from([
            HostEvent::Key(CommandEvent::Character((1 << 27) | 'p' as i64)),
            HostEvent::Key(CommandEvent::Character(10)),
        ])))));
        let (mut commands, mut presentation) = (command::Commands::default(), presentation::Presentation::default());
        presentation.command(&mut vm, &mut commands, CommandEvent::Character((1 << 27) | 'x' as i64)).unwrap();
        report.push(printed(&mut vm, &format!("(list (bound-and-true-p oob-history-ran) savehist-mode romacs-defaults--pending
            (and (member (recentf-expand-file-name {}) recentf-list) t))", quoted(&visited.display().to_string()))));
        report.push(printed(&mut vm, SEEN));
        report.push(printed(&mut vm, CHECKPOINTS));
        // Every setting is its option's standard value, and set, but the
        // mode the init turned off.
        report.push(printed(&mut vm, &format!("(delq nil (mapcar (lambda (s) (unless (and (nth 1 s) (nth 2 s)) (car s))) {SETTINGS}))")));
        // The per-user files and directories are this session's.
        report.push(printed(&mut vm, &format!("(let ((dir {}))
            (list (file-in-directory-p savehist-file dir) (file-in-directory-p recentf-save-file dir)
                  (file-in-directory-p save-place-file dir) (equal backup-directory-alist (list (cons \".\" (concat dir \"backups/\"))))
                  (equal (car (last auto-save-file-name-transforms)) (list \".*\" (concat dir \"auto-save/\") t))
                  (file-directory-p (concat dir \"auto-save/\"))))", quoted(&config))));
        report.push(pair(&mut vm, "on"));
        report.push(repeat(&mut vm, "repeat-on"));
        // The init changes one option, then turns the defaults off: that
        // option keeps its value, every other has GNU's standard value.
        vm.eval_source("(setq kill-do-not-save-duplicates 'mine) (romacs-defaults-mode -1)").unwrap();
        report.push(printed(&mut vm, SEEN));
        report.push(printed(&mut vm, CHECKPOINTS));
        report.push(printed(&mut vm, NOT_STANDARD));
        report.push(pair(&mut vm, "off"));
        report.push(repeat(&mut vm, "repeat-off"));
        report
    }).unwrap().join().unwrap();
    assert_eq!(report, [
        "(pgtk t t)",
        "(nil t nil nil t (savehist-mode global-auto-revert-mode omarchy-mode romacs-checkpoint-mode))",
        "(t t nil t)",
        "(t t t t nil nil t t custom t t command-completion-default-include-p t prefix nil)",
        "(nil t t)",
        "(global-auto-revert-mode)",
        "(t t t t t nil)",
        "(\"(a)\" 3)",
        "(nil \"o\" nil)",
        "(nil nil nil nil nil nil nil nil side-window nil mine nil nil nil t)",
        "(t nil nil)",
        "((kill-do-not-save-duplicates . mine))",
        "(\"(a\" 3)",
        "(nil \"o\" nil)",
    ]);
}

/// An init that turns the modes off keeps what they keep: the saved recent
/// files, and the `echo-keystrokes` which-key found.
#[test]
fn an_init_turning_the_modes_off_keeps_their_state() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, _) = session("init-off", false);
        vm.eval_source("(recentf-mode -1) (which-key-mode -1) (setopt savehist-mode nil)").unwrap();
        let mut report = vec![printed(&mut vm, "(list (with-temp-buffer (insert-file-contents recentf-save-file)
            (and (search-forward \"/oob/kept.txt\" nil t) t))
            (and (numberp echo-keystrokes) (equal echo-keystrokes which-key--echo-keystrokes-backup))
            recentf-mode which-key-mode)")];
        typed(&mut vm, "a");
        report.push(printed(&mut vm, "(list savehist-mode repeat-mode global-auto-revert-mode romacs-defaults--pending)"));
        report
    }).unwrap().join().unwrap();
    assert_eq!(report, ["(t t nil nil)", "(nil nil t nil)"]);
}

#[test]
fn a_quick_session_keeps_gnus_values() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, home) = session("quick", true);
        vec![
            printed(&mut vm, "(list init-file-user romacs-defaults-mode)"),
            printed(&mut vm, SEEN),
            printed(&mut vm, CHECKPOINTS),
            printed(&mut vm, NOT_STANDARD),
            printed(&mut vm, &format!("(file-exists-p {})", quoted(&home.join("config/romacs/auto-save").display().to_string()))),
            // The libraries' per-user files are this session's, -Q or not.
            printed(&mut vm, &format!("(seq-every-p (lambda (file) (file-in-directory-p file {}))
                (list savehist-file save-place-file recentf-save-file))", quoted(&home.join("config/romacs").display().to_string()))),
            // Turned on and off again before the first command: the
            // modes it would have turned on later stay off.
            printed(&mut vm, "(progn (romacs-defaults-mode 1) (romacs-defaults-mode -1) nil)"),
            pair(&mut vm, "quick"),
            printed(&mut vm, "(list savehist-mode recentf-mode repeat-mode global-auto-revert-mode which-key-mode romacs-defaults--pending)"),
        ]
    }).unwrap().join().unwrap();
    assert_eq!(report, [
        "(nil nil)",
        "(nil nil nil nil nil nil nil nil side-window nil nil nil nil nil t)",
        "(t nil nil)",
        "nil",
        "nil",
        "t",
        "nil",
        "(\"(a\" 3)",
        "(nil nil nil nil nil nil)",
    ]);
}

/// A VC log shows the whole history in an interactive session, and C-g
/// stops one that is still arriving, keeping its text; -Q keeps GNU's limit
/// and GNU's C-g.  vc.el is not loaded until the end, as in a session.
#[test]
fn logs_show_the_whole_history_and_c_g_stops_one_arriving() {
    const LIMITS: &str = "(list vc-log-show-limit (eval (car (get 'vc-log-show-limit 'standard-value)) t))";
    const LOG: &str = "(with-current-buffer (get-buffer-create \"*oob-log*\")
        (log-view-mode)
        (let ((inhibit-read-only t)) (insert \"arrived\\n\"))
        (setq oob-log (make-process :name \"oob-log\" :buffer (current-buffer) :command '(\"sleep\" \"30\") :sentinel #'ignore))
        (command-remapping 'keyboard-quit))";
    const STOPPED: &str = "(with-current-buffer \"*oob-log*\"
        (call-interactively (command-remapping 'keyboard-quit))
        (while (process-live-p oob-log) (accept-process-output oob-log 0.01))
        (list (process-status oob-log) (buffer-string) (command-remapping 'keyboard-quit)))";
    // A process kept after it exits is not a log still arriving.
    const RETAINED: &str = "(with-current-buffer \"*oob-log*\"
        (let ((delete-exited-processes nil))
          (setq oob-log (make-process :name \"oob-done\" :buffer (current-buffer) :command '(\"true\") :sentinel #'ignore))
          (while (process-live-p oob-log) (accept-process-output oob-log 0.01))
          (prog1 (list (and (get-buffer-process (current-buffer)) t) (command-remapping 'keyboard-quit) (romacs-defaults-log-stop))
            (delete-process oob-log))))";
    let loaded = format!("(progn (require 'vc) {LIMITS})");
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, _) = session("log", false);
        let on = [LIMITS, LOG, STOPPED, RETAINED, &loaded].map(|form| printed(&mut vm, form));
        // A limit set before vc.el loads, here and with -Q; the switch
        // leaves it, and gives an untouched option GNU's value.
        let (mut vm, _) = session("log-set", false);
        let set = ["(progn (setopt vc-log-show-limit 1000) nil)", "(progn (romacs-defaults-mode -1) nil)", &loaded]
            .map(|form| printed(&mut vm, form));
        let (mut vm, _) = session("log-off", false);
        let off = ["(progn (romacs-defaults-mode -1) nil)", &loaded].map(|form| printed(&mut vm, form));
        let (mut vm, _) = session("log-quick", true);
        let quick = [LIMITS, LOG, "(progn (delete-process oob-log) nil)", "(progn (setopt vc-log-show-limit 7) nil)", &loaded]
            .map(|form| printed(&mut vm, form));
        (on, set, off, quick)
    }).unwrap().join().unwrap();
    assert_eq!(report.0, ["(0 0)", "romacs-defaults-log-stop", "(signal \"arrived\\n\" nil)", "(t nil nil)", "(0 0)"]);
    assert_eq!(report.1, ["nil", "nil", "(1000 500)"]);
    assert_eq!(report.2, ["nil", "(500 500)"]);
    assert_eq!(report.3, ["(500 500)", "nil", "nil", "nil", "(7 500)"]);
}

/// Programming buffers number their lines relative to point, the current
/// line by its own number; text, Org and special buffers do not.  The
/// switch takes only its own hook away: a user's `prog-mode-hook` entry
/// stays, the numbers it turned on go, and the option is GNU's again.
#[test]
fn programming_buffers_number_their_lines_relatively() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, _home) = session("numbers", false);
        let numbers = "(mapcar (lambda (mode)
            (with-current-buffer (get-buffer-create (format \"n-%s\" mode)) (funcall mode)
              (list mode display-line-numbers)))
            '(emacs-lisp-mode js-mode text-mode org-mode special-mode))";
        let mut report = vec![printed(&mut vm, "(list display-line-numbers-type display-line-numbers-current-absolute
            (and (memq 'romacs-defaults--line-numbers prog-mode-hook) t))")];
        report.push(printed(&mut vm, numbers));
        vm.eval_source("(add-hook 'prog-mode-hook #'oob-user-hook) (defun oob-user-hook () (setq-local oob-user-ran t))
            (romacs-defaults-mode -1)").unwrap();
        report.push(printed(&mut vm, "(list display-line-numbers-type (memq 'romacs-defaults--line-numbers prog-mode-hook)
            (and (memq 'oob-user-hook prog-mode-hook) t) (with-current-buffer \"n-emacs-lisp-mode\" display-line-numbers))"));
        report.push(printed(&mut vm, "(with-current-buffer (get-buffer-create \"n-after\") (emacs-lisp-mode)
            (list display-line-numbers (bound-and-true-p oob-user-ran)))"));
        report
    }).unwrap().join().unwrap();
    assert_eq!(report, [
        "(relative t t)",
        "((emacs-lisp-mode relative) (js-mode relative) (text-mode nil) (org-mode nil) (special-mode nil))",
        "(t nil t nil)",
        "(nil t)",
    ]);
}

/// Long lines wrap at words in text, Org and code buffers, while a list
/// keeps truncating (VM2-WRAP-DEFAULT); the switch and -Q give GNU's back.
#[test]
fn long_lines_wrap_at_words_and_lists_truncate() {
    let wraps = "(mapcar (lambda (mode)
        (with-current-buffer (get-buffer-create (format \"w-%s\" mode)) (funcall mode)
          (list mode truncate-lines word-wrap (and visual-line-mode t))))
        '(text-mode org-mode emacs-lisp-mode tabulated-list-mode))";
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, _home) = session("wrap", false);
        let mut report = vec![printed(&mut vm, "(list global-visual-line-mode truncate-partial-width-windows)")];
        report.push(printed(&mut vm, wraps));
        vm.eval_source("(mapc #'kill-buffer (match-buffers \"\\\\`w-\")) (romacs-defaults-mode -1)").unwrap();
        report.push(printed(&mut vm, wraps));
        let (mut quick, _home) = session("wrap-quick", true);
        report.push(printed(&mut quick, wraps));
        report
    }).unwrap().join().unwrap();
    let gnu = "((text-mode nil nil nil) (org-mode t nil nil) (emacs-lisp-mode nil nil nil) (tabulated-list-mode t nil nil))";
    assert_eq!(report, [
        "(t nil)",
        "((text-mode nil t t) (org-mode nil t t) (emacs-lisp-mode nil t t) (tabulated-list-mode t t nil))",
        gnu,
        gnu,
    ]);
}

/// `use-package' forms show in a Lisp buffer's imenu under "Packages"
/// (`use-package-enable-imenu-support'); the switch takes the entry away.
#[test]
fn use_package_forms_are_in_imenu() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, _home) = session("imenu", false);
        let packages = "(progn (require 'lisp-mode)
            (list use-package-enable-imenu-support
                  (and (assoc \"Packages\" lisp-imenu-generic-expression) t)))";
        let mut report = vec![printed(&mut vm, packages)];
        vm.eval_source("(romacs-defaults-mode -1)").unwrap();
        report.push(printed(&mut vm, packages));
        report
    }).unwrap().join().unwrap();
    assert_eq!(report, ["(t t)", "(nil nil)"]);
}

/// Files of the languages whose grammars Romacs ships open in their
/// tree-sitter modes, with or without Romacs's defaults
/// (lisp/progmodes/romacs-ts-modes.el), and the regex mode's hook runs.
#[test]
fn files_of_bundled_languages_open_in_their_ts_modes() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, home) = session("treesit", false);
        let files: Vec<String> = ["x.rs", "x.py", "x.c", "x.json", "x.java", "x.kt", "x.kts"].iter().map(|name| {
            let path = home.join(name);
            std::fs::write(&path, "\n").unwrap();
            quoted(&path.display().to_string())
        }).collect();
        let visit = format!("(mapcar (lambda (file) (with-current-buffer (find-file-noselect file)
              (prog1 (list (file-name-extension file) major-mode (mapcar #'treesit-parser-language (treesit-parser-list)))
                (kill-buffer))))
            (list {}))", files.join(" "));
        let mut report = vec![printed(&mut vm, &visit)];
        vm.eval_source("(romacs-defaults-mode -1)").unwrap();
        report.push(printed(&mut vm, &visit));
        report.push(printed(&mut vm, &format!("(let (ran) (add-hook 'python-mode-hook (lambda () (push major-mode ran)))
            (kill-buffer (find-file-noselect {})) ran)", files[1])));
        report
    }).unwrap().join().unwrap();
    assert_eq!(report, [
        r#"(("rs" rust-ts-mode (rust)) ("py" python-ts-mode (python)) ("c" c-ts-mode (c)) ("json" json-ts-mode (json)) ("java" java-ts-mode (java)) ("kt" kotlin-ts-mode (kotlin)) ("kts" kotlin-ts-mode (kotlin)))"#,
        r#"(("rs" rust-ts-mode (rust)) ("py" python-ts-mode (python)) ("c" c-ts-mode (c)) ("json" json-ts-mode (json)) ("java" java-ts-mode (java)) ("kt" kotlin-ts-mode (kotlin)) ("kts" kotlin-ts-mode (kotlin)))"#,
        "(python-ts-mode)",
    ]);
}

/// An interactive session writes no `.#NAME` lock file beside a file it
/// edits: not at the first change, a save, a kill, or a warm restore's
/// relock (`create-lockfiles` nil). A buffer that turns `lock-file-mode`
/// on gets GNU's lock; another editor's lock is still read by
/// `file-locked-p`, and is left in place; nil asks nothing, as in GNU.
#[test]
fn an_edited_file_gets_no_lock_file_beside_it() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, home) = session("locks", false);
        let dir = home.join("edited");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] { std::fs::write(dir.join(name), "text\n").unwrap(); }
        vm.eval_source(&format!("(progn (require 'warm-restart) (require 'cl-lib)
            (setq oob-dir {})
            (defun oob-locks () (directory-files oob-dir nil \"\\\\`\\\\.#\"))
            (defun oob-file (name) (expand-file-name name oob-dir))
            ;; Kill the current buffer, modified or not, answering the interactive
            ;; session's question (`kill-buffer--possibly-save') yes.
            (defun oob-kill ()
              (cl-letf (((symbol-function 'kill-buffer--possibly-save) #'always)) (kill-buffer)))
            ;; The lock files present right after each `lock-file' call.
            (defvar oob-seen nil)
            (advice-add 'lock-file :after (lambda (&rest _) (push (oob-locks) oob-seen)))
            ;; `lock-file' ran, and no lock file was there after any call.
            (defun oob-none-seen () (and oob-seen (cl-every #'null oob-seen) t)))", quoted(&format!("{}/", dir.display())))).unwrap();
        let steps = [
            "(default-value 'create-lockfiles)",
            // The first change of a.txt, then its save; `lock-file' is the
            // Lisp call both make, so its advice sees the directory right
            // after each lock would have been made, mid-write for the save.
            "(progn (setq oob-seen nil)
               (with-current-buffer (find-file-noselect (oob-file \"a.txt\")) (goto-char (point-max)) (insert \"x\"))
               (list (oob-locks) (oob-none-seen)))",
            "(progn (setq oob-seen nil)
               (with-current-buffer (find-file-noselect (oob-file \"a.txt\")) (save-buffer))
               (list (oob-locks) (oob-none-seen)))",
            // A modified buffer killed, and dead.
            "(let ((b (find-file-noselect (oob-file \"a.txt\"))))
               (setq oob-seen nil)
               (with-current-buffer b (insert \"y\"))
               (with-current-buffer b (oob-kill))
               (list (oob-locks) (oob-none-seen) (buffer-live-p b)))",
            // A warm restore relocks every modified file it restores. The
            // fixture is made modified with `create-lockfiles' bound nil, so
            // its own `lock-file' call (`set-buffer-modified-p' makes one)
            // writes no lock. Its file then changes on disk: the default
            // relock still runs the supersession check, so it names that
            // change, and writes no lock; the same path with locks on writes
            // the lock (the control), and unlocking removes it.
            "(let ((b (find-file-noselect (oob-file \"b.txt\"))))
               (with-current-buffer b (let ((create-lockfiles nil)) (set-buffer-modified-p t)))
               (write-region \"changed on disk\\n\" nil (oob-file \"b.txt\") nil 'quiet)
               (setq warm-restart-last-report nil)
               (warm-restart--lock (list b))
               (list (oob-locks)
                     (mapcar (lambda (p) (plist-get p :reason)) (plist-get warm-restart-last-report :locks))
                     (let ((create-lockfiles t))
                       (warm-restart--lock (list b))
                       (prog1 (oob-locks) (with-current-buffer b (unlock-buffer))))))",
            // `lock-file-mode' turns GNU's lock on for one buffer; saving unlocks.
            "(with-current-buffer (find-file-noselect (oob-file \"a.txt\")) (lock-file-mode 1) (insert \"w\")
               (prog1 (oob-locks) (save-buffer)))",
            "(oob-locks)",
            // Another editor's lock, on another host so no liveness check applies:
            // read, never asked about under nil, left in place.
            "(let (asked)
               (make-symbolic-link \"someone@elsewhere.1:0\" (oob-file \".#c.txt\"))
               (cl-letf (((symbol-function 'ask-user-about-lock) (lambda (_file who) (push who asked) t)))
                 (with-current-buffer (find-file-noselect (oob-file \"c.txt\")) (insert \"q\") (oob-kill)))
               (list (file-locked-p (oob-file \"c.txt\")) asked (file-symlink-p (oob-file \".#c.txt\")) (oob-locks)))",
        ];
        steps.iter().map(|form| printed(&mut vm, form)).collect::<Vec<_>>()
    }).unwrap().join().unwrap();
    assert_eq!(report, [
        "nil",
        "(nil t)",
        "(nil t)",
        "(nil t nil)",
        "(nil (\"changed on disk since it was read; saving asks first\") (\".#b.txt\"))",
        "(\".#a.txt\")",
        "nil",
        "(\"someone\" nil \"someone@elsewhere.1:0\" (\".#c.txt\"))",
    ]);
}

/// A visited, edited file gets no `#NAME#` file and no auto-save directory
/// is made; a buffer that turns `auto-save-mode' on auto-saves into
/// auto-save/, made then. The switch gives GNU's `auto-save-default' back.
#[test]
fn an_edited_file_is_checkpointed_not_auto_saved() {
    let report = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, home) = session("auto-save", false);
        let file = home.join("edited.txt");
        std::fs::write(&file, "text\n").unwrap();
        let auto_save = quoted(&format!("{}/", home.join("config/romacs/auto-save").display()));
        vm.eval_source(&format!("(progn (setq oob-buffer (find-file-noselect {}))
            (with-current-buffer oob-buffer (goto-char (point-max)) (insert \"typed\")) (do-auto-save t))",
            quoted(&file.display().to_string()))).unwrap();
        let mut report = vec![printed(&mut vm, &format!("(list (with-current-buffer oob-buffer buffer-auto-save-file-name)
            (file-exists-p {}) (file-exists-p {}))", quoted(&home.join("#edited.txt#").display().to_string()), auto_save))];
        report.push(printed(&mut vm, &format!("(with-current-buffer oob-buffer
            (auto-save-mode 1)
            (list (file-directory-p {auto_save}) (string-prefix-p {auto_save} buffer-auto-save-file-name)
                  (progn (do-auto-save t) (file-exists-p buffer-auto-save-file-name))))")));
        vm.eval_source("(romacs-defaults-mode -1)").unwrap();
        report.push(printed(&mut vm, "auto-save-default"));
        report
    }).unwrap().join().unwrap();
    assert_eq!(report, ["(nil nil nil)", "(t t t)", "t"]);
}
