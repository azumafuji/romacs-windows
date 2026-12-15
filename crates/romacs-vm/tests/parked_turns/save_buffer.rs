//! The public `save-buffer` with its unlock parked: a replacement
//! `unlock-file` sleeps once, only after the save wrote F. Meanwhile a
//! peer writes G in Latin-1 (setting `last-coding-system-used`), a moving
//! collection runs and a key is typed in F. GNU runs none of them inside
//! the save: F must keep UTF-8, and an edit made after F's bytes must stay
//! unsaved.
use super::super::{Keys, bootstrap, finish, host_wait, step_of, text};
use romacs_core::{Step, TurnId, Wait, Woke};
use romacs_vm::Vm;
use std::path::{Path, PathBuf};

const F_BYTES: &[u8] = "café".as_bytes();

/// A moving-collector VM visiting F in the selected window: UTF-8, holding
/// "café" unsaved, its unlock replaced. F, G and F's lock live in a private
/// temporary directory; no backups, auto-saves or VC.
fn visiting_f() -> (Vm, tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (f, g) = (root.join("f.txt"), root.join("g.txt"));
    std::fs::write(&f, "").unwrap();
    let mut vm = bootstrap(true, true, 0);
    text(&mut vm, &format!(r#"(progn
      (setq t-f {f:?} t-g {g:?} t-pause nil t-paused nil
            make-backup-files nil auto-save-default nil vc-handled-backends nil
            create-lockfiles t write-region-inhibit-fsync t)
      (fset 't-real-unlock (symbol-function 'unlock-file))
      (fset 'unlock-file
            (lambda (file)
              (when (and t-pause (equal (expand-file-name file) t-f)
                         (eql (file-attribute-size (file-attributes t-f)) {n}))
                (setq t-pause nil t-paused t)
                (sleep-for 0.02))
              (t-real-unlock file)))
      (switch-to-buffer (setq t-fb (find-file-noselect t-f)))
      (setq-local require-final-newline nil)
      (set-buffer-file-coding-system 'utf-8-unix)
      (insert "café")
      (setq t-pause t))"#, f = f.to_str().unwrap(), g = g.to_str().unwrap(), n = F_BYTES.len()));
    (vm, dir, f, g)
}

/// A save can park on metadata or temp creation before the tested
/// callback. Drive those jobs, stopping at the callback's own sleep.
fn at_callback(vm: &mut Vm, id: TurnId, mut step: Step) -> Step {
    while matches!(step, Step::Waiting(Wait::Poll { deadline: None, .. })) {
        step = vm.resume_turn(id, host_wait(&step)).unwrap();
    }
    assert!(matches!(step, Step::Waiting(Wait::Poll { deadline: Some(_), .. })), "{step:?}");
    step
}

/// A peer turn writes G in Latin-1 beside the parked save. Afterwards
/// the global coding is G's, so the save's next read of it is exposed.
fn peer_writes_g(vm: &mut Vm, g: &Path) {
    let source = r#"(with-temp-buffer (insert "gé")
                      (let ((coding-system-for-write 'iso-latin-1-unix)) (write-region nil nil t-g)))"#;
    assert_eq!(vm.run_turn(TurnId(9), source).unwrap(), Step::Done, "the peer ran beside the save");
    assert_eq!(std::fs::read(g).unwrap(), b"g\xe9", "G is Latin-1");
    assert_eq!(text(vm, "last-coding-system-used"), "iso-latin-1-unix", "the window is real");
    text(vm, "(garbage-collect)");
}

#[test]
fn save_buffer_keeps_its_own_coding_when_a_peer_writes_during_its_unlock() {
    let (mut vm, _dir, f, g) = visiting_f();
    let id = TurnId(1);
    let step = vm.run_turn(id, "(with-current-buffer t-fb (save-buffer))").unwrap();
    let step = at_callback(&mut vm, id, step);
    assert_eq!(text(&mut vm, "t-paused"), "t");
    assert_eq!(std::fs::read(&f).unwrap(), F_BYTES, "F was written before the unlock");
    peer_writes_g(&mut vm, &g);
    finish(&mut vm, id, step);
    assert_eq!(text(&mut vm, "(with-current-buffer t-fb
                               (list buffer-file-coding-system (buffer-modified-p)
                                     (verify-visited-file-modtime) (file-locked-p t-f)))"),
               "(utf-8-unix nil t nil)", "F kept the coding its save used, saved and unlocked");
    text(&mut vm, "(with-current-buffer t-fb (goto-char (point-max)) (insert \"é\") (save-buffer))");
    assert_eq!(std::fs::read(&f).unwrap(), "caféé".as_bytes(), "F's next save is still UTF-8");
}

#[test]
fn a_key_typed_in_f_while_save_buffer_unlocks_leaves_f_modified() {
    use romacs_vm::CommandEvent;
    let (mut vm, _dir, f, g) = visiting_f();
    vm.share_quit_signal(std::sync::Arc::new(romacs_vm::QuitSignal::new()));
    vm.set_host_parking(true);
    let keys = Keys::default();
    vm.set_host_input(Some(Box::new(keys.clone())));
    text(&mut vm, "(progn (global-set-key [f12] 'save-buffer) (setq command-error-function #'ignore))");
    keys.press(CommandEvent::Named("f12".into()));
    let mut save = step_of(vm.run_command_turn(TurnId(1)).unwrap());
    while let Ok(wait @ Wait::Poll { deadline: None, .. }) = save {
        save = step_of(vm.resume_command_turn(TurnId(1), host_wait(&Step::Waiting(wait))).unwrap());
    }
    assert!(matches!(save, Ok(Wait::Poll { deadline: Some(_), .. })), "the save parked in its unlock: {save:?}");
    assert_eq!(text(&mut vm, "t-paused"), "t");
    assert_eq!(std::fs::read(&f).unwrap(), F_BYTES);
    keys.press(CommandEvent::Character(i64::from(b'X')));
    let typed = step_of(vm.run_command_turn(TurnId(2)).unwrap());
    peer_writes_g(&mut vm, &g);
    while let Ok(wait @ Wait::Poll { .. }) = save {
        save = step_of(vm.resume_command_turn(TurnId(1), host_wait(&Step::Waiting(wait))).unwrap());
    }
    assert_eq!(save, Err(None), "the save ended cleanly");
    match typed {
        Ok(Wait::Claim(key)) => {
            assert_eq!(vm.take_handed_turns(), vec![(TurnId(2), key)], "F's claim goes to the key");
            text(&mut vm, "(garbage-collect)");
            assert_eq!(step_of(vm.resume_command_turn(TurnId(2), Woke::Claimed(key)).unwrap()), Err(None));
        }
        other => assert_eq!(other, Err(None), "the key ran through at once"),
    }
    text(&mut vm, "(garbage-collect)");
    assert_eq!(text(&mut vm, "(with-current-buffer t-fb (list (buffer-string) (buffer-modified-p) buffer-file-coding-system))"),
               "(\"caféX\" t utf-8-unix)", "X is kept and not marked saved; F's coding is its own");
    assert_eq!(std::fs::read(&f).unwrap(), F_BYTES, "F on disk predates X");
}

/// A temporary file already has the bytes. Its rename can run Lisp or
/// fail. Until it succeeds, the visited file still has the old bytes.
fn parked_replacement(mode: &str, quitting: bool) {
    let (mut vm, _dir, f, g) = visiting_f();
    text(&mut vm, &format!(r#"(progn
      (setq t-pause nil t-replace '{mode} t-result nil t-temp nil)
      (setq-local file-precious-flag t)
      (setq t-ack nil)
      (when (memq t-replace '(ack ack-fail ack-quit ack-delegate ack-delegate-ok))
        ;; Like a remote handler that acknowledges its own temporary write.
        (defun t-remote (op &rest args)
          (let ((inhibit-file-name-handlers
                 (cons 't-remote (and (eq op inhibit-file-name-operation)
                                      inhibit-file-name-handlers)))
                (inhibit-file-name-operation op))
            (if (and (eq op 'write-region) (equal (nth 4 args) t-f))
                (progn
                  (write-region (nth 0 args) (nth 1 args) (nth 2 args) nil
                                (if (memq t-replace '(ack-delegate ack-delegate-ok)) (nth 4 args) 'silent))
                  (setq buffer-file-name (nth 4 args))
                  (set-visited-file-modtime
                   (file-attribute-modification-time (file-attributes (nth 2 args))))
                  (set-buffer-modified-p nil)
                  (setq t-ack t))
              (apply op args))))
        (push (cons (concat (regexp-quote t-f) "\\'") 't-remote) file-name-handler-alist))
      (fset 't-real-rename (symbol-function 'rename-file))
      (fset 'rename-file
            (lambda (old new &optional overwrite)
              (when (equal new t-f)
                (setq t-temp old)
                (sleep-for 0.02)
                (when (memq t-replace '(fail ack-fail ack-delegate))
                  (signal 'file-error '("Could not rename"))))
              (t-real-rename old new overwrite))))"#));
    let id = TurnId(1);
    let step = vm.run_turn(id, "(setq t-result (condition-case err
                      (progn (with-current-buffer t-fb (save-buffer)) 'ok)
                    (quit 'quit) (error (car err))))").unwrap();
    let step = at_callback(&mut vm, id, step);
    assert_eq!(std::fs::read(&f).unwrap(), b"");
    let temp = text(&mut vm, "t-temp");
    assert_eq!(std::fs::read(temp.trim_matches('"')).unwrap(), F_BYTES);
    let during = text(&mut vm, "(with-current-buffer t-fb (buffer-modified-p))");
    peer_writes_g(&mut vm, &g);
    if quitting {
        assert_eq!(vm.resume_turn(id, Woke::Quit).unwrap(), Step::Done);
    } else {
        finish(&mut vm, id, step);
    }
    let status = text(&mut vm, "(with-current-buffer t-fb
        (list t-result (buffer-modified-p) buffer-file-coding-system
              (verify-visited-file-modtime) (equal buffer-file-name t-f)))");
    if mode.starts_with("ack") { assert_eq!(text(&mut vm, "t-ack"), "t"); }
    if matches!(mode, "fail" | "ack-fail" | "ack-delegate") || quitting {
        assert_eq!(std::fs::read(&f).unwrap(), b"");
        let fault = if quitting { "quit" } else { "file-error" };
        assert_eq!(status, format!("({fault} t utf-8-unix t t)"), "still unsaved after {fault}");
    } else {
        assert_eq!(std::fs::read(&f).unwrap(), F_BYTES);
        assert_eq!(status, "(ok nil utf-8-unix t t)");
    }
    assert_eq!(during, "t", "the temporary file was not yet installed");
}

#[test]
fn a_precious_save_commits_its_own_coding_only_after_rename() { parked_replacement("ok", false); }

#[test]
fn a_failed_rename_keeps_the_buffer_unsaved() { parked_replacement("fail", false); }

#[test]
fn a_quit_during_rename_keeps_the_buffer_unsaved() { parked_replacement("wait", true); }

/// A handler may leave the time of the destination in the buffer, even
/// though the bytes it wrote are in the temporary file about to replace it.
#[test]
fn the_renamed_file_supplies_the_time_after_a_handler_writes_it() {
    let (mut vm, _dir, f, _) = visiting_f();
    let result = text(&mut vm, r#"(progn
      (setq t-pause nil t-handled nil)
      (setq-local file-precious-flag t)
      (set-file-times t-f '(25000 0 0 0))
      (set-visited-file-modtime)
      (defun t-handler (op &rest args)
        (let ((inhibit-file-name-handlers
               (cons 't-handler (and (eq op inhibit-file-name-operation)
                                     inhibit-file-name-handlers)))
              (inhibit-file-name-operation op))
          (if (and (eq op 'write-region) (equal (nth 4 args) t-f))
              (progn
                (setq t-handled t)
                (write-region (nth 0 args) (nth 1 args) (nth 2 args) nil 'silent)
                (set-visited-file-modtime))
            (apply op args))))
      (let ((file-name-handler-alist
             (cons (cons (concat (regexp-quote t-f) "\\'") 't-handler)
                   file-name-handler-alist)))
        (save-buffer))
      (list t-handled (buffer-modified-p) (verify-visited-file-modtime)
            (equal (visited-file-modtime)
                   (file-attribute-modification-time (file-attributes t-f)))))"#);
    assert_eq!(std::fs::read(f).unwrap(), F_BYTES);
    assert_eq!(result, "(t nil t t)");
}

/// A second save while the first one still has a temporary file. The
/// callback sees the destination as it is and explicitly saves Y to it.
fn replacing_again(site: &str) -> (String, Vec<u8>, usize) {
    let (mut vm, dir, f, _) = visiting_f();
    let status = text(&mut vm, &format!(r#"(progn
      (setq t-pause nil t-nest '{site} t-inner nil)
      (setq-local file-precious-flag t)
      (defun t-nested (site)
        (when (and (eq t-nest site) (equal buffer-file-name t-f))
          (setq t-nest nil)
          (set-visited-file-modtime)
          (goto-char (point-max))
          (insert "Y")
          (save-buffer)
          (setq t-inner (not (buffer-modified-p)))))
      (fset 'unlock-file (lambda (path) (t-nested 'unlock) (t-real-unlock path)))
      (fset 't-rename (symbol-function 'rename-file))
      (fset 'rename-file
            (lambda (old new &optional overwrite)
              (when (equal new t-f) (t-nested 'rename))
              (t-rename old new overwrite)))
      (list (condition-case err (progn (save-buffer) 'done) (error (car err)))
            t-inner (buffer-string) (buffer-modified-p) (verify-visited-file-modtime)))"#));
    let surviving = std::fs::read_dir(dir.path()).unwrap()
        .filter_map(Result::ok)
        .filter(|file| file.file_name().to_string_lossy().contains(".tmp")).count();
    (status, std::fs::read(f).unwrap(), surviving)
}

#[test]
fn the_newer_save_supersedes_a_replacement_before_rename() {
    let (status, bytes, remaining) = replacing_again("unlock");
    assert_eq!(bytes, "caféY".as_bytes(), "{status}");
    assert_eq!(status, "(done t \"caféY\" nil t)");
    assert_eq!(remaining, 0);
}

#[test]
fn a_newer_save_inside_rename_cannot_leave_lost_text_marked_saved() {
    let (status, bytes, _) = replacing_again("rename");
    // The Lisp override calls the real rename after the inner save.
    assert_eq!(bytes, F_BYTES, "{status}");
    assert_eq!(status, "(error t \"caféY\" t t)");
}

/// An indirect buffer shares the text counter. Its own visiting write
/// does not install F, even when the time recorded for F still matches.
#[test]
fn an_indirect_visit_to_another_file_cannot_confirm_a_replacement() {
    for restore in ["nil", "(set-visited-file-modtime)"] {
        let (mut vm, _dir, f, g) = visiting_f();
        let answer = text(&mut vm, &format!(r#"(progn
          (setq t-pause nil t-again t t-shadow nil)
          (setq-local file-precious-flag t)
          (make-indirect-buffer t-fb "t-side")
          (fset 'unlock-file
                (lambda (path)
                  (when (and t-again (eq (current-buffer) t-fb))
                    (setq t-again nil)
                    (with-current-buffer "t-side"
                      (let ((coding-system-for-write 'utf-8-unix))
                        (write-region nil nil t-g nil t)))
                    {restore}
                    (setq t-shadow t))
                  (t-real-unlock path)))
          (list (condition-case err (progn (save-buffer) 'done) (error (car err)))
                t-shadow (buffer-string) (buffer-modified-p)))"#));
        assert_eq!(std::fs::read(g).unwrap(), F_BYTES, "{restore} {answer}");
        let bytes = std::fs::read(f).unwrap();
        if bytes.is_empty() {
            assert_eq!(answer, "(error t \"café\" t)", "{restore}: F was never installed");
        } else {
            assert_eq!(bytes, F_BYTES, "{restore} {answer}");
            assert_eq!(answer, "(done t \"café\" nil)", "{restore}");
        }
    }
}

#[test]
fn a_handlers_acknowledgement_waits_for_the_rename() { parked_replacement("ack", false); }

#[test]
fn a_handlers_acknowledgement_does_not_survive_a_failed_rename() { parked_replacement("ack-fail", false); }

#[test]
fn a_handlers_acknowledgement_does_not_survive_a_quit() { parked_replacement("ack-quit", true); }

fn edit_in_unlock(precious: bool) {
    let (mut vm, _dir, f, _) = visiting_f();
    let setting = if precious { "t" } else { "nil" };
    let status = text(&mut vm, &format!(r#"(progn
      (setq-local file-precious-flag {setting})
      (setq t-once t t-edited nil)
      (fset 'unlock-file
            (lambda (path)
              (when (and t-once (eq (current-buffer) t-fb))
                (setq t-once nil t-edited t)
                (insert "!"))
              (t-real-unlock path)))
      (save-buffer)
      (list t-edited (buffer-string) (buffer-modified-p)
            (verify-visited-file-modtime) (file-locked-p t-f)))"#));
    assert_eq!(std::fs::read(f).unwrap(), F_BYTES, "{status}");
    assert_eq!(status, "(t \"café!\" t t t)", "{setting}");
}

#[test]
fn an_edit_in_unlock_keeps_its_lock() { edit_in_unlock(false); }

#[test]
fn an_edit_in_unlock_keeps_its_lock_after_replacement() { edit_in_unlock(true); }

#[test]
fn a_handler_delegating_a_visit_cannot_acknowledge_uninstalled_bytes() {
    parked_replacement("ack-delegate", false);
}

#[test]
fn a_delegated_handler_can_confirm_its_bytes_after_the_rename() {
    parked_replacement("ack-delegate-ok", false);
}
