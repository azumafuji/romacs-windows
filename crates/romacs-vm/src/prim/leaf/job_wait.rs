//! A turn's wait on a worker job (`crate::worker_jobs`): it parks on the
//! job's ticket (`Step::Park`), so other turns run meanwhile; where the
//! engine may not park, the same wait is made in place. Only the turn
//! that started a job takes its answer: the continuation keeps its id.
//! Each kind says where its tickets are kept and how its answer reads.
use super::{Fault, Leaf, Value};
use crate::prim::{Next, Step};
use crate::quit::{Quit, WaitRecord};
use crate::worker_jobs::{Ticket, JobTickets};

/// A job's answer, its tickets kept in the VM, its value made on its turn.
pub(crate) trait Parked: Sized + Send + 'static {
    /// The wait's site, and what a failed wait says.
    const SITE: &'static str;
    const WAITING: &'static str;
    fn waits(vm: &mut crate::Vm) -> &mut JobTickets<Self>;
    fn finish(self, cx: &mut Leaf<'_>) -> Next;
}

impl Leaf<'_> {
    /// Park on TICKET until its answer is in.
    pub(crate) fn job_park<T: Parked>(&mut self, ticket: Ticket<T>) -> Next {
        let id = T::waits(self.vm).keep(ticket);
        self.job_round::<T>(id)
    }

    /// A round of the wait for job ID: a quit taken gives it up, an answer
    /// in ends it, else a park on its ticket.
    fn job_round<T: Parked>(&mut self, id: u64) -> Next {
        let active = match self.job_look() {
            Ok(active) => active,
            Err(fault) => {
                T::waits(self.vm).give_up(id);
                return Err(fault);
            }
        };
        if let Some(answer) = T::waits(self.vm).answer(id) {
            return answer.finish(self);
        }
        let lost = || Fault::Error(format!("{}: lost its ticket", T::WAITING));
        let fd = T::waits(self.vm).fd(id).ok_or_else(lost)?;
        let quit = if active { Quit::Due } else { Quit::Never };
        let id_value = i64::try_from(id).ok().and_then(|id| Value::integer(id).ok()).ok_or_else(lost)?;
        let saved = self.step_vec(&[id_value]);
        let wait = WaitRecord::child(vec![(fd, libc::POLLIN)], None, quit, active).at(T::SITE);
        Ok(Step::Park { wait: Box::new(wait), then: job_polled::<T>, saved })
    }

    /// The wait's look at its quit before it parks, as call-process's
    /// (`native_poll_child`): a stopping session, a C-g, a forced quit or
    /// a debug event, the call's budget spent. Ok(whether a press ends the
    /// wait): wherever a quit can be taken, `inhibit-quit` or not, since a
    /// press it holds is taken into `quit-flag` at the next look and wakes
    /// no further wait, while a forced quit or debug event still must.
    fn job_look(&mut self) -> Result<bool, Fault> {
        let vm = &mut *self.vm;
        let outer = std::mem::replace(&mut vm.mutator.native_quit, true);
        let (quit, _) = vm.native_poll_child();
        let active = vm.native_quit_reached();
        vm.mutator.native_quit = outer;
        quit.map_or(Ok(active), Err)
    }
}

/// Job ID's park woke: its answer is in, a press woke it, or the wait
/// failed.
fn job_polled<T: Parked>(cx: &mut Leaf<'_>, woke: Value, saved: &[Value]) -> Next {
    let lost = || Fault::Error(format!("{}: lost its ticket", T::WAITING));
    let id = saved[0].integer_value().and_then(|n| u64::try_from(n).ok()).ok_or_else(lost)?;
    if let Err(errno) = crate::park::woke_events(cx, woke) {
        T::waits(cx.vm).give_up(id);
        return Err(cx.file_errno(T::WAITING, &std::io::Error::from_raw_os_error(errno)));
    }
    cx.job_round::<T>(id)
}
