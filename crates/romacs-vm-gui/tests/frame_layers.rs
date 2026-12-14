//! Top-level frames in the `--loadup` GUI's Lisp, over a host that shows
//! more than one: frame.el's `make-frame` makes one, `other-frame` and
//! `delete-frame` move between them, and Romacs's layers (romacs-layer.el,
//! romacs-complete.el) are child frames of the selected frame's top-level
//! frame, never one left over another.
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use romacs_vm_gui::startup;

/// A display of any number of top-level frames, never asked for input.
struct Display;

impl HostInput for Display {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> { Err("no input".into()) }
    fn top_level_frames(&mut self) -> bool { true }
}

/// A window system that answers nothing about fonts.
struct Pgtk;

impl romacs_vm::DisplayHost for Pgtk {
    fn window_system(&self) -> &str { "pgtk" }
    fn display_name(&self) -> String { String::new() }
    fn list_fonts(&mut self, _: &romacs_vm::FontQuery) -> Vec<romacs_vm::FontEntity> { vec![] }
    fn font_families(&mut self) -> Vec<String> { vec![] }
    fn open_font(&mut self, _: &romacs_vm::FontEntity, _: i64) -> Option<romacs_vm::OpenedFont> { None }
    fn char_font(&mut self, _: &romacs_vm::FaceFont, _: char) -> Option<(romacs_vm::OpenedFont, u32)> { None }
}

fn printed(vm: &mut Vm, source: &str) -> String {
    vm.eval_source(source).and_then(romacs_vm::Local::display).unwrap_or_else(|e| format!("VM-ERROR {e}"))
}

fn on_loadup(test: impl FnOnce(&mut Vm) + Send + 'static) {
    std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let home = std::env::temp_dir().join(format!("romacs-frame-layers-{}", std::process::id()));
        std::fs::create_dir_all(home.join("config")).unwrap();
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, 20, 10).unwrap();
        vm.eval_source(&format!("(setq process-environment (append (list {:?} {:?}) process-environment))",
            format!("HOME={}", home.display()), format!("XDG_CONFIG_HOME={}", home.join("config").display()))).unwrap();
        // The session opens the display it finds attached, as the GUI's does.
        vm.set_display_host(Some(Box::new(Pgtk)));
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        vm.set_host_input(Some(Box::new(Display)));
        test(&mut vm);
        let _ = std::fs::remove_dir_all(&home);
    }).unwrap().join().unwrap();
}

/// frame.el's commands over two top-level frames: `make-frame` makes one
/// without selecting it, `other-frame` selects it, `delete-frame` hands
/// the selection back.
#[test]
fn frame_commands_move_between_top_level_frames() {
    on_loadup(|vm| {
        assert_eq!(printed(vm, "(progn (setq F (selected-frame) G (make-frame '((name . \"two\")))) (list (length (seq-remove #'frame-parent (frame-list))) (eq (selected-frame) F) (frame-parent G)))"),
                   "(2 t nil)");
        assert_eq!(printed(vm, "(progn (other-frame 1) (eq (selected-frame) G))"), "t");
        assert_eq!(printed(vm, "(progn (delete-frame) (list (frame-live-p G) (eq (selected-frame) F) (length (seq-remove #'frame-parent (frame-list)))))"), "(nil t 1)");
    });
}

/// A buffer's layer is a child of the selected frame's top-level frame:
/// asked for over another frame, the one it had goes and a new one is made
/// there. Each root keeps its own completion host so an inactive root
/// cannot draw the same echo again in its bottom minibuffer line.
#[test]
fn layers_follow_the_selected_top_level_frame() {
    on_loadup(|vm| {
        vm.eval_source("(progn (require 'romacs-layer) (require 'romacs-complete)
            (setq F (selected-frame) G (make-frame '((name . \"two\")))
                  buf (get-buffer-create \" *layer-probe*\")
                  L1 (romacs-layer--frame buf)))").unwrap();
        assert_eq!(printed(vm, "(list (eq (frame-parent L1) F) (eq (romacs-layer--frame buf) L1))"), "(t t)");
        assert_eq!(printed(vm, "(progn (select-frame G) (setq L2 (romacs-layer--frame buf)) (list (eq (frame-parent L2) G) (frame-live-p L1)))"),
                   "(t nil)");
        assert_eq!(printed(vm, "(progn (select-frame F) (setq C1 (romacs-complete--frame))
            (list (eq (frame-parent C1) F) (eq (romacs--minibuffer-host) C1)))"), "(t t)");
        assert_eq!(printed(vm, "(progn (select-frame G) (setq C2 (romacs-complete--frame))
            (list (eq (frame-parent C2) G) (not (eq C1 C2)) (eq (romacs--minibuffer-host) C2)
                  (progn (select-frame F) (eq (romacs--minibuffer-host) C1))
                  (eq (romacs-complete--frame) C1) (eq (frame-parent C1) F)))"), "(t t t t t t)");
        assert_eq!(printed(vm, "(progn (romacs-complete-mode -1)
            (list (frame-live-p C1) (frame-live-p C2)
                  (romacs--minibuffer-host F) (romacs--minibuffer-host G)))"), "(nil nil nil nil)");
    });
}

#[test]
fn windmove_down_ignores_the_inactive_hosted_minibuffer() {
    on_loadup(|vm| {
        vm.eval_source("(require 'romacs-complete)").unwrap();
        assert_eq!(printed(vm, r#"(progn
          (require 'windmove)
          (let* ((chat (selected-window))
                 (other (split-window-right))
                 (composer (split-window-below))
                 (windmove-wrap-around nil))
            (set-window-buffer other (get-buffer-create " *other*"))
            (set-window-buffer chat (get-buffer-create " *chat*"))
            (set-window-buffer composer (get-buffer-create " *composer*"))
            (when (fboundp 'romacs-complete--frame)
              (let ((host (romacs-complete--frame)))
                (set-frame-position host 0 (+ (window-pixel-top chat) (frame-char-height)))
                (set-frame-size host (window-pixel-width chat) (* 3 (frame-char-height)) t)))
            (select-window chat)
            (windmove-down -1)
            (eq (selected-window) composer)))"#), "t");
    });
}

#[test]
fn directional_lookup_finds_the_active_hosted_minibuffer_on_another_frame() {
    on_loadup(|vm| {
        assert_eq!(printed(vm, r#"(progn
          (require 'romacs-complete)
          (let* ((frame (selected-frame))
                 (source (selected-window))
                 (mini (minibuffer-window frame))
                 (other (make-frame '((minibuffer . t))))
                 (host (romacs-complete--frame))
                 (target (lambda () (window-in-direction 'below source nil -1 nil t)))
                 during)
            (set-frame-position host 0 (+ (window-pixel-top source) (frame-char-height)))
            (set-frame-size host (window-pixel-width source) (* 3 (frame-char-height)) t)
            (let ((unread-command-events (list 'return))
                  (minibuffer-setup-hook
                   (list (lambda ()
                           (with-selected-frame other
                             (setq during (list (eq (selected-frame) other)
                                                (not (eq (minibuffer-window) mini))
                                                (eq (active-minibuffer-window) mini)
                                                (eq (funcall target) mini))))))))
              (read-from-minibuffer "Prompt: "))
            (with-selected-frame other
              (list during (active-minibuffer-window) (funcall target)))))"#),
            "((t t t t) nil nil)");
    });
}

/// A display of top-level frames whose keyboard types KEYS, one command's
/// at a time (`Vm::host_command`).
struct Typed(std::collections::VecDeque<HostEvent>);

impl HostInput for Typed {
    fn input_pending(&mut self) -> bool { !self.0.is_empty() }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.0.pop_front().ok_or_else(|| "keys exhausted".into())
    }
    fn top_level_frames(&mut self) -> bool { true }
}

/// KEYS, characters, as the host's events.
fn chars(keys: &[i64]) -> Vec<CommandEvent> {
    keys.iter().map(|&c| CommandEvent::Character(c)).collect()
}

/// The event the GUI makes of the Return key (`native.rs`).
fn ret() -> CommandEvent { CommandEvent::Named("return".into()) }

/// Type KEYS, events, as one command, then lay the frame out as the
/// GUI does (which runs the window change functions): the command and
/// its signal's condition, whether the snapshot's selected window is a
/// root window, and the windows of the child frames it paints.
fn typed(vm: &mut Vm, keys: Vec<CommandEvent>) -> (String, bool, Vec<u64>) {
    let events = keys.into_iter().map(HostEvent::Key).collect();
    vm.set_host_input(Some(Box::new(Typed(events))));
    let outcome = vm.host_command().unwrap();
    vm.set_host_input(Some(Box::new(Display)));
    let snapshot = vm.frame_snapshot(1280, 800).unwrap();
    let ran = format!("{} {:?}", outcome.command.unwrap_or_default(), outcome.signal.map(|s| s.condition));
    let selected = snapshot.chrome.selected;
    let children = snapshot.children.iter().flat_map(|c| c.windows.iter().map(|w| w.snapshot.id)).collect();
    (ran, snapshot.windows.iter().any(|w| w.snapshot.id == selected), children)
}

/// The id of the window FORM returns, as it prints (`#<window ID ...>`).
fn window_id(vm: &mut Vm, form: &str) -> u64 {
    let shown = printed(vm, form);
    shown.trim_start_matches("#<window ").split([' ', '>']).next().and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("not a window: {shown}"))
}

const COMPOSE: &str = "(progn
  (require 'romacs-input) (require 'romacs-popup) (require 'romacs-complete)
  (setq fl-shown nil fl-hid nil)
  (add-hook 'romacs-floater-show-functions (lambda (_ kind) (push kind fl-shown)))
  (add-hook 'romacs-floater-hide-functions (lambda (_ buffer) (push (buffer-name buffer) fl-hid)))
  (defun fl-next () \"Next line.\" (interactive) (forward-line 1))
  (setq fl-menu-map (make-sparse-keymap))
  (define-key fl-menu-map \"n\" #'fl-next)
  (with-current-buffer (get-buffer-create \"fl-menu\")
    (insert \"one\\ntwo\\nthree\\n\") (goto-char (point-min)) (use-local-map fl-menu-map))
  (switch-to-buffer (get-buffer-create \"workspace\"))
  (insert \"workspace text\")
  (setq R (selected-frame) W (selected-window)
        S (romacs-input-create :owner (current-buffer) :buffer (get-buffer-create \" *composer*\")))
  t)";

/// Open the composer over the workspace window, focused, then the
/// key-taking drawer over it, as the agents' board opens over a chat.
const OPEN: &str = "(progn
  (romacs-input-open S W)
  (setq C (romacs-input-session-frame S))
  (romacs-popup-drawer-display-buffer (get-buffer \"fl-menu\") '((side . right)))
  (setq D (gethash (get-buffer \"fl-menu\") romacs-layer--frames))
  (list (eq (selected-window) (frame-root-window C)) (frame-visible-p C) (frame-visible-p D)
        (eq romacs-floater--keys-buffer (get-buffer \"fl-menu\"))))";

/// What the layers report of themselves: the input's kind, interaction
/// and anchor, the drawer's, and the completion layer's tags.
const INFO: &str = "(let ((c (romacs-floater-info C)) (d (romacs-floater-info D))
      (m (romacs-floater-info (romacs-complete--frame))))
  (list (mapcar (lambda (l) (plist-get l :kind)) (romacs-layers))
        (plist-get c :kind) (plist-get c :interaction) (eq (plist-get c :anchor) W)
        (plist-get d :kind) (plist-get d :interaction) (plist-get d :taking-keys)
        (plist-get m :kind) (plist-get m :interaction) fl-shown))";

/// The crash this guards: a focused input under a key-taking drawer, a
/// help key typed there.  `C-h c` keeps both up, the input selected;
/// `C-h ?` quit with `C-g` leaves the root frame shown; `C-h k` shows
/// `*Help*` in the workspace window, which hides the input and the drawer
/// through `romacs-floater-hide-frame` and leaves that window selected.
#[test]
fn help_keys_in_a_drawer_over_a_focused_input() {
    on_loadup(|vm| {
        vm.eval_source(COMPOSE).unwrap();
        assert_eq!(printed(vm, OPEN), "(t t t t)");
        assert_eq!(printed(vm, INFO), "((input drawer) input focusable t drawer transient t palette focusable (drawer input))");

        let composer = window_id(vm, "(frame-root-window C)");
        let (ran, _, children) = typed(vm, chars(&[8, 'c' as i64, 'n' as i64]));
        assert_eq!(ran, "describe-key-briefly None");
        assert!(children.contains(&composer), "{composer} not in {children:?}");
        assert_eq!(printed(vm, "(list (eq (selected-window) (frame-root-window C)) (romacs-floater-frame-shown-p C)
            (romacs-floater-frame-shown-p D) (eq romacs-floater--keys-buffer (get-buffer \"fl-menu\"))
            (romacs-input-session-open-p S) (current-message) fl-hid)"),
            "(t t t t t \"n runs the command fl-next\" nil)");

        assert_eq!(typed(vm, chars(&[8, '?' as i64, 7])).0, "help-for-help None");
        // Whether the input shows after depends on when the window change
        // functions run while the help screen waits: not asked here.
        assert_eq!(printed(vm, "(list (eq (selected-window) W) (frame-visible-p R) (buffer-name (window-buffer W))
            (romacs-floater-frame-shown-p D) romacs-floater--keys-buffer)"),
            "(t t \"workspace\" nil nil)");

        assert_eq!(printed(vm, OPEN), "(t t t t)");
        assert_eq!(typed(vm, chars(&[8, 'k' as i64, 'n' as i64])), ("describe-key None".into(), true, vec![]));
        assert_eq!(printed(vm, "(list (eq (selected-window) W) (eq (selected-frame) R) (frame-visible-p R)
            (buffer-name (window-buffer W)) (eq (current-buffer) (window-buffer W))
            (frame-visible-p C) (frame-visible-p D) romacs-floater--keys-buffer (romacs-input-session-open-p S) fl-hid)"),
            "(t t t \"*Help*\" t nil nil nil nil (\" *composer*\" \"fl-menu\" \"fl-menu\"))");
    });
}

/// A single-line read (`romacs-input-read-string`) and a session's pill
/// are layers of kind `input`: each runs `romacs-floater-show-functions`
/// as it shows anew and hides through `romacs-floater-hide-frame`, focus
/// back on the window the read was typed in or the session's owner's.
#[test]
fn reads_and_pills_show_and_hide_as_floaters() {
    on_loadup(|vm| {
        vm.eval_source(COMPOSE).unwrap();
        vm.eval_source("(progn (setq romacs-layer-glass t fl-read nil)
            (global-set-key (kbd \"C-c r\") (lambda () (interactive) (setq fl-read (romacs-input-read-string \"Name: \")))))").unwrap();
        let (ran, root, children) = typed(vm, [chars(&[3, 'r' as i64, 'a' as i64]), vec![ret()]].concat());
        assert_eq!((ran.ends_with("None"), root, children), (true, true, vec![]));
        assert_eq!(printed(vm, "(list fl-read fl-shown fl-hid (eq (selected-window) W) (eq (selected-frame) R))"),
                   "(\"a\" (input) (\" *romacs-input*\") t t)");

        assert_eq!(printed(vm, "(progn (setq fl-shown nil fl-hid nil)
            (setq P (romacs-input-create :owner (window-buffer W) :buffer (get-buffer-create \" *drafted*\")
                                         :pill-fn (lambda () \"Draft\")))
            (romacs-input-open P W)
            (list (eq (selected-frame) (romacs-input-session-frame P)) fl-shown))"), "(t (input))");
        assert_eq!(printed(vm, "(progn (romacs-input-hide P t)
            (let ((pill (romacs-floater-info (romacs-input-session-pill-frame P))))
              (list (eq (selected-window) W) (eq (selected-frame) R) fl-hid fl-shown
                    (plist-get pill :kind) (plist-get pill :interaction) (eq (plist-get pill :anchor) W)
                    (plist-get pill :visible))))"),
                   "(t t (\" *drafted*\") (input input) input passive t t)");
        // Opened again, the pill hides once, through the seam.
        assert_eq!(printed(vm, "(progn (setq fl-hid nil) (romacs-input-open P W)
            (list fl-hid (romacs-floater-frame-shown-p (romacs-input-session-pill-frame P))))"),
                   "((\" *romacs-input-pill*\") nil)");

        // The completion layer: shown for a minibuffer, it runs the show
        // functions with `palette', and hides once as the minibuffer exits.
        vm.eval_source("(progn (romacs-input-destroy P) (select-window W) (setq fl-shown nil fl-hid nil fl-read nil)
            (global-set-key (kbd \"C-c m\") (lambda () (interactive) (setq fl-read (read-from-minibuffer \"Name: \")))))").unwrap();
        typed(vm, [chars(&[3, 'm' as i64, 'a' as i64]), vec![ret()]].concat());
        assert_eq!(printed(vm, "(list fl-read romacs-complete-mode fl-shown (length fl-hid)
            (frame-visible-p romacs-complete--layer) (eq (selected-window) W))"),
                   "(\"a\" t (palette) 1 nil t)");
    });
}
