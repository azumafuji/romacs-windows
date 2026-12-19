//! A frame's `fullscreen` parameter asks the display for its native
//! window's state (`window/frames.rs`, `set_frame_fullscreen`) when
//! `modify-frame-parameters`, which `set-frame-parameter` calls, sets it.
use romacs_display_protocol::FrameFullscreen;
use romacs_display_protocol::FrameFullscreen::{Full, Maximized, Off};
use romacs_vm::Vm;
use std::cell::RefCell;
use std::rc::Rc;
include!("support/eval_signal.rs");

/// What the display was told: each `(frame, state)` asked.
type Told = Rc<RefCell<Vec<(u64, FrameFullscreen)>>>;

struct Display(Told);

impl romacs_vm::DisplayHost for Display {
    fn window_system(&self) -> &'static str { "pgtk" }
    fn display_name(&self) -> String { String::new() }
    fn list_fonts(&mut self, _: &romacs_vm::FontQuery) -> Vec<romacs_vm::FontEntity> { vec![] }
    fn font_families(&mut self) -> Vec<String> { vec![] }
    fn open_font(&mut self, _: &romacs_vm::FontEntity, _: i64) -> Option<romacs_vm::OpenedFont> { None }
    fn char_font(&mut self, _: &romacs_vm::FaceFont, _: char) -> Option<(romacs_vm::OpenedFont, u32)> { None }
    fn set_frame_fullscreen(&mut self, frame: u64, state: FrameFullscreen) { self.0.borrow_mut().push((frame, state)); }
}

fn session() -> (Vm, Told) {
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

/// The states the display was told, in order.
fn states(told: &Told) -> Vec<FrameFullscreen> {
    told.borrow().iter().map(|(_, state)| *state).collect()
}

#[test]
fn each_value_asks_its_state_of_the_frames_window() {
    let (mut vm, told) = session();
    for value in ["'fullboth", "'fullscreen", "'maximized", "nil"] {
        assert_eq!(eval(&mut vm, &format!("(progn (modify-frame-parameters nil (list (cons 'fullscreen {value}))) t)")), "t");
    }
    assert_eq!(states(&told), [Full, Full, Maximized, Off]);
    let frame = told.borrow()[0].0;
    assert!(told.borrow().iter().all(|(id, _)| *id == frame), "one frame: {:?}", told.borrow());
    assert_eq!(eval(&mut vm, "(frame-parameter nil 'fullscreen)"), "nil", "the parameter is stored too");
}

#[test]
fn an_unknown_value_is_only_stored() {
    let (mut vm, told) = session();
    eval(&mut vm, "(modify-frame-parameters nil '((fullscreen . maximized)))");
    assert_eq!(states(&told), [FrameFullscreen::Maximized]);
    eval(&mut vm, "(modify-frame-parameters nil '((fullscreen . sideways)))");
    assert_eq!(states(&told), [FrameFullscreen::Maximized], "nothing asked");
    assert_eq!(eval(&mut vm, "(frame-parameter nil 'fullscreen)"), "sideways");
}
