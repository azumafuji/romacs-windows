//! The pointer over surfaces and key edges as functions of the buffer
//! (`src/display_host/surface_pointer.rs`, lisp/vm/surface-events.el): one
//! global binding each in `special-event-map` calls the selected buffer's
//! own `romacs-surface-pointer-function` or `romacs-key-edge-function`; a
//! capture follows its buffer; and an event whose handler changes nothing
//! shown leaves the frame current, so no redisplay runs for it.
use romacs_display_protocol::TransportModifierBit;
use romacs_display_protocol::key_edge::KeyEdge;
use romacs_display_protocol::surface_pointer::{PointerCaptureState, PointerResetReason, SurfacePointerEvent, SurfacePointerKind};
use romacs_vm::{Staleness, Vm};
use std::cell::RefCell;
use std::rc::Rc;
include!("support/eval_signal.rs");

/// What the display was told, in order.
#[derive(Debug, PartialEq)]
enum Told {
    KeyEdges(bool),
    Pointers(bool),
    Capture(u32, u64),
    Release,
}

/// A display: what it was told, whether its render thread is stalled, and
/// then the capture waiting for it, which a later one supersedes.
struct Display(Rc<RefCell<Vec<Told>>>, bool, Option<u64>);

impl romacs_vm::DisplayHost for Display {
    fn window_system(&self) -> &'static str { "pgtk" }
    fn display_name(&self) -> String { String::new() }
    fn list_fonts(&mut self, _: &romacs_vm::FontQuery) -> Vec<romacs_vm::FontEntity> { vec![] }
    fn font_families(&mut self) -> Vec<String> { vec![] }
    fn open_font(&mut self, _: &romacs_vm::FontEntity, _: i64) -> Option<romacs_vm::OpenedFont> { None }
    fn char_font(&mut self, _: &romacs_vm::FaceFont, _: char) -> Option<(romacs_vm::OpenedFont, u32)> { None }
    fn set_key_edges(&mut self, on: bool) { self.0.borrow_mut().push(Told::KeyEdges(on)); }
    fn set_surface_pointers(&mut self, on: bool) { self.0.borrow_mut().push(Told::Pointers(on)); }
    fn capture_pointer(&mut self, surface: u32, generation: u64) -> Result<Option<u64>, String> {
        self.0.borrow_mut().push(Told::Capture(surface, generation));
        Ok(if self.1 { self.2.replace(generation) } else { None })
    }
    fn release_pointer(&mut self, _: PointerResetReason) { self.0.borrow_mut().push(Told::Release); }
    fn bind_external_surface(&mut self, _: u64, _: u64, _: u32) -> Result<(), String> { Ok(()) }
}

fn session() -> (Vm, Rc<RefCell<Vec<Told>>>) {
    session_with(false)
}

/// A session whose display's render thread is STALLED or not.
fn session_with(stalled: bool) -> (Vm, Rc<RefCell<Vec<Told>>>) {
    let told = Rc::new(RefCell::new(vec![]));
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_display_host(Some(Box::new(Display(told.clone(), stalled, None))));
    assert!(vm.open_display());
    (vm, told)
}

/// N surfaces bound to another process's pictures, live from now on: 1 to N.
fn surfaces(vm: &mut Vm, n: u32) {
    for id in 1..=n {
        assert_eq!(eval(vm, &format!("(romacs-surface-bind 1 {id})")), id.to_string());
    }
}

fn eval(vm: &mut Vm, source: &str) -> String {
    eval_signal(vm, source, "ERROR")
}

/// Buffers "a" and "b", each with its own functions, which push what
/// they were called with, and the buffer current, on `seen`.
const TWO_BUFFERS: &str = "(progn (defvar seen nil)
  (dolist (name '(\"a\" \"b\"))
    (with-current-buffer (get-buffer-create name)
      (setq romacs-surface-pointer-function
            (lambda (&rest args) (push (cons (buffer-name) args) seen)))
      (setq romacs-key-edge-function
            (lambda (&rest args) (push (cons (buffer-name) args) seen)))))
  t)";

fn show(vm: &mut Vm, buffer: &str) {
    eval(vm, &format!("(set-window-buffer nil \"{buffer}\")"));
}

fn pointer(surface_id: u32, kind: SurfacePointerKind) -> SurfacePointerEvent {
    SurfacePointerEvent { surface_id, kind, modifiers: 0, generation: 0 }
}

#[test]
fn each_buffer_reads_with_its_own_functions() {
    let (mut vm, _) = session();
    eval(&mut vm, TWO_BUFFERS);
    show(&mut vm, "a");
    vm.run_surface_pointer(pointer(3, SurfacePointerKind::Move { u: 0.5, v: 0.25 })).unwrap();
    vm.run_key_edge(KeyEdge { code: Some("KeyW"), pressed: true, repeat: false, modifiers: TransportModifierBit::Ctrl.mask() }).unwrap();
    show(&mut vm, "b");
    let down = SurfacePointerKind::Button { button: 3, pressed: true, u: Some(0.5), v: None };
    vm.run_surface_pointer(SurfacePointerEvent { modifiers: TransportModifierBit::Shift.mask(), ..pointer(4, down) }).unwrap();
    show(&mut vm, "*scratch*");
    vm.run_surface_pointer(pointer(4, SurfacePointerKind::Leave)).unwrap();
    assert_eq!(eval(&mut vm, "(reverse seen)"),
               "((\"a\" 3 move 0.5 0.25 nil nil) (\"a\" \"KeyW\" t nil (control)) (\"b\" 4 down 0.5 nil 3 (shift)))");
    assert_eq!(eval(&mut vm, "(with-current-buffer \"a\" (functionp romacs-surface-pointer-function))"), "t", "b's left a's alone");
}

#[test]
fn data_is_what_each_kind_carries() {
    let (mut vm, _) = session();
    eval(&mut vm, TWO_BUFFERS);
    show(&mut vm, "a");
    for kind in [
        SurfacePointerKind::Wheel { dx: 0.0, dy: -2.0, u: 0.5, v: 0.5 },
        SurfacePointerKind::Relative { dx: 3.0, dy: -1.5 },
        SurfacePointerKind::Capture(PointerCaptureState::Active),
        SurfacePointerKind::Capture(PointerCaptureState::Failed("the window is not focused")),
        SurfacePointerKind::Reset(PointerResetReason::FocusLost),
    ] {
        vm.run_surface_pointer(pointer(1, kind)).unwrap();
    }
    assert_eq!(eval(&mut vm, "(mapcar (lambda (call) (nth 5 call)) (reverse seen))"),
               "((0.0 . -2.0) (3.0 . -1.5) active (failed \"the window is not focused\") focus-lost)");
}

#[test]
fn the_display_hears_what_the_selected_buffer_asks() {
    let (mut vm, told) = session();
    vm.frame_snapshot(800, 600).unwrap();
    assert!(told.borrow().is_empty(), "nothing is asked by default");
    eval(&mut vm, TWO_BUFFERS);
    show(&mut vm, "a");
    vm.frame_snapshot(800, 600).unwrap();
    show(&mut vm, "*scratch*");
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(*told.borrow(), [Told::KeyEdges(true), Told::Pointers(true), Told::KeyEdges(false), Told::Pointers(false)]);
}

#[test]
fn a_capture_goes_when_its_buffer_leaves_the_selected_window() {
    let (mut vm, told) = session();
    eval(&mut vm, TWO_BUFFERS);
    show(&mut vm, "a");
    surfaces(&mut vm, 1);
    assert_eq!(eval(&mut vm, "(with-current-buffer \"a\" (romacs-surface-capture-pointer 1))"), "t");
    assert_eq!(eval(&mut vm, "(car romacs--surface-capture)"), "1");
    vm.frame_snapshot(800, 600).unwrap();
    assert!(!told.borrow().contains(&Told::Release), "kept while its buffer shows");
    show(&mut vm, "b");
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(eval(&mut vm, "romacs--surface-capture"), "nil");
    assert_eq!(told.borrow().iter().filter(|t| matches!(t, Told::Capture(..) | Told::Release)).collect::<Vec<_>>(), [&Told::Capture(1, 1), &Told::Release]);
}

/// The capture's owner hears its end wherever it shows, even when the
/// selected buffer reads no pointer; then the owner is forgotten.
#[test]
fn the_owner_hears_the_end_of_its_capture_after_leaving() {
    let (mut vm, _) = session();
    eval(&mut vm, TWO_BUFFERS);
    eval(&mut vm, "(with-current-buffer \"b\" (setq romacs-surface-pointer-function nil))");
    show(&mut vm, "a");
    surfaces(&mut vm, 1);
    eval(&mut vm, "(with-current-buffer \"a\" (romacs-surface-capture-pointer 1))");
    show(&mut vm, "b");
    vm.frame_snapshot(800, 600).unwrap();
    vm.run_surface_pointer(of_capture(1, 1, SurfacePointerKind::Reset(PointerResetReason::BufferChanged))).unwrap();
    vm.run_surface_pointer(of_capture(1, 1, SurfacePointerKind::Capture(PointerCaptureState::Released))).unwrap();
    vm.run_surface_pointer(of_capture(1, 1, SurfacePointerKind::Reset(PointerResetReason::FocusLost))).unwrap();
    assert_eq!(eval(&mut vm, "(mapcar (lambda (call) (list (car call) (nth 2 call) (nth 5 call))) (reverse seen))"),
               "((\"a\" reset buffer-changed) (\"a\" capture released))", "later events are the selected buffer's");
    assert_eq!(eval(&mut vm, "romacs--surface-capture-owner"), "nil");
}

/// A capture is let go with its buffer even when no buffer reads the
/// pointer: capturing sets the latch.
#[test]
fn a_capture_from_a_buffer_reading_no_pointer_still_follows_it() {
    let (mut vm, told) = session();
    eval(&mut vm, "(get-buffer-create \"b\")");
    surfaces(&mut vm, 1);
    eval(&mut vm, "(romacs-surface-capture-pointer 1)");
    show(&mut vm, "b");
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(told.borrow().last(), Some(&Told::Release));
}

#[test]
fn a_capture_goes_with_its_surface_and_when_the_display_ends_it() {
    let (mut vm, told) = session();
    surfaces(&mut vm, 2);
    eval(&mut vm, "(romacs-surface-capture-pointer 1)");
    eval(&mut vm, "(romacs-surface-destroy 1)");
    assert_eq!(eval(&mut vm, "romacs--surface-capture"), "nil");
    assert_eq!(told.borrow().last(), Some(&Told::Release));

    eval(&mut vm, "(romacs-surface-capture-pointer 2)");
    vm.run_surface_pointer(of_capture(1, 1, SurfacePointerKind::Capture(PointerCaptureState::Released))).unwrap();
    assert_eq!(eval(&mut vm, "(car romacs--surface-capture)"), "2", "an earlier capture's release");
    vm.run_surface_pointer(of_capture(2, 2, SurfacePointerKind::Capture(PointerCaptureState::Released))).unwrap();
    assert_eq!(eval(&mut vm, "romacs--surface-capture"), "nil");
    assert_eq!(eval(&mut vm, "(romacs-surface-release-pointer)"), "nil", "idempotent");
}

/// Only a live surface is captured: one never made, or destroyed, signals
/// and grabs nothing; a surface with no meshes (another process's
/// pictures) is captured.
#[test]
fn only_a_live_surface_is_captured() {
    let (mut vm, told) = session();
    surfaces(&mut vm, 1);
    assert_eq!(eval(&mut vm, "(romacs-surface-capture-pointer 1)"), "t", "a bound surface, no meshes");
    eval(&mut vm, "(romacs-surface-destroy 1)");
    for id in [1, 5] {
        assert_eq!(eval(&mut vm, &format!("(condition-case e (romacs-surface-capture-pointer {id}) (error (car (cdr e))))")),
                   format!("\"No live surface {id}\""));
    }
    assert_eq!(eval(&mut vm, "romacs--surface-capture"), "nil");
    assert_eq!(told.borrow().iter().filter(|t| matches!(t, Told::Capture(..))).collect::<Vec<_>>(), [&Told::Capture(1, 1)]);
}

/// A handler that forwards input and changes nothing a frame shows leaves
/// the frame current: the GUI asks the trigger, which builds no frame.
/// The game's window shows no band, as `romacs-surface-view-toggle-fullscreen`
/// leaves it: a mode line's Lisp may show anything, so a window with one
/// is always redisplayed (`display/display_trigger.rs`). A handler that edits the
/// buffer is seen.
#[test]
fn forwarding_input_needs_no_redisplay() {
    let (mut vm, _) = session();
    eval(&mut vm, "(progn (defvar forwarded 0)
      (with-current-buffer (get-buffer-create \"game\")
        (setq mode-line-format nil header-line-format nil)
        (setq romacs-surface-pointer-function (lambda (&rest _) (setq forwarded (1+ forwarded))))
        (setq romacs-key-edge-function (lambda (&rest _) (setq forwarded (1+ forwarded)))))
      (set-window-buffer nil \"game\"))");
    let shown = vm.frame_snapshot(800, 600).unwrap();
    let accepted = vm.display_acceptance().unwrap();
    assert_eq!(vm.display_stale(&shown, &accepted).unwrap(), Staleness::Current);
    for n in 0..120_u16 {
        vm.run_surface_pointer(pointer(1, SurfacePointerKind::Relative { dx: f64::from(n), dy: 1.0 })).unwrap();
        vm.run_key_edge(KeyEdge { code: Some("KeyW"), pressed: n % 2 == 0, repeat: false, modifiers: 0 }).unwrap();
    }
    assert_eq!(eval(&mut vm, "forwarded"), "240");
    assert_eq!(vm.display_stale(&shown, &accepted).unwrap(), Staleness::Current);

    eval(&mut vm, "(with-current-buffer \"game\" (setq romacs-surface-pointer-function (lambda (&rest _) (insert \"x\"))))");
    vm.run_surface_pointer(pointer(1, SurfacePointerKind::Leave)).unwrap();
    assert!(vm.display_stale(&shown, &accepted).unwrap().is_stale(), "an edit is shown");
}

/// A handler's message is one the display has not shown, which the GUI
/// syncs before asking the trigger, as it does after timers.
#[test]
fn a_handlers_message_is_seen_unshown() {
    let (mut vm, _) = session();
    vm.set_echo_area_host(true);
    // The GUI's echo Lisp, as far as the check reads it (romacs-vm-gui echo.rs).
    eval(&mut vm, "(progn (defun romacs--echo-sync () t) (setq romacs--echo-shown (current-message))
      (setq romacs-surface-pointer-function (lambda (&rest _) (message \"hit\"))))");
    assert!(!vm.echo_area_message_unshown());
    vm.run_surface_pointer(pointer(1, SurfacePointerKind::Leave)).unwrap();
    assert!(vm.echo_area_message_unshown());
}

/// EVENT of capture GENERATION.
fn of_capture(generation: u64, surface_id: u32, kind: SurfacePointerKind) -> SurfacePointerEvent {
    SurfacePointerEvent { generation, ..pointer(surface_id, kind) }
}

/// The display's answer to a capture taken again: the last one's reset
/// and release, then the new one active.
fn recaptured(vm: &mut Vm, surface: u32) {
    vm.run_surface_pointer(of_capture(1, surface, SurfacePointerKind::Reset(PointerResetReason::Released))).unwrap();
    vm.run_surface_pointer(of_capture(1, surface, SurfacePointerKind::Capture(PointerCaptureState::Released))).unwrap();
    vm.run_surface_pointer(of_capture(2, surface, SurfacePointerKind::Capture(PointerCaptureState::Active))).unwrap();
}

const HEARD: &str = "(mapcar (lambda (call) (list (car call) (nth 2 call) (nth 5 call))) (reverse seen))";

/// A buffer releasing its capture and capturing again before the display
/// answers: the last capture's end is its own, never the new one's, which
/// stays recorded and follows the buffer. Asked again while held, a
/// capture stays as it is.
#[test]
fn a_capture_taken_again_by_its_buffer_outlives_the_last_ones_end() {
    let (mut vm, told) = session();
    eval(&mut vm, TWO_BUFFERS);
    show(&mut vm, "a");
    surfaces(&mut vm, 1);
    eval(&mut vm, "(with-current-buffer \"a\" (romacs-surface-capture-pointer 1) (romacs-surface-capture-pointer 1))");
    assert_eq!(told.borrow().iter().filter(|t| matches!(t, Told::Capture(..))).count(), 1, "the capture held stays");
    eval(&mut vm, "(with-current-buffer \"a\" (romacs-surface-release-pointer) (romacs-surface-capture-pointer 1))");
    recaptured(&mut vm, 1);
    assert_eq!(eval(&mut vm, HEARD), "((\"a\" reset released) (\"a\" capture released) (\"a\" capture active))");
    assert_eq!(eval(&mut vm, "(car romacs--surface-capture)"), "1", "the new capture's record");
    show(&mut vm, "b");
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(told.borrow().iter().filter(|t| matches!(t, Told::Capture(..) | Told::Release)).collect::<Vec<_>>(),
               [&Told::Capture(1, 1), &Told::Release, &Told::Capture(1, 2), &Told::Release]);
}

/// Another buffer capturing the surface: the last owner hears its own
/// capture's end, the new one its start, whichever buffer shows.
#[test]
fn a_capture_taken_by_another_buffer_tells_each_owner_its_own() {
    let (mut vm, told) = session();
    eval(&mut vm, TWO_BUFFERS);
    show(&mut vm, "a");
    surfaces(&mut vm, 1);
    eval(&mut vm, "(with-current-buffer \"a\" (romacs-surface-capture-pointer 1))");
    eval(&mut vm, "(with-current-buffer \"b\" (romacs-surface-capture-pointer 1))");
    show(&mut vm, "b");
    recaptured(&mut vm, 1);
    assert_eq!(eval(&mut vm, HEARD), "((\"a\" reset released) (\"a\" capture released) (\"b\" capture active))");
    assert_eq!(eval(&mut vm, "(buffer-name (cdr romacs--surface-capture))"), "\"b\"");
    vm.frame_snapshot(800, 600).unwrap();
    assert!(!told.borrow().contains(&Told::Release), "b's capture stays while b shows");
    show(&mut vm, "a");
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(told.borrow().last(), Some(&Told::Release));
}

/// Two buffers alternating captures of two live surfaces against a stalled
/// render thread keep one capture asked for: each one superseded before
/// the display took it is forgotten, never answered, and the newest's
/// answer goes to its buffer.
#[test]
fn captures_superseded_before_the_display_took_them_are_forgotten() {
    let (mut vm, told) = session_with(true);
    surfaces(&mut vm, 2);
    eval(&mut vm, TWO_BUFFERS);
    eval(&mut vm, "(dotimes (i 100)
                     (with-current-buffer (if (= 0 (% i 2)) \"a\" \"b\")
                       (romacs-surface-capture-pointer (1+ (% i 2)))))");
    assert_eq!(told.borrow().iter().filter(|t| matches!(t, Told::Capture(..))).count(), 100);
    assert_eq!(eval(&mut vm, "(mapcar (lambda (e) (list (car e) (car (cdr e)) (buffer-name (cdr (cdr e))))) romacs--surface-capture-owners)"),
               "((100 2 \"b\"))");
    let active = SurfacePointerKind::Capture(PointerCaptureState::Active);
    vm.run_surface_pointer(SurfacePointerEvent { generation: 100, ..pointer(2, active) }).unwrap();
    assert_eq!(eval(&mut vm, "seen"), "((\"b\" 2 capture nil nil active nil))");
}
