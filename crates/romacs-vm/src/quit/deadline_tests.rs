use super::*;
use std::time::Duration;

fn wait_due(signal: &QuitSignal) -> bool {
    (0..100).any(|_| { std::thread::sleep(Duration::from_millis(5)); signal.due() })
}

/// One test, as the deadline is one per process: the current call's
/// passed deadline is taken once; a call that ended first leaves none;
/// one that passed while not taken is retired at the call's end.
#[test]
fn a_deadline_reaches_only_its_own_call() {
    let signal = std::sync::Arc::new(QuitSignal::new());
    crate::host::call_deadline::arm(signal.clone(), 1, Duration::from_millis(10));
    assert!(wait_due(&signal), "the deadline passed");
    assert!(!signal.pressed(), "a deadline is no key press");
    let due = crate::host::call_deadline::suspend(&signal).unwrap();
    assert!(!signal.due(), "a parked deadline leaves the shared signal clear");
    crate::host::call_deadline::resume(signal.clone(), due);
    assert!(signal.take_deadline(), "taken by its call");
    assert!(crate::host::call_deadline::suspend(&signal).is_none(), "already delivered");
    assert!(!signal.due(), "taken once");
    crate::host::call_deadline::disarm(&signal);

    crate::host::call_deadline::arm(signal.clone(), 2, Duration::from_millis(30));
    crate::host::call_deadline::disarm(&signal);
    assert!(!wait_due(&signal), "an ended call's deadline never fires");

    crate::host::call_deadline::arm(signal.clone(), 3, Duration::from_millis(5));
    assert!(wait_due(&signal));
    crate::host::call_deadline::disarm(&signal);
    assert!(!signal.due(), "retired with its call");
    crate::host::call_deadline::arm(signal.clone(), 4, Duration::from_mins(1));
    assert!(!signal.take_deadline(), "a later call takes nothing of an earlier one's");
    crate::host::call_deadline::disarm(&signal);
}

#[test]
fn leaving_busy_keeps_a_passed_deadline_for_the_call() {
    let signal = QuitSignal::new();
    signal.set_deadline(true);
    signal.set_busy(false);
    assert!(signal.due(), "a wait inside the call keeps it");
    signal.set_busy(true);
    assert!(signal.due(), "and the call has it when it runs again");
}
