//! A window made to show a buffer counts it shown and stamps the time
//! (window.c `set_window_buffer`:4356): `buffer-display-count` and
//! `buffer-display-time`, which `clean-buffer-list` and `ibuffer` read.
use romacs_vm::Vm;

/// Pinned GNU, `emacs -Q --batch`, gives `(1 (0 nil) (1 t) 3 4 (nil t))`:
/// the initial window shows `*scratch*` once; showing a buffer, the same one
/// again, with KEEP-MARGINS, and in a split's new window each count one; a
/// nil count stays nil while the time is still stamped.
const SHOWINGS: &str = r#"(let ((b (get-buffer-create "shown")) out)
  (push (buffer-local-value 'buffer-display-count (window-buffer (selected-window))) out)
  (push (list (buffer-local-value 'buffer-display-count b) (buffer-local-value 'buffer-display-time b)) out)
  (set-window-buffer nil b)
  (push (list (buffer-local-value 'buffer-display-count b) (consp (buffer-local-value 'buffer-display-time b))) out)
  (set-window-buffer nil b)
  (set-window-buffer nil b t)
  (push (buffer-local-value 'buffer-display-count b) out)
  (let* ((a (selected-window)) (h (window-pixel-height a)) (half (/ h 2)))
    (set-window-new-pixel a (- h half))
    (split-window-internal a half nil 0.5))
  (push (buffer-local-value 'buffer-display-count b) out)
  (with-current-buffer b (setq buffer-display-count nil buffer-display-time nil))
  (set-window-buffer nil b)
  (push (list (buffer-local-value 'buffer-display-count b) (consp (buffer-local-value 'buffer-display-time b))) out)
  (nreverse out))"#;

#[test]
fn showing_a_buffer_counts_and_stamps_it_as_pinned_gnu_does() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    assert_eq!(vm.eval_source(SHOWINGS).unwrap().display().unwrap(), "(1 (0 nil) (1 t) 3 4 (nil t))");
}

/// A killed buffer's windows show its replacement through `set_window_buffer`
/// (window.c `replace_buffer_in_windows_safely`), which counts it shown.
#[test]
fn a_killed_buffers_replacement_is_counted_shown() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let source = r#"(let ((doomed (get-buffer-create "doomed")))
      (set-window-buffer nil doomed)
      (let ((before (mapcar (lambda (b) (cons b (buffer-local-value 'buffer-display-count b))) (buffer-list))))
        (kill-buffer doomed)
        (list (buffer-live-p (window-buffer))
              (- (buffer-local-value 'buffer-display-count (window-buffer)) (cdr (assq (window-buffer) before))))))"#;
    assert_eq!(vm.eval_source(source).unwrap().display().unwrap(), "(t 1)");
}

/// Pinned GNU X11 (`child_frames_oracle.py --probe`) gives `((1 t) (1 t) (1 t))`:
/// a prompt shows its reused minibuffer afresh (minibuf.c:1068), so each
/// `minibuffer-setup-hook` sees it shown once.
#[test]
fn each_prompt_shows_its_minibuffer_once() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let source = r#"(let (seen)
      (let ((minibuffer-setup-hook (list (lambda () (push (list buffer-display-count (and buffer-display-time t)) seen)))))
        (dotimes (_ 3)
          (let ((unread-command-events (list ?\r)) (executing-kbd-macro t)) (read-from-minibuffer "P: "))))
      (nreverse seen))"#;
    assert_eq!(vm.eval_source(source).unwrap().display().unwrap(), "((1 t) (1 t) (1 t))");
}

/// A world's recipe stamps no time (it reads no clock), so a restored
/// process stamps the buffers its windows show, as pinned GNU's startup
/// shows `*scratch*` afresh: `emacs -Q --batch` gives it a time, count 1.
#[test]
fn a_restored_world_stamps_what_its_windows_show() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let unstamp = "(with-current-buffer (window-buffer) (setq buffer-display-time nil) (list (buffer-name) buffer-display-count))";
    assert_eq!(vm.eval_source(unstamp).unwrap().display().unwrap(), r#"("*scratch*" 1)"#);
    vm.world_reinit();
    let stamped = "(with-current-buffer (window-buffer) (list (consp buffer-display-time) buffer-display-count))";
    assert_eq!(vm.eval_source(stamped).unwrap().display().unwrap(), "(t 1)");
}

/// Every restored frame's windows are stamped: a child frame's and its own
/// child's, as the selected frame's.
#[test]
fn a_restored_world_stamps_every_frames_windows() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    for form in ["(setq child (get-buffer-create \"child\") nested (get-buffer-create \"nested\"))",
                 "(setq c (with-current-buffer child (romacs--create-frame `((parent-frame . ,(selected-frame)) (width . 10) (height . 2)))))",
                 "(setq f (with-current-buffer nested (romacs--create-frame `((parent-frame . ,c) (width . 5) (height . 2)))))",
                 "(dolist (b (list child nested (get-buffer \"*scratch*\"))) (with-current-buffer b (setq buffer-display-time nil)))"] {
        vm.eval_source(form).unwrap_or_else(|e| panic!("{form}: {e}"));
    }
    let shape = "(list (length (frame-list)) (eq (frame-parent c) (selected-frame)) (eq (frame-parent f) c)
                       (eq (window-buffer (frame-root-window c)) child) (eq (window-buffer (frame-root-window f)) nested))";
    assert_eq!(vm.eval_source(shape).unwrap().display().unwrap(), "(3 t t t t)", "a child frame and its own child, each showing its buffer");
    vm.world_reinit();
    let stamped = r#"(mapcar (lambda (name) (consp (buffer-local-value 'buffer-display-time (get-buffer name)))) '("child" "nested" "*scratch*"))"#;
    assert_eq!(vm.eval_source(stamped).unwrap().display().unwrap(), "(t t t)");
}
