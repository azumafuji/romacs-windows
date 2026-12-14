use super::*;

#[test]
fn a_failed_startup_s_end_is_sent_before_its_screen_waits() {
    let (sent, ends) = std::sync::mpsc::channel();
    let end = Ended { held: true, end: exit::Exit::new("evaluator-error", "x", 1) };
    let found = send_end_then(&sent, end, || ends.try_recv().ok());
    let found = found.expect("the end was there when the wait began");
    assert!(found.held);
    assert_eq!(found.end, exit::Exit::new("evaluator-error", "x", 1));
}

#[test]
fn non_idle_service_runs_ordinary_timers_and_process_output_without_idling() {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(non_idle_service_body)
        .unwrap()
        .join()
        .unwrap();
}

fn non_idle_service_body() {
    let (mut vm, loadup) = test_world::chain(test_world::Boot {
        echo_area: true,
        ..test_world::Boot::GNU_ONLY
    });
    test_home::private_home(&mut vm, "non-idle-service");
    startup::resume_loadup(&mut vm, startup::Launch::GnuOnly, loadup).unwrap();
    vm.set_host_parking(true);
    let printed = |vm: &mut Vm, source: &str| vm.eval_source(source).unwrap().display().unwrap();
    printed(
        &mut vm,
        "(setq timer-list nil timer-idle-list nil probe nil proc-out nil
                   unread-command-events (list ?a))
             (run-with-timer 0 nil (lambda () (push 'ordinary probe)))
             (run-with-idle-timer 0 nil (lambda () (push 'idle probe)))
             (make-process :name \"non-idle-echo\"
                           :command '(\"sh\" \"-c\" \"printf hi\")
                           :filter (lambda (_ s) (push s proc-out)))",
    );
    let mut waits = romacs_vm_gui::turn_waits::TurnWaits::default();
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    let mut ran_any = false;
    while printed(&mut vm, "proc-out") == "nil" && Instant::now() < deadline {
        if service_non_idle(&mut vm, &mut waits).unwrap() {
            ran_any = true;
        } else {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(ran_any, "ordinary timer and/or process output should run");
    assert_eq!(printed(&mut vm, "probe"), "(ordinary)", "only non-idle timer ran");
    assert_eq!(printed(&mut vm, "proc-out"), "(\"hi\")", "ready process output ran");
    assert_eq!(printed(&mut vm, "(current-idle-time)"), "nil", "must not enter idle mode");
    assert!(vm.unread_pending(), "unread events remain queued");

    // Once unread drains and the normal idle path runs, the idle timer fires.
    vm.clear_unread_events();
    let _ = timers::idle(&mut vm, false).unwrap();
    assert!(timers::timer_turns(&mut vm, &mut waits).unwrap());
    assert_eq!(printed(&mut vm, "probe"), "(idle ordinary)");
}
