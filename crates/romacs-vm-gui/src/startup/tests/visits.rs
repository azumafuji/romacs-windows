//! Command-line visits, saves and confirmation prompts.
use super::*;
use super::super::arguments::parse_position_number;

fn fileio_fixture(case: &str) -> (Vm, std::path::PathBuf) {
    let root = std::env::temp_dir()
        .join("romacs-fileio-gui-evidence").join(format!("{case}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let file = root.join("notes.org");
    std::fs::write(&file, "first\nsecond\nthird\n").unwrap();
    let mut vm = Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    vm.set_collection_floor(1);
    initialize_files(&mut vm, std::slice::from_ref(&file)).unwrap();
    assert_eq!(printed(&mut vm, "buffer-file-name"), lisp_string(file.to_str().unwrap()), "filename must not be ignored");
    assert_eq!(printed(&mut vm, "(buffer-string)"), "\"first\\nsecond\\nthird\\n\"");
    if let Ok(mutant) = std::env::var("ROMACS_FILEIO_GUI_MUTANT") {
        let source = match mutant.as_str() {
            "supersession" => "(defun verify-visited-file-modtime (&optional buffer) t)",
            "identity" => "(setq romacs-gui-visits nil)",
            "quit" => "(defun romacs-gui-quit () (interactive) (setq romacs-gui-quit-requested t))",
            "indicator" => "(set-default 'mode-line-format '(\"  %b\"))",
            "kill-retain" => "(defun romacs-gui-kill-confirmed (buffer) nil)",
            "kill-wrong-target" => "(defun romacs-gui-kill-confirmed (buffer) (kill-buffer (current-buffer)) (romacs-gui-live-visits))",
            "prompt" => "(defun romacs-gui-echo (text) nil)",
            _ => panic!("unknown GUI mutant {mutant}"),
        };
        printed(&mut vm, source);
    }
    (vm, file)
}

fn fileio_native_keys(vm: &mut Vm, keys: &[i64]) {
    let mut commands = crate::command::Commands::default();
    let mut presentation = crate::presentation::Presentation::default();
    for code in keys {
        let outcome = presentation.command(vm, &mut commands, CommandEvent::Character(*code)).unwrap();
        if let Some(outcome) = outcome { println!("native key={code}: {outcome:?}"); }
    }
}

#[test]
fn fileio_gui_kill_confirmed_y_removes_buffer() {
    let (mut vm, file) = fileio_fixture("kill-confirmed");
    printed(&mut vm, "(setq fileio-kill-victim (current-buffer) fileio-kill-name \"notes.org\")");
    fileio_native_keys(&mut vm, &[120, 24, 107]);
    assert_ne!(printed(&mut vm, "romacs-gui-pending"), "nil");
    fileio_native_keys(&mut vm, &[121]);
    assert_eq!(printed(&mut vm, "(eq fileio-kill-victim (get-buffer-create fileio-kill-name))"), "nil", "confirmed y retained victim in the native buffer registry");
    assert_eq!(printed(&mut vm, "(memq fileio-kill-victim romacs-gui-visits)"), "nil");
    assert_eq!(printed(&mut vm, "romacs-gui-pending"), "nil");
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "first\nsecond\nthird\n");
}

#[test]
fn fileio_gui_kill_n_and_quit_retain_buffer() {
    for answer in [110, 7] {
        let (mut vm, _) = fileio_fixture(&format!("kill-cancel-{answer}"));
        printed(&mut vm, "(setq fileio-kill-victim (current-buffer) fileio-kill-name \"notes.org\")");
        fileio_native_keys(&mut vm, &[120, 24, 107, answer]);
        assert_eq!(printed(&mut vm, "(eq fileio-kill-victim (get-buffer-create fileio-kill-name))"), "t");
        assert_ne!(printed(&mut vm, "(memq fileio-kill-victim romacs-gui-visits)"), "nil");
        assert_eq!(printed(&mut vm, "romacs-gui-pending"), "nil");
        let text = printed(&mut vm, "(buffer-string)");
        fileio_native_keys(&mut vm, &[121]);
        assert_ne!(printed(&mut vm, "(buffer-string)"), text);
    }
}

#[test]
fn fileio_gui_kill_query_veto_retains_visit() {
    let (mut vm, _) = fileio_fixture("kill-veto");
    printed(&mut vm, "(setq fileio-kill-victim (current-buffer) fileio-kill-queries 0 kill-buffer-query-functions '(fileio-kill-veto)) (defun fileio-kill-veto () (setq fileio-kill-queries (+ fileio-kill-queries 1)) nil)");
    fileio_native_keys(&mut vm, &[120, 24, 107, 121]);
    assert_eq!(printed(&mut vm, "fileio-kill-queries"), "1");
    assert_eq!(printed(&mut vm, "(buffer-live-p fileio-kill-victim)"), "t");
    assert_ne!(printed(&mut vm, "(memq fileio-kill-victim romacs-gui-visits)"), "nil");
    assert_eq!(printed(&mut vm, "romacs-gui-pending"), "nil");
    assert!(printed(&mut vm, "(buffer-string)").contains('x'));
}

#[test]
fn fileio_gui_kill_confirmed_helper_uses_captured_target() {
    let (mut vm, _) = fileio_fixture("kill-target");
    printed(&mut vm, "(setq fileio-kill-victim (current-buffer)) (set-buffer (get-buffer-create \"kill-bystander\")) (set-window-buffer (selected-window) (current-buffer)) (setq fileio-kill-bystander (current-buffer)) (romacs-gui-kill-confirmed fileio-kill-victim)");
    assert_eq!(printed(&mut vm, "(buffer-live-p fileio-kill-victim)"), "nil", "confirmed helper killed current buffer instead of captured victim");
    assert_eq!(printed(&mut vm, "(buffer-live-p fileio-kill-bystander)"), "t");
    assert_eq!(printed(&mut vm, "(memq fileio-kill-victim romacs-gui-visits)"), "nil");
}

#[test]
fn fileio_gui_kill_clean_and_unvisited_buffers() {
    for unvisited in [false, true] {
        let (mut vm, _) = fileio_fixture(&format!("kill-clean-{unvisited}"));
        if unvisited {
            printed(&mut vm, "(set-buffer (get-buffer-create \"kill-unvisited\")) (set-window-buffer (selected-window) (current-buffer)) (insert \"unvisited text\")");
        }
        printed(&mut vm, "(setq fileio-kill-victim (current-buffer))");
        fileio_native_keys(&mut vm, &[24, 107]);
        assert_eq!(printed(&mut vm, "(buffer-live-p fileio-kill-victim)"), "nil");
        assert_eq!(printed(&mut vm, "romacs-gui-pending"), "nil");
    }
}

/// startup.el `command-line-1': `-l', `-f' and `--eval' run where they
/// stand among the files, after the files before them are visited.
#[test]
fn command_line_options_run_in_order_with_the_files() {
    let root = std::env::temp_dir().join(format!("romacs-startup-options-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (lib, file) = (root.join("lib.el"), root.join("a.txt"));
    std::fs::write(&lib, "(setq startup-order (list 'loaded)) (defun startup-mark () (setq startup-order (cons 'marked startup-order)))").unwrap();
    std::fs::write(&file, "text\n").unwrap();
    let mut vm = Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    let args: Vec<std::path::PathBuf> = ["-l", lib.to_str().unwrap(), file.to_str().unwrap(),
        "--eval", "(setq startup-order (cons (buffer-name) startup-order))", "-f", "startup-mark"].iter().map(Into::into).collect();
    initialize_files(&mut vm, &args).unwrap();
    assert_eq!(printed(&mut vm, "startup-order"), "(marked \"a.txt\" loaded)");
    let trailing: Vec<std::path::PathBuf> = ["--eval", "(setq startup-x 1) junk"].iter().map(Into::into).collect();
    visit_files(&mut vm, &trailing).unwrap();
    assert_eq!(printed(&mut vm, "(list startup-x inhibit-startup-screen)"), "(1 t)");
    let _ = std::fs::remove_dir_all(&root);
}

/// A workspace launch runs its command line after the user's init, so
/// `-f` reaches a function the init defined.
#[test]
fn a_workspace_runs_its_command_line_after_the_init() {
    let mut vm = Vm::new();
    vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
    let started = initialize(&mut vm).unwrap();
    let started = Started { files: ["-f", "init-command"].iter().map(Into::into).collect(), ..started };
    printed(&mut vm, "(defun init-command () (setq init-command-ran t))");
    finish_workspace(&mut vm, &started).unwrap();
    assert_eq!(printed(&mut vm, "init-command-ran"), "t");
}

#[test]
fn fileio_gui_kill_external_death_does_not_leave_stale_visits() {
    let (mut vm, file) = fileio_fixture("kill-external-death");
    printed(&mut vm, "(setq fileio-kill-victim (current-buffer)) (insert \"unsaved\") (romacs-gui-confirm 'kill) (kill-buffer fileio-kill-victim) (romacs-gui-answer-yes) (romacs-gui-quit)");
    assert_eq!(printed(&mut vm, "romacs-gui-pending"), "nil");
    assert_eq!(printed(&mut vm, "(memq fileio-kill-victim romacs-gui-visits)"), "nil");
    visit_files(&mut vm, &[file]).unwrap();
    assert_eq!(printed(&mut vm, "(eq fileio-kill-victim (current-buffer))"), "nil");
    assert_eq!(printed(&mut vm, "(buffer-string)"), "\"first\\nsecond\\nthird\\n\"");
}

#[test]
fn fileio_gui_e2e_three_before_after_loss_repros() {
    for before in [true, false] {
        let phase = if before { "BEFORE" } else { "AFTER" };
        for case in ["external", "duplicate", "quit"] {
            let (mut vm, file) = fileio_fixture(&format!("e2e-{phase}-{case}"));
            if before { printed(&mut vm, include_str!("../../../evidence/fileio-gui-before.el")); }
            fileio_native_keys(&mut vm, &[120]);
            match case {
                "external" => {
                    std::fs::write(&file, "external writer\n").unwrap();
                    fileio_native_keys(&mut vm, &[24, 19]);
                    let disk = std::fs::read_to_string(&file).unwrap();
                    assert_eq!(disk == "external writer\n", !before);
                    println!("{phase} E2E external overwrite: disk={disk:?}");
                }
                "duplicate" => {
                    visit_files(&mut vm, &[file.parent().unwrap().join("./notes.org")]).unwrap();
                    fileio_native_keys(&mut vm, &[24, 19]);
                    let disk = std::fs::read_to_string(&file).unwrap();
                    assert_eq!(disk.starts_with('x'), !before);
                    println!("{phase} E2E duplicate alias save: disk={disk:?}");
                }
                "quit" => {
                    fileio_native_keys(&mut vm, &[24, 3]);
                    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), if before { "t" } else { "nil" });
                    if !before {
                        fileio_native_keys(&mut vm, &[110]);
                        assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
                        assert!(printed(&mut vm, "(buffer-string)").contains('x'));
                    }
                    println!("{phase} E2E unsaved quit: shutdown permitted={before}");
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn fileio_gui_native_close_prompts_and_keeps_pending_redraw() {
    let (mut vm, file) = fileio_fixture("native-close");
    printed(&mut vm, "(insert \"unsaved\")");
    let mut presentation = crate::presentation::Presentation::default();
    presentation.submitted(1, std::time::Instant::now());
    assert!(!presentation.window_close(&mut vm).unwrap(), "native WindowClose bypassed unsaved confirmation");
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
    // The question is the echo area's message, which the idle pass shows.
    crate::echo::sync_current_message(&mut vm).unwrap();
    let prompt = printed(&mut vm, "(with-current-buffer (window-buffer (minibuffer-window)) (buffer-string))");
    assert!(prompt.contains("(y/n"), "native close must show the keyboard quit prompt: {prompt}");
    assert!(!presentation.ready(), "must not overwrite an in-flight frame");
    presentation.completed(1);
    assert!(presentation.ready(), "pending native-close prompt must redraw after the in-flight frame");
    fileio_native_keys(&mut vm, &[110]);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
    assert!(!presentation.window_close(&mut vm).unwrap());
    fileio_native_keys(&mut vm, &[7]);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
    assert!(!presentation.window_close(&mut vm).unwrap());
    fileio_native_keys(&mut vm, &[121]);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "t");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "first\nsecond\nthird\n");
}

#[test]
fn fileio_gui_quit_rejects_stale_consent_after_other_input() {
    assert_no_stale_consent(false);
}

#[test]
fn fileio_gui_native_close_rejects_stale_consent_after_other_input() {
    assert_no_stale_consent(true);
}

fn assert_no_stale_consent(native_close: bool) {
    {
        for interleave in ["edit", "hidden", "switch", "save"] {
            let (mut vm, file) = fileio_fixture(&format!("stale-{native_close}-{interleave}"));
            printed(&mut vm, "(setq fileio-original (current-buffer)) (insert \"unsaved\")");
            if interleave == "hidden" {
                printed(&mut vm, "(set-buffer (get-buffer-create \"*scratch*\")) (set-window-buffer (selected-window) (current-buffer))");
            }
            let mut presentation = crate::presentation::Presentation::default();
            let mut commands = crate::command::Commands::default();
            if native_close {
                assert!(!presentation.window_close(&mut vm).unwrap());
            } else {
                for code in [24, 3] {
                    presentation.command(&mut vm, &mut commands, CommandEvent::Character(code)).unwrap();
                }
            }
            assert_ne!(printed(&mut vm, "romacs-gui-pending"), "nil");
            if interleave == "switch" {
                printed(&mut vm, "(set-buffer (get-buffer-create \"*scratch*\")) (set-window-buffer (selected-window) (current-buffer))");
            }
            let before_keys = printed(&mut vm, "(buffer-string)");
            let keys: &[i64] = if interleave == "save" { &[24, 19, 121] }
                else if interleave == "switch" { &[121] } else { &[97, 121] };
            for code in keys {
                presentation.command(&mut vm, &mut commands, CommandEvent::Character(*code)).unwrap();
            }
            assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil", "late y consent: native_close={native_close}, interleave={interleave}");
            assert_eq!(printed(&mut vm, "romacs-gui-pending"), "nil");
            let original = printed(&mut vm, "(with-current-buffer fileio-original (buffer-string))");
            assert!(original.contains("unsaved"));
            if interleave == "edit" {
                assert_eq!(original, "\"unsavedayfirst\\nsecond\\nthird\\n\"");
            } else if interleave == "hidden" {
                assert_eq!(printed(&mut vm, "(buffer-string)"), format!("{}ay\"", before_keys.strip_suffix('"').unwrap()));
                assert_eq!(original, "\"unsavedfirst\\nsecond\\nthird\\n\"");
            }
            if interleave == "save" {
                assert!(std::fs::read_to_string(&file).unwrap().contains("unsaved"));
            } else {
                assert_eq!(std::fs::read_to_string(&file).unwrap(), "first\nsecond\nthird\n");
            }
            assert!(printed(&mut vm, "(buffer-string)").contains('y'), "late y must insert normally");
            println!("stale consent rejected: native_close={native_close}, interleave={interleave}");
        }
    }
}

#[test]
fn fileio_gui_quit_checks_hidden_visit_and_restores_answer_keys() {
    let (mut vm, _) = fileio_fixture("hidden");
    printed(&mut vm, "(insert \"unsaved\") (set-buffer (get-buffer-create \"*scratch*\")) (set-window-buffer (selected-window) (current-buffer))");
    fileio_native_keys(&mut vm, &[24, 3, 110]);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
    let before = printed(&mut vm, "(buffer-string)");
    fileio_native_keys(&mut vm, &[121]);
    assert_ne!(printed(&mut vm, "(buffer-string)"), before, "answer y must return to ordinary insertion after n in a non-visiting buffer");
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
}

#[test]
fn fileio_modtime_command_save_prompts_and_skips_content_reads() {
    let (mut vm, file) = fileio_fixture("mtime-command");
    let meta = std::fs::metadata(&file).unwrap();
    let original = std::fs::read(&file).unwrap();
    printed(&mut vm, "(insert \"local\")");
    // A same-size, unchanged-modtime external write is deliberately not
    // detected by GNU. The production C-x C-s route must never read it.
    std::fs::write(&file, vec![b'z'; original.len()]).unwrap();
    let stamp = meta.modified().unwrap();
    std::fs::File::open(&file).unwrap().set_times(std::fs::FileTimes::new().set_modified(stamp)).unwrap();
    printed(&mut vm, "(fset 'insert-file-contents (lambda (&rest args) (signal 'error '(\"CONTENT_READ_FORBIDDEN\")))) nil");
    fileio_native_keys(&mut vm, &[24, 19]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "localfirst\nsecond\nthird\n", "MTIME_COMMAND_NO_CONTENT_READ");
    printed(&mut vm, "(insert \"again\")");
    std::fs::write(&file, "external writer\n").unwrap();
    fileio_native_keys(&mut vm, &[24, 19]);
    assert_eq!(printed(&mut vm, "(car romacs-gui-pending)"), "save", "MTIME_SUPERSESSION_PROMPT");
    assert_eq!(printed(&mut vm, "(with-current-buffer (window-buffer (minibuffer-window)) (buffer-string))"), "\"File changed on disk; overwrite it? (y/n; C-g cancels)\"", "MTIME_TARGET_MESSAGE");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "external writer\n");
    fileio_native_keys(&mut vm, &[110]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "external writer\n", "MTIME_CANCEL_PRESERVES_DISK");
    fileio_native_keys(&mut vm, &[24, 19, 121]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "localagainfirst\nsecond\nthird\n", "MTIME_CONFIRMED_SAVE");
    assert_eq!(printed(&mut vm, "(verify-visited-file-modtime)"), "t");
    assert_eq!(printed(&mut vm, "(with-current-buffer (window-buffer (minibuffer-window)) (buffer-string))"),
               format!("\"Wrote {}\"", file.display()), "MTIME_CONFIRMED_NOT_CANCELLED");
    println!("C-x C-s saved unchanged metadata with CONTENT_READ_FORBIDDEN; supersession n/y through native command dispatch");
}

#[test]
fn fileio_gui_supersession_preserves_external_bytes() {
    for modified in [false, true] {
        let (mut vm, file) = fileio_fixture(if modified { "supersession-dirty" } else { "supersession-clean" });
        if modified { printed(&mut vm, "(insert \"local edit\")"); }
        std::fs::write(&file, "external edit\n").unwrap();
        let before = printed(&mut vm, "(buffer-string)");
        let outcome = vm.eval_source("(romacs-gui-save-buffer)").map(|_| ());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "external edit\n", "save overwrote an external writer (modified={modified}, outcome={outcome:?})");
        assert_eq!(printed(&mut vm, "(buffer-string)"), before);
        if modified { assert_eq!(printed(&mut vm, "(car romacs-gui-pending)"), "save", "dirty supersession must prompt"); }
        println!("supersession modified={modified}: disk external edit preserved, buffer preserved");
    }
}

#[test]
fn fileio_gui_supersession_fails_closed_on_unreadable_text_or_removed_file() {
    for binary in [false, true] {
        let (mut vm, file) = fileio_fixture(if binary { "binary-external" } else { "removed-external" });
        printed(&mut vm, "(insert \"local edit\")");
        let original = printed(&mut vm, "(buffer-string)");
        if binary { std::fs::write(&file, [255, 0, 128]).unwrap(); }
        else { std::fs::remove_file(&file).unwrap(); }
        vm.eval_source("(romacs-gui-save-buffer)").unwrap();
        assert_eq!(printed(&mut vm, "(car romacs-gui-pending)"), "save");
        assert_eq!(printed(&mut vm, "(buffer-string)"), original);
        if binary { assert_eq!(std::fs::read(file).unwrap(), vec![255, 0, 128]); }
        else { assert!(!file.exists(), "save must not recreate an externally removed file"); }
    }
}

#[test]
fn file_identity_gui_hardlink_reuses_native_visit() {
    let (mut vm, file) = fileio_fixture("identity-hardlink");
    let hard = file.with_file_name("hard.org");
    let _ = std::fs::remove_file(&hard);
    std::fs::hard_link(&file, &hard).unwrap();
    printed(&mut vm, "(setq identity-original (current-buffer)) (insert \"live\")");
    let sym = file.with_file_name("symlink.org");
    let _ = std::fs::remove_file(&sym);
    std::os::unix::fs::symlink(&file, &sym).unwrap();
    for alias in [hard, sym, file.parent().unwrap().join("./notes.org")] {
        visit_files(&mut vm, &[alias]).unwrap();
        assert_eq!(printed(&mut vm, "(eq identity-original (current-buffer))"), "t", "IDENTITY_GUI_HARDLINK_REUSES_NATIVE_BUFFER");
    }
    assert_eq!(printed(&mut vm, "(eq identity-original (current-buffer))"), "t", "IDENTITY_GUI_HARDLINK_REUSES_NATIVE_BUFFER");
    assert_eq!(printed(&mut vm, "(buffer-string)"), "\"livefirst\\nsecond\\nthird\\n\"", "IDENTITY_GUI_PRESERVES_EDITS");
}

#[test]
fn file_identity_gui_adopts_direct_lisp_visit_and_checks_quit() {
    let (mut vm, file) = fileio_fixture("identity-direct");
    let direct = file.with_file_name("direct.org");
    let hard = file.with_file_name("direct-hard.org");
    std::fs::write(&direct, "direct-disk").unwrap();
    let _ = std::fs::remove_file(&hard);
    std::fs::hard_link(&direct, &hard).unwrap();
    printed(&mut vm, &format!("(setq identity-direct (get-buffer-create (generate-new-buffer-name \"direct\"))) (set-buffer identity-direct) (insert-file-contents {} t) (insert \"live\")", lisp_string(direct.to_str().unwrap())));
    visit_files(&mut vm, &[hard]).unwrap();
    assert_eq!(printed(&mut vm, "(eq identity-direct (current-buffer))"), "t", "IDENTITY_GUI_ADOPTS_DIRECT_LISP_VISIT");
    assert_eq!(printed(&mut vm, "(and (memq identity-direct romacs-gui-visits) (romacs-gui-dirty-p) t)"), "t", "IDENTITY_GUI_ADOPTED_VISIT_REMAINS_DIRTY");
}

#[test]
fn file_identity_gui_unreadable_duplicate_reports_without_aborting() {
    use std::os::unix::fs::PermissionsExt;
    let (mut vm, file) = fileio_fixture("identity-unreadable");
    let denied = file.with_file_name("denied.org");
    let hard = file.with_file_name("denied-hard.org");
    std::fs::write(&denied, "denied").unwrap();
    let _ = std::fs::remove_file(&hard);
    std::fs::hard_link(&denied, &hard).unwrap();
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(std::fs::read(&denied).is_err(), "IDENTITY_DENIED_FIXTURE_REALLY_UNREADABLE");
    let result = visit_files(&mut vm, &[denied.clone(), denied.clone(), hard]);
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(result.is_ok(), "IDENTITY_GUI_DUPLICATE_PERMISSION_ERROR_MUST_NOT_ABORT: {result:?}");
    assert_eq!(printed(&mut vm, "(length romacs-gui-visit-errors)"), "3", "IDENTITY_GUI_EACH_DENIED_VISIT_RECORDED");
}

#[test]
fn fileio_gui_duplicate_visit_reuses_live_edits() {
    let (mut vm, file) = fileio_fixture("duplicate");
    printed(&mut vm, "(setq fileio-first-buffer (current-buffer)) (insert \"local edit\")");
    let alias = file.parent().unwrap().join("./notes.org");
    visit_files(&mut vm, &[alias]).unwrap();
    assert_eq!(printed(&mut vm, "(eq fileio-first-buffer (current-buffer))"), "t", "second visit created a stale competing buffer");
    assert_eq!(printed(&mut vm, "(buffer-string)"), "\"local editfirst\\nsecond\\nthird\\n\"");
    chord(&mut vm, 19);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "local editfirst\nsecond\nthird\n");
    println!("duplicate alias visit retained same buffer and saved its live edits");
}

#[test]
fn fileio_gui_modified_quit_requires_explicit_confirmation() {
    let (mut vm, file) = fileio_fixture("quit");
    printed(&mut vm, "(insert \"unsaved\")");
    chord(&mut vm, 3);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil", "C-x C-c discarded unsaved work without confirmation");
    // The question is the echo area's message, shown once the command returns.
    crate::echo::show_current_message(&mut vm).unwrap();
    let prompt = printed(&mut vm, "(with-current-buffer (window-buffer (minibuffer-window)) (buffer-string))");
    assert!(prompt.contains("(y/n"), "GUI confirmation must be visible, not stdout only: {prompt}");
    key(&mut vm, 110);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
    assert!(printed(&mut vm, "(buffer-string)").contains("unsaved"));
    chord(&mut vm, 3);
    key(&mut vm, 7);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "nil");
    chord(&mut vm, 3);
    key(&mut vm, 121);
    assert_eq!(printed(&mut vm, "romacs-gui-quit-requested"), "t");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "first\nsecond\nthird\n");
    println!("quit: initial request, n and C-g preserve editor; y explicitly permits discard");
}

#[test]
fn fileio_gui_modified_kill_requires_explicit_confirmation() {
    let (mut vm, _) = fileio_fixture("kill");
    printed(&mut vm, "(setq fileio-kill-name (current-buffer)) (insert \"unsaved\")");
    chord(&mut vm, 107);
    assert_eq!(printed(&mut vm, "(and (get-buffer fileio-kill-name) t)"), "t", "C-x k discarded unsaved buffer");
    key(&mut vm, 110);
    assert_eq!(printed(&mut vm, "(and (get-buffer fileio-kill-name) t)"), "t");
    chord(&mut vm, 107);
    key(&mut vm, 121);
    assert_eq!(printed(&mut vm, "(and (get-buffer fileio-kill-name) t)"), "t", "get-buffer preserves a retained buffer object's identity, even when dead");
    assert_eq!(printed(&mut vm, "(buffer-live-p fileio-kill-name)"), "nil", "KILL_CONFIRMED_BUFFER_DEAD");
}

#[test]
fn fileio_gui_plus_line_is_not_a_filename() {
    let (mut vm, file) = fileio_fixture("plus-line");
    initialize_files(&mut vm, &["+2".into(), file.clone()]).unwrap();
    assert_eq!(printed(&mut vm, "(point)"), "7");
    initialize_files(&mut vm, &["+2:3".into(), file.clone()]).unwrap();
    assert_eq!(printed(&mut vm, "buffer-file-name"), lisp_string(file.to_str().unwrap()));
    assert_eq!(printed(&mut vm, "(point)"), "9");
    let literal = std::env::current_dir().unwrap().join("+2:3");
    initialize_files(&mut vm, &["--".into(), "+2:3".into()]).unwrap();
    assert_eq!(printed(&mut vm, "buffer-file-name"), lisp_string(literal.to_str().unwrap()));
    assert_eq!(printed(&mut vm, "(buffer-string)"), "\"\"");
    assert_eq!(printed(&mut vm, "(let ((buffers romacs-gui-visits) (found nil)) (while buffers (with-current-buffer (car buffers) (when (and buffer-file-name (string-match \"/+2$\" buffer-file-name)) (setq found t))) (setq buffers (cdr buffers))) found)"), "nil");
}

#[test]
fn fileio_gui_position_columns_follow_display_cells_and_require_digits() {
    let (mut vm, file) = fileio_fixture("display-columns");
    for (text, argument, point) in [("\tabc\n", "+1:4", "2"), ("日本語\n", "+1:3", "2"), ("a\u{301}b\n", "+1:3", "4")] {
        printed(&mut vm, &format!("(erase-buffer) (insert {})", lisp_string(text)));
        visit_files(&mut vm, &[argument.into(), file.clone()]).unwrap();
        assert_eq!(printed(&mut vm, "(point)"), point, "{argument}: {text:?}");
    }
    printed(&mut vm, "(setq romacs-gui-preserve-mode-line t) (set-default 'mode-line-format '(\"GNU sentinel\"))");
    visit_files(&mut vm, std::slice::from_ref(&file)).unwrap();
    assert_eq!(printed(&mut vm, "(default-value 'mode-line-format)"), "(\"GNU sentinel\")");
    for name in ["++2", "+2:+3", "+2:", "+:3"] {
        assert!(parse_position_number(name).is_none());
        visit_files(&mut vm, &[name.into()]).unwrap();
        assert_eq!(printed(&mut vm, "buffer-file-name"), lisp_string(std::env::current_dir().unwrap().join(name).to_str().unwrap()));
    }
    let mut gnu_only = Vm::new();
    gnu_only.eval_source(GUI_SUPPORT).unwrap();
    assert!(crate::presentation::Presentation::default().window_close(&mut gnu_only).unwrap(), "GNU-only launch must still allow native window close without GUI stand-ins");
}

#[test]
fn fileio_gui_reverse_edit_to_saved_bytes_stays_modified() {
    let (mut vm, file) = fileio_fixture("counter-history");
    let before = vm.frame_snapshot(1200, 800).unwrap().windows[0].snapshot.mode_line.clone().unwrap().utf8;
    let original = printed(&mut vm, "(buffer-string)");
    fileio_native_keys(&mut vm, &[120, 127]);
    assert_eq!(printed(&mut vm, "(buffer-string)"), original, "COUNTERS_GUI_REVERSE_BYTES_EQUAL");
    let dirty = printed(&mut vm, "(romacs-gui-dirty-p)");
    let reversed = vm.frame_snapshot(1200, 800).unwrap().windows[0].snapshot.mode_line.clone().unwrap().utf8;
    println!("COUNTERS_REVERSE_EDIT bytes_equal=true dirty={dirty} before={before:?} reversed={reversed:?}; insertion followed by DEL, not undo");
    assert_eq!(dirty, "t", "COUNTERS_GUI_HISTORY_NOT_TEXT_EQUALITY");
    assert_ne!(before, reversed, "COUNTERS_GUI_REVERSE_INDICATOR_STAYS_MODIFIED");
    fileio_native_keys(&mut vm, &[24, 19]);
    assert_eq!(printed(&mut vm, "(romacs-gui-dirty-p)"), "nil", "COUNTERS_GUI_SAVE_CLEARS_NATIVE_STATE");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "first\nsecond\nthird\n");
}

#[test]
fn fileio_gui_visiting_wires_modified_indicator() {
    let (mut vm, _) = fileio_fixture("indicator");
    let before = vm.frame_snapshot(1200, 800).unwrap().windows[0].snapshot.mode_line.clone().unwrap().utf8;
    key(&mut vm, 120);
    let dirty = vm.frame_snapshot(1200, 800).unwrap().windows[0].snapshot.mode_line.clone().unwrap().utf8;
    chord(&mut vm, 19);
    let saved = vm.frame_snapshot(1200, 800).unwrap().windows[0].snapshot.mode_line.clone().unwrap().utf8;
    assert_ne!(before, dirty, "visited buffer mode line does not expose modification");
    assert_eq!(before, saved);
}
