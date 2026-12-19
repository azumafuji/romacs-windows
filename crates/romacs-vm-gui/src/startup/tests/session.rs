//! The session after the world is restored and the user's init has run.
use super::*;

/// The scenarios of fixtures/startup-order-gui.txt, a test each, so each
/// runs in a process of its own and restores the session's world.
const STARTUP_ORDER: &str = include_str!("../../../tests/fixtures/startup-order-gui.txt");

/// The fixture's scenarios: name, arguments, keys, init and GNU's record.
fn startup_order_cases() -> Vec<[&'static str; 5]> {
    let lines: Vec<&str> = STARTUP_ORDER.lines().filter(|line| !line.starts_with(";;")).collect();
    lines.chunks(5).map(|case| [case[0], case[1], case[2], case[3], case[4]]).collect()
}

/// The startup-order scenario SCENARIO (`startup_order_tests`).
fn startup_order(scenario: &'static str) {
    on_evaluator(move || {
        let [name, args, keys, init, expected] = startup_order_cases().into_iter().find(|case| case[0] == scenario)
            .unwrap_or_else(|| panic!("fixtures/startup-order-gui.txt has no scenario {scenario}"));
        let (mut vm, loadup) = crate::test_world::chain(crate::test_world::Boot::LOADUP);
        let home = private_home(&mut vm, &format!("order-{name}"));
        std::fs::create_dir_all(home.join("sub")).unwrap();
        for (file, text) in [("visited.txt", "visited\n"), ("chosen.txt", "chosen\n"), ("sub/visited.txt", "visited\n")] {
            std::fs::write(home.join(file), text).unwrap();
        }
        let mut started = resume_loadup(&mut vm, Launch::Loadup, loadup).unwrap();
        // GNU ran in HOME, so relative names and the command line's
        // directory are HOME's.
        printed(&mut vm, &format!("(let ((dir {})) (setq command-line-default-directory dir)
                                         (dolist (b (buffer-list)) (with-current-buffer b (setq default-directory dir))))",
                                  lisp_string(&format!("{}/", home.display()))));
        let quick = args.split(' ').any(|arg| arg == "-Q");
        started.files = args.split(' ').filter(|arg| std::path::Path::new(arg).extension().is_some_and(|ext| ext == "txt")).map(|arg| home.join(arg)).collect();
        if quick { printed(&mut vm, QUICK_START); }
        // Where the GUI loads the user's init; -Q's probe comes in
        // through -l, which no scenario's record can tell apart.
        printed(&mut vm, &format!("(progn (defvar startup-order-screen {}) {init} t)", lisp_string(STARTUP_SCREEN)));
        finish_loadup(&mut vm, &started).unwrap();
        let record = if keys.is_empty() { "(startup-order-record)".to_owned() } else {
            let codes: Vec<i64> = keys.split(' ').map(|key| key.parse().unwrap()).collect();
            let bindings = printed(&mut vm, &format!("(startup-order-bindings '({keys}))"));
            let (mut commands, mut presentation) = (crate::command::Commands::default(), crate::presentation::Presentation::default());
            for code in codes {
                presentation.command(&mut vm, &mut commands, romacs_vm::CommandEvent::Character(code)).unwrap();
                printed(&mut vm, &format!("(startup-order-key-note {code})"));
            }
            format!("(startup-order-key-record '{bindings})")
        };
        let record = printed(&mut vm, &format!("(let ((print-escape-newlines t)) (prin1-to-string {record}))"));
        let record: String = serde_json::from_str(&record).unwrap();
        // On the default launcher, a starts an agent, SPC pauses
        // the mark and q closes the screen (GUI-STARTUP1).
        let expected = expected.replace("\"*GNU Emacs*\"", &lisp_string(STARTUP_SCREEN))
            .replace("(undefined scroll-up-command ", "(romacs-agent-start romacs-landing-pause ")
            .replace(" exit-splash-screen)", " romacs-startup-screen-close)");
        let _ = std::fs::remove_dir_all(&home);
        assert!(record == expected, "{name}:\n  romacs {record}\n  gnu    {expected}");
    });
}

/// What --loadup does after the user's init, in startup.el's order,
/// against pinned GNU on a window system (fixtures/startup-order-gui.py),
/// with *Romacs* where GNU shows *GNU Emacs*: a file argument visited
/// after `after-init-hook' and shown with the concise screen beside it;
/// *scratch* keeping the text the init wrote, screen or not;
/// `initial-buffer-choice' as a function, t and a file name selected
/// ahead of the file arguments; -Q's `inhibit-x-resources' inhibiting
/// the screen; `initial-frame-alist' applied between the startup hooks
/// and `window-setup-hook' on both paths; an `emacs-startup-hook'
/// that sets `inhibit-startup-hooks' stopping `window-setup-hook'; the
/// screen in the command line's directory beside a file from another;
/// and its keymap through the GUI's command dispatch: typing leaves it,
/// SPC and DEL scroll, q kills it and shows *scratch* again. A test a
/// scenario, and one that the tests are the fixture's scenarios.
macro_rules! startup_order_tests {
    ($($test:ident: $name:literal),* $(,)?) => {
        $(#[test]
          fn $test() { startup_order($name) })*

        #[test]
        fn startup_after_the_init_has_a_test_a_scenario() {
            let names: Vec<&str> = startup_order_cases().iter().map(|case| case[0]).collect();
            assert_eq!(names, [$($name),*], "fixtures/startup-order-gui.txt and startup_order_tests! differ");
        }
    };
}

startup_order_tests! {
    startup_after_the_init_hook_then_file: "hook-then-file",
    startup_after_the_init_own_scratch_screen: "own-scratch-screen",
    startup_after_the_init_own_scratch_inhibited: "own-scratch-inhibited",
    startup_after_the_init_choice_function: "choice-function",
    startup_after_the_init_choice_t: "choice-t",
    startup_after_the_init_choice_string_and_file: "choice-string-and-file",
    startup_after_the_init_quick: "quick",
    startup_after_the_init_frame_screen: "frame-screen",
    startup_after_the_init_frame_inhibited: "frame-inhibited",
    startup_after_the_init_startup_hook_inhibits: "startup-hook-inhibits",
    startup_after_the_init_screen_directory: "screen-directory",
    startup_after_the_init_screen_keys: "screen-keys",
}

/// The GNU Lisp boot ends before `normal-top-level` (loadup.rs,
/// deviation 3), so a world holds nothing of its builder's session: with
/// the whole tree under the builder's HOME, which this test arranges, no
/// `~` is cached from that HOME and `default-directory` stays absolute.
/// The session then takes GNU's steps under its own HOME and locale
/// (`GNU_SESSION_STEPS`): its directory is still there, its per-user
/// directory is under its HOME, and its coding systems are its locale's.
#[test]
fn a_boot_under_home_keeps_nothing_of_the_builders_session() {
    let (booted, started) = on_evaluator(|| {
        let dir = lisp_dir().canonicalize().unwrap();
        let builder = dir.ancestors().nth(2).unwrap().to_string_lossy().into_owned();
        let mut vm = Vm::new();
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        vm.eval_source(&format!("(setq process-environment (cons {} process-environment))", lisp_string(&format!("HOME={builder}")))).unwrap();
        let loadup = initialize_chain(&mut vm, Launch::GnuOnly, None, &dir).unwrap();
        install_session_definitions(&mut vm, Launch::GnuOnly, &dir).unwrap();
        let state = "(list (string-prefix-p (expand-file-name \"~\") default-directory) (file-name-absolute-p default-directory) \
                          (string-prefix-p \"~\" default-directory) abbreviated-home-dir command-line-processed)";
        let booted = printed(&mut vm, state);
        private_home(&mut vm, "boot-under-home");
        vm.eval_source("(setq process-environment (append '(\"LANG=en_US.UTF-8\" \"LC_ALL\" \"LC_CTYPE\") process-environment))").unwrap();
        resume_loadup(&mut vm, Launch::GnuOnly, loadup).unwrap();
        (booted, printed(&mut vm, "(list (file-directory-p default-directory) (string-prefix-p \"~\" default-directory) command-line-processed \
                                             (string-prefix-p (expand-file-name \"~\") (expand-file-name user-emacs-directory)) \
                                             eol-mnemonic-dos current-locale-environment locale-coding-system)"))
    });
    assert_eq!(booted, "(t t nil nil nil)", "the boot: under HOME, absolute, no ~, no cached home, no command line");
    assert_eq!(started, "(t nil t t \"(DOS)\" \"en_US.UTF-8\" utf-8-unix)",
               "the session: its directory, no ~, GNU's steps under its own HOME and locale");
}

/// `--loadup` on this tree: it runs the batch package runner's chain,
/// every load site of lisp/session/romacs-loadup-bootstrap.el in order and each
/// complete, then the interactive session; the window keeps a mode line
/// and a cursor, and GNU's commands run the journey keys.
#[test]
fn loadup_launch_runs_the_shared_chain_and_keeps_a_cursor() {
    let (rows, complete, sites, mode_line, keys, live, ran, bundled) = on_evaluator(|| {
        let (mut vm, loadup) = crate::test_world::chain(crate::test_world::Boot { echo_area: true, ..crate::test_world::Boot::LOADUP });
        private_home(&mut vm, "shared-chain");
        let started = resume_loadup(&mut vm, Launch::Loadup, loadup).unwrap();
        finish_loadup(&mut vm, &started).unwrap();
        let loadup = started.loadup.as_ref().unwrap();
        let rows: Vec<String> = loadup.rows.iter().map(|r| r.site.name.clone()).collect();
        // A nested file of the Lisp tree is named from its directory, as a row is.
        let nested: Vec<&str> = loadup.rows.iter().flat_map(|r| &r.nested).map(|n| n.0.as_str()).collect();
        assert!(nested.contains(&"elisp/pcase.el"), "{}", loadup.table());
        let tree = lisp_dir().canonicalize().unwrap().to_string_lossy().into_owned();
        assert!(!nested.iter().any(|n| n.starts_with(&tree)), "{}", loadup.table());
        let complete = (loadup.complete(), loadup.form_failures.len(), printed(&mut vm, "(list noninteractive (featurep 'romacs-loadup-bootstrap) (display-graphic-p))"));
        let text = std::fs::read_to_string(loadup_bootstrap(&lisp_dir()).unwrap()).unwrap();
        let sites: Vec<String> = crate::loadup::load_sites(&text).unwrap().1.into_iter().map(|s| s.name).collect();
        let snapshot = vm.frame_snapshot(1200, 800).unwrap();
        let mode_line = snapshot.windows[0].snapshot.mode_line.is_some();
        // The session's bindings, read where no screen keymap shadows
        // them (*Romacs* binds keys of its own).
        let keys: Vec<(bool, String)> = started.bindings.iter().map(|b| {
            let v = vm.eval_source(&format!("(with-current-buffer \"*scratch*\" (key-binding {}))", b.key)).unwrap();
            (b.gnu_defined, v.display().unwrap())
        }).collect();
        // The live path after loadup: the host's selection query, then
        // keys through the same dispatch the GUI uses.
        let ask = |vm: &mut Vm, source: &str| match vm.eval_source(source) {
            Ok(v) => v.display().unwrap(),
            Err(error) => format!("ERR {error}"),
        };
        let gnosis = lisp_dir().canonicalize().unwrap().join("packages/gnosis");
        let bundled = ask(&mut vm, &format!("(and (member {} load-path) t)", lisp_string(&gnosis.to_string_lossy())));
        let mut live = vec![ask(&mut vm, SELECTED_TAIL)];
        let (mut commands, mut presentation) = (crate::command::Commands::default(), crate::presentation::Presentation::default());
        let mut press = |vm: &mut Vm, keys: &[i64]| -> Vec<String> {
            keys.iter().filter_map(|k| presentation.command(vm, &mut commands, romacs_vm::CommandEvent::Character(*k)).unwrap())
                .map(|o| format!("{}{}", o.command.unwrap_or_default(), o.signal.map(|s| format!(" SIGNAL {}", s.condition)).unwrap_or_default()))
                .collect()
        };
        let mut ran = vec![];
        for keys in [&[24, 50][..], &[24, 51], &[24, 111], &[24, 49]] {
            ran.extend(press(&mut vm, keys));
            live.push(ask(&mut vm, "(length (romacs-gui-leaves (romacs-gui-root)))"));
        }
        // The startup screen is read-only; evaluate in *scratch*.
        vm.eval_source("(progn (switch-to-buffer \"*scratch*\") (goto-char (point-max)))").unwrap();
        ran.extend(press(&mut vm, &[40, 43, 32, 49, 32, 50, 41, 24, 5]));
        live.push(ask(&mut vm, "(let ((old (current-buffer))) (set-buffer (window-buffer (minibuffer-window))) (prog1 (buffer-string) (set-buffer old)))"));
        vm.collect_garbage();
        live.push(ask(&mut vm, SELECTED_TAIL));
        (rows, complete, sites, mode_line, keys, live, ran, bundled)
    });
    assert_eq!(rows, sites);
    assert_eq!(complete, (sites.len(), 0, "(nil t t)".to_owned()), "every site complete, no form failed, an interactive graphical session");
    assert!(mode_line, "the default window has no mode line, so layout would draw no cursor");
    for (gnu, command) in keys {
        assert_eq!(gnu, !command.starts_with("romacs-"), "{command}");
    }
    // The startup screen's one window; C-x 2, C-x 3 split, C-x o moves,
    // C-x 1 leaves one; C-x C-e evaluates; all with GNU's window.el loaded.
    // romacs' bundled Lisp follows GNU's installed load-path.
    assert_eq!(bundled, "t", "lisp/packages/gnosis not on load-path after loadup");
    assert_eq!(live, ["1", "2", "3", "3", "1", r#""3 (#o3, #x3, ?\\C-c)""#, "1"], "{ran:?}");
    assert!(ran.iter().all(|r| !r.contains("SIGNAL")), "{ran:?}");
    assert!(ran.contains(&"eval-last-sexp".to_owned()), "{ran:?}");
}

/// `--loadup`'s graphic session measures its one font, the frame's
/// canonical character: `window-font-width' and `window-font-height',
/// which read `font-info' on a multi-font display, are the frame's
/// character size as pinned GNU pgtk's are for its default font (10 and
/// 25 for Iosevka-14), for every face as for `default', a font that
/// does not open has no information, and isearch, which sizes its
/// prompt by them, finds as GNU's does.
#[test]
fn loadup_measures_the_frame_font_for_isearch() {
    let answer = on_evaluator(|| {
        let (mut vm, loadup) = crate::test_world::chain(crate::test_world::Boot { frame: (1200, 800, 25, 10), ..crate::test_world::Boot::LOADUP });
        private_home(&mut vm, "font-info");
        let started = resume_loadup(&mut vm, Launch::Loadup, loadup).unwrap();
        finish_loadup(&mut vm, &started).unwrap();
        printed(&mut vm, "(list (display-multi-font-p) (window-font-width) (window-font-height)
                (aref (font-info (face-font 'default)) 11) (font-info \"-no-such-font-*\")
                (window-font-width nil 'fixed-pitch) (window-font-height nil 'bold) (face-font 'italic nil ?a)
                (with-temp-buffer (switch-to-buffer (current-buffer)) (insert \"abc steam def\") (goto-char 1)
                  (isearch-mode t) (isearch-process-search-string \"steam\" \"steam\") (isearch-done) (point)))")
    });
    assert_eq!(answer, "(t 10 25 10 nil 10 25 \"tty\" 10)");
}

/// `--loadup` with no launch font: the default face is Romacs's own
/// size, 14 points, through the chain's headless faces and the graphical
/// session, whatever the frame's cell was, and the delayed settings are an
/// interactive session's, under its user directory, as GNU's startup
/// computes them.
#[test]
fn loadup_session_keeps_the_default_font_and_takes_interactive_settings() {
    let (launch, session, settings, values) = on_evaluator(|| {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        let home = private_home(&mut vm, "session");
        let launch = vm.display_default_face().unwrap();
        let started = initialize_loadup(&mut vm, Launch::Loadup, None).unwrap();
        finish_loadup(&mut vm, &started).unwrap();
        let session = vm.display_default_face().unwrap();
        let config = lisp_string(&format!("{}/config/romacs/", home.display()));
        let settings = printed(&mut vm, &format!(
            "(list global-font-lock-mode blink-cursor-mode
                       (equal (expand-file-name abbrev-file-name) (concat {config} \"abbrev_defs\"))
                       (equal auto-save-list-file-prefix (concat {config} \"auto-save-list/.saves-\")))"));
        let values = printed(&mut vm, "(format \"%s %s\" abbrev-file-name auto-save-list-file-prefix)");
        (launch, session, settings, values)
    });
    assert!((session.pixel_size - FOURTEEN_POINTS).abs() < 0.01, "{launch:?} at launch, {session:?} in the session");
    assert_eq!(settings, "(t t t t)", "{values}");
}

/// A face defined after the launch font, a package's settings theme
/// enabled (`use-package''s, for `:custom-face'), and the library that
/// enables it leave the default face's realised font and the stock
/// theme alone, as in GNU: only a colour scheme replaces the stock
/// theme.
#[test]
fn faces_and_settings_themes_after_launch_keep_the_default_face() {
    let (before, after, themes) = on_evaluator(|| {
        let (mut vm, loadup) = crate::test_world::chain(crate::test_world::Boot::LOADUP);
        private_home(&mut vm, "late-faces");
        let started = resume_loadup(&mut vm, Launch::Loadup, loadup).unwrap();
        finish_loadup(&mut vm, &started).unwrap();
        let before = vm.display_default_face().unwrap();
        vm.eval_source("(progn (defface romacs-late-face '((t :foreground \"red\" :weight bold)) \"A late face.\")
                (require 'use-package-core)
                (custom-declare-theme 'romacs-late-settings nil)
                (custom-theme-set-faces 'romacs-late-settings '(romacs-late-face ((t :slant italic))))
                (enable-theme 'romacs-late-settings))").unwrap();
        let after = vm.display_default_face().unwrap();
        (before, after, printed(&mut vm, "(and (memq 'default custom-enabled-themes) t)"))
    });
    assert_eq!(after, before);
    assert_eq!(themes, "t");
}

/// `--loadup` visiting a Lisp file: its first redisplay runs jit-lock
/// through `fontification-functions` over the rows the window shows, so
/// the snapshot carries font-lock's faces with no `font-lock-ensure`;
/// text beyond the window stays unfontified, and an unchanged redisplay
/// calls nothing.
#[test]
fn loadup_redisplay_fontifies_a_visited_lisp_file_through_jit_lock() {
    let (before, first, second, state, keyword) = on_evaluator(|| {
        let (mut vm, loadup) = crate::test_world::chain(crate::test_world::Boot::LOADUP);
        private_home(&mut vm, "jit-lock");
        let started = resume_loadup(&mut vm, Launch::Loadup, loadup).unwrap();
        finish_loadup(&mut vm, &started).unwrap();
        let subr = std::fs::read_to_string(lisp_dir().join(super::tree_file("subr"))).unwrap();
        let lines: Vec<&str> = subr.lines().take(2000).collect();
        let dir = scratch_lisp("jit-lock-visit", &[("sample.el", &(lines.join("\n") + "\n"))]);
        visit_files(&mut vm, &[dir.join("sample.el")]).unwrap();
        vm.eval_source("(progn (setq romacs-jit-log nil)
                (advice-add 'jit-lock-function :before (lambda (pos) (setq romacs-jit-log (cons pos romacs-jit-log)))))").unwrap();
        let shown = "(with-current-buffer \"sample.el\" (list major-mode font-lock-mode (and (memq 'jit-lock-function fontification-functions) t) (next-single-property-change 1 'face)))";
        let before = printed(&mut vm, shown);
        let frame = vm.frame_snapshot(1200, 800).unwrap();
        let first = printed(&mut vm, "(reverse romacs-jit-log)");
        vm.frame_snapshot(1200, 800).unwrap();
        let second = printed(&mut vm, "(reverse romacs-jit-log)");
        let state = printed(&mut vm, "(with-current-buffer \"sample.el\"
                (let* ((window (get-buffer-window)) (start (window-start window))
                       (shown (save-excursion (goto-char start) (forward-line 40) (point))))
                  (list (= start 1) (get-text-property 1 'fontified)
                        (< (next-single-property-change 1 'fontified nil (point-max)) (+ shown jit-lock-chunk-size))
                        (get-text-property (1- (point-max)) 'fontified)
                        (seq-every-p (lambda (pos) (< pos shown)) romacs-jit-log)
                        (save-excursion (goto-char 1) (search-forward \"(defmacro\") (get-text-property (- (point) 8) 'face)))))");
        let window = frame.windows.iter().map(|w| &w.snapshot).find(|w| w.text.utf8.starts_with(";;; subr.el")).unwrap();
        let at = window.text.utf8.find("(defmacro").unwrap() + 1;
        let run = window.text.face_runs.iter().find(|run| run.bytes.contains(&at)).unwrap();
        let keyword = window.faces[run.face.0 as usize].foreground != window.faces[0].foreground;
        (before, first, second, state, keyword)
    });
    assert_eq!(before, "(emacs-lisp-mode t t nil)");
    assert_ne!(first, "nil", "redisplay ran no fontification");
    assert_eq!(second, first, "an unchanged redisplay fontified again");
    assert_eq!(state, "(t t t nil t font-lock-keyword-face)");
    assert!(keyword, "the snapshot shows `(defmacro' in the default face");
}
