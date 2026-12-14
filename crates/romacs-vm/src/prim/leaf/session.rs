//! End an embedded session after `kill-emacs-hook` has run.
use super::{Fault, Leaf};

impl Leaf<'_> {
    /// An embedded VM without an exit callback cannot end its host process.
    pub(crate) fn has_session_host(&self) -> bool {
        self.vm.ui.read(|ui| ui.session_host.is_some()).unwrap_or(false)
    }

    /// Discard live images and parked commands' children before the host exits.
    pub(crate) fn end_session(&mut self, code: i32) -> Result<std::convert::Infallible, Fault> {
        self.vm.live_image_forget();
        self.vm.subprocesses.end_waits();
        self.vm.ui.with(|ui| ui.session_host.as_mut().map(|host| host(code)))
            .flatten().ok_or_else(|| Fault::Error("no session host".into()))
    }
}
