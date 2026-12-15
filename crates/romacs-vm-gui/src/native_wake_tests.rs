use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// A terminal host whose drain lasts until a background command completes:
/// the completion lands between the drain and the readiness check of an
/// order that checks readiness first.
struct SlowDrain(Receiver<()>);

impl romacs_vm::TerminalHost for SlowDrain {
    fn create(&mut self, _: &str, _: &str, _: u16, _: u16) -> Result<u64, String> { Err("no terminals".into()) }
    fn send(&mut self, _: u64, _: &[u8]) -> Result<(), String> { Err("no terminals".into()) }
    fn resize(&mut self, _: u64, _: u16, _: u16) -> Result<(), String> { Err("no terminals".into()) }
    fn input_state(&mut self, _: u64) -> Result<romacs_vm::TerminalInputState, String> { Err("no terminals".into()) }
    fn changed_sessions(&mut self) -> Vec<u64> {
        self.0.recv_timeout(Duration::from_secs(10)).expect("background command completed");
        vec![]
    }
    fn publication(&mut self, _: u64) -> Result<romacs_vm::TerminalPublication, String> { Ok(romacs_vm::TerminalPublication::Pending) }
    fn close(&mut self, _: u64) -> Result<(), String> { Err("no terminals".into()) }
}

/// A completion whose wake the terminal drain consumes is still dispatched.
#[test]
fn a_completion_during_the_terminal_drain_is_dispatched() {
    let mut vm = romacs_vm::Vm::new();
    let (completed, drain) = channel();
    let completed = std::sync::Mutex::new(completed);
    vm.set_background_wake(std::sync::Arc::new(move || { let _ = completed.lock().unwrap().send(()); }));
    vm.set_terminal_host(Some(Box::new(SlowDrain(drain)))).unwrap();
    vm.eval_source("(defun romacs-process-dispatch-ready () (setq dispatched (romacs--process-ready)))
                        (romacs--process-start '(\"sleep\" \"0.2\") \"\" \"/\" 5)").unwrap();
    let native = super::service_native(&mut vm).unwrap();
    assert!(native.shown && native.ran, "a non-nil dispatch asks for a frame");
    assert_eq!(vm.eval_source("dispatched").unwrap().display().unwrap(), "(1)");
    assert!(!vm.background_processes_ready());
}

/// A callback that returns nil still ran: the redisplay trigger asks
/// whether what it did left the frame stale.
#[test]
fn a_nil_dispatch_still_ran() {
    let mut vm = romacs_vm::Vm::new();
    let (completed, done) = channel();
    let completed = std::sync::Mutex::new(completed);
    vm.set_background_wake(std::sync::Arc::new(move || { let _ = completed.lock().unwrap().send(()); }));
    vm.eval_source("(defun romacs-process-dispatch-ready () (romacs--process-ready) nil)
                        (romacs--process-start '(\"true\") \"\" \"/\" 5)").unwrap();
    done.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    let native = super::service_native(&mut vm).unwrap();
    assert!(native.ran && !native.shown, "ran, and asked for no frame itself");
}
