use super::*;

#[test]
fn parked_waits_beyond_the_clock_have_no_deadline() {
    let wait = WaitRecord::input(Vec::new(), Some(Duration::MAX));
    assert_eq!(wait.deadline, None);
    assert_eq!(deadline_after(Some(Duration::ZERO)), Some(past()));
}

#[test]
fn the_running_mark_starts_at_the_supplied_event_time() {
    let signal = QuitSignal::new();
    let sample = EventTime::from_observed_instant(crate::host::monotonic());
    let started = clock_at(sample);
    signal.since.store(started, Ordering::Relaxed);
    let marks = signal.busy_marks(sample);
    assert_eq!(marks.iter().map(|m| (m.owner, m.since)).collect::<Vec<_>>(), vec![(None, sample)]);
    let later = signal.busy_marks(sample.plus(Duration::from_secs(3)));
    assert_eq!(later.iter().map(|m| m.since).collect::<Vec<_>>(), vec![sample], "the same span later");
    signal.set_busy(false);
    assert!(signal.busy_marks(sample).is_empty());
}

#[test]
fn a_parked_command_keeps_the_mark_from_its_first_park_until_it_ends() {
    let signal = QuitSignal::new();
    signal.set_busy(false);
    let sample = EventTime::from_observed_instant(crate::host::monotonic());
    assert!(signal.busy_marks(sample).is_empty(), "idle, nothing parked");
    signal.set_waiting_owner(7, 31, "process");
    let first = signal.waiting_owners.lock().unwrap()[&7].since;
    let later = sample.plus(Duration::from_secs(2));
    let marks = signal.busy_marks(later);
    assert!(matches!(marks[..], [m] if m.owner == Some(31) && later.saturating_since(m.since) >= Duration::from_secs(1)), "parked: marked, {marks:?}");
    assert_eq!(signal.busy_owners(), vec![31]);
    signal.set_busy(true);
    signal.set_waiting_owner(7, 31, "process");
    signal.set_busy(false);
    assert_eq!(signal.waiting_owners.lock().unwrap()[&7].since, first, "run on and parked again: since its first park");
    assert_eq!(signal.busy_owners(), vec![31]);
    signal.end_waiting(7);
    assert_eq!((signal.busy_owners(), signal.busy_marks(later)), (vec![], vec![]), "ended: unmarked");
}

#[test]
fn a_press_goes_to_a_busy_evaluator_and_a_waiting_one_reads_it() {
    let signal = QuitSignal::new();
    assert!(signal.interrupt() && signal.interrupt());
    assert_eq!(signal.set_busy(false), 2, "presses not taken go to the wait");
    assert!(!signal.interrupt(), "a waiting evaluator reads the key itself");
    assert!(!signal.busy());
    signal.set_busy(true);
    assert!(signal.interrupt());
    assert_eq!(signal.take(), 1);
    assert_eq!(signal.take(), 0);
}

#[test]
fn a_busy_span_starts_when_the_evaluator_leaves_its_wait() {
    let signal = QuitSignal::new();
    signal.set_busy(false);
    let before = clock();
    signal.set_busy(true);
    let started = signal.since.load(Ordering::Relaxed);
    assert!((before..=clock()).contains(&started), "stamped as it became busy");
    signal.set_busy(true);
    assert_eq!(signal.since.load(Ordering::Relaxed), started, "already busy: the same span");
    assert!(signal.busy());
    signal.set_busy(false);
    assert!(!signal.busy(), "waiting: not busy at all");
    let resumed = clock();
    signal.set_busy(true);
    assert!(signal.since.load(Ordering::Relaxed) >= resumed, "the next span starts anew");
}

/// Racing presses against the evaluator leaving busy: each press is
/// either counted and returned by the transition, or refused (and so
/// queued as a key by the host), never lost or doubled.
#[test]
fn presses_racing_the_wait_are_never_lost() {
    let signal = std::sync::Arc::new(QuitSignal::new());
    let presser = {
        let signal = signal.clone();
        std::thread::spawn(move || (0..20_000).map(|_| u32::from(!signal.interrupt())).sum::<u32>())
    };
    let mut taken = 0;
    for i in 0..20_000 {
        taken += if i % 2 == 0 { signal.set_busy(false) } else { signal.set_busy(true); signal.take() };
    }
    taken += signal.set_busy(false);
    let refused = presser.join().unwrap();
    assert_eq!(taken + refused, 20_000);
}

#[test]
fn non_command_defers_first_quit_and_forces_second() {
    let signal = QuitSignal::new();
    signal.set_busy_state(BusyState::NonCommand { defer_first: true });
    assert_eq!(signal.busy_state(), BusyState::NonCommand { defer_first: true });
    assert!(!signal.interrupt(), "first C-g queues during non-command work");
    assert_eq!(signal.busy_state(), BusyState::NonCommand { defer_first: false });
    assert!(!signal.pressed() && !signal.forced());
    // Saving and restoring across a nested read preserves `defer_first: false`.
    let saved = signal.busy_state();
    assert_eq!(signal.pause_busy(), 0);
    assert_eq!(signal.busy_state(), BusyState::Idle);
    signal.set_busy_state(saved);
    assert_eq!(signal.busy_state(), BusyState::NonCommand { defer_first: false });
    assert!(signal.interrupt(), "second C-g while still running takes and force-quits");
    assert!(signal.pressed() && signal.forced());
    assert_eq!(signal.set_busy(false), 1);
    assert!(!signal.busy() && !signal.forced());

    signal.set_busy_state(BusyState::NonCommand { defer_first: true });
    assert!(!signal.interrupt(), "fresh non-command span defers first C-g again");
    assert!(signal.interrupt(), "second C-g force-quits");
}
