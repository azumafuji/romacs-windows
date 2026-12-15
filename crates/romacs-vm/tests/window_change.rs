//! window.c's window change functions (lisp/vm/window-change.el, run by
//! each redisplay's frame snapshot). Against pinned GNU, which runs no
//! redisplay in batch: `run-window-configuration-change-hook' runs each
//! window's buffer-local functions with that window selected and its
//! buffer current, then the default ones. Of the redisplay's own run: a
//! buffer shown again in a window runs the buffer-change, size-change,
//! state-change and configuration-change functions, buffer-locally with
//! the window and by default with the frame, then records the state the
//! next run and `window-old-buffer' compare with; an unchanged frame runs
//! none (the GUI parity harnesses compare the whole cycle with GNU's).
#[path = "support/tree_lisp.rs"]
mod tree_lisp;
#[path = "support/gnu_lisp.rs"]
mod gnu_lisp;
use gnu_lisp::gnu_lisp;

const CONFIGURATION: &str = r#"(let ((log nil) (a (get-buffer-create "wc-a")) (b (get-buffer-create "wc-b")))
  (delete-other-windows)
  (switch-to-buffer a)
  (let ((other (split-window)))
    (set-window-buffer other b)
    (with-current-buffer b
      (add-hook 'window-configuration-change-hook
                (lambda () (push (list 'local (buffer-name) (buffer-name (window-buffer (selected-window)))) log)) nil t))
    (add-hook 'window-configuration-change-hook
              (lambda () (push (list 'global (buffer-name) (buffer-name (window-buffer (selected-window)))) log)))
    (run-window-configuration-change-hook)
    (prog1 (list (reverse log) (buffer-name) (buffer-name (window-buffer (selected-window))))
      (setq window-configuration-change-hook nil)
      (delete-window other))))"#;

#[test]
fn configuration_change_hook_matches_pinned_gnu() {
    let binary = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(&binary)
        .args(["-Q", "--batch", "--eval", &format!("(prin1 {CONFIGURATION})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    let mut vm = gnu_lisp(&[]);
    vm.eval_source(&tree_lisp::text("vm/window-change.el")).unwrap();
    assert_eq!(vm.eval_source(CONFIGURATION).unwrap().display().unwrap(), expected);
}

#[test]
fn redisplay_runs_window_change_functions() {
    let mut vm = gnu_lisp(&[]);
    vm.eval_source(&tree_lisp::text("vm/window-change.el")).unwrap();
    let source = r#"(let ((log nil) (a (get-buffer-create "wc-a")) (b (get-buffer-create "wc-b")))
  (delete-other-windows)
  (switch-to-buffer a)
  (romacs--run-window-change-functions)
  (add-hook 'window-buffer-change-functions (lambda (f) (push (list 'buffer (framep f)) log)))
  (add-hook 'window-size-change-functions (lambda (f) (push (list 'size (framep f)) log)))
  (add-hook 'window-state-change-functions (lambda (f) (push (list 'state (framep f)) log)))
  (add-hook 'window-configuration-change-hook (lambda () (push 'configuration log)))
  (with-current-buffer b
    (add-hook 'window-buffer-change-functions (lambda (w) (push (list 'local (windowp w) (buffer-name)) log)) nil t))
  (romacs--run-window-change-functions)
  (push 'quiet log)
  (switch-to-buffer b)
  (romacs--run-window-change-functions)
  (prog1 (list (reverse log) (buffer-name (window-old-buffer)) (eq (old-selected-window) (selected-window)))
    (setq window-buffer-change-functions nil window-size-change-functions nil
          window-state-change-functions nil window-configuration-change-hook nil)))"#;
    assert_eq!(vm.eval_source(source).unwrap().display().unwrap(),
               "((quiet (local t \"wc-b\") (buffer t) (size t) (state t) configuration) \"wc-b\" t)");
}

/// The redisplay's gate before the Lisp: a frame snapshot that follows a
/// change only body sizes see (the mode line hidden) runs the size-change
/// functions, a buffer switch across a collection runs the buffer-change
/// functions, and a snapshot of an unchanged frame runs none. Every
/// collection moves the heap, which the gate's kept objects follow.
#[test]
fn frame_snapshots_run_window_change_functions_on_changes() {
    let mut vm = gnu_lisp(&[]);
    vm.set_gc_moving(true);
    vm.eval_source(&tree_lisp::text("vm/window-change.el")).unwrap();
    vm.eval_source(r#"(progn (delete-other-windows) (switch-to-buffer (get-buffer-create "wc-a")) (setq wc-log nil))"#).unwrap();
    // The first snapshot lays the frame out at its size, a size change.
    vm.frame_snapshot(800, 600).unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    vm.eval_source(r"(progn
  (add-hook 'window-size-change-functions (lambda (_) (push 'size wc-log)))
  (add-hook 'window-buffer-change-functions (lambda (_) (push 'buffer wc-log))))").unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    vm.eval_source(r"(push 'unchanged wc-log)").unwrap();
    vm.eval_source(r#"(with-current-buffer "wc-a" (setq-local mode-line-format nil))"#).unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    vm.eval_source(r"(push 'mode-line wc-log)").unwrap();
    vm.eval_source(r#"(progn (switch-to-buffer (get-buffer-create "wc-b")) (kill-buffer "wc-a") (garbage-collect) (switch-to-buffer (get-buffer-create "wc-c")) (kill-buffer "wc-b"))"#).unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(vm.eval_source("(prog1 (reverse wc-log) (setq window-size-change-functions nil window-buffer-change-functions nil))").unwrap().display().unwrap(),
               "(unchanged size mode-line buffer size)");
}

/// A new device scale at the same size is a size change, buffers unchanged;
/// then `romacs-device-scale-change-functions' run with the frame, the old
/// scale and the new one, which `romacs-device-scale' already answers.
#[test]
fn a_new_device_scale_runs_the_size_and_scale_functions() {
    let mut vm = gnu_lisp(&[]);
    vm.set_display_host(Some(Box::new(Pgtk)));
    assert!(vm.open_display());
    vm.eval_source(&tree_lisp::text("vm/window-change.el")).unwrap();
    vm.eval_source(r#"(progn (delete-other-windows) (switch-to-buffer (get-buffer-create "sc-a")) (setq sc-log nil))"#).unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    vm.eval_source(r"(progn
  (add-hook 'window-size-change-functions (lambda (_) (push 'size sc-log)))
  (add-hook 'window-buffer-change-functions (lambda (_) (push 'buffer sc-log)))
  (add-hook 'romacs-device-scale-change-functions
            (lambda (frame old new) (push (list (eq frame (selected-frame)) old new (romacs-device-scale)) sc-log))))").unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    assert!(vm.set_device_scale(2.0));
    vm.frame_snapshot(800, 600).unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(vm.eval_source("(reverse sc-log)").unwrap().display().unwrap(), "(size (t 1.0 2.0 2.0))");
    assert!(vm.set_device_scale(1.5));
    assert!(!vm.set_device_scale(1.5));
    vm.frame_snapshot(1000, 600).unwrap();
    assert_eq!(vm.eval_source("(reverse sc-log)").unwrap().display().unwrap(), "(size (t 1.0 2.0 2.0) size (t 2.0 1.5 1.5))",
               "a size and scale change together run the size functions once");
}

/// A window system that answers nothing about fonts.
struct Pgtk;
impl romacs_vm::DisplayHost for Pgtk {
    fn window_system(&self) -> &'static str { "pgtk" }
    fn display_name(&self) -> String { String::new() }
    fn list_fonts(&mut self, _: &romacs_vm::FontQuery) -> Vec<romacs_vm::FontEntity> { vec![] }
    fn font_families(&mut self) -> Vec<String> { vec![] }
    fn open_font(&mut self, _: &romacs_vm::FontEntity, _: i64) -> Option<romacs_vm::OpenedFont> { None }
    fn char_font(&mut self, _: &romacs_vm::FaceFont, _: char) -> Option<(romacs_vm::OpenedFont, u32)> { None }
}

/// A read hearing its frame's resize at a new device scale, at the same
/// size: the scale is the VM's from then on, and the read's redisplay runs
/// the scale functions.
#[test]
fn a_scale_only_resize_during_a_read_runs_the_scale_functions() {
    use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput};
    struct Script(std::collections::VecDeque<HostEvent>);
    impl HostInput for Script {
        fn input_pending(&mut self) -> bool { false }
        fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
        fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
            self.0.pop_front().ok_or_else(|| "script exhausted".to_string())
        }
    }
    let mut vm = gnu_lisp(&[]);
    vm.set_display_host(Some(Box::new(Pgtk)));
    assert!(vm.open_display());
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.eval_source(&tree_lisp::text("vm/window-change.el")).unwrap();
    vm.eval_source(r"(progn (setq sc-log nil)
  (add-hook 'romacs-device-scale-change-functions (lambda (_ old new) (push (list old new) sc-log))))").unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    vm.set_host_input(Some(Box::new(Script(std::collections::VecDeque::from([
        HostEvent::Resize { width: 800, height: 600, scale: 2.0 },
        HostEvent::Key(CommandEvent::Character(120)),
    ])))));
    assert_eq!(vm.eval_source("(list (read-event) (romacs-device-scale) sc-log)").unwrap().display().unwrap(), "(120 2.0 ((1.0 2.0)))");
}
