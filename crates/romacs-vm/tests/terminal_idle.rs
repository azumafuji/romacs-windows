use std::cell::RefCell;
use std::rc::Rc;

use romacs_vm::{TerminalBatch, TerminalHost, TerminalInputState, TerminalPublication, Vm};

#[derive(Default)]
struct State {
    created: u64,
    ready: Vec<u64>,
    queried: Vec<u64>,
    revision: u64,
    fail_once: Option<u64>,
    closed: Vec<u64>,
}

struct Host(Rc<RefCell<State>>);

impl TerminalHost for Host {
    fn create(&mut self, _: &str, _: &str, _: u16, _: u16) -> Result<u64, String> {
        let mut state = self.0.borrow_mut();
        state.created += 1;
        Ok(state.created)
    }

    fn send(&mut self, _: u64, _: &[u8]) -> Result<(), String> { Ok(()) }

    fn resize(&mut self, _: u64, _: u16, _: u16) -> Result<(), String> { Ok(()) }

    fn input_state(&mut self, id: u64) -> Result<TerminalInputState, String> {
        self.0.borrow_mut().queried.push(id);
        Ok(TerminalInputState { running: true, ..Default::default() })
    }

    fn changed_sessions(&mut self) -> Vec<u64> { std::mem::take(&mut self.0.borrow_mut().ready) }

    fn publication(&mut self, id: u64) -> Result<TerminalPublication, String> {
        let mut state = self.0.borrow_mut();
        if state.fail_once == Some(id) {
            state.fail_once = None;
            return Err("interrupted publication".into());
        }
        state.revision += 1;
        let mut batch = TerminalBatch::full(state.revision, "x", 1, 0);
        batch.title = Some(format!("term-{id}-{}", state.revision));
        Ok(TerminalPublication::Delta(Box::new(batch)))
    }

    fn close(&mut self, id: u64) -> Result<(), String> {
        self.0.borrow_mut().closed.push(id);
        Ok(())
    }
}

fn terminals(count: u64) -> (Vm, Rc<RefCell<State>>) {
    let mut vm = Vm::new();
    let state = Rc::new(RefCell::new(State::default()));
    vm.set_frame_geometry(800, 600, 20, 10).unwrap();
    vm.set_terminal_host(Some(Box::new(Host(state.clone())))).unwrap();
    for id in 1..=count {
        vm.eval_source(&format!(
            r#"(set-buffer (get-buffer-create "t{id}")) (romacs--term-create "/bin/sh" "/" 80 24)"#
        )).unwrap();
    }
    vm.eval_source(r#"(set-buffer (get-buffer-create "ordinary"))"#).unwrap();
    vm.poll_terminal_output().unwrap();
    vm.eval_source("(romacs--term-drain-events)").unwrap();
    state.borrow_mut().queried.clear();
    (vm, state)
}

#[test]
fn polling_touches_only_changed_sessions() {
    for n in [5, 50] {
        let (mut vm, state) = terminals(n);
        assert!(!vm.poll_terminal_output().unwrap());
        assert!(!vm.has_terminal_events());
        assert!(state.borrow().queried.is_empty(), "{n} sessions, {} idle queries", state.borrow().queried.len());

        state.borrow_mut().ready.extend([n, n, n + 1]);
        assert!(!vm.poll_terminal_output().unwrap());
        assert_eq!(state.borrow().queried, [n]);
        assert!(vm.has_terminal_events());
        vm.eval_source(r#"(kill-buffer "t1")"#).unwrap();
        vm.poll_terminal_output().unwrap();
        assert_eq!(state.borrow().closed, [1]);
        vm.eval_source("(romacs--term-drain-events)").unwrap();
        assert!(!vm.has_terminal_events());
    }
}

#[test]
fn closing_a_binding_preserves_order_and_pending_work_across_errors() {
    let (mut vm, state) = terminals(3);
    state.borrow_mut().ready.extend([3, 1, 2]);
    state.borrow_mut().fail_once = Some(2);
    assert_eq!(vm.poll_terminal_output().unwrap_err(), "interrupted publication");
    assert_eq!(state.borrow().queried, [1]);
    assert!(vm.has_terminal_events());
    vm.eval_source("(romacs--term-close 1)").unwrap();
    assert!(!vm.has_terminal_events());
    vm.collect_garbage();
    vm.poll_terminal_output().unwrap();
    assert_eq!(state.borrow().queried, [1, 2, 3]);
    let names = vm.eval_source("(let ((events (romacs--term-drain-events))) (list (buffer-name (car (car events))) (buffer-name (car (car (cdr events))))))")
        .and_then(romacs_vm::Local::display).unwrap();
    assert_eq!(names, r#"("t2" "t3")"#);
    assert!(!vm.has_terminal_events());
}
