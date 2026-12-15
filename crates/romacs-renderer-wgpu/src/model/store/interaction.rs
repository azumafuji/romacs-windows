//! Pointer captures, wheel bursts and picks of the last presented snapshot.

use std::time::Instant;

use romacs_display_protocol::px;

use super::{
    Capture, Entry, Events, GlyphHit, ModelDrag, ModelEvent, ModelGpuHost, ModelStatus, ModelStore,
    ORBIT_THRESHOLD, PICK_TIMEOUT, POLL_INTERVAL, PendingPick, PickPoll, PickRequest, WHEEL_QUIET, WindowKey,
};
use crate::model::resolve::resolve_pick;

fn texel(value: f32, edge: u32) -> u32 {
    px::extent(value.clamp(0.0, 1.0) * px::of(edge)).min(edge.saturating_sub(1))
}

impl ModelStore {
    /// Ready, uploaded and not frozen: pointer input may drive it.
    #[must_use]
    pub fn is_interactive(&self, id: u32) -> bool {
        self.entries.get(&id).is_some_and(Entry::is_interactive)
    }

    /// An unmodified left press on `hit` in `window` at frame position
    /// `pos`: starts an orbit capture (see [`Self::press_as`]).
    pub fn press(&mut self, window: WindowKey, hit: GlyphHit, pos: (f64, f64)) -> bool {
        self.press_as(window, hit, pos, ModelDrag::Orbit)
    }

    /// A left press on `hit` in `window` at frame position `pos` whose drag
    /// does `drag`: starts a capture. Answers whether it did (the press
    /// still reaches Lisp either way).
    pub fn press_as(&mut self, window: WindowKey, hit: GlyphHit, pos: (f64, f64), drag: ModelDrag) -> bool {
        if !self.is_interactive(hit.id) {
            return false;
        }
        self.cancel_capture();
        self.capture = Some(Capture {
            id: hit.id,
            window,
            start: pos,
            last: pos,
            drag,
            orbiting: false,
        });
        true
    }

    /// Pointer motion at `pos` in `window`. Answers whether the motion was
    /// consumed by a capture (and so must not reach Lisp).
    pub fn motion(&mut self, window: WindowKey, pos: (f64, f64)) -> bool {
        let Some(mut capture) = self.capture else {
            return false;
        };
        if capture.window != window {
            return true;
        }
        if !capture.orbiting {
            let (dx, dy) = (pos.0 - capture.start.0, pos.1 - capture.start.1);
            if dx.hypot(dy) <= ORBIT_THRESHOLD {
                return true;
            }
            capture.orbiting = true;
            capture.last = capture.start;
        }
        let (dx, dy) = (pos.0 - capture.last.0, pos.1 - capture.last.1);
        capture.last = pos;
        self.capture = Some(capture);
        let id = capture.id;
        let Some(entry) = self.entries.get_mut(&id) else {
            self.capture = None;
            return true;
        };
        entry.view = match capture.drag {
            ModelDrag::Orbit => entry.view.orbited(dx, dy),
            ModelDrag::Pan => {
                let short = entry.logical.0.min(entry.logical.1);
                entry.view.panned(dx, dy, f64::from(short))
            }
        };
        entry.readiness.set_interacting(true);
        entry.changed();
        entry.evaluate(id, &mut self.events);
        true
    }

    /// Button release, landing on `hit` (if a model glyph) in `window`.
    /// An orbit settles with one `View`; a click without an orbit, on the
    /// model it pressed, picks.
    pub fn release(
        &mut self,
        window: WindowKey,
        hit: Option<GlyphHit>,
        now: Instant,
        host: &mut dyn ModelGpuHost,
    ) {
        let Some(capture) = self.capture.take() else {
            return;
        };
        if capture.orbiting {
            self.finish_drag(capture.id);
            return;
        }
        let Some(hit) = hit.filter(|h| h.id == capture.id && window == capture.window) else {
            return;
        };
        let Some(entry) = self.entries.get_mut(&hit.id) else {
            return;
        };
        let Some(snapshot) = entry.presented.get(&window).copied() else {
            return;
        };
        let (w, h) = snapshot.size_px;
        let pixel = (texel(hit.u, w), texel(hit.v, h));
        entry.queued_pick = Some((snapshot, pixel));
        entry.start_queued_pick(hit.id, now, host, &mut self.events);
    }

    /// Focus loss, or the capturing window or model went away: an orbit
    /// already applied stays and is reported by one `View`.
    pub fn cancel_capture(&mut self) {
        if let Some(capture) = self.capture.take().filter(|c| c.orbiting) {
            self.finish_drag(capture.id);
        }
    }

    /// Window `window` lost focus: the capture it holds, if any, ends (as
    /// [`Self::cancel_capture`]); a capture held in another window stays.
    pub fn cancel_capture_in(&mut self, window: WindowKey) {
        if self.capture.is_some_and(|c| c.window == window) {
            self.cancel_capture();
        }
    }

    /// A held drag and a wheel burst are independent. Settle once both end.
    fn finish_drag(&mut self, id: u32) {
        if let Some(entry) = self.entries.get_mut(&id)
            && entry.wheel_deadline.is_none()
        {
            entry.settle_interaction(id, &mut self.events);
        }
    }

    /// `notches` wheel notches over model `id` (positive zooms in; zero
    /// for input that completed no notch). Answers whether the wheel was
    /// consumed.
    ///
    /// Input that changes no camera (no whole notch, or a notch at the
    /// zoom clamp) starts no interaction, but keeps a burst already
    /// active alive: the burst settles a quiet period after its last
    /// input, not after its last zoom.
    pub fn wheel(&mut self, id: u32, notches: i32, now: Instant) -> bool {
        let Some(entry) = self.entries.get_mut(&id).filter(|e| e.is_interactive()) else {
            return false;
        };
        let zoomed = entry.view.zoomed(notches);
        if zoomed == entry.view {
            if entry.wheel_deadline.is_some() {
                entry.wheel_deadline = Some(now + WHEEL_QUIET);
            }
            return true;
        }
        entry.wheel_deadline = Some(now + WHEEL_QUIET);
        entry.readiness.set_interacting(true);
        entry.view = zoomed;
        entry.changed();
        entry.evaluate(id, &mut self.events);
        true
    }

    // ------------------------------------------------------------------
    // Time

    /// The next instant the loop must wake for model work, if any.
    #[must_use]
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let poll = (self.has_pending_loads() || self.entries.values().any(|e| e.pick.is_some()))
            .then(|| now + POLL_INTERVAL);
        self.entries
            .values()
            .filter_map(|e| e.wheel_deadline)
            .chain(poll)
            .min()
    }

    /// Service wheel deadlines and outstanding picks.
    pub fn tick(&mut self, now: Instant, host: Option<&mut dyn ModelGpuHost>) {
        let orbiting = self.capture.filter(|c| c.orbiting).map(|c| c.id);
        for (&id, entry) in &mut self.entries {
            if entry.wheel_deadline.is_some_and(|deadline| deadline <= now) {
                entry.wheel_deadline = None;
                if orbiting != Some(id) {
                    entry.settle_interaction(id, &mut self.events);
                }
            }
        }
        if let Some(host) = host {
            for (&id, entry) in &mut self.entries {
                entry.poll_pick(id, now, host, &mut self.events);
            }
        }
    }
}

impl Entry {
    fn is_interactive(&self) -> bool {
        self.status == ModelStatus::Ready && !self.frozen && self.uploaded
    }

    pub(super) fn finish_view(&mut self, id: u32, events: &mut Events) {
        if self.readiness.interacting() {
            self.readiness.set_interacting(false);
            events.push((
                id,
                ModelEvent::View {
                    view: self.view,
                    rev: self.readiness.rev(),
                },
            ));
        }
    }

    pub(super) fn settle_interaction(&mut self, id: u32, events: &mut Events) {
        if self.readiness.interacting() {
            self.finish_view(id, events);
            self.evaluate(id, events);
        }
    }

    fn start_queued_pick(&mut self, id: u32, now: Instant, host: &mut dyn ModelGpuHost, events: &mut Events) {
        if self.pick.is_some() {
            // The buffer is reused only after its mapping returns; this
            // request replaces any earlier queued one meanwhile.
            return;
        }
        let Some((snapshot, texel)) = self.queued_pick.take() else {
            return;
        };
        let request = PickRequest {
            view: snapshot.view,
            logical: snapshot.logical,
            size_px: snapshot.size_px,
            texel,
        };
        match host.model_pick_start(id, &request) {
            Ok(()) => {
                self.pick = Some(PendingPick {
                    started: now,
                    snapshot,
                    abandoned: false,
                });
            }
            Err(error) => events.push((id, ModelEvent::Error { req: None, error })),
        }
    }

    fn poll_pick(&mut self, id: u32, now: Instant, host: &mut dyn ModelGpuHost, events: &mut Events) {
        let Some(pending) = self.pick.as_mut() else {
            return;
        };
        match host.model_pick_poll(id) {
            PickPoll::Pending => {
                if !pending.abandoned && now.saturating_duration_since(pending.started) >= PICK_TIMEOUT {
                    // Its buffer stays mapped until the answer arrives; drop that answer.
                    pending.abandoned = true;
                    events.push((
                        id,
                        ModelEvent::Error {
                            req: None,
                            error: "model pick timed out".to_owned(),
                        },
                    ));
                }
                return;
            }
            PickPoll::Done(raw) if !pending.abandoned => {
                let snapshot = pending.snapshot;
                events.push((
                    id,
                    ModelEvent::Pick {
                        hit: self.scene.as_deref().and_then(|scene| resolve_pick(scene, raw)),
                        view: snapshot.view,
                        rev: snapshot.rev,
                        req: snapshot.req,
                    },
                ));
            }
            PickPoll::Failed(error) if !pending.abandoned => {
                events.push((id, ModelEvent::Error { req: None, error }));
            }
            // Timed out, or the renderer that held the pick was replaced.
            PickPoll::Done(_) | PickPoll::Failed(_) | PickPoll::Idle => {}
        }
        self.pick = None;
        self.start_queued_pick(id, now, host, events);
    }
}
