//! A host's C-g wakes the main VM's quittable wait at once, through the
//! quit wake pipe `QuitSignal::interrupt` writes, not at the wait's next
//! 40 ms slice (romacs#344): a form whose wait a press ends returns within
//! a slice of its start, which one that only looks at its slice never
//! does. Each signal has its own pipe, so a wait of one VM drains no press
//! meant for another's.
use romacs_vm::{QuitSignal, Vm};
use std::sync::Arc;
use std::time::{Duration, Instant};
include!("support/eval_or_error.rs");

/// How long after a press a woken wait may take to return: well under
/// the 38 ms a slice would leave after a press 2 ms into it.
const PROMPT: Duration = Duration::from_millis(20);

fn busy_vm() -> (Vm, Arc<QuitSignal>) {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source("(setq default-directory \"/\")").unwrap();
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    (vm, signal)
}

/// Until SIGNAL's VM has begun its wait (`QuitSignal::wait_began`), then
/// 2 ms more, for it to reach its poll; false if it never begins.
fn await_wait(signal: &QuitSignal) -> bool {
    let start = Instant::now();
    while !signal.wait_began() {
        if start.elapsed() > Duration::from_secs(5) { return false; }
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(2));
    true
}

/// A quittable wait's slice (`QUIT_SLICE`): a wait that only looks at its
/// quit between slices returns no sooner than this after it began.
const SLICE: Duration = Duration::from_millis(40);

/// SOURCE's printed value, C-g pressed once its wait has begun
/// (`await_wait`); asserts SOURCE, its wait, press and stop included, ended
/// within one [`SLICE`] of its start. A wait woken by its press does; one
/// that only looks at its slice never can.
fn quit_wait(source: &str) -> String {
    let (mut vm, signal) = busy_vm();
    let presser = std::thread::spawn(move || {
        let began = await_wait(&signal);
        if began { assert!(signal.interrupt(), "a busy evaluator takes the press"); }
        began
    });
    let started = Instant::now();
    let value = eval(&mut vm, source);
    let run = started.elapsed();
    assert!(presser.join().unwrap(), "{source}: the wait never began: {value}");
    assert!(run < SLICE, "{source}: ran {run:?}");
    value
}

#[test]
fn a_press_wakes_sleep_for_at_once() {
    assert_eq!(quit_wait("(condition-case nil (sleep-for 10) (quit 'quit))"), "quit");
}

#[test]
fn a_press_wakes_accept_process_output_at_once() {
    let source = "(let ((p (make-pipe-process :name \"silent\" :noquery t)))
                    (unwind-protect (condition-case nil (accept-process-output p 10) (quit 'quit))
                      (delete-process p)))";
    assert_eq!(quit_wait(source), "quit");
}

#[test]
fn a_press_wakes_call_process_and_its_stop_at_once() {
    // The latency covers the stop: the child interrupted, dead and reaped.
    let source = "(condition-case nil (romacs--call-process-run '(\"sleep\" \"30\") nil \"/\" \"/dev/null\" nil nil t (cons nil nil)) (quit 'quit))";
    assert_eq!(quit_wait(source), "quit");
}

#[test]
fn a_press_taken_outside_a_wait_does_not_cut_the_next_wait_short() {
    let (mut vm, signal) = busy_vm();
    // The first wait makes the pipe; the press then lands in a loop, which
    // takes it at a safepoint and leaves its byte in the pipe.
    eval(&mut vm, "(sleep-for 0.001)");
    // The host keeps its handle, as the GUI does: the wait then polls the pipe.
    let held = signal.clone();
    let presser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        assert!(held.interrupt());
    });
    assert_eq!(eval(&mut vm, "(condition-case nil (while t) (quit 'quit))"), "quit");
    presser.join().unwrap();
    // One select, which a wake ending its wait early would end early too.
    let started = Instant::now();
    eval(&mut vm, "(romacs--proc-select nil nil 0.03)");
    assert!(started.elapsed() >= Duration::from_millis(30), "the stale wake ended the wait early: {:?}", started.elapsed());
    drop(signal);
}

/// A `sleep-for` on its own thread and VM: its signal, once its wait has
/// begun (`await_wait`), and the wait's value and end.
fn waiter() -> (Arc<QuitSignal>, std::thread::JoinHandle<(String, Instant)>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let (mut vm, signal) = busy_vm();
        tx.send(signal).unwrap();
        let value = eval(&mut vm, "(condition-case nil (sleep-for 10) (quit 'quit))");
        (value, Instant::now())
    }).unwrap();
    let signal = rx.recv().unwrap();
    assert!(await_wait(&signal), "the wait never began");
    (signal, thread)
}

#[test]
fn a_press_wakes_its_own_wait_and_not_another_vms() {
    for round in 0..3 {
        let (a, a_wait) = waiter();
        let (b, b_wait) = waiter();
        assert!(a.interrupt());
        let a_press = Instant::now();
        let (a_value, a_ended) = a_wait.join().unwrap();
        assert_eq!(a_value, "quit");
        assert!(a_ended.saturating_duration_since(a_press) < PROMPT, "round {round}: A returned {:?} after its C-g", a_ended - a_press);
        std::thread::sleep(Duration::from_millis(60));
        assert!(!b_wait.is_finished(), "round {round}: A's press ended B's wait");
        assert!(b.interrupt());
        let b_press = Instant::now();
        let (b_value, b_ended) = b_wait.join().unwrap();
        assert_eq!(b_value, "quit");
        assert!(b_ended.saturating_duration_since(b_press) < PROMPT, "round {round}: B returned {:?} after its C-g", b_ended - b_press);
    }
}
