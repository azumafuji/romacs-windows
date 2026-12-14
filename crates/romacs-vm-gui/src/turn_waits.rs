//! Command turns parked at their waits (`Vm::run_command_turn`): the host
//! keeps what each waits on, waits on them with its own input, and resumes
//! whichever is ready, in any order.
use std::collections::BTreeMap;
use std::time::Instant;

use romacs_core::{BufferId, TurnId, Wait, Woke};

/// What a wait whose poll failed answers for each of its sources, so the
/// turn wakes and asks their owners again: poll(2)'s `POLLERR`; on Windows,
/// the endpoints' broken bit (romacs-vm's, which no Windows call is given).
#[cfg(unix)]
const POLL_FAILED: i16 = libc::POLLERR;
#[cfg(windows)]
const POLL_FAILED: i16 = romacs_vm::WAIT_BROKEN;

#[derive(Default)]
pub struct TurnWaits {
    next: u64,
    waits: BTreeMap<TurnId, Wait>,
    /// The waiting turns that are not commands (timers): resumed as Lisp
    /// turns, with no command's end.
    lisp: std::collections::BTreeSet<TurnId>,
}

impl TurnWaits {
    /// A fresh id for the next command's turn.
    pub fn next_id(&mut self) -> TurnId {
        self.next += 1;
        TurnId(self.next)
    }

    /// Turn ID parked at WAIT.
    pub fn park(&mut self, id: TurnId, wait: Wait) {
        self.waits.insert(id, wait);
    }

    /// Turn ID, not a command, parked at WAIT.
    pub fn park_lisp(&mut self, id: TurnId, wait: Wait) {
        self.lisp.insert(id);
        self.park(id, wait);
    }

    /// Whether ID, taken out ready, is a Lisp turn rather than a command.
    pub fn take_lisp(&mut self, id: TurnId) -> bool {
        self.lisp.remove(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.waits.is_empty()
    }

    /// Every waiting turn's descriptors, for the host's own wait.
    pub fn fds(&self) -> Vec<(romacs_core::turn::WaitSource, i16)> {
        self.waits.values().flat_map(|wait| match wait {
            Wait::Poll { fds, .. } => fds.clone(),
            Wait::Buffer(_) => Vec::new(),
        }).collect()
    }

    /// The earliest deadline among the waits.
    pub fn deadline(&self) -> Option<Instant> {
        self.waits.values().filter_map(|wait| match wait {
            Wait::Poll { deadline, .. } => *deadline,
            Wait::Buffer(_) => None,
        }).min()
    }

    /// The turns ready at NOW, taken out with what woke each: QUITS (C-g
    /// in their buffers) first, then those HANDED the buffer they wait for,
    /// in that order, then each whose descriptors have events or whose
    /// deadline has passed. A handed turn waiting on no such claim is a
    /// stale handoff, and ignored.
    pub fn take_ready(&mut self, now: Instant, quits: &[TurnId], handed: &[(TurnId, BufferId)]) -> Vec<(TurnId, Woke)> {
        let claimed = handed.iter().filter(|(id, buffer)| self.waits.get(id) == Some(&Wait::Buffer(*buffer)))
            .map(|&(id, buffer)| (id, Woke::Claimed(buffer)));
        let quit = self.waits.keys().filter(|id| quits.contains(id)).map(|&id| (id, Woke::Quit));
        let mut ready: Vec<(TurnId, Woke)> = quit.collect();
        ready.extend(claimed.filter(|(id, _)| !quits.contains(id)));
        ready.extend(self.waits.iter().filter_map(|(&id, wait)| {
            if quits.contains(&id) { return None; }
            let Wait::Poll { fds, deadline } = wait else { return None };
            let events = if fds.is_empty() { Vec::new() } else {
                romacs_vm::poll_now(fds).unwrap_or_else(|_| vec![POLL_FAILED; fds.len()])
            };
            (events.iter().any(|&event| event != 0) || deadline.is_some_and(|deadline| deadline <= now))
                .then(|| (id, Woke::Polled(if events.is_empty() { vec![0; fds.len()] } else { events })))
        }));
        for (id, _) in &ready { self.waits.remove(id); }
        ready
    }

    /// Every waiting turn, taken out to be quit: the session ends.
    pub fn take_all(&mut self) -> Vec<TurnId> {
        std::mem::take(&mut self.waits).into_keys().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_claim_wakes_only_the_turn_waiting_for_that_buffer_in_handed_order() {
        let mut waits = TurnWaits::default();
        let now = Instant::now();
        let (a, b, c) = (waits.next_id(), waits.next_id(), waits.next_id());
        let (x, y) = (BufferId(7), BufferId(8));
        waits.park(a, Wait::Poll { fds: Vec::new(), deadline: None });
        waits.park(b, Wait::Buffer(x));
        waits.park(c, Wait::Buffer(x));
        let handed = [(c, x), (b, y), (a, x)];
        assert_eq!(waits.take_ready(now, &[], &handed), vec![(c, Woke::Claimed(x))],
            "a stale handoff and a poll's turn stay");
        assert_eq!(waits.take_ready(now, &[b], &[]), vec![(b, Woke::Quit)]);
        assert_eq!(waits.take_all(), vec![a]);
    }

    #[test]
    fn a_turn_is_ready_at_its_deadline_or_quit_and_taken_once() {
        let mut waits = TurnWaits::default();
        let now = Instant::now();
        let (a, b, c) = (waits.next_id(), waits.next_id(), waits.next_id());
        waits.park(a, Wait::Poll { fds: Vec::new(), deadline: Some(now) });
        waits.park(b, Wait::Poll { fds: Vec::new(), deadline: Some(now + Duration::from_secs(60)) });
        waits.park(c, Wait::Poll { fds: Vec::new(), deadline: None });
        assert_eq!(waits.deadline(), Some(now));
        assert_eq!(waits.take_ready(now, &[c], &[]), vec![(c, Woke::Quit), (a, Woke::Polled(Vec::new()))]);
        assert!(waits.take_ready(now, &[c], &[]).is_empty(), "each is taken once");
        assert_eq!(waits.take_all(), vec![b]);
        assert!(waits.is_empty());
    }
}
