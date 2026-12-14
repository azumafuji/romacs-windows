//! The pointer over surfaces as Lisp reads it: a buffer whose
//! `romacs-surface-pointer-function` is non-nil, shown in the selected
//! window, gets the pointer over surfaces as the special event
//! `(romacs-surface-pointer ID KIND U V DATA MODIFIERS)`, which the global
//! binding in `special-event-map` hands to that function
//! (lisp/vm/surface-events.el). The buffer may capture the pointer for a
//! surface (`romacs-surface-capture-pointer`); the capture goes as soon as
//! the selected window shows another buffer, and the display lets it go
//! on its own on C-g, focus loss and the like. Each capture asked for is a
//! generation of its own, which the display's events of it carry: its
//! owner hears its `capture` and `reset` events, and its end forgets no
//! later capture.
use super::Display;
use crate::{Result, Value, Vm};
use romacs_display_protocol::surface_pointer::{PointerCaptureState, PointerResetReason, SurfacePointerEvent, SurfacePointerKind};

/// The variable that asks for the pointer over surfaces, buffer-local.
const SURFACE_POINTER_FUNCTION: &str = "romacs-surface-pointer-function";
/// Non-nil once any buffer asked: its watcher sets it (lisp/vm/surface-events.el).
const SURFACE_POINTERS_ASKED: &str = "romacs--surface-pointers-asked";
/// `(SURFACE-ID . BUFFER)` while BUFFER holds a capture asked for.
const SURFACE_CAPTURE: &str = "romacs--surface-capture";
/// `(SURFACE-ID . BUFFER)` of the capture whose `capture` or `reset` event
/// is being dispatched, for the dispatcher (lisp/vm/surface-events.el).
const SURFACE_CAPTURE_OWNER: &str = "romacs--surface-capture-owner";
/// `((GENERATION SURFACE-ID . BUFFER) ...)`: each capture asked for whose
/// end is still to come.
const SURFACE_CAPTURE_OWNERS: &str = "romacs--surface-capture-owners";

impl Display {
    /// Ask for a new generation only on a live surface. The host may
    /// supersede an earlier request it had not yet taken.
    fn request_capture(&mut self, surface: u32) -> Result<(u64, Option<u64>)> {
        if !self.surfaces.contains(surface) { return Err(format!("No live surface {surface}")); }
        self.capture_generation += 1;
        let generation = self.capture_generation;
        Ok((generation, self.host.capture_pointer(surface, generation)?))
    }
}

impl Vm {
    /// What the display hears of the selected buffer at each redisplay,
    /// whether it builds a frame or finds the shown one current: whether
    /// it wants key edges and the pointer over surfaces, and that a
    /// capture held for another buffer is let go.
    pub(crate) fn publish_input_wishes(&mut self) -> Result<()> {
        self.publish_key_edges()?;
        // Until a buffer first asks, one global read and nothing more.
        let asked = self.slot(SURFACE_POINTERS_ASKED);
        if self.variable_value(asked)? == Value::NIL {
            return Ok(());
        }
        let selected = self.selected_window_value()?;
        let buffer = self.window(selected)?.buffer;
        let wanted = self.named_buffer_value_or_nil(buffer, SURFACE_POINTER_FUNCTION)? != Value::NIL;
        self.ui.with_display(|display| {
            if display.surface_pointers != wanted {
                display.surface_pointers = wanted;
                display.host.set_surface_pointers(wanted);
            }
        });
        if let Some((_, owner)) = self.capture_record()? && buffer != owner {
            self.release_surface_pointer(PointerResetReason::BufferChanged);
        }
        Ok(())
    }

    /// The capture asked for: `(SURFACE-ID . BUFFER)`'s parts, if any.
    fn capture_record(&mut self) -> Result<Option<(Value, Value)>> {
        let slot = self.slot(SURFACE_CAPTURE);
        let record = self.variable_value(slot)?;
        Ok(self.cons_pair_if(record))
    }

    /// Capture the pointer for SURFACE on behalf of the current buffer:
    /// whether the request went to a display. The buffer's own capture of
    /// SURFACE, asked again, stays as it is. A capture asked for before,
    /// which the display had not taken yet, is superseded, and forgotten:
    /// however often Lisp asks, one capture waits.
    ///
    /// # Errors
    /// SURFACE is no live surface of the display (never made, or
    /// destroyed), or the display refused the request.
    pub(crate) fn capture_surface_pointer(&mut self, surface: u32) -> std::result::Result<bool, String> {
        if let Some((id, owner)) = self.capture_record()?
            && id.integer_value() == Some(i64::from(surface))
            && owner == self.buffer_cell()
        {
            return Ok(true);
        }
        let sent = self.ui.with_display(|display| display.open.then(|| display.request_capture(surface))).flatten();
        let Some(sent) = sent else { return Ok(false) };
        let (generation, superseded) = sent?;
        if let Some(superseded) = superseded {
            self.forget_capture(superseded)?;
        }
        let id = Value::integer(surface)?;
        let record = self.alloc_cons(id, self.buffer_cell());
        let capture = self.slot(SURFACE_CAPTURE);
        self.set_var(capture, record);
        let generation = Value::integer(i64::try_from(generation).map_err(|error| error.to_string())?)?;
        let entry = self.alloc_cons(generation, record);
        let owners = self.slot(SURFACE_CAPTURE_OWNERS);
        let rest = self.variable_value(owners)?;
        let owners_now = self.alloc_cons(entry, rest);
        self.set_var(owners, owners_now);
        // A capture is let go with its buffer even if no buffer reads the pointer.
        let asked = self.slot(SURFACE_POINTERS_ASKED);
        self.set_var(asked, Value::TRUE);
        Ok(true)
    }

    /// Let any capture go for REASON, asked for or held; idempotent.
    pub(crate) fn release_surface_pointer(&mut self, reason: PointerResetReason) {
        let slot = self.slot(SURFACE_CAPTURE);
        self.set_var(slot, Value::NIL);
        self.ui.with_display(|display| display.host.release_pointer(reason));
    }

    /// Let go of a capture of SURFACE, as it is destroyed.
    pub(crate) fn release_surface_pointer_of(&mut self, surface: u32) -> Result<()> {
        if self.capture_record()?.is_some_and(|(id, _)| id.integer_value() == Some(i64::from(surface))) {
            self.release_surface_pointer(PointerResetReason::BufferChanged);
        }
        Ok(())
    }

    /// Capture GENERATION ended: its owner is forgotten, and its record
    /// too, unless a later capture was asked for since.
    fn forget_capture(&mut self, generation: u64) -> Result<()> {
        let slot = self.slot(SURFACE_CAPTURE_OWNERS);
        let owners = self.variable_value(slot)?;
        let key = Value::fixnum(generation);
        let kept: Vec<_> = self.list_prefix(owners)
            .filter(|&entry| self.cons_pair_if(entry).is_none_or(|(id, _)| Some(id) != key)).collect();
        let kept = self.list_value(&kept);
        self.set_var(slot, kept);
        if generation != 0 && self.ui.with_display(|display| display.capture_generation) == Some(generation) {
            let capture = self.slot(SURFACE_CAPTURE);
            self.set_var(capture, Value::NIL);
        }
        Ok(())
    }

    /// EVENT, a capture's or a reset's, names the owner that hears it
    /// (`romacs--surface-capture-owner`, nil for none); a capture it ends
    /// is forgotten. Return whether there is an owner to tell.
    fn note_capture_event(&mut self, event: SurfacePointerEvent) -> Result<bool> {
        if !matches!(event.kind, SurfacePointerKind::Capture(_) | SurfacePointerKind::Reset(_)) {
            return Ok(false);
        }
        let owners = self.slot(SURFACE_CAPTURE_OWNERS);
        let owners = self.variable_value(owners)?;
        let owner = Value::fixnum(event.generation).and_then(|id| self.assq_cdr(id, owners));
        let slot = self.slot(SURFACE_CAPTURE_OWNER);
        self.set_var(slot, owner.unwrap_or(Value::NIL));
        if let SurfacePointerKind::Capture(PointerCaptureState::Released | PointerCaptureState::Failed(_)) = event.kind {
            self.forget_capture(event.generation)?;
        }
        Ok(owner.is_some())
    }

    /// EVENT as Lisp reads it, at a read or between commands, its owner
    /// named; a capture it ends is forgotten.
    pub(crate) fn take_surface_pointer(&mut self, event: SurfacePointerEvent) -> Result<Value> {
        self.note_capture_event(event)?;
        self.surface_pointer_value(event)
    }

    /// EVENT as the special event Lisp reads:
    /// `(romacs-surface-pointer ID KIND U V DATA MODIFIERS)`.
    fn surface_pointer_value(&mut self, event: SurfacePointerEvent) -> Result<Value> {
        let head = self.intern("romacs-surface-pointer");
        let id = Value::integer(event.surface_id)?;
        let kind = self.intern(event.kind.name());
        let (u, v) = place(event.kind);
        let (u, v) = (self.optional_float(u), self.optional_float(v));
        let data = self.surface_pointer_data(event.kind)?;
        let modifiers = self.event_modifiers(event.modifiers);
        Ok(self.list_value(&[head, id, kind, u, v, data, modifiers]))
    }

    /// KIND's DATA: the button, `(DX . DY)`, the capture's state or the
    /// reset's reason.
    fn surface_pointer_data(&mut self, kind: SurfacePointerKind) -> Result<Value> {
        let pair = |vm: &mut Self, dx: f64, dy: f64| {
            let (dx, dy) = (vm.allocate_float(dx), vm.allocate_float(dy));
            vm.alloc_cons(dx, dy)
        };
        Ok(match kind {
            SurfacePointerKind::Button { button, .. } => Value::integer(button)?,
            SurfacePointerKind::Wheel { dx, dy, .. } => pair(self, f64::from(dx), f64::from(dy)),
            SurfacePointerKind::Relative { dx, dy } => pair(self, dx, dy),
            SurfacePointerKind::Capture(PointerCaptureState::Active) => self.intern("active"),
            SurfacePointerKind::Capture(PointerCaptureState::Released) => self.intern("released"),
            SurfacePointerKind::Capture(PointerCaptureState::Failed(reason)) => {
                let failed = self.intern("failed");
                let reason = self.make_lisp_string(reason.as_bytes().to_vec(), false);
                self.list_value(&[failed, reason])
            }
            SurfacePointerKind::Reset(reason) => self.intern(reason.name()),
            SurfacePointerKind::Move { .. } | SurfacePointerKind::Leave => Value::NIL,
        })
    }

    /// Run EVENT as the special event it is, between commands, as
    /// [`Vm::run_key_edge`] does a key's; dropped when the selected buffer
    /// no longer wants the pointer, unless it tells a capture's owner of
    /// it. A capture the display ended is forgotten, wanted or not.
    ///
    /// # Errors
    /// What the binding signalled, or a quit.
    pub fn run_surface_pointer(&mut self, event: SurfacePointerEvent) -> Result<()> {
        let selected = self.selected_window_value()?;
        let buffer = self.window(selected)?.buffer;
        let wanted = self.named_buffer_value_or_nil(buffer, SURFACE_POINTER_FUNCTION)? != Value::NIL;
        if !self.note_capture_event(event)? && !wanted { return Ok(()); }
        let value = self.surface_pointer_value(event)?;
        self.dispatch_display_event(value)
    }
}

/// KIND's place in the surface, U and V, where it has one.
fn place(kind: SurfacePointerKind) -> (Option<f32>, Option<f32>) {
    match kind {
        SurfacePointerKind::Move { u, v } | SurfacePointerKind::Wheel { u, v, .. } => (Some(u), Some(v)),
        SurfacePointerKind::Button { u, v, .. } => (u, v),
        _ => (None, None),
    }
}
