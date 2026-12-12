//! A browser request or load watch belongs to the turn that sent it. Its
//! descriptor wakes the same continuation whether the engine parks or has
//! to block in place. A call is sent once. A load watches afresh on each
//! wake, before checking the page, so it cannot miss a change.
use super::{Fault, Leaf, Value};
use crate::{BrowserTicket, Vm};
use crate::prim::{Next, Step};
use crate::quit::{Quit, WaitRecord};
use std::os::fd::AsRawFd;
use std::time::Duration;

type R<T> = std::result::Result<T, Fault>;

enum WaitingFor {
    Reply,
    Load(u64),
}

/// Native state only. The absolute deadline survives every wake.
pub(crate) struct BrowserWait {
    ticket: BrowserTicket,
    target: WaitingFor,
    deadline: Option<std::time::Instant>,
}

impl Vm {
    /// Browser waits register with a peer before the engine accepts
    /// the park. Other waits have no such outstanding registration.
    pub(crate) fn abandon_wait(&mut self) {
        if let Some(wait) = self.mutator_rest.browser_wait.take() { wait.retire(self); }
    }
}

impl BrowserWait {
    fn retire(&self, vm: &mut Vm) {
        let _ = vm.with_browser_host(|host| match self.target {
            WaitingFor::Reply => host.cancel(self.ticket.id),
            WaitingFor::Load(_) => host.unwatch(self.ticket.id),
        });
    }

    fn park(self, cx: &mut Leaf<'_>) -> Next {
        if let Err(fault) = cx.vm.stop_at_wait().and_then(|()| cx.vm.quit_fault()) {
            self.retire(cx.vm);
            return Err(fault);
        }
        if self.deadline.is_some_and(|end| end <= crate::host::monotonic()) {
            self.retire(cx.vm);
            return Err(Fault::Error("Timed out waiting for the browser".into()));
        }
        let active = cx.vm.quit_variables()[1] == Value::NIL && cx.vm.native_quit_reached();
        let quit = if active { Quit::Due } else { Quit::Never };
        let fds = vec![(self.ticket.ready.as_raw_fd(), libc::POLLIN)];
        let mut wait = WaitRecord::child(fds, None, quit, active).at("browser");
        wait.deadline = self.deadline;
        cx.vm.mutator_rest.browser_wait = Some(Box::new(self));
        Ok(Step::Park { wait: Box::new(wait), then: polled, saved: Vec::new() })
    }

    fn reply(self, cx: &mut Leaf<'_>) -> Next {
        let result = cx.vm.with_browser_host(|host| host.take_reply(self.ticket.id)).map_err(Fault::Error)?;
        let Some(answer) = result else { return self.park(cx) };
        let json = answer.map_err(Fault::Error)?;
        let multibyte = !json.is_ascii();
        Ok(Step::Done(cx.make_string(json.into_bytes(), multibyte)))
    }
}

impl Leaf<'_> {
    fn browser_deadline(&self, timeout: Value) -> R<Option<std::time::Instant>> {
        if timeout == Value::NIL { return Ok(None) }
        #[expect(clippy::cast_precision_loss, reason = "seconds of a timeout")]
        let seconds = timeout.integer_value().map(|n| n as f64).map_or_else(|| self.float_value(timeout), Ok)?;
        let duration = Duration::try_from_secs_f64(seconds.max(0.0)).map_err(|_| Fault::Wrong("numberp", timeout))?;
        Ok(crate::quit::deadline_after(Some(duration)))
    }

    pub(crate) fn browser_call(&mut self, id: Value, method: Value, params: Value, timeout: Value) -> Next {
        let page = super::browser::page_id(id)?;
        let (method, params) = (self.string_text(method)?, self.string_text(params)?);
        let deadline = self.browser_deadline(timeout)?;
        let ticket = self.vm.with_browser_host(|host| host.call(page, &method, &params)).flatten().map_err(Fault::Error)?;
        BrowserWait { ticket, target: WaitingFor::Reply, deadline }.reply(self)
    }

    pub(crate) fn browser_wait(&mut self, id: Value, timeout: Value) -> Next {
        self.browser_load(super::browser::page_id(id)?, self.browser_deadline(timeout)?)
    }

    fn browser_load(&mut self, page: u64, deadline: Option<std::time::Instant>) -> Next {
        let ticket = self.vm.with_browser_host(|host| {
            let ticket = host.watch(page)?;
            let settled = host.settled(page);
            if matches!(settled, Ok(false)) { return Ok(Some(ticket)) }
            host.unwatch(ticket.id);
            settled.map(|_| None)
        }).flatten().map_err(Fault::Error)?;
        if let Some(ticket) = ticket {
            return BrowserWait { ticket, target: WaitingFor::Load(page), deadline }.park(self);
        }
        let state = self.vm.with_browser_host(|host| host.page_state(page)).flatten().map_err(Fault::Error)?;
        Ok(Step::Done(self.browser_state_plist(&state)))
    }
}

fn polled(cx: &mut Leaf<'_>, woke: Value, _: &[Value]) -> Next {
    let wait = cx.vm.mutator_rest.browser_wait.take().ok_or_else(|| Fault::Error("Lost browser ticket".into()))?;
    let result = crate::park::woke_events(cx, woke)
        .map_err(|errno| cx.file_errno("Waiting for the browser", &std::io::Error::from_raw_os_error(errno)))
        .and_then(|_| cx.vm.stop_at_wait())
        .and_then(|()| cx.vm.quit_fault());
    if let Err(fault) = result {
        wait.retire(cx.vm);
        return Err(fault);
    }
    match wait.target {
        WaitingFor::Reply => wait.reply(cx),
        WaitingFor::Load(page) => {
            wait.retire(cx.vm);
            cx.browser_load(page, wait.deadline)
        }
    }
}
