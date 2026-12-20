//! One wake shared by all turns awaiting isolate traffic. An idle pump
//! can read their answers first, or Lisp can cancel a queued future with
//! no traffic at all. Signal the current waiters once and retire the
//! descriptor. No reader drains another's wake. The last wait to resume
//! drops it, and later waits start with a fresh, unsignalled descriptor.
use super::peer::Report;
use super::{Exit, HashMap, Isolates, Result, Worker};
use crate::subprocess::endpoint::{Endpoint, Held, READABLE, WaitSource};

/// Read what worker ID's socket holds: its subprocess reports into its
/// children, and a zygote's fork reports into FORKED and REAPED. Whether
/// anything was read.
fn drain_worker(id: u64, worker: &mut Worker, forked: &mut Vec<(u64, i32, Option<Endpoint>)>, reaped: &mut Vec<(u64, i32, i32)>) -> std::io::Result<bool> {
    let children = &mut worker.children;
    let read = worker.peer.drain(|report| match report {
        Report::Child(pid, pidfd) => { children.insert(pid, pidfd); }
        Report::Retire(pid) => { children.remove(&pid); }
        Report::Forked { id: child, pid, pidfd } => forked.push((child, pid, pidfd)),
        Report::Reaped { pid, status } => reaped.push((id, pid, status)),
    })?;
    Ok(read > 0)
}

/// Whether forked WORKER, of zygote ZYGOTE, is gone without a pidfd to
/// say so: never forked and its zygote dead (or forgotten), or forked
/// with no pidfd and its socket closed.
fn unforkable(workers: &HashMap<u64, Worker>, zygote: u64, worker: &Worker) -> bool {
    if worker.pid == 0 {
        workers.get(&zygote).is_none_or(|z| z.status.is_some())
    } else {
        worker.pidfd.is_none() && worker.peer.closed
    }
}

impl Isolates {
    /// Only the main VM parks. A worker polls its wake pipe in place.
    pub(crate) fn parked_wait(&mut self, timeout: Option<std::time::Duration>) -> Result<crate::quit::WaitRecord> {
        let wait = crate::quit::WaitRecord::input(self.fds(None), timeout).at("isolate");
        self.awaiting.listen(wait)
    }

    pub(crate) fn wake_waits(&mut self) {
        self.awaiting.signal();
    }

    /// The descriptors a wait on the isolates needs: every peer's socket
    /// and every live worker's pidfd, readable when something happened.
    pub(super) fn fds(&self, worker_wake: Option<WaitSource>) -> Vec<(WaitSource, i16)> {
        let mut fds = Vec::new();
        if let Some(parent) = &self.parent && !parent.closed {
            fds.push((parent.socket.source(), READABLE));
        }
        if let Some(wake) = worker_wake {
            fds.push((wake, READABLE));
        }
        fds.extend(self.forked.values().map(|pidfd| (pidfd.source(), READABLE)));
        for worker in self.workers.values() {
            if !worker.peer.closed { fds.push((worker.peer.socket.source(), READABLE)); }
            if worker.status.is_none() && let Some(pidfd) = &worker.pidfd { fds.push((pidfd.source(), READABLE)); }
        }
        fds
    }

    /// Drain all ready peers before publishing deaths, including any
    /// reports a dying zygote sent about its workers.
    pub(super) fn read_ready(&mut self, ready: &[WaitSource]) -> Result<bool> {
        let mut news = false;
        if let Some(parent) = &mut self.parent && ready.contains(&parent.socket.source()) {
            let before = parent.inbox.len();
            let _ = parent.drain(|_| {}).map_err(|e| e.to_string())?;
            news |= parent.inbox.len() != before || parent.closed;
        }
        news |= self.reap_forked(ready);
        let (mut forked, mut reaped, mut exited) = (Vec::new(), Vec::new(), Vec::new());
        for (&id, worker) in &mut self.workers {
            let gone = worker.status.is_none() && worker.pidfd.as_ref().is_some_and(|fd| ready.contains(&fd.source()));
            if gone || ready.contains(&worker.peer.socket.source()) {
                let before = worker.peer.inbox.len();
                let read = drain_worker(id, worker, &mut forked, &mut reaped).map_err(|e| e.to_string())?;
                news |= (read && !worker.peer.closed) || worker.peer.inbox.len() != before;
            }
            if gone { exited.push(id); }
        }
        self.apply_fork_reports(forked, reaped);
        for id in exited {
            news = true;
            let worker = self.workers.get_mut(&id).expect("listed");
            if let Some(exit) = worker.exited() { worker.die(exit); }
        }
        news |= self.settle_unforked();
        Ok(news)
    }

    /// In a zygote: reap each child whose pidfd is in READY and report its
    /// status to the spawner, which cannot reap a process it did not fork.
    /// Whether any was reaped.
    #[cfg_attr(windows, expect(clippy::unused_self, reason = "Unix reaps forked children from self.forked"))]
    fn reap_forked(&mut self, ready: &[WaitSource]) -> bool {
        #[cfg(unix)]
        {
            let exited: Vec<i32> = self.forked.iter().filter(|(_, fd)| ready.contains(&fd.source())).map(|(&pid, _)| pid).collect();
            let mut reaped = false;
            for pid in exited {
                let Some(status) = crate::subprocess::wait_status(pid, rustix::process::WaitOptions::empty()) else { continue };
                self.forked.remove(&pid);
                reaped = true;
                if let Some(parent) = &self.parent {
                    let _ = parent.report_exit(pid, status);
                }
            }
            reaped
        }
        #[cfg(windows)]
        {
            let _ = ready;
            false
        }
    }

    /// Apply the zygotes' reports read: a forked worker learns its pid and
    /// pidfd; a reaped one its status, should its death not be settled yet.
    fn apply_fork_reports(&mut self, forked: Vec<(u64, i32, Option<Endpoint>)>, reaped: Vec<(u64, i32, i32)>) {
        let workers = &mut self.workers;
        for (id, pid, pidfd) in forked {
            if let Some(worker) = workers.get_mut(&id) && worker.pid == 0 {
                (worker.pid, worker.pidfd) = (pid, pidfd);
                if let Some(signal) = worker.held.take() { let _ = worker.signal(signal); }
            }
        }
        for (zygote, pid, status) in reaped {
            if let Some(worker) = workers.values_mut().find(|w| w.zygote == Some(zygote) && w.pid == pid) {
                worker.reported = Some(status);
            }
        }
    }

    /// A worker never forked dies (status unknown) once its zygote has,
    /// whose socket, read before its death was settled, held no `forked`
    /// report for it: the zygote released no such child, so it ran
    /// nothing. Whether any died.
    fn settle_unforked(&mut self) -> bool {
        let workers = &mut self.workers;
        let orphans: Vec<u64> = workers.iter()
            .filter(|(_, w)| w.status.is_none() && w.zygote.is_some_and(|z| unforkable(workers, z, w)))
            .map(|(&id, _)| id).collect();
        for id in &orphans { workers.get_mut(id).expect("listed").die(Exit::Unknown); }
        !orphans.is_empty()
    }

    /// The worker's exit once it has exited, reaping it. A death seen here
    /// is published as the wait's is: one Died frame, whichever path sees
    /// it first, so a waiter after the reap still learns of it. A forked
    /// worker's is seen at its pidfd, or at its zygote's end.
    pub(crate) fn reap(&mut self, id: u64) -> Result<Option<Exit>> {
        let worker = self.workers.get(&id).ok_or_else(|| format!("no isolate {id}"))?;
        let exit = match (worker.status, worker.zygote) {
            (Some(_), _) => None,
            (None, None) => worker.exited(),
            (None, Some(zygote)) => match &worker.pidfd {
                Some(pidfd) => {
                    let ready = crate::subprocess::poll_now(&[(pidfd.source(), READABLE)]).map_err(|e| e.to_string())?;
                    if ready.first().is_some_and(|r| *r != 0) { worker.exited() } else { None }
                }
                None => unforkable(&self.workers, zygote, worker).then_some(Exit::Unknown),
            },
        };
        if let Some(exit) = exit {
            // Its last frames and reports first, as the wait reads them.
            self.drain_reports(id)?.die(exit);
        }
        Ok(self.workers[&id].status)
    }

    /// Claim every child the worker reported, including its final packets.
    pub(super) fn take_children(&mut self, id: u64) -> Result<HashMap<i32, Option<Endpoint>>> {
        let children = std::mem::take(&mut self.drain_reports(id)?.children);
        self.settle_unforked();
        Ok(children)
    }

    /// The last reports may be waiting even if the worker has died.
    fn drain_reports(&mut self, id: u64) -> Result<&mut Worker> {
        let worker = self.workers.get_mut(&id).ok_or_else(|| format!("no isolate {id}"))?;
        let (mut forked, mut reaped) = (Vec::new(), Vec::new());
        let _ = drain_worker(id, worker, &mut forked, &mut reaped);
        self.apply_fork_reports(forked, reaped);
        Ok(self.workers.get_mut(&id).expect("draining reports never removes a worker"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn changing_the_pool_wakes_only_the_waits_that_saw_the_old_descriptors() {
        let mut pool = Isolates::default();
        let wake = |wait: &crate::quit::WaitRecord| wait.wake.as_ref().unwrap().as_raw_fd();
        let ready = |fd| crate::subprocess::poll_now(&[(fd, libc::POLLIN)]).unwrap()[0] != 0;
        let first = pool.parked_wait(None).unwrap();
        let second = pool.parked_wait(None).unwrap();
        assert_eq!(wake(&first), wake(&second));
        assert!(!ready(wake(&first)));
        let (ours, _theirs) = crate::host::socketpair().unwrap();
        let fd = ours.as_raw_fd();
        let id = pool.add_worker(ours, 0, Some(7));
        drop(first);
        assert!(ready(wake(&second)));
        let later = pool.parked_wait(None).unwrap();
        assert!(later.fds.contains(&(fd, libc::POLLIN)));
        assert!(!ready(wake(&later)));
        assert!(pool.close(id));
        assert!(ready(wake(&later)));
        assert!(pool.fds(None).is_empty());
    }
}
