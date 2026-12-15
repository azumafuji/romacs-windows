//! A visiting write may run Lisp while locking and unlocking the file.
//! A later edit must not look saved just because the unlock finished.
use super::{Step, TurnId, Vm, Wait, Woke, bootstrap, finish, quoted, text};
use std::path::PathBuf;
#[path = "save_buffer.rs"]
mod save_buffer;

const SAVE: TurnId = TurnId(1);

fn during_save(callback: &str, prepare: &str) -> (Vm, tempfile::TempDir, PathBuf, Step) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("written");
    let mut vm = bootstrap(true, true, 0);
    let file = quoted(&path);
    text(&mut vm, &format!(r#"(progn
      (setq create-lockfiles nil write-region-inhibit-fsync t)
      (defvar t-saving (get-buffer-create "t-saving"))
      (defvar t-file {file})
      (defvar t-seen nil)
      (with-current-buffer t-saving
        (insert "abc")
        (setq buffer-file-name t-file)
        {prepare})
      (defalias 't-original (symbol-function '{callback}))
      (defun {callback} (name)
        (when (and (eq (current-buffer) t-saving) (not t-seen))
          (setq t-seen (list (buffer-modified-p) (buffer-modified-tick)))
          (sleep-for 0.02))
        (t-original name)))"#));
    let step = vm.run_turn(SAVE, "(with-current-buffer t-saving (write-region nil nil t-file nil t))").unwrap();
    assert!(matches!(step, Step::Waiting(Wait::Poll { .. })), "{callback} should wait: {step:?}");
    assert_eq!(text(&mut vm, "(car t-seen)"), "t");
    if callback == "unlock-file" { assert_eq!(std::fs::read(&path).unwrap(), b"abc"); }
    (vm, dir, path, step)
}

const CHANGE: &str = r#"(with-current-buffer t-saving (goto-char (point-max)) (insert "X"))"#;
const OBSERVE: &str = "(with-current-buffer t-saving
    (list (buffer-string) (buffer-modified-p) (verify-visited-file-modtime)))";

#[test]
fn visiting_a_file_queues_the_next_edit_before_lock_and_through_unlock() {
    for callback in ["lock-file", "unlock-file"] {
        let (mut vm, _dir, path, step) = during_save(callback, "nil");
        let peer = TurnId(2);
        let edit = vm.run_turn(peer, CHANGE).unwrap();
        let other = vm.run_turn(TurnId(3), r#"(with-current-buffer (get-buffer-create "t-other") (insert "Y"))"#).unwrap();
        assert_eq!(other, Step::Done);
        finish(&mut vm, SAVE, step);
        if let Step::Waiting(Wait::Claim(key)) = edit {
            assert_eq!(vm.take_handed_turns(), [(peer, key)]);
            assert_eq!(vm.resume_turn(peer, Woke::Claimed(key)).unwrap(), Step::Done);
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        assert_eq!(text(&mut vm, OBSERVE), r#"("abcX" t t)"#, "{callback}");
        assert!(matches!(edit, Step::Waiting(Wait::Claim(_))), "{edit:?}");
        assert!(vm.quit_signal().busy_owners().is_empty());
    }
}

#[test]
fn a_write_through_the_claim_cannot_be_marked_as_saved() {
    for (prepare, edit) in [
        ("nil", CHANGE),
        ("(set-buffer-multibyte nil)", CHANGE),
        (r#"(make-indirect-buffer t-saving "t-indirect")"#,
         r#"(with-current-buffer "t-indirect" (goto-char (point-max)) (insert "X"))"#),
    ] {
        let (mut vm, _dir, path, step) = during_save("unlock-file", prepare);
        text(&mut vm, edit);
        finish(&mut vm, SAVE, step);
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        assert_eq!(text(&mut vm, OBSERVE), r#"("abcX" t t)"#, "{prepare}");
    }
}

#[test]
fn a_changed_visit_keeps_its_name_and_unsaved_changes() {
    let (mut vm, dir, _path, step) = during_save("unlock-file", "nil");
    let new = dir.path().join("new");
    text(&mut vm, &format!("(with-current-buffer t-saving (setq buffer-file-name {new:?}))"));
    finish(&mut vm, SAVE, step);
    assert_eq!(text(&mut vm, &format!(r"(with-current-buffer t-saving
      (list (equal buffer-file-name {new:?}) (buffer-modified-p) (visited-file-modtime)))")),
      "(t t 0)");
}

#[test]
fn a_swap_with_an_identical_tick_does_not_save_the_wrong_text() {
    let (mut vm, _dir, path, step) = during_save("unlock-file", "nil");
    let tick = text(&mut vm, r#"(with-current-buffer t-saving
      (let ((other (get-buffer-create "t-swap")))
        (with-current-buffer other (insert "Y"))
        (buffer-swap-text other)
        (= (buffer-modified-tick) (cadr t-seen))))"#);
    assert_eq!(tick, "t");
    finish(&mut vm, SAVE, step);
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    assert_eq!(text(&mut vm, "(with-current-buffer t-saving (list (buffer-string) (buffer-modified-p)))"),
               r#"("Y" t)"#);
}

#[test]
fn an_unchanged_visit_gets_its_clean_flag_and_recorded_time() {
    let (mut vm, _dir, path, step) = during_save("unlock-file", "nil");
    finish(&mut vm, SAVE, step);
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    assert_eq!(text(&mut vm, OBSERVE), r#"("abc" nil t)"#);
}

#[test]
fn the_next_writer_waits_before_opening_the_file() {
    for visit in ["nil", "t"] {
        let (mut vm, _dir, path, step) = during_save("unlock-file", "nil");
        let later = TurnId(2);
        let write = format!("(with-current-buffer t-saving (write-region 2 4 t-file nil {visit}))");
        let peer = vm.run_turn(later, &write).unwrap();
        let Step::Waiting(Wait::Claim(key)) = peer else { panic!("second writer ran: {peer:?}") };
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        finish(&mut vm, SAVE, step);
        assert_eq!(vm.take_handed_turns(), [(later, key)]);
        let resumed = vm.resume_turn(later, Woke::Claimed(key)).unwrap();
        finish(&mut vm, later, resumed);
        assert_eq!(std::fs::read(&path).unwrap(), b"bc");
        assert!(vm.quit_signal().busy_owners().is_empty());
    }
}

#[test]
fn an_inner_save_owns_its_newer_attributes_after_a_callback() {
    let (mut vm, _dir, path, step) = during_save("unlock-file", "nil");
    text(&mut vm, CHANGE);
    text(&mut vm, "(with-current-buffer t-saving (write-region nil nil t-file nil t))");
    finish(&mut vm, SAVE, step);
    assert_eq!(std::fs::read(path).unwrap(), b"abcX");
    assert_eq!(text(&mut vm, OBSERVE), r#"("abcX" nil t)"#);
}

/// A compression handler can set the requested name and modtime itself.
/// A successful visit still marks what it wrote as saved. A change to a
/// different name, or an edit after the write, belongs to its author.
#[test]
fn a_handler_may_install_the_requested_file_name_while_saving() {
    for (visit, change, expected) in [
        ("t", "nil", r#"(handled "abc" "magic" nil)"#),
        (r#""relative.gz""#, "nil", r#"(handled "abc" "relative.gz" nil)"#),
        ("t-visit", "nil", r#"(handled "abc" "target" nil)"#),
        ("t", CHANGE, r#"(handled "abcX" "magic" t)"#),
        ("t", "(with-current-buffer t-saving (aset buffer-file-name (1- (length buffer-file-name)) ?d))",
         r#"(handled "abc" "magid" t)"#),
        ("t-visit", "(with-current-buffer t-saving (setq buffer-file-name t-other))",
         r#"(handled "abc" "other" t)"#),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let mut vm = bootstrap(true, true, 0);
        text(&mut vm, &format!(r#"(progn
          (setq create-lockfiles nil)
          (defvar t-saving (get-buffer-create "t-saving"))
          (defvar t-file {file:?})
          (defvar t-visit {target:?})
          (defvar t-other {other:?})
          (with-current-buffer t-saving
            (setq default-directory (file-name-directory t-file))
            (insert "abc"))
          (defun t-handler (op start end file append visit &rest _)
            (let ((inhibit-file-name-operation op)
                  (inhibit-file-name-handlers '(t-handler)))
              (write-region start end file append 'silent))
            (setq buffer-file-name (if (stringp visit) visit file))
            (sleep-for 0.02)
            'handled)
          (put 't-handler 'operations '(write-region))
          (setq file-name-handler-alist '(("/magic\\'" . t-handler))))"#,
            file = base.join("magic"), target = base.join("target"), other = base.join("other")));
        let form = format!("(setq t-result (with-current-buffer t-saving (write-region nil nil t-file nil {visit})))");
        let step = vm.run_turn(SAVE, &form).unwrap();
        assert!(matches!(step, Step::Waiting(Wait::Poll { .. })), "{step:?}");
        assert_eq!(std::fs::read(base.join("magic")).unwrap(), b"abc");
        text(&mut vm, change);
        finish(&mut vm, SAVE, step);
        let got = text(&mut vm, "(with-current-buffer t-saving
            (list t-result (buffer-string) (file-name-nondirectory buffer-file-name) (buffer-modified-p)))");
        assert_eq!(got, expected, "{visit} {change}");
        assert_eq!(text(&mut vm, "(with-current-buffer t-saving (file-name-absolute-p buffer-file-name))"), "t");
        assert!(vm.quit_signal().busy_owners().is_empty());
    }
}
