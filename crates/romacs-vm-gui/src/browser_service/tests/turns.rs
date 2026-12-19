//! Park on the service's real tickets. Leave the start job in its queue
//! and deliver the helper's pushes here, so no sleeps or CEF are needed.
use super::{Arc, BrowserHost, Instant, Service, Shared, open};
use romacs_browser_proto::{PageEvent, PageState, Push};
use romacs_core::{Step, TurnId, Wait, Woke};
use romacs_vm::{QuitSignal, Vm, poll_now};

fn browser() -> (Vm, Arc<Shared>) {
    let mut service = Service::new(Arc::new(|| {}));
    let (jobs, _queue) = std::sync::mpsc::channel();
    service.jobs = Some(Arc::new(jobs));
    assert_eq!(service.open(&open()).unwrap(), 1);
    let shared = service.shared.clone();
    let mut vm = Vm::new();
    vm.share_quit_signal(Arc::new(QuitSignal::new()));
    vm.enter_busy();
    vm.set_browser_host(Some(Box::new(service)));
    (vm, shared)
}

fn polled(step: &Step, expected: i16) -> (Woke, Instant) {
    let Step::Waiting(Wait::Poll { fds, deadline: Some(end) }) = step else { panic!("expected a timed browser wait: {step:?}") };
    let events = poll_now(fds).unwrap();
    assert_eq!(events, [expected]);
    (Woke::Polled(events), *end)
}

#[test]
fn calls_keep_their_own_reply_and_deadline_across_a_collection() {
    let (mut vm, shared) = browser();
    vm.set_gc_verify(true);
    let (a, b) = (TurnId(1), TurnId(2));
    let first = vm.run_turn(a, r#"(setq t-a (romacs-browser--call 1 "Page.getFrameTree" "{}" 5))"#).unwrap();
    let (early, deadline) = polled(&first, 0);
    let first = vm.resume_turn(a, early).unwrap();
    assert_eq!(polled(&first, 0).1, deadline);
    let second = vm.run_turn(b, r#"(setq t-b (romacs-browser--call 1 "Runtime.enable" "{}" 5))"#).unwrap();
    assert_eq!(shared.mirror().sizes(), (1, 2, 0));
    vm.collect_compacting();
    shared.mirror().apply(Push::Reply { request: 2, ok: true, result: "22".into() });
    assert_eq!(vm.resume_turn(b, polled(&second, libc::POLLIN).0).unwrap(), Step::Done);
    assert_eq!(polled(&first, 0).1, deadline);
    vm.collect_compacting();
    shared.mirror().apply(Push::Reply { request: 1, ok: true, result: "11".into() });
    assert_eq!(vm.resume_turn(a, polled(&first, libc::POLLIN).0).unwrap(), Step::Done);
    assert!(vm.eval_source(r#"(equal (list t-a t-b) '("11" "22"))"#).unwrap().is_t());
    assert_eq!(shared.mirror().sizes(), (1, 0, 0));
}

#[test]
fn load_rearms_after_state_change_and_returns_the_settled_state() {
    let (mut vm, shared) = browser();
    let id = TurnId(1);
    let first = vm.run_turn(id, "(setq t-page (romacs-browser--wait 1 5))").unwrap();
    let deadline = polled(&first, 0).1;
    shared.mirror().apply(Push::State { page: 1, state: PageState { loading: true, ..PageState::default() } });
    let next = vm.resume_turn(id, polled(&first, libc::POLLIN).0).unwrap();
    assert_eq!(polled(&next, 0).1, deadline, "fresh watch, original deadline");
    assert_eq!(shared.mirror().sizes(), (1, 0, 1));
    shared.mirror().apply(Push::State { page: 1, state: PageState { title: "Done".into(), ..PageState::default() } });
    shared.mirror().apply(Push::Event { page: 1, event: PageEvent::LoadFinished, status: 200, load: 1 });
    assert_eq!(vm.resume_turn(id, polled(&next, libc::POLLIN).0).unwrap(), Step::Done);
    assert!(vm.eval_source(r#"(equal (plist-get t-page :title) "Done")"#).unwrap().is_t());
    assert_eq!(shared.mirror().sizes(), (1, 0, 0));
}

#[test]
fn quitting_a_call_drops_its_late_reply_and_leaves_the_load_watching() {
    let (mut vm, shared) = browser();
    let (a, b) = (TurnId(1), TurnId(2));
    let first = vm.run_turn(a, r#"(setq t-quit (condition-case nil (romacs-browser--call 1 "Runtime.enable" "{}" 5) (quit t)))"#).unwrap();
    polled(&first, 0);
    let load = vm.run_turn(b, "(romacs-browser--wait 1 5)").unwrap();
    assert_eq!(shared.mirror().sizes(), (1, 1, 1));
    assert_eq!(vm.resume_turn(a, Woke::Quit).unwrap(), Step::Done);
    assert!(vm.eval_source("t-quit").unwrap().is_t());
    shared.mirror().apply(Push::Reply { request: 1, ok: true, result: "{}".into() });
    assert_eq!(shared.mirror().sizes(), (1, 0, 1));
    polled(&load, 0);
    shared.mirror().apply(Push::Closed { page: 1, itself: true });
    let error = vm.resume_turn(b, polled(&load, libc::POLLIN).0).unwrap_err();
    assert!(error.contains("No browser page 1"), "{error}");
    assert_eq!(shared.mirror().sizes(), (0, 0, 0));
}

#[test]
fn a_zero_timeout_never_parks_or_leaves_a_ticket() {
    let (mut vm, shared) = browser();
    for form in [r#"(romacs-browser--call 1 "Runtime.enable" "{}" 0)"#, "(romacs-browser--wait 1 0)"] {
        let error = vm.run_turn(TurnId(1), form).unwrap_err();
        assert!(error.contains("Timed out waiting for the browser"), "{error}");
        assert_eq!(shared.mirror().sizes(), (1, 0, 0));
    }
}

#[test]
fn refused_continuations_retire_the_browsers_registration() {
    let (mut vm, shared) = browser();
    for form in [r#"(romacs-browser--call 1 "Runtime.enable" "{}" 5)"#, "(romacs-browser--wait 1 5)"] {
        let deep = format!("(defun deep (n) (if (> n 0) (list (deep (1- n))) (let ((max-lisp-eval-depth 100)) {form})))");
        vm.eval_source(&deep).unwrap();
        let error = vm.run_turn(TurnId(1), "(deep 120)").unwrap_err();
        assert!(error.contains("max-lisp-eval-depth"), "{error}");
        assert_eq!(shared.mirror().sizes(), (1, 0, 0));
    }
}
