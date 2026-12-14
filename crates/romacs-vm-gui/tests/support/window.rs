//! Exercise popup sequences in a loaded GUI with measured window positions.

#[path = "home.rs"]
mod home;
#[path = "output.rs"]
mod output;

use romacs_vm::{CommandEvent, Vm};
use romacs_vm_gui::{command, fonts, measure, presentation, startup};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) struct Window {
    pub(super) vm: Vm,
    engine: Rc<RefCell<romacs_layout::LayoutEngine>>,
    report: Vec<String>,
}

impl Window {
    pub(super) fn exercise(name: &str, steps: &[fn(&mut Self)]) -> Vec<String> {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1280, 800, 20, 10).unwrap();
        vm.set_display_host(Some(Box::new(fonts::Display::new().unwrap())));
        home::private_home(&mut vm, name);
        startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        let engine = Rc::new(RefCell::new(romacs_layout::LayoutEngine::new().unwrap()));
        vm.set_layout_host(Some(Box::new(measure::Host { engine: engine.clone() })));
        vm.set_echo_area_host(true);
        let mut window = Self { vm, engine, report: Vec::new() };
        for step in steps { step(&mut window); }
        window.report
    }

    pub(super) fn eval(&mut self, form: &str) {
        self.vm.eval_source(form).unwrap();
    }

    pub(super) fn record(&mut self, form: &str) {
        self.report.push(output::printed(&mut self.vm, form));
    }

    pub(super) fn paint(&mut self) {
        let snapshot = Rc::new(self.vm.frame_snapshot(1280, 800).unwrap());
        let (_, ends) = self.engine.borrow_mut().layout_frame(&snapshot, 1, None).unwrap();
        self.vm.display_apply_layout(&ends).unwrap();
    }

    /// The GUI lays the frame out before each key and after the command.
    pub(super) fn keys(&mut self, codes: &[i64]) {
        let mut commands = command::Commands::default();
        let mut presentation = presentation::Presentation::default();
        for &code in codes {
            self.paint();
            presentation.command(&mut self.vm, &mut commands, CommandEvent::Character(code)).unwrap();
        }
        self.paint();
    }
}
