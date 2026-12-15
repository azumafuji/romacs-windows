//! A surface stream's end (`src/display_host/surface_streams.rs`): the
//! special event `(romacs-surface-stream-ended STREAM-ID REASON)`, which
//! `special-event-map` runs at once with
//! `romacs-surface-stream-ended-functions`.
use romacs_display_protocol::SurfaceStreamEnd;
use romacs_vm::{CommandEvent, HostEvent, HostFrame, HostInput, Vm};
include!("support/eval_signal.rs");

fn eval(vm: &mut Vm, source: &str) -> String {
    eval_signal(vm, source, "ERROR")
}

#[test]
fn an_ended_stream_runs_the_hook_with_its_id_and_reason() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    // The bare prelude has no subr.el `add-hook'.
    assert_eq!(eval(&mut vm, "(progn (defvar ended nil)
  (setq romacs-surface-stream-ended-functions (list (lambda (id reason) (setq ended (cons (list id reason) ended))))) t)"), "t");
    vm.run_surface_stream_ended(3, SurfaceStreamEnd::Closed).unwrap();
    vm.run_surface_stream_ended(4, SurfaceStreamEnd::Error).unwrap();
    assert_eq!(eval(&mut vm, "(reverse ended)"), "((3 closed) (4 error))");
    assert_eq!(eval(&mut vm, "last-input-event"), "(romacs-surface-stream-ended 4 error)");
}

#[test]
fn the_end_is_bound_in_special_event_map_by_default() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    assert_eq!(eval(&mut vm, "(progn (current-global-map) (lookup-key special-event-map [romacs-surface-stream-ended]))"),
               "romacs--surface-stream-ended");
}

/// A display with stream 3 attached and stream 4 detached by Lisp.
struct Display;

impl romacs_vm::DisplayHost for Display {
    fn window_system(&self) -> &'static str { "pgtk" }
    fn display_name(&self) -> String { String::new() }
    fn list_fonts(&mut self, _: &romacs_vm::FontQuery) -> Vec<romacs_vm::FontEntity> { vec![] }
    fn font_families(&mut self) -> Vec<String> { vec![] }
    fn open_font(&mut self, _: &romacs_vm::FontEntity, _: i64) -> Option<romacs_vm::OpenedFont> { None }
    fn char_font(&mut self, _: &romacs_vm::FaceFont, _: char) -> Option<(romacs_vm::OpenedFont, u32)> { None }
    fn surface_stream_attached(&mut self, stream: u64) -> bool { stream == 3 }
}

struct Script(std::collections::VecDeque<HostEvent>);

impl HostInput for Script {
    fn input_pending(&mut self) -> bool { true }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> { Ok(vec![]) }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        self.0.pop_front().ok_or_else(|| "script exhausted".to_string())
    }
}

/// The end of a stream Lisp detached, queued before the detach, is never
/// heard: neither between commands nor inside a read.
#[test]
fn a_detached_streams_end_is_not_heard() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_display_host(Some(Box::new(Display)));
    assert!(vm.open_display());
    assert_eq!(eval(&mut vm, "(progn (defvar ended nil)
  (setq romacs-surface-stream-ended-functions (list (lambda (id reason) (setq ended (cons id ended))))) t)"), "t");
    vm.run_surface_stream_ended(4, SurfaceStreamEnd::Closed).unwrap();
    vm.run_surface_stream_ended(3, SurfaceStreamEnd::Closed).unwrap();
    assert_eq!(eval(&mut vm, "ended"), "(3)");
    vm.set_host_input(Some(Box::new(Script(std::collections::VecDeque::from([
        HostEvent::SurfaceStreamEnded { stream_id: 4, reason: SurfaceStreamEnd::Error },
        HostEvent::Key(CommandEvent::Character(120)),
    ])))));
    assert_eq!(eval(&mut vm, "(list (read-event) ended)"), "(120 (3))");
}
