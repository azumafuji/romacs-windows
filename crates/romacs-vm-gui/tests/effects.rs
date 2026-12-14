//! The renderer's options (lisp/ui/romacs-effects.el) on the real --loadup
//! chain with a window system: every way of setting one reaches the
//! display as a visual configuration, a refused value warns and leaves the
//! display as it was, and each option starts at the renderer's default.
use romacs_vm_gui::{fonts, startup};
use romacs_display_protocol::{CursorLookStyle, VisualConfig};
use romacs_vm::Vm;
use std::{cell::RefCell, rc::Rc};
#[path = "support/home.rs"]
mod home;

fn printed(vm: &mut Vm, source: &str) -> String {
    vm.eval_source(source).and_then(romacs_vm::Local::display).unwrap_or_else(|e| format!("VM-ERROR {e}"))
}

/// A --loadup session whose display records each configuration it is sent.
fn session() -> (Vm, Rc<RefCell<Vec<VisualConfig>>>) {
    let sent = Rc::new(RefCell::new(vec![]));
    let seen = sent.clone();
    let mut vm = Vm::new();
    vm.set_frame_geometry(1280, 800, 20, 10).unwrap();
    vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap()
        .with_visual_hook(move |config| seen.borrow_mut().push(config.clone())))));
    home::private_home(&mut vm, "effects");
    startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
    (vm, sent)
}

#[test]
fn options_reach_the_display_however_they_are_set() {
    let (mut vm, sent) = session();
    let last = |sent: &Rc<RefCell<Vec<VisualConfig>>>| sent.borrow().last().cloned().unwrap_or_default();
    // Loading the options sends nothing: their defaults are the renderer's.
    assert_eq!(sent.borrow().len(), 0);
    assert_eq!(printed(&mut vm, "(get-buffer \"*Warnings*\")"), "nil");
    // The plist's keys come in the order Lisp has always seen them.
    assert_eq!(printed(&mut vm, "(let ((p (romacs-effect-get 'cursor-look)) keys)
      (while p (push (car p) keys) (setq p (cddr p))) (nreverse keys))"),
               "(:ghost-opacity :glow-opacity :glow-reach :style)");

    assert_eq!(printed(&mut vm, "(progn (setq romacs-cursor-look-style 'plain) (plist-get (romacs-effect-get 'cursor-look) :style))"), "plain");
    assert_eq!(last(&sent).cursor_look.style, CursorLookStyle::Plain, "setq draws GNU's cursor");
    printed(&mut vm, "(setopt romacs-cursor-look-style 'soft)");
    assert_eq!(last(&sent).cursor_look.style, CursorLookStyle::Soft);

    assert_eq!(printed(&mut vm, "(let ((romacs-cursor-look-glow-reach 9.0)) (plist-get (romacs-effect-get 'cursor-look) :glow-reach))"), "9.0");
    assert_eq!(last(&sent).cursor_look.glow_reach, 6.0, "let's exit restores it");

    let count = sent.borrow().len();
    let refused = printed(&mut vm, "(list (condition-case e (setq romacs-cursor-look-style 'bogus) (user-error (cadr e)))
      romacs-cursor-look-style (plist-get (romacs-effect-get 'cursor-look) :style))");
    assert!(refused.contains("romacs-cursor-look-style") && refused.contains("unknown variant `bogus`")
            && refused.ends_with(" soft soft)"), "{refused}");
    assert_eq!(sent.borrow().len(), count, "a refused value sends nothing");
    // A binding over the variable unwinds to the value the renderer shows.
    printed(&mut vm, "(let ((romacs-cursor-look-style 'plain)) t)");
    assert_eq!(last(&sent).cursor_look.style, CursorLookStyle::Soft);
}

#[test]
fn every_option_starts_at_the_renderers_default() {
    let (mut vm, _) = session();
    let differing = printed(&mut vm, "(let (differ)
      (dolist (effect romacs-effects--behavioural differ)
        (let ((values (romacs-effect-get effect)))
          (dolist (entry (romacs-effect-schema effect))
            (let ((option (intern (format \"romacs-%s-%s\" effect (substring (symbol-name (car entry)) 1))))
                  (value (plist-get values (car entry))))
              (unless (if (and (numberp value) (numberp (symbol-value option)))
                          (< (abs (- value (symbol-value option))) 1e-6)
                        (equal value (symbol-value option)))
                (push (list option (symbol-value option) value) differ)))))))");
    assert_eq!(differing, "nil");
}

#[test]
fn busy_badge_motion_is_published_when_either_option_changes() {
    let (mut vm, sent) = session();
    assert!(sent.borrow().is_empty());
    let motion = |sent: &Rc<RefCell<Vec<VisualConfig>>>| {
        sent.borrow().last().is_some_and(|config| config.motion.reduced)
    };
    assert_eq!(printed(&mut vm, "(setq romacs-motion-reduced t)"), "t");
    assert!(motion(&sent));
    assert_eq!(printed(&mut vm, "(setq romacs-animation 'reduced romacs-motion-reduced nil)"), "nil");
    assert!(motion(&sent));
    assert_eq!(printed(&mut vm, "(setq romacs-animation t)"), "t");
    assert!(!motion(&sent));
    assert_eq!(printed(&mut vm, "(let ((romacs-animation nil)) (plist-get (romacs-effect-get 'motion) :reduced))"), "t");
    assert!(!motion(&sent), "unbinding restores the preference");
}

/// `romacs-motion-face-transition-ms` reaches the display however it is
/// set, and a value the renderer refuses leaves the option as it was.
#[test]
fn face_transition_time_is_published_and_bounded() {
    let (mut vm, sent) = session();
    let ms = |sent: &Rc<RefCell<Vec<VisualConfig>>>| sent.borrow().last().map(|c| c.motion.face_transition_ms);
    assert_eq!(printed(&mut vm, "romacs-motion-face-transition-ms"), "90");
    printed(&mut vm, "(setopt romacs-motion-face-transition-ms 0)");
    assert_eq!(ms(&sent), Some(0), "0 turns it off");
    printed(&mut vm, "(let ((romacs-motion-face-transition-ms 200)) t)");
    assert_eq!(ms(&sent), Some(0), "let's exit restores it");
    let refused = printed(&mut vm, "(list (condition-case e (setq romacs-motion-face-transition-ms 900) (user-error (cadr e)))
      romacs-motion-face-transition-ms)");
    assert!(refused.contains("from 0 to 500") && refused.ends_with(" 0)"), "{refused}");
}

/// A face transition time set before romacs-effects.el loads reaches the
/// renderer when it does; one the renderer refuses is a warning, and the
/// file still loads.
#[test]
fn face_transition_time_set_before_load_is_published() {
    let (mut vm, sent) = session();
    let reload = |vm: &mut Vm, value: &str| printed(vm, &format!("(progn
      (remove-variable-watcher 'romacs-motion-face-transition-ms #'romacs-effects--watch)
      (setq romacs-motion-face-transition-ms {value})
      (load (locate-library \"romacs-effects\") nil t)
      (plist-get (romacs-effect-get 'motion) :face-transition-ms))"));
    assert_eq!(reload(&mut vm, "200"), "200");
    assert_eq!(sent.borrow().last().map(|c| c.motion.face_transition_ms), Some(200));
    assert_eq!(reload(&mut vm, "900"), "200", "a refused value warns, loads, and leaves the renderer as it was");
}

/// `romacs-cursor-shape-mode': the bar in every buffer by default; with
/// `romacs-cursor-view-type' set, a read-only or special buffer gets that
/// instead, set as a buffer's mode or read-only state changes. A cursor
/// something else chose, or the user's own default, is left alone, and
/// turning the mode off gives every buffer its default back.
#[test]
fn the_cursor_is_one_bar_and_a_block_where_text_does_not_go_in_is_opt_in() {
    let (mut vm, _) = session();
    let same = printed(&mut vm, "(progn (romacs-cursor-shape-mode 1)
      (list (with-current-buffer (get-buffer-create \"plain\") (text-mode) cursor-type)
            (with-current-buffer (get-buffer-create \"seen\") (special-mode) cursor-type)
            (with-current-buffer \"plain\" (read-only-mode 1) (prog1 cursor-type (read-only-mode -1)))))");
    assert_eq!(same, "((bar . 2) (bar . 2) (bar . 2))", "one cursor everywhere by default");
    let report = printed(&mut vm, "(progn (setq romacs-cursor-view-type 'box) (romacs-cursor-shape-mode 1)
      (list (with-current-buffer (get-buffer-create \"edit\") (text-mode) cursor-type)
            (with-current-buffer (get-buffer-create \"view\") (special-mode) cursor-type)
            (with-current-buffer \"edit\" (read-only-mode 1) (prog1 cursor-type (read-only-mode -1)))
            (with-current-buffer \"edit\" cursor-type)
            (with-current-buffer (get-buffer-create \"mine\") (text-mode) (setq-local cursor-type 'hbar)
              (read-only-mode 1) cursor-type)
            (progn (romacs-cursor-shape-mode -1) (with-current-buffer \"edit\" cursor-type))
            (progn (setq-default cursor-type 'hollow) (romacs-cursor-shape-mode 1)
              (with-current-buffer (get-buffer-create \"other\") (text-mode) cursor-type))))");
    assert_eq!(report, "((bar . 2) box box (bar . 2) hbar t hollow)");
}

/// The desktop's reduced motion turns `romacs-motion-reduced` on, unless the
/// user chose it already.
#[test]
fn reduced_motion_follows_the_desktop_unless_the_user_chose() {
    let (mut vm, _) = session();
    let follow = |vm: &mut Vm, desktop: &str, chosen: &str| printed(vm, &format!("(progn
      (setq romacs-motion-reduced nil) (put 'romacs-motion-reduced 'customized-value {chosen})
      (cl-letf (((symbol-function 'romacs-motion--desktop-reduced-p) (lambda () {desktop})))
        (romacs-motion--follow-desktop))
      romacs-motion-reduced)"));
    assert_eq!(follow(&mut vm, "nil", "nil"), "nil");
    assert_eq!(follow(&mut vm, "t", "nil"), "t");
    assert_eq!(follow(&mut vm, "t", "'(nil)"), "nil", "the user's own choice stands");
    printed(&mut vm, "(setq romacs-motion-follow-desktop nil)");
    assert_eq!(follow(&mut vm, "t", "nil"), "nil", "an init file's nil stands with following off");
}
