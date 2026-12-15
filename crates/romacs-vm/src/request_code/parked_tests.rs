//! Request code whose lifetime overlaps another turn.
use super::*;
use romacs_core::{Step, TurnId, Woke};

/// A suspended call cannot hold any of the peer definitions compiled
/// after it went to sleep. Only the last one remains reachable.
#[test]
fn a_waiter_does_not_keep_later_peer_definitions_alive() {
    let mut vm = collected_vm();
    let id = TurnId(1);
    let wait = vm
        .run_turn(
            id,
            "(setq saved-result (funcall (lambda () (sleep-for 0.001) (+ 39 3))))",
        )
        .unwrap();
    assert!(matches!(wait, Step::Waiting(_)), "{wait:?}");
    let start = vm.request_code.live_requests();
    let mut live = Vec::new();
    for r in 0..4 {
        define_peers(&mut vm, r * 500);
        // Deliberately cached source forms are still live.
        vm.clear_source_cache();
        vm.collect(&mut []);
        live.push(vm.request_code.live_requests() - start);
    }
    assert_eq!(
        vm.eval_source_raw("(peer-code 1)")
            .unwrap()
            .as_integer()
            .unwrap(),
        2000
    );
    assert_eq!(
        vm.resume_turn(id, Woke::Polled(vec![])).unwrap(),
        Step::Done
    );
    assert_eq!(
        vm.eval_source_raw("saved-result")
            .unwrap()
            .as_integer()
            .unwrap(),
        42
    );
    assert!(
        live.iter().all(|n| *n < 10),
        "retained obsolete peer code: {live:?}"
    );
}

/// Peers can compile and replace a callee between two suspensions.
/// Each raw program counter must still name its own function.
#[test]
fn two_waiters_keep_their_own_code_and_see_new_callees() {
    let mut vm = collected_vm();
    vm.eval_source_raw("(defun inner () 0) (defun outer () (inner))")
        .unwrap();
    let a = TurnId(1);
    let b = TurnId(2);
    let start = vm
        .run_turn(
            a,
            "(setq a (+ (outer) (progn (sleep-for 0.001) (outer)) 1))",
        )
        .unwrap();
    assert!(matches!(start, Step::Waiting(_)), "{start:?}");
    vm.eval_source_raw("(defun inner () 13)").unwrap();
    let start = vm
        .run_turn(b, "(setq b (+ (outer) (progn (sleep-for 0.001) (outer))))")
        .unwrap();
    assert!(matches!(start, Step::Waiting(_)), "{start:?}");
    for (turn, result) in [(b, 100), (a, 500)] {
        vm.eval_source_raw(&format!("(defun inner () {result}) (outer)"))
            .unwrap();
        vm.clear_source_cache();
        vm.collect(&mut []);
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert_eq!(
            vm.resume_turn(turn, Woke::Polled(vec![])).unwrap(),
            Step::Done
        );
    }
    assert_eq!(vm.eval_source_raw("a").unwrap().as_integer().unwrap(), 501);
    assert_eq!(vm.eval_source_raw("b").unwrap().as_integer().unwrap(), 113);
}

/// Peers' definitions in the program they share.
fn define_peers(vm: &mut Vm, from: usize) {
    for x in from..from + 500 {
        vm.eval_source_raw(&format!("(defun peer-code (y) (+ y {x})) (peer-code 0)"))
            .unwrap();
    }
}

fn collected_vm() -> Vm {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    vm.set_gc_moving(true);
    vm.gc.stress.verify = true;
    vm
}

/// A turn that wakes and waits again names only its own code at each
/// wait, never the peer definitions made before it.
#[test]
fn a_rewaking_turn_does_not_keep_peer_definitions_alive() {
    let mut vm = collected_vm();
    let id = TurnId(1);
    let mut step = vm.run_turn(id, "(dotimes (i 4) (sleep-for 0.001))").unwrap();
    assert!(matches!(step, Step::Waiting(_)), "{step:?}");
    let start = vm.request_code.live_requests();
    let mut live = Vec::new();
    while matches!(step, Step::Waiting(_)) {
        define_peers(&mut vm, 500 * live.len());
        std::thread::sleep(std::time::Duration::from_millis(2));
        step = vm.resume_turn(id, Woke::Polled(vec![])).unwrap();
        // Waiting again, or done: either way after the peers.
        vm.clear_source_cache();
        vm.collect(&mut []);
        live.push(vm.request_code.live_requests().saturating_sub(start));
    }
    assert_eq!(step, Step::Done);
    assert!(live.len() >= 3, "woke and waited again: {live:?}");
    assert!(live.iter().all(|n| *n < 10), "retained peer code: {live:?}");
}

/// An `eval` waiting inside its request keeps it across peers'
/// collections and gives it back once, as it returns.
#[test]
fn a_waiting_eval_keeps_its_request_until_it_returns() {
    let mut vm = collected_vm();
    vm.collect(&mut []);
    let start = vm.request_code.live_requests();
    let id = TurnId(1);
    let wait = vm
        .run_turn(id, "(setq eval-result (eval '(progn (sleep-for 0.001) (+ 40 2)) t))")
        .unwrap();
    assert!(matches!(wait, Step::Waiting(_)), "{wait:?}");
    define_peers(&mut vm, 0);
    vm.clear_source_cache();
    vm.collect(&mut []);
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert_eq!(vm.resume_turn(id, Woke::Polled(vec![])).unwrap(), Step::Done);
    assert_eq!(vm.eval_source_raw("eval-result").unwrap().as_integer().unwrap(), 42);
    vm.clear_source_cache();
    vm.collect(&mut []);
    let mut free = vm.request_code.free_ids().to_vec();
    let all = free.len();
    free.sort_unstable();
    free.dedup();
    assert_eq!(free.len(), all, "an id freed twice");
    assert!(vm.request_code.live_requests() < start + 10, "eval request kept");
}

/// A long-lived turn repeatedly calls a function a peer redefines. Its
/// current call site must see the latest definition after every collection,
/// without retaining every version it has ever run.
#[test]
fn a_new_callee_at_every_wake_does_not_accumulate_old_bodies() {
    let mut vm = collected_vm();
    vm.eval_source_raw("(defun changing (i) i)").unwrap();
    let id = TurnId(1);
    let mut step = vm.run_turn(id, "(progn (setq total 0)
        (dotimes (i 48) (sleep-for 0.001) (setq total (+ total (changing i)))))").unwrap();
    let start = vm.request_code.live_requests();
    let mut retained = Vec::new();
    for generation in 1..=48 {
        assert!(matches!(step, Step::Waiting(_)), "{generation}: {step:?}");
        vm.eval_source_raw(&format!("(defun changing (i) (+ i {generation}))")).unwrap();
        vm.clear_source_cache();
        assert!(vm.collect_minor(&[]));
        vm.collect(&mut []);
        if generation % 8 == 0 { retained.push(vm.request_code.live_requests().saturating_sub(start)); }
        std::thread::sleep(std::time::Duration::from_millis(2));
        step = vm.resume_turn(id, Woke::Polled(vec![])).unwrap();
    }
    assert_eq!(step, Step::Done);
    assert_eq!(vm.eval_source_raw("total").unwrap().as_integer().unwrap(), 48 * 48);
    assert!(retained.iter().all(|n| *n < 10), "obsolete versions: {retained:?}");
}

/// Reaching the code threshold must cost one collection, even when
/// another turn stays parked across many request boundaries.
#[test]
fn a_parked_turn_does_not_repeat_a_collection_at_every_peer_request() {
    let mut vm = Vm::new();
    vm.set_gc_stress(0);
    let id = TurnId(1);
    let wait = vm.run_turn(id, "(sleep-for 0.001)").unwrap();
    assert!(matches!(wait, Step::Waiting(_)), "{wait:?}");
    let expr = Form::from_json(serde_json::from_str(r#"["+",20,22]"#).unwrap()).unwrap();
    for _ in 0..vm.request_code.budget().1 {
        vm.compile_request(&expr).unwrap();
    }
    assert!(vm.request_code.collection_due());
    let before = vm.heap_stats().collections;
    for _ in 0..4 {
        vm.eval_form_raw(&expr).unwrap();
    }
    assert_eq!(vm.heap_stats().collections, before + 1);
    assert!(vm.request_code.live_requests() < 10, "unused peer requests survived");
    assert_eq!(vm.request_code.since_collection, 0);
    assert!(!vm.collection_share_over(1.0, false), "idle would collect for the same code");
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert_eq!(vm.resume_turn(id, Woke::Polled(vec![])).unwrap(), Step::Done);
    assert_eq!(vm.heap_stats().collections, before + 1);
    assert_eq!(vm.request_code.since_collection, 0);
}
