//! A child frame's reveal: a frame that appears anew eases in over
//! `REVEAL`, its opacity from 0 to 1 and its position from `RISE` pixels
//! below to where it is, a cubic ease-out.  Only a new appearance reveals:
//! an update of a frame already shown (a resize, typing, new content) keeps
//! the state it had.  Where motion is off (a software renderer, reduced
//! motion) a frame shows at once.  A frame shown again while its ghost
//! fades (`exit`) eases in the same way from the opacity and offset its
//! ghost was last drawn with to its own opacity, whatever it became.
//!
//! The loop pass stamps a pending reveal's start and settles one past its
//! end (`RenderApp::reconcile_child_reveals`), asking for frames
//! (`DemandReason::FiniteEffect`) only while one runs; each draw samples the
//! reveal at its frame's expected presentation.  A dismissed frame's
//! ghost fades out with the reveals (`exit`).

use std::num::NonZeroU16;
use std::time::Duration;

use romacs_display_protocol::frame_time::{EventTime, FrameSample};

use super::super::frame_sched::{
    Cadence, DemandReason, FrameCoordinator, FrameDemand, Invalidation, NativeWindowId, PacingAction,
};

/// How long a reveal takes.
pub(crate) const REVEAL: Duration = Duration::from_millis(120);

/// How far below its place a revealing frame starts, in logical pixels.
const RISE: f32 = 4.0;

/// How a child frame is drawn: an opacity (0 to 1) and a downward offset
/// in logical pixels.
pub(crate) type Look = (f32, f32);

/// The look a frame appearing anew reveals from: transparent, `RISE` below.
const HIDDEN: Look = (0.0, RISE);

/// Where a child frame's reveal is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Reveal {
    /// Shown as it is.
    Settled,
    /// Its reveal not started: shown at FROM, `HIDDEN` for a frame new.
    Pending { from: Look },
    /// Revealing since START from FROM.
    Since { start: EventTime, from: Look },
}

/// T (0 to 1) eased out: fast first, settling softly.
pub(super) fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

impl Reveal {
    /// The reveal of a frame appearing anew: pending where MOTION is
    /// allowed, else none.
    pub(crate) fn appearing(motion: bool) -> Self {
        if motion { Self::Pending { from: HIDDEN } } else { Self::Settled }
    }

    /// The reveal of a frame shown again whose ghost was last drawn at
    /// FROM: from there to its own opacity, in place; none when it was
    /// drawn whole and in place.
    pub(crate) fn resuming(from: Look) -> Self {
        if from == (1.0, 0.0) { Self::Settled } else { Self::Pending { from } }
    }

    /// This reveal at NOW: a pending one started, one past its end settled.
    #[must_use]
    pub(crate) fn at(self, now: EventTime) -> Self {
        match self {
            Self::Pending { from } => Self::Since { start: now, from },
            Self::Since { start, .. } if now.saturating_since(start) >= REVEAL => Self::Settled,
            other => other,
        }
    }

    pub(crate) fn running(self) -> bool {
        self != Self::Settled
    }

    /// The opacity and downward offset of a frame of opacity ALPHA as
    /// SAMPLE's frame is presented: FROM eased toward ALPHA, in place.
    pub(crate) fn look(self, sample: FrameSample, alpha: f32) -> Look {
        match self {
            Self::Settled => (alpha, 0.0),
            Self::Pending { from } => from,
            Self::Since { start, from: (from, dy) } => {
                let p = ease_out_cubic(sample.since_at_presentation(start).as_secs_f32() / REVEAL.as_secs_f32());
                (from + (alpha - from) * p, dy * (1.0 - p))
            }
        }
    }
}

impl super::ChildFrameManager {
    /// Allow reveals and exits of frames from now on, or, without MOTION,
    /// show every frame at once and drop every ghost.
    pub(crate) fn set_motion(&mut self, motion: bool) {
        self.motion = motion;
        if !motion {
            for entry in self.frames.values_mut() {
                entry.reveal = Reveal::Settled;
            }
            self.exiting.clear();
        }
    }

    /// Bring every reveal and ghost to NOW (`Reveal::at`, `exit`); whether
    /// one still runs.
    pub(crate) fn advance_reveals(&mut self, now: EventTime) -> bool {
        let mut running = false;
        for entry in self.frames.values_mut() {
            entry.reveal = entry.reveal.at(now);
            running |= entry.reveal.running();
        }
        let fading = self.advance_exits(now);
        running || fading
    }

    /// Whether any child frame is revealing or any ghost fading.
    pub(crate) fn animating(&self) -> bool {
        self.fading() || self.frames.values().any(|entry| entry.reveal.running())
    }

    /// What frame ID's new payload keeps of its entry, taken out: its
    /// applied opacity, its reveal and what was last drawn of it; a frame
    /// appearing anew is opaque and reveals, from how its ghost was last
    /// drawn if it has one.
    pub(super) fn carried(&mut self, id: u64) -> Carried {
        if let Some(entry) = self.frames.remove(&id) {
            let (applied_frame_alpha, reveal) = (entry.applied_frame_alpha, entry.reveal);
            return Carried { applied_frame_alpha, reveal, last_drawn: entry.into_snapshot() };
        }
        let last_drawn = self.take_ghost(id).and_then(super::ChildFrameEntry::into_snapshot);
        let reveal = last_drawn.as_ref().map_or(Reveal::appearing(self.motion), |d| Reveal::resuming((d.alpha, d.offset_y)));
        Carried { applied_frame_alpha: 1.0, reveal, last_drawn }
    }
}

/// What a child frame's new payload keeps of its entry (`carried`).
pub(super) struct Carried {
    pub applied_frame_alpha: f32,
    pub reveal: Reveal,
    pub last_drawn: Option<super::DrawnSnapshot>,
}

impl super::ChildFrameEntry {
    /// Its opacity and downward offset as SAMPLE's frame is presented: its
    /// reveal's toward its own opacity.
    pub(crate) fn drawn(&self, sample: FrameSample) -> Look {
        self.reveal.look(sample, self.applied_frame_alpha)
    }

    /// Its clip in the root risen DY with its reveal; None when it has no
    /// rect to draw in.
    pub(crate) fn risen_clip(&self, dy: f32) -> Option<romacs_display_protocol::RootSurfaceRect> {
        let romacs_display_protocol::PresentedClip::Rect(clip) = self.clip_in_root else { return None };
        Some(romacs_display_protocol::RootSurfaceRect::new(clip.x(), clip.y() + dy, clip.width(), clip.height()).unwrap_or(clip))
    }
}

impl super::super::RenderApp {
    /// The loop's finite overlay motions at NOW: the busy mark, and every
    /// window's child-frame reveals.
    pub(in crate::render_thread) fn update_overlay_motion(&mut self, now: EventTime) {
        self.update_busy_toast(now);
        self.reconcile_child_reveals(now);
    }

    /// Bring every window's child-frame reveals and exits to NOW, motion
    /// allowed where the renderer and the desktop allow it; ask for frames
    /// at the window's rate while one runs, and for none once all have
    /// settled, but for one last frame without the ghosts just gone.
    fn reconcile_child_reveals(&mut self, now: EventTime) {
        let motion = self.render_policy.allows_dynamic_effects() && !self.requested_visual_config.motion.reduced;
        for (key, window) in &mut self.frame_windows.windows {
            let frames = &mut window.render.compositor.child_frames;
            let had_ghosts = frames.fading();
            frames.set_motion(motion);
            let running = frames.advance_reveals(now);
            let ghosts_gone = had_ghosts && !frames.fading();
            if ghosts_gone {
                window.render.note_child_scene_change();
            }
            let rate = Self::window_max_rate(window);
            let action = reveal_demand(&mut self.frame_coordinator, key.native_id(), running.then_some(rate), now);
            if action == PacingAction::RequestRedraw || ghosts_gone {
                window.request_redraw();
            }
        }
    }
}

/// Ask COORDINATOR for window ID's frames at RATE while a reveal runs (RATE
/// given), and retract the demand once none does.
fn reveal_demand(coordinator: &mut FrameCoordinator, id: NativeWindowId, rate: Option<NonZeroU16>, now: EventTime) -> PacingAction {
    let Some(rate) = rate else {
        coordinator.retract(id, DemandReason::FiniteEffect);
        return PacingAction::Sleep;
    };
    let demand = FrameDemand {
        invalidation: Invalidation::Repaint,
        cadence: Cadence::MaxRate(rate),
        reason: DemandReason::FiniteEffect,
    };
    coordinator.submit_demand(id, demand, now)
}

#[cfg(test)]
#[path = "reveal_test.rs"]
mod tests;
