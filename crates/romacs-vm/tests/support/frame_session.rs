use super::gui_probe::Pgtk;
use romacs_vm::{HostEvent, HostFrame, HostInput, Vm};

/// A host whose display shows any number of top-level frames, and which
/// is never asked for input.
struct Display;

impl HostInput for Display {
    fn input_pending(&mut self) -> bool {
        false
    }
    fn redisplay(&mut self, _: HostFrame) -> Result<Vec<romacs_vm::WindowEnd>, String> {
        Ok(vec![])
    }
    fn next_event(&mut self, _: Option<std::time::Duration>) -> Result<HostEvent, String> {
        Err("no input".into())
    }
    fn top_level_frames(&mut self) -> bool {
        true
    }
}

pub fn session(multiple_frames: bool) -> Vm {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_display_host(Some(Box::new(Pgtk)));
    assert!(vm.open_display());
    vm.eval_source("(set-buffer \"*scratch*\")").unwrap();
    if multiple_frames {
        vm.set_host_input(Some(Box::new(Display)));
    }
    vm
}
