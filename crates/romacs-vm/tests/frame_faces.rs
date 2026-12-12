//! Each top-level frame paints in its own faces: a snapshot of a frame
//! that is not selected realizes its text and its tab bar from that
//! frame's lface vectors (xfaces.c `FRAME_FACE_CACHE`), and its tab bar's
//! Lisp runs with that frame selected (xdisp.c `update_tab_bar`), while the
//! selection Lisp sees stays as it was.
use romacs_layout_input::{Face, FrameSnapshot, WindowSnapshot};
use romacs_vm::{HostEvent, HostFrame, HostInput, Vm};
#[path = "support/gui_probe.rs"]
#[expect(dead_code, reason = "only uses the display host on a prelude-only VM")]
mod gui_probe;

/// A host whose display shows any number of top-level frames, and which
/// is never asked for input.
struct Display;

impl HostInput for Display {
    fn input_pending(&mut self) -> bool { false }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> { Err("no input".into()) }
    fn top_level_frames(&mut self) -> bool { true }
}

fn eval(vm: &mut Vm, form: &str) -> String {
    vm.eval_source(form).unwrap_or_else(|e| panic!("{form}: {e}")).display().unwrap()
}

/// F, the initial frame, selected, on a dark default, and G, a second
/// top-level frame on a light one showing "g-buf"; each with its own
/// `probe-face', which a word of each frame's buffer shows in, and G with
/// its own `tab-bar' face and a tab bar whose caption names the frame and
/// buffer it is made in. G's id.
fn two_frames() -> (Vm, u64) {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_display_host(Some(Box::new(gui_probe::Pgtk)));
    assert!(vm.open_display());
    vm.eval_source("(set-buffer \"*scratch*\")").unwrap();
    vm.set_host_input(Some(Box::new(Display)));
    eval(&mut vm, r##"(progn
      (setq F (selected-frame) G (romacs--create-frame '((width . 30) (height . 8))))
      (dolist (spec `((,F "#102030" "#ff0000") (,G "#f0e0d0" "#00ff00")))
        (let ((frame (nth 0 spec)))
          (internal-make-lisp-face 'default frame)
          (internal-set-lisp-face-attribute 'default :background (nth 1 spec) frame)
          (internal-make-lisp-face 'probe-face frame)
          (internal-set-lisp-face-attribute 'probe-face :foreground (nth 2 spec) frame)))
      (internal-make-lisp-face 'tab-bar G)
      (internal-set-lisp-face-attribute 'tab-bar :background "#405060" G)
      (dolist (buffer (list "*scratch*" (get-buffer-create "g-buf")))
        (with-current-buffer buffer (insert (propertize "probe" 'face 'probe-face))))
      (set-window-buffer (frame-root-window G) "g-buf")
      (modify-frame-parameters F '((probe . "F")))
      (modify-frame-parameters G '((probe . "G") (tab-bar-lines . 1)))
      (define-key (current-global-map) [tab-bar probe]
        '(menu-item (format "%s:%s" (frame-parameter nil 'probe) (buffer-name)) ignore)))"##);
    let g = eval(&mut vm, "(frame-id G)").parse().unwrap();
    (vm, g)
}

/// The snapshot's window whose text holds TEXT.
fn window_with<'a>(frame: &'a FrameSnapshot, text: &str) -> &'a WindowSnapshot {
    frame.windows.iter().map(|w| &w.snapshot).find(|w| w.text.utf8.contains(text)).expect("a window showing the text")
}

/// The face the text at BYTE of WINDOW shows in.
fn face_at(window: &WindowSnapshot, byte: usize) -> &Face {
    let run = window.text.face_runs.iter().find(|run| run.bytes.contains(&byte)).expect("a face run");
    &window.faces[run.face.0 as usize]
}

/// G painted while F is selected: G's default background and G's own
/// `probe-face`, then F's for F, then G's once more from the tables kept
/// for each, with the selection as it was throughout.
#[test]
fn a_frame_not_selected_paints_in_its_own_faces() {
    let (mut vm, g) = two_frames();
    let unmoved = "(list (eq (selected-frame) F) (eq (selected-window) (frame-selected-window F)) (equal (buffer-name) \"*scratch*\"))";
    let shown = |vm: &mut Vm, id: u64| {
        let frame = vm.frame_snapshot_of(id, 300, 200).unwrap();
        let window = window_with(&frame, "probe");
        (window.faces[0].background, face_at(window, 0).foreground)
    };
    let (f_faces, g_faces) = (([0x10, 0x20, 0x30], [0xff, 0x00, 0x00]), ([0xf0, 0xe0, 0xd0], [0x00, 0xff, 0x00]));
    assert_eq!(shown(&mut vm, g), g_faces, "G in G's faces");
    assert_eq!(eval(&mut vm, unmoved), "(t t t)", "painting G selects nothing");
    assert_eq!(shown(&mut vm, 1), f_faces, "F in F's faces");
    assert_eq!(shown(&mut vm, g), g_faces, "G's again");
    assert_eq!(eval(&mut vm, unmoved), "(t t t)");
}

/// G's tab bar, painted while F is selected, is G's: its row made with G
/// selected and G's buffer current, over G's `tab-bar` face; F stays
/// selected after, and F, which shows none, paints none.
#[test]
fn a_frame_not_selected_paints_its_own_tab_bar() {
    let (mut vm, g) = two_frames();
    let tab_bar = vm.frame_snapshot_of(g, 300, 200).unwrap().tab_bar.expect("G's tab bar");
    assert_eq!(tab_bar.text.utf8, "G:g-buf");
    assert_eq!(tab_bar.faces[0].background, [0x40, 0x50, 0x60]);
    assert_eq!(eval(&mut vm, "(list (eq (selected-frame) F) (equal (buffer-name) \"*scratch*\"))"), "(t t)");
    assert!(vm.frame_snapshot_of(1, 800, 600).unwrap().tab_bar.is_none());
}

#[test]
fn a_first_snapshot_survives_the_caption_deleting_its_frame() {
    let (mut vm, g) = two_frames();
    let f = vm.selected_root_id();
    let expected = vm.root_size(f).unwrap();
    eval(&mut vm, "(progn (select-frame G) (defun romacs--tab-bar-string () (delete-frame G) \"\"))");
    let (width, height) = vm.root_size(g).unwrap();
    assert_ne!((width, height), expected);
    let first = vm.frame_snapshot(width, height).unwrap();
    assert_eq!(first.id, f);
    assert_eq!((first.width, first.height), expected);
    assert_eq!(vm.root_size(g), None);
}

#[test]
fn the_selected_frame_caption_uses_its_window_during_a_background_turn() {
    let (mut vm, g) = two_frames();
    eval(&mut vm, "(progn (select-frame G) (set-buffer \"*scratch*\"))");
    let tab = vm.frame_snapshot_of(g, 300, 200).unwrap().tab_bar.unwrap();
    assert_eq!(tab.text.utf8, "G:g-buf");
    assert_eq!(eval(&mut vm, "(list (eq (selected-frame) G) (buffer-name))"), "(t \"*scratch*\")");
}

#[test]
fn painting_one_root_keeps_its_peers_pane_headers() {
    let (mut vm, g) = two_frames();
    eval(&mut vm, "(progn (setq romacs-pane-header-segments '(tab) romacs-pane-header-inactive-segments '(tab))
                    (dolist (frame (list F G)) (modify-frame-parameters frame '((romacs-pane-header . pill)))))");
    let draw = |vm: &mut Vm, frame| {
        let scene = vm.frame_snapshot_of(frame, 300, 200).unwrap();
        assert_eq!(scene.pane_headers.unwrap().headers.len(), 1);
    };
    draw(&mut vm, g);
    draw(&mut vm, 1);
    eval(&mut vm, "(romacs--display-stats t)");
    draw(&mut vm, g);
    draw(&mut vm, 1);
    let built = "(cdr (assq 'pane-headers-built (romacs--display-stats)))";
    assert_eq!(eval(&mut vm, built), "0", "the other root did not invalidate these headers");
    eval(&mut vm, "(modify-frame-parameters G '((romacs-pane-header . none)))");
    assert!(vm.frame_snapshot_of(g, 300, 200).unwrap().pane_headers.is_none());
    eval(&mut vm, "(romacs--display-stats t)");
    draw(&mut vm, 1);
    assert_eq!(eval(&mut vm, built), "0", "a root without headers leaves its peer alone");
}
