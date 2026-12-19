//! The pointer over surfaces, for Lisp (`romacs-surface-pointer-function`):
//! which surface it hovers, which holds a press, what waits to go, and the
//! capture (`pointer_capture.rs`). Events go to the evaluator as
//! [`InputEvent::SurfacePointer`]; motion waits in [`PendingPointer`] and
//! goes at most once a [`FLUSH_INTERVAL`], so a 1000 Hz mouse sends a
//! frame's worth, not a thousand. Nothing waits on a full queue: what
//! cannot go yet waits in order in the outbox, so the render thread is
//! never held and nothing overtakes what came before it.

use super::RenderApp;
use crate::thread_comm::InputEvent;
use romacs_display_protocol::frame_time::EventTime;
use romacs_display_protocol::surface_pointer::{
    PendingPointer, PointerCaptureState, PointerResetReason, SurfacePointerEvent, SurfacePointerKind, fold,
};
use std::collections::VecDeque;
use winit::window::WindowId;

/// The least time between two motion samples sent: 240 a second.
const FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_micros(4167);

/// What the evaluator asks of surface pointers (`ConfigCommand::Pointer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerCommand {
    /// Whether the pointer over a surface goes to Lisp: the selected
    /// buffer has a `romacs-surface-pointer-function`.
    Subscribe(bool),
    /// Capture the pointer for surface `surface_id`: raw relative motion.
    /// The evaluator's GENERATION names this capture in its events.
    /// An escape before dispatch marks the request with its refusal.
    Capture { surface_id: u32, generation: u64, refusal: Option<&'static str> },
    /// Let any capture go, for the reason given.
    Release(PointerResetReason),
}

/// A capture held: the window whose pointer is grabbed, the surface its
/// events go to, and the generation the evaluator named it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ActiveCapture {
    pub window_id: WindowId,
    pub surface_id: u32,
    pub generation: u64,
}

/// A surface under the pointer that Lisp gets the pointer of: its id and
/// the place in it, as a fraction.
pub(super) type LispHit = (u32, f32, f32);

/// The render thread's surface pointer state.
#[derive(Debug, Default)]
pub(super) struct SurfacePointers {
    /// Whether the pointer over surfaces goes to Lisp.
    pub subscribed: bool,
    pending: PendingPointer,
    /// What could not go yet, the evaluator's queue full, in order: it
    /// goes before anything newer; a motion or wheel turn folds into the
    /// last one, so it grows only with clicks and the like. A release
    /// Lisp's mouse gets while captured waits here too, in its place.
    outbox: VecDeque<InputEvent>,
    /// When motion last went, or a full queue last held the outbox back.
    last_flush: Option<EventTime>,
    /// The surface the pointer is over, of those Lisp gets.
    hovered: Option<u32>,
    /// The surface holding each button's press, buttons 1 to 5: its
    /// release goes there wherever the pointer is.
    pressed: [Option<u32>; 5],
    pub capture: Option<ActiveCapture>,
    /// While the capture's grab is X11's confining one: whose raw motion
    /// is the capture's, and the twins to drop.
    confined: Option<super::pointer_capture::ConfinedMotion>,
    /// Who asks the X server which pointer a confining grab holds.
    pub client_pointers: super::pointer_capture::ClientPointers,
    /// The buttons Lisp's mouse saw go down and not yet up: each one's
    /// release goes to Lisp even after a capture began, so a handler that
    /// captures on `down` leaves no press held in the command loop.
    lisp_held: Vec<u8>,
}

/// KIND over surface `surface_id`, of no capture.
fn event(surface_id: u32, kind: SurfacePointerKind, modifiers: u32) -> SurfacePointerEvent {
    SurfacePointerEvent { surface_id, kind, modifiers, generation: 0 }
}

/// KIND of CAPTURE.
fn of_capture(capture: ActiveCapture, kind: SurfacePointerKind, modifiers: u32) -> SurfacePointerEvent {
    SurfacePointerEvent { surface_id: capture.surface_id, kind, modifiers, generation: capture.generation }
}

impl SurfacePointers {
    /// The pointer moved, now over HIT or no surface Lisp gets: a leave
    /// for the one it left, a move over the one it is over.
    pub fn hover(&mut self, hit: Option<LispHit>, modifiers: u32) -> Vec<SurfacePointerEvent> {
        let mut out = Vec::new();
        let over = hit.map(|(id, ..)| id);
        if let Some(left) = self.hovered.filter(|&left| Some(left) != over) {
            out.extend(self.pending.push(event(left, SurfacePointerKind::Leave, modifiers)));
        }
        self.hovered = over;
        if let Some((id, u, v)) = hit {
            out.extend(self.pending.push(event(id, SurfacePointerKind::Move { u, v }, modifiers)));
        }
        out
    }

    /// BUTTON went down or up (PRESSED) over HIT: a press goes to the
    /// surface under it, which then holds it; its release goes there too,
    /// with no place once the pointer has left it.
    pub fn button(&mut self, hit: Option<LispHit>, button: u8, pressed: bool, modifiers: u32) -> Vec<SurfacePointerEvent> {
        let Some(held) = usize::from(button).checked_sub(1).and_then(|index| self.pressed.get_mut(index)) else { return Vec::new() };
        let holder = if pressed { None } else { held.take() };
        let Some(surface) = holder.or(hit.map(|(id, ..)| id)) else { return Vec::new() };
        if pressed {
            *held = Some(surface);
        }
        let place = hit.filter(|&(id, ..)| id == surface);
        let kind = SurfacePointerKind::Button { button, pressed, u: place.map(|(_, u, _)| u), v: place.map(|(.., v)| v) };
        self.pending.push(event(surface, kind, modifiers)).collect()
    }

    /// A wheel turned DX, DY lines over HIT.
    pub fn wheel(&mut self, (id, u, v): LispHit, (dx, dy): (f32, f32), modifiers: u32) -> Vec<SurfacePointerEvent> {
        self.pending.push(event(id, SurfacePointerKind::Wheel { dx, dy, u, v }, modifiers)).collect()
    }

    /// While captured: KIND goes to the captured surface, whatever is under
    /// the pointer.
    pub fn for_capture(&mut self, kind: SurfacePointerKind, modifiers: u32) -> Vec<SurfacePointerEvent> {
        match self.capture {
            Some(capture) => self.pending.push(of_capture(capture, kind, modifiers)).collect(),
            None => Vec::new(),
        }
    }

    /// CAPTURE is taken: it is told so.
    pub fn captured(&mut self, capture: ActiveCapture) -> Vec<SurfacePointerEvent> {
        self.capture = Some(capture);
        self.confined = None;
        self.pressed = [None; 5];
        let active = SurfacePointerKind::Capture(PointerCaptureState::Active);
        self.pending.push(of_capture(capture, active, 0)).collect()
    }

    /// Let go for REASON: the captured surface hears the reset and that
    /// its capture was released; without a capture, each surface holding a
    /// press hears the reset, as its release will not come. Motion still
    /// waiting then is dropped.
    pub fn let_go(&mut self, reason: PointerResetReason) -> (Option<ActiveCapture>, Vec<SurfacePointerEvent>) {
        let capture = self.capture.take();
        self.confined = None;
        let mut holders = Vec::new();
        for id in std::mem::take(&mut self.pressed).into_iter().flatten() {
            if !holders.contains(&id) {
                holders.push(id);
            }
        }
        let reset = SurfacePointerKind::Reset(reason);
        let ends: Vec<_> = match capture {
            Some(capture) => vec![of_capture(capture, reset, 0), of_capture(capture, SurfacePointerKind::Capture(PointerCaptureState::Released), 0)],
            None => holders.into_iter().map(|surface| event(surface, reset, 0)).collect(),
        };
        if !ends.is_empty() {
            // The motion waiting is the reset's past.
            let _ = self.pending.take();
        }
        let out = ends.into_iter().flat_map(|end| self.pending.push(end)).collect();
        (capture, out)
    }

    /// The capture's grab confines (X11): its raw motion goes as MOTION
    /// takes it.
    pub fn confine(&mut self, motion: super::pointer_capture::ConfinedMotion) {
        self.confined = Some(motion);
    }

    /// Motion must go now: what waited for the confining grab's pointer.
    pub fn settle_confined(&mut self) -> Option<(f64, f64)> {
        self.confined.as_mut().and_then(super::pointer_capture::ConfinedMotion::settle)
    }

    /// The motion that waited for the confining grab's pointer, as the
    /// capture takes it, once the X server's answers named it.
    pub fn answered_motion(&mut self) -> Option<(f64, f64)> {
        let mut sum = None;
        while let Some((generation, device)) = self.client_pointers.answer() {
            if let Some((dx, dy)) = self.confined.as_mut().and_then(|confined| confined.answered(generation, device)) {
                let (x, y) = sum.unwrap_or((0.0, 0.0));
                sum = Some((x + dx, y + dy));
            }
        }
        sum
    }

    /// DEVICE's raw motion DELTA, as the capture takes it.
    pub fn raw_motion(&mut self, device: Option<winit::event::DeviceId>, delta: (f64, f64)) -> Option<(f64, f64)> {
        match &mut self.confined {
            Some(confined) => confined.take(device, delta),
            None => Some(delta),
        }
    }

    /// BUTTON went down or up (PRESSED) as Lisp's mouse event.
    pub fn lisp_button(&mut self, button: u8, pressed: bool) {
        self.lisp_held.retain(|&held| held != button);
        if pressed {
            self.lisp_held.push(button);
        }
    }

    /// BUTTON came up while captured: whether Lisp's mouse saw it go down,
    /// before the capture, and so gets this release too.
    pub fn lisp_release_while_captured(&mut self, button: u8) -> bool {
        let held = self.lisp_held.contains(&button);
        self.lisp_button(button, false);
        held
    }

    /// Lisp stopped asking: what waits and what was hovered or held is
    /// forgotten. A capture stays until it is released.
    pub fn unsubscribe(&mut self) {
        self.subscribed = false;
        self.hovered = None;
        self.pressed = [None; 5];
        if self.capture.is_none() {
            let _ = self.pending.take();
        }
    }

    /// The waiting motion, when it is due at NOW.
    pub fn take_due(&mut self, now: EventTime) -> Option<SurfacePointerEvent> {
        if self.pending.is_empty() || self.last_flush.is_some_and(|last| now < last.plus(FLUSH_INTERVAL)) {
            return None;
        }
        self.last_flush = Some(now);
        self.pending.take()
    }

    /// The waiting motion, now: before an event of another kind.
    pub fn take(&mut self) -> Option<SurfacePointerEvent> {
        self.pending.take()
    }

    /// When the waiting motion or the outbox is next due, if any waits.
    pub fn deadline(&self) -> Option<EventTime> {
        if self.pending.is_empty() && self.outbox.is_empty() {
            return None;
        }
        self.last_flush.map(|last| last.plus(FLUSH_INTERVAL))
    }

    /// EVENT goes after everything before it, folded into the last when
    /// it can be.
    fn queue(&mut self, event: InputEvent) {
        if let (Some(InputEvent::SurfacePointer(last)), InputEvent::SurfacePointer(new)) = (self.outbox.back_mut(), &event)
            && let Some(folded) = fold(*last, *new)
        {
            *last = folded;
            return;
        }
        self.outbox.push_back(event);
    }
}

impl RenderApp {
    /// What the evaluator asked of surface pointers.
    pub(super) fn handle_pointer_command(&mut self, command: PointerCommand) {
        match command {
            PointerCommand::Subscribe(true) => self.surface_pointers.subscribed = true,
            PointerCommand::Subscribe(false) => self.surface_pointers.unsubscribe(),
            PointerCommand::Capture { surface_id, generation, refusal } => match refusal {
                Some(reason) => self.capture_failed(surface_id, generation, reason),
                None => self.capture_pointer(surface_id, generation),
            },
            PointerCommand::Release(reason) => self.release_pointer(reason),
        }
    }

    /// Send EVENTS to the evaluator after all before them, as far as its
    /// queue takes them now; the rest waits in the outbox, never holding
    /// the render thread.
    pub(super) fn send_surface_pointer(&mut self, events: impl IntoIterator<Item = SurfacePointerEvent>) {
        self.send_in_order(events.into_iter().map(InputEvent::SurfacePointer));
    }

    /// Send EVENTS, ready to queue (`EmacsComms::prepared_input`), after
    /// all surface pointer events before them, without waiting.
    pub(super) fn send_in_order(&mut self, events: impl IntoIterator<Item = InputEvent>) {
        for event in events {
            self.surface_pointers.queue(event);
        }
        let outbox = &mut self.surface_pointers.outbox;
        while let Some(event) = outbox.pop_front() {
            // Sent, or no evaluator left to hear it, unless the queue is full.
            if let Err(crossbeam_channel::TrySendError::Full(event)) = self.comms.input_tx.try_send(event) {
                outbox.push_front(event);
                break;
            }
        }
    }

    /// EVENT, ready to queue (`EmacsComms::prepared_input`), lossless: it
    /// waits for room only when no surface pointer event waits before it,
    /// and otherwise waits behind those, never holding the render thread.
    pub(super) fn send_after_pointer(&mut self, event: InputEvent) {
        if self.surface_pointers.outbox.is_empty() {
            self.comms.send_prepared(event);
        } else {
            self.send_in_order([event]);
        }
    }

    /// The loop is about to wait: the outbox goes as far as it can, then
    /// the motion waiting, if it is due and nothing is held back.
    pub(super) fn flush_surface_pointer(&mut self, now: EventTime) {
        self.take_client_pointer_answers();
        self.send_surface_pointer(None);
        if !self.surface_pointers.outbox.is_empty() {
            self.surface_pointers.last_flush = Some(now);
            return;
        }
        let due = self.surface_pointers.take_due(now);
        self.send_surface_pointer(due);
    }

    /// The motion waiting goes now, ahead of another kind of input.
    pub(super) fn flush_surface_pointer_now(&mut self) {
        self.settle_captured_motion();
        let waiting = self.surface_pointers.take();
        self.send_surface_pointer(waiting);
    }
}

#[cfg(test)]
#[path = "surface_pointer/tests.rs"]
pub(super) mod tests;
