//! One sample of running and parked commands for the display. Each
//! buffer keeps its own start across repeated parks and changes of focus.
use super::{BUSY, QuitSignal, Waiting, clock, epoch};
use romacs_display_protocol::{busy_logo::BusyMark, frame_time::EventTime};
use std::sync::atomic::Ordering;
use std::time::Duration;

impl QuitSignal {
    /// An interrupt with no native window, as in batch.
    pub fn interrupt(&self) -> bool {
        self.interrupt_from(None)
    }

    /// The compositor can change focus before Lisp reads the focus event.
    /// Keep a first press from another frame in its key queue and apply
    /// the usual second-press escape for stuck background work.
    pub fn interrupt_from(&self, frame: Option<u64>) -> bool {
        super::wake::wake_if_taken(self, self.try_interrupt(frame) == super::Interrupt::Taken)
    }

    pub(super) fn other_root(&self, frame: Option<u64>) -> bool {
        let root = self.command_root.load(Ordering::Acquire);
        root != 0 && frame.is_some_and(|id| id != root)
    }

    pub(crate) fn command_owner(&self, owner: Option<u64>, root: u64) {
        self.command_root.store(root, Ordering::Release);
        self.owner.store(owner.unwrap_or_default(), Ordering::Release);
    }

    pub(crate) fn set_waiting_owner(&self, turn: u64, owner: u64, site: &str) {
        if let Ok(mut owners) = self.waiting_owners.lock() {
            let computing = matches!(site, "yield" | "isolate");
            let mark = owners.entry(turn).or_insert_with(|| {
                let since = if self.busy() { self.since.load(Ordering::Relaxed) } else { clock() };
                Waiting { owner, since, computing }
            });
            mark.owner = owner;
            mark.computing = computing;
        }
    }

    /// The turn has its registers back. Preserve the start of its first
    /// span, even when it runs long enough to show before its next wait.
    pub(crate) fn resume_owner(&self, turn: u64, root: u64) {
        if let Ok(mut owners) = self.waiting_owners.lock()
            && let Some(mark) = owners.get_mut(&turn)
        {
            mark.computing = true;
            self.command_owner(Some(mark.owner), root);
        }
    }

    /// Command TURN has ended: it waits no more.
    pub(crate) fn end_waiting(&self, turn: u64) {
        if let Ok(mut owners) = self.waiting_owners.lock() { owners.remove(&turn); }
    }

    /// The commands that have parked at a wait and not ended.
    pub(super) fn parked(&self) -> Vec<Waiting> {
        self.waiting_owners.lock().map(|waiting| waiting.values().copied().collect()).unwrap_or_default()
    }

    /// Buffers with a command that has parked at a wait and not ended, as
    /// stable opaque IDs.
    pub fn busy_owners(&self) -> Vec<u64> {
        let mut owners: Vec<u64> = self.parked().into_iter().map(|waiting| waiting.owner).collect();
        // Several turns wait in one buffer: a key's and the command it waits for.
        owners.sort_unstable();
        owners.dedup();
        owners
    }

    /// One mark per buffer, oldest turn first within a buffer. A queued
    /// keystroke must not reset the clock of the command it is waiting on.
    pub fn busy_marks(&self, now: EventTime) -> Vec<BusyMark> {
        // Observe idle before reading parked turns. The evaluator publishes
        // its waiter before going idle, then looks at the completion watch.
        let running = self.word.load(Ordering::SeqCst) & BUSY != 0;
        let start = epoch(now);
        let mut marks: Vec<_> = self.parked().into_iter().map(|waiting| BusyMark {
            owner: Some(waiting.owner),
            since: start.plus(Duration::from_nanos(waiting.since)),
            computing: waiting.computing,
        }).collect();
        if running {
            let owner = self.owner.load(Ordering::Acquire);
            if owner != 0 || marks.is_empty() {
                marks.push(BusyMark {
                    owner: (owner != 0).then_some(owner),
                    since: start.plus(Duration::from_nanos(self.since.load(Ordering::Relaxed))),
                    computing: true,
                });
            }
        }
        marks.sort_by_key(|mark| (mark.owner, mark.since));
        marks.dedup_by_key(|mark| mark.owner);
        marks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_frame_queues_one_quit_and_can_still_escape_a_stuck_command() {
        let signal = QuitSignal::new();
        signal.command_owner(Some(42), 7);
        assert!(!signal.interrupt_from(Some(9)));
        assert!(!signal.pressed());
        assert!(signal.interrupt_from(Some(9)));
        assert!(signal.forced());
        assert_eq!(signal.set_busy(false), 1);
        signal.set_busy(true);
        assert!(signal.interrupt_from(Some(7)));
        assert!(!signal.forced());
        assert_eq!(signal.set_busy(false), 1);
    }

    #[test]
    fn a_quit_in_the_owning_frame_still_obeys_inhibit_quit_after_a_peer_press() {
        let signal = QuitSignal::new();
        signal.command_owner(Some(42), 7);
        assert!(!signal.interrupt_from(Some(9)));
        assert!(signal.interrupt_from(Some(7)));
        assert!(!signal.forced());
        assert_eq!(signal.set_busy(false), 1);
    }

    #[test]
    fn the_active_command_and_each_wait_have_independent_clocks() {
        let signal = QuitSignal::new();
        let now = EventTime::from_observed_instant(crate::host::monotonic());
        let first = super::super::clock_at(now);
        signal.since.store(first, Ordering::Relaxed);
        signal.set_waiting_owner(1, 31, "yield");
        signal.since.store(first + 400_000_000, Ordering::Relaxed);
        signal.set_waiting_owner(2, 31, "claim");
        signal.command_owner(Some(47), 1);
        let marks = signal.busy_marks(now.plus(Duration::from_secs(1)));
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0], BusyMark { owner: Some(31), since: now, computing: true });
        assert_eq!(marks[1].owner, Some(47));
        assert_eq!(marks[1].since, now.plus(Duration::from_millis(400)));
        signal.set_waiting_owner(1, 31, "browser");
        signal.set_busy(false);
        assert_eq!(signal.busy_marks(now), [BusyMark { owner: Some(31), since: now, computing: false }]);
        signal.resume_owner(1, 1);
        assert_eq!(signal.busy_marks(now), [marks[0]]);
        signal.end_waiting(1);
        assert_eq!(signal.busy_marks(now)[0].since, marks[1].since);
    }
}
