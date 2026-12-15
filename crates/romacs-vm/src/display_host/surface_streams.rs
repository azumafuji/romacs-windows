//! External surface streams' ends as Lisp reads them: a stream whose
//! import thread ended on its own (the peer hung up, or the stream broke)
//! comes as the special event `(romacs-surface-stream-ended STREAM-ID
//! REASON)`, REASON `closed` or `error`, which `special-event-map` runs at
//! once (`romacs--surface-stream-ended`, lisp/vm/surface-events.el). A stream
//! Lisp detached is not heard, though its end was queued before the detach.
use crate::{Result, Value, Vm};
use romacs_display_protocol::SurfaceStreamEnd;

impl Vm {
    /// Stream STREAM's END as the special event Lisp reads.
    pub(crate) fn surface_stream_ended_value(&mut self, stream: u64, end: SurfaceStreamEnd) -> Result<Value> {
        let head = self.intern("romacs-surface-stream-ended");
        let id = Value::integer(i64::try_from(stream).map_err(|error| error.to_string())?)?;
        let reason = self.intern(end.name());
        Ok(self.list_value(&[head, id, reason]))
    }

    /// Whether Lisp detached STREAM: an end it hears of now, queued
    /// before the detach, is not its to hear.
    pub(crate) fn surface_stream_detached(&mut self, stream: u64) -> bool {
        self.ui.with_display(|display| display.open && !display.host.surface_stream_attached(stream)).unwrap_or(false)
    }

    /// Run stream STREAM's END as the special event it is, between
    /// commands, as [`Vm::run_key_edge`] does a key's.
    ///
    /// # Errors
    /// What the binding signalled, or a quit.
    pub fn run_surface_stream_ended(&mut self, stream: u64, end: SurfaceStreamEnd) -> Result<()> {
        if self.surface_stream_detached(stream) {
            return Ok(());
        }
        let value = self.surface_stream_ended_value(stream, end)?;
        self.dispatch_display_event(value)
    }
}
