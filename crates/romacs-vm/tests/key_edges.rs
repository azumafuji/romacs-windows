//! Key edges (`src/display_host/key_edges.rs`): a buffer whose
//! `romacs-key-edge-events` is non-nil, in the selected window, asks the
//! display for each key's press and release, and reads them as the special
//! event `(romacs-key-edge CODE PRESSED REPEAT MODIFIERS)`.
use romacs_display_protocol::TransportModifierBit;
use romacs_display_protocol::key_edge::KeyEdge;
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
include!("support/eval_signal.rs");

/// What the display was told: each `set_key_edges`.
struct Display(Rc<RefCell<Vec<bool>>>);

impl romacs_vm::DisplayHost for Display {
    fn window_system(&self) -> &'static str { "pgtk" }
    fn display_name(&self) -> String { String::new() }
    fn list_fonts(&mut self, _: &romacs_vm::FontQuery) -> Vec<romacs_vm::FontEntity> { vec![] }
    fn font_families(&mut self) -> Vec<String> { vec![] }
    fn open_font(&mut self, _: &romacs_vm::FontEntity, _: i64) -> Option<romacs_vm::OpenedFont> { None }
    fn char_font(&mut self, _: &romacs_vm::FaceFont, _: char) -> Option<(romacs_vm::OpenedFont, u32)> { None }
    fn set_key_edges(&mut self, on: bool) { self.0.borrow_mut().push(on); }
}

fn session() -> (Vm, Rc<RefCell<Vec<bool>>>) {
    let told = Rc::new(RefCell::new(vec![]));
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_display_host(Some(Box::new(Display(told.clone()))));
    assert!(vm.open_display());
    (vm, told)
}

fn eval(vm: &mut Vm, source: &str) -> String {
    eval_signal(vm, source, "ERROR")
}

/// Each edge the binding ran for lands in `seen`, newest first.
const BINDING: &str = "(progn (current-global-map) (defvar seen nil)
  (define-key special-event-map [romacs-key-edge] (lambda (event) (interactive \"e\") (push event seen))) t)";

/// The selected window shows "game", which asks for key edges.
fn show_game(vm: &mut Vm) {
    eval(vm, "(progn (set-window-buffer nil (get-buffer-create \"game\")) (with-current-buffer \"game\" (setq romacs-key-edge-events t)))");
}

fn edge(code: &'static str, pressed: bool, repeat: bool, modifiers: u32) -> KeyEdge {
    KeyEdge { code: Some(code), pressed, repeat, modifiers }
}

#[test]
fn edges_are_off_by_default_and_follow_the_selected_buffer() {
    let (mut vm, told) = session();
    assert_eq!(eval(&mut vm, "(list romacs-key-edge-events (local-variable-if-set-p 'romacs-key-edge-events))"), "(nil t)");
    vm.frame_snapshot(800, 600).unwrap();
    assert!(told.borrow().is_empty(), "nothing is asked of the display by default");

    show_game(&mut vm);
    vm.frame_snapshot(800, 600).unwrap();
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(*told.borrow(), [true], "told once, as it changed");
    assert_eq!(eval(&mut vm, "(with-current-buffer \"*scratch*\" romacs-key-edge-events)"), "nil", "buffer-local");

    eval(&mut vm, "(set-window-buffer nil \"*scratch*\")");
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(*told.borrow(), [true, false]);
}

#[test]
fn edges_run_their_special_event_binding_between_commands() {
    let (mut vm, _) = session();
    eval(&mut vm, BINDING);
    vm.run_key_edge(edge("KeyW", true, false, 0)).unwrap();
    assert_eq!(eval(&mut vm, "seen"), "nil", "dropped where no buffer asked for them");

    show_game(&mut vm);
    let control = TransportModifierBit::Ctrl.mask();
    vm.run_key_edge(edge("ControlLeft", true, false, control)).unwrap();
    vm.run_key_edge(edge("KeyW", true, false, control | TransportModifierBit::Shift.mask())).unwrap();
    vm.run_key_edge(edge("KeyW", true, true, 0)).unwrap();
    vm.run_key_edge(edge("KeyW", false, false, 0)).unwrap();
    vm.run_key_edge(KeyEdge::RESET).unwrap();
    assert_eq!(eval(&mut vm, "(reverse seen)"),
               "((romacs-key-edge \"ControlLeft\" t nil (control)) (romacs-key-edge \"KeyW\" t nil (shift control)) \
(romacs-key-edge \"KeyW\" t t nil) (romacs-key-edge \"KeyW\" nil nil nil) (romacs-key-edge reset nil nil nil))");
}

struct Script(VecDeque<HostEvent>);

impl HostInput for Script {
    fn input_pending(&mut self) -> bool { true }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.0.pop_front().ok_or_else(|| "script exhausted".to_string())
    }
}

/// Inside a read an edge runs its binding and the read reads on: a C-g
/// behind it still comes as the key it is.
#[test]
fn a_read_runs_an_edge_and_still_gets_the_keys_behind_it() {
    let (mut vm, _) = session();
    eval(&mut vm, BINDING);
    show_game(&mut vm);
    vm.set_host_input(Some(Box::new(Script(VecDeque::from([
        HostEvent::KeyEdge(edge("ControlLeft", true, false, TransportModifierBit::Ctrl.mask())),
        HostEvent::Key(CommandEvent::Character(7)),
    ])))));
    assert_eq!(eval(&mut vm, "(let ((inhibit-quit t)) (list (read-event) seen))"),
               "(7 ((romacs-key-edge \"ControlLeft\" t nil (control))))");
}

/// Asking for edges changes nothing a frame shows: a redisplay that finds
/// the shown frame current still tells the display.
#[test]
fn a_frame_found_current_still_tells_the_display() {
    let (mut vm, told) = session();
    eval(&mut vm, "(set-window-buffer nil (get-buffer-create \"game\"))");
    let shown = vm.frame_snapshot(800, 600).unwrap();
    let accepted = vm.display_acceptance().unwrap();
    eval(&mut vm, "(with-current-buffer \"game\" (setq romacs-key-edge-events t))");
    vm.display_stale(&shown, &accepted).unwrap();
    assert_eq!(*told.borrow(), [true]);
}

/// Until some buffer asks for edges, a redisplay reads nothing else; the
/// first that asks, by any way of setting the variable, turns it on.
#[test]
fn nothing_is_read_until_a_buffer_asks() {
    let (mut vm, told) = session();
    assert_eq!(eval(&mut vm, "romacs--key-edges-asked"), "nil");
    eval(&mut vm, "(progn (set-window-buffer nil (get-buffer-create \"game\")) (with-current-buffer \"game\" (setq-local romacs-key-edge-events nil)))");
    assert_eq!(eval(&mut vm, "romacs--key-edges-asked"), "nil", "nil asks nothing");
    eval(&mut vm, "(with-current-buffer \"game\" (set (make-local-variable 'romacs-key-edge-events) 'yes))");
    assert_eq!(eval(&mut vm, "romacs--key-edges-asked"), "t");
    vm.frame_snapshot(800, 600).unwrap();
    assert_eq!(*told.borrow(), [true]);
}
