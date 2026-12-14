//! Pure frame scheduling: typed frame demand, per-window coalescing, and
//! pacing decisions.
//!
//! The producers: a scene from the evaluator (`Redisplay`), the busy logo,
//! a child frame's reveal (`FiniteEffect`), animated shader surfaces at the
//! display's rate, and external surfaces another process writes (a browser
//! page, a game). Mailbox presentation paces nothing, so a standing demand
//! runs on a display-period timer of its own.
//!
//! This module has no winit, wgpu, or wall-clock dependency. Every method
//! takes `now` (or a [`FrameTick`]) explicitly, so scheduling decisions are
//! deterministic under test: tests anchor one real `Instant` and derive all
//! other times by `Duration` arithmetic.
//!
//! Semantics:
//! - Demand is declared before drawing. Rendering consumes a [`FramePlan`];
//!   it never latches "render me again" as a side effect.
//! - At most one redraw request is outstanding per native window; duplicate
//!   driving demands coalesce into that request.
//! - Deadline demands ([`Cadence::At`], [`Cadence::MaxRate`]) are keyed by
//!   [`DemandReason`]: resubmitting replaces the previous entry, so a caller
//!   can declare its standing demand every pass without accumulation, and
//!   [`FrameCoordinator::retract`] withdraws a reason that no longer applies.
//! - [`Cadence::MaxRate`] keeps a per-reason phase anchor: consuming a tick
//!   advances the anchor by whole periods, so an interleaved one-shot frame
//!   (e.g. an editor commit) never re-anchors an ambient cadence.
//! - Occluded windows retain demand but are never asked
//!   to present; regaining eligibility issues exactly one recovery request.

use enum_map::EnumMap;
use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::time::{Duration, Instant};

use romacs_display_protocol::frame_time::{EventTime, FrameSample};

/// The least expensive category of work capable of producing correct pixels,
/// ordered by strength: merging two keeps the stronger, because every
/// presented frame composes everything anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) enum Invalidation {
    #[default]
    None,
    /// Recompose over unchanged content; sample dynamic state only.
    CompositeOnly,
    /// Repaint the scene, then compose.
    Repaint,
}

impl Invalidation {
    /// Strongest-wins merge.
    pub(crate) fn combine(self, other: Invalidation) -> Invalidation {
        self.max(other)
    }

    /// The class's name in diagnostics.
    pub(crate) fn class(self) -> &'static str {
        match self {
            Invalidation::None => "none",
            Invalidation::CompositeOnly => "composite",
            Invalidation::Repaint => "repaint",
        }
    }
}

/// When the demanded work should reach the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cadence {
    /// Present as soon as the presentation clock allows.
    NextPresentation,
    /// At most this many frames per second, phase-anchored per reason.
    MaxRate(NonZeroU16),
    /// At a specific deadline (scheduled recovery).
    At(EventTime),
}

/// Why a frame is wanted. Diagnostic identity, not policy encoded as
/// strings. Deadline demands are keyed by this, so each reason holds at
/// most one scheduled deadline per window.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    enumset::EnumSetType,
    enum_map::Enum,
    strum::EnumCount,
    strum::VariantArray,
    strum::VariantNames,
)]
#[enumset(no_super_impls, no_ops)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum DemandReason {
    FiniteEffect,
    /// Animated shader surfaces visible in a composited frame
    /// (docs/display-engine/SHADER_SURFACES.md).
    ShaderSurface,
    Expose,
    /// A tick the coordinator did not ask for: the platform invalidated the
    /// surface (expose, resize, first map) or a runtime recovery path called
    /// `request_redraw` on the window directly. Distinct from Expose, which
    /// attributes the coordinator's own re-queue of work a present failed to
    /// deliver.
    PlatformRedraw,
    /// Dirty content needing a repaint: a scene the evaluator sent, and
    /// also a frame the render pass asked to follow, which marks the frame
    /// dirty while an animation it draws goes on. The scenes alone are
    /// `frame_stats::SCENE_COMMITS`.
    Redisplay,
    /// Showing, pulsing or clearing the evaluator's busy mark.
    BusyLogo,
    /// A surface another process writes (`external_frames`) changed under a
    /// window that shows it.
    ExternalSurface,
}

impl DemandReason {
    /// Number of reasons: the width of every per-reason counter array.
    pub(crate) const COUNT: usize = <Self as strum::EnumCount>::COUNT;

    /// Every reason, in declaration order. Preserve the fixed-size array API
    /// while deriving the variant list from the enum.
    pub(crate) const ALL: [Self; Self::COUNT] = {
        let variants = <Self as strum::VariantArray>::VARIANTS;
        let mut all = [variants[0]; Self::COUNT];
        let mut i = 0;
        while i < Self::COUNT {
            all[i] = variants[i];
            i += 1;
        }
        all
    };

    /// Stable diagnostic name, available in constant expressions.
    pub(crate) const fn name(self) -> &'static str {
        <Self as strum::VariantNames>::VARIANTS[self.index()]
    }

    /// Index into [`DemandReason::ALL`] / the per-reason counter arrays. The
    /// enum is fieldless with default discriminants, so the cast is the
    /// declaration position, matching the derived variant/name order; density is
    /// pinned by `demand_reason_indices_are_dense`.
    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

/// Set of [`DemandReason`]s, carried by value on a [`FramePlan`] so a frame can
/// be attributed to what asked for it ("why did this present happen?").
/// Iteration follows declaration order, matching [`DemandReason::ALL`].
pub(crate) type DemandReasonSet = enumset::EnumSet<DemandReason>;

/// A declaration that pixels need to change, with reason, scope, and cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameDemand {
    pub invalidation: Invalidation,
    pub cadence: Cadence,
    pub reason: DemandReason,
}

/// One opportunity to produce a frame: timing input, not an instruction to
/// rebuild editor state.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameTick {
    pub frame_time: EventTime,
    pub estimated_interval: Duration,
}

impl FrameTick {
    /// The tick as the renderer samples motion at it.
    pub(crate) fn sample(self) -> FrameSample {
        FrameSample::new(self.frame_time, self.estimated_interval)
    }
}

/// Pure decision for one tick of one window.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FramePlan {
    pub tick: FrameTick,
    /// The work this tick performs.
    pub work: Invalidation,
    pub should_present: bool,
    /// Which demands this frame satisfies. Attribution only — the work class
    /// already encodes what must be drawn.
    pub reasons: DemandReasonSet,
}

/// What the caller should do next for this window. The event loop executes
/// these through a narrow winit adapter; it never derives `ControlFlow` from
/// individual effect fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PacingAction {
    /// Nothing to schedule for this window.
    Sleep,
    /// Ask the platform for one redraw of this window.
    RequestRedraw,
    /// Arm a wake at this deadline (the loop aggregates the earliest).
    WakeAt(EventTime),
}

/// An instant the loop may block until, proven strictly later than the moment
/// the schedule was serviced.
///
/// The field is private and the only constructor is
/// [`FrameCoordinator::service_deadlines`], which first turns every ripe
/// deadline into work. That makes "arm a wait for a deadline that has already
/// elapsed" unrepresentable rather than merely discouraged: the event loop has
/// no way to obtain an `Instant` from the coordinator without servicing first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FutureDeadline(EventTime);

impl FutureDeadline {
    /// The deadline as an [`EventTime`].
    // Used by scheduler tests today; production callers move off the raw
    // `instant()` accessor as the loop's wait path is converted.
    #[cfg(test)]
    pub(crate) fn event_time(self) -> EventTime {
        self.0
    }

    /// The deadline as a raw `Instant`, for winit's `ControlFlow::WaitUntil`.
    ///
    /// ADAPTER BOUNDARY ONLY: this is the one foreign API that needs a bare
    /// `Instant`. Nothing else may unwrap a deadline.
    pub(crate) fn instant(self) -> Instant {
        self.0.into_instant()
    }
}

/// How long the event loop may sleep once the schedule has been serviced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum LoopWake {
    /// No frame deadline: as far as frame demand is concerned the loop may
    /// block indefinitely and wait for an external event.
    #[default]
    Idle,
    /// Wake at this instant, which is strictly in the future.
    At(FutureDeadline),
}

/// The result of servicing the schedule for one event-loop pass: the redraw
/// requests the ripe frame deadlines turned into and the next wake.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct DeadlineService {
    /// Windows needing exactly one platform redraw request, in window order.
    pub redraw: Vec<NativeWindowId>,
    /// The loop's next wake deadline.
    pub wake: LoopWake,
}

/// Synchronous submission outcome, fed back as scheduling input.
/// This is not compositor feedback: consuming a plan must not wait for display
/// confirmation, which can be absent while the window is hidden or occluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubmissionResult {
    Submitted,
    /// The native window exists but no editor presentation has reached it yet.
    /// Content ingestion is the producer for the next demand, so retrying an
    /// expose here would create demand with no state change capable of
    /// satisfying it.
    AwaitingContent,
    /// Nothing was rendered (no surface yet, warm-up, etc.); the plan's work
    /// was not shown and is re-queued.
    Skipped,
    Occluded,
    SurfaceLost,
    Timeout,
}

/// A native top-level window with its own surface and presentation
/// lifecycle. Child Emacs frames composite into a parent and share its
/// clock; callers map child demand to the parent id before submitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct NativeWindowId(pub u64);

/// Bounded backoff after a surface acquisition timeout (invariant: surface
/// failure cannot produce an immediate retry storm).
const TIMEOUT_BACKOFF: Duration = Duration::from_millis(50);

/// Return the first point on `anchor + n * period` strictly after `now`.
///
/// A compositor may resume after hours or days of suspension. Advancing one
/// period at a time makes wake-up work proportional to every frame that was
/// deliberately skipped; remainder arithmetic preserves the same phase in
/// constant time.
fn next_max_rate_phase(anchor: EventTime, now: EventTime, period: Duration) -> EventTime {
    debug_assert!(anchor <= now);
    let elapsed = now.saturating_since(anchor);
    let remainder_nanos = elapsed.as_nanos() % period.as_nanos();
    let until_next = if remainder_nanos == 0 {
        period
    } else {
        period - Duration::from_nanos(remainder_nanos as u64)
    };
    now.plus(until_next)
}

#[derive(Debug, Clone, Copy)]
struct ScheduledDemand {
    at: EventTime,
    invalidation: Invalidation,
    /// `MaxRate` period for phase-anchored rescheduling; None for `At()`.
    period: Option<Duration>,
}

#[derive(Debug, Clone, Copy)]
struct MaxRateAnchor {
    at: EventTime,
    period: Duration,
}

#[derive(Debug, Default)]
struct DueDemand {
    invalidation: Invalidation,
    reasons: DemandReasonSet,
}

impl DueDemand {
    fn merge(&mut self, invalidation: Invalidation, reason: DemandReason) {
        // A demand that requires no work is not demand; merging it must not
        // record a reason.
        if invalidation == Invalidation::None {
            return;
        }
        self.invalidation = self.invalidation.combine(invalidation);
        self.reasons.insert(reason);
    }

    fn is_empty(&self) -> bool {
        self.invalidation == Invalidation::None
    }

    fn take(&mut self) -> DueDemand {
        std::mem::take(self)
    }
}

#[derive(Debug, Default)]
struct WindowSched {
    /// The window system says it is covered: it presents nothing.
    occluded: bool,
    /// One outstanding platform redraw request (coalescing token).
    request_pending: bool,
    /// Demand consumed by the next `begin_frame`.
    due: DueDemand,
    /// Future deadline demands, at most one per reason.
    scheduled: EnumMap<DemandReason, Option<ScheduledDemand>>,
    /// Phase anchors for `MaxRate` reasons: next allowed fire time.
    anchors: EnumMap<DemandReason, Option<MaxRateAnchor>>,
    /// When the next scene may draw ahead of the platform's pacing.
    next_scene_at: Option<EventTime>,
    /// A scene drew ahead of the redraw this coordinator asked for, and did
    /// its work: the platform's tick is still to come.
    served_ahead: bool,
}

impl WindowSched {
    fn eligible(&self) -> bool {
        !self.occluded
    }

    fn earliest_deadline(&self) -> Option<EventTime> {
        self.scheduled.values().flatten().map(|s| s.at).min()
    }

    fn has_any_demand(&self) -> bool {
        !self.due.is_empty() || self.scheduled.values().any(Option::is_some)
    }

    fn set_anchor(&mut self, reason: DemandReason, at: EventTime, period: Duration) {
        self.anchors[reason] = Some(MaxRateAnchor { at, period });
    }
}

/// A scene that just arrived, as `FrameCoordinator::scene_slot_open` weighs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SceneArrival {
    /// It carries a native key's effect (`PaintScene::input`).
    pub input: bool,
    /// The window's surface replaces a queued image with a newer one
    /// (`pacing::replaces_queued`).
    pub replaces_queued: bool,
}

/// Owner of the policy connecting visual demand to presentation, per native
/// window. Pure: no timers, no platform calls; the runtime executes the
/// returned [`PacingAction`]s and feeds ticks and present results back.
#[derive(Debug, Default)]
pub(crate) struct FrameCoordinator {
    windows: BTreeMap<NativeWindowId, WindowSched>,
}

impl FrameCoordinator {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn window(&mut self, id: NativeWindowId) -> &mut WindowSched {
        self.windows.entry(id).or_default()
    }

    pub(crate) fn remove_window(&mut self, id: NativeWindowId) {
        self.windows.remove(&id);
    }


    /// Drop scheduling state for windows that no longer exist, so a
    /// destroyed window's deadlines cannot keep waking the loop.
    pub(crate) fn prune_windows(&mut self, keep: impl Fn(NativeWindowId) -> bool) {
        self.windows.retain(|id, _| keep(*id));
    }

    /// Declare demand. Returns the immediate action; duplicate driving
    /// demands coalesce into one outstanding request per window.
    pub(crate) fn submit_demand(
        &mut self,
        id: NativeWindowId,
        demand: FrameDemand,
        now: EventTime,
    ) -> PacingAction {
        if demand.invalidation == Invalidation::None {
            return PacingAction::Sleep;
        }
        tracing::trace!(
            target: "romacs::demand_trace",
            "submit id={id:?} reason={:?} cadence={:?} inval={:?}",
            demand.reason,
            demand.cadence,
            demand.invalidation
        );
        let ws = self.window(id);
        match demand.cadence {
            Cadence::NextPresentation => {
                ws.due.merge(demand.invalidation, demand.reason);
                Self::drive(ws)
            }
            Cadence::At(at) if at <= now => {
                // This declaration consumes the deadline, so an earlier
                // record of the same reason must go with it: left behind it
                // is permanently ripe, and every pass would re-arm an
                // already-elapsed wake. Same hazard the MaxRate
                // expired-anchor branch below clears explicitly.
                ws.scheduled[demand.reason] = None;
                ws.due.merge(demand.invalidation, demand.reason);
                Self::drive(ws)
            }
            Cadence::At(at) => {
                ws.scheduled[demand.reason] = Some(ScheduledDemand {
                    at,
                    invalidation: demand.invalidation,
                    period: None,
                });
                PacingAction::WakeAt(at)
            }
            Cadence::MaxRate(hz) => {
                let period = Duration::from_secs_f64(1.0 / f64::from(hz.get()));
                match ws.anchors[demand.reason] {
                    // First submission (or anchor already reached): fire now
                    // and anchor the phase grid at now + period.
                    None => {
                        ws.set_anchor(demand.reason, now.plus(period), period);
                        ws.due.merge(demand.invalidation, demand.reason);
                        Self::drive(ws)
                    }
                    // Configuration changed: discard the old deadline, fire
                    // once now, and establish the new phase grid immediately.
                    Some(anchor) if anchor.period != period => {
                        ws.scheduled[demand.reason] = None;
                        ws.set_anchor(demand.reason, now.plus(period), period);
                        ws.due.merge(demand.invalidation, demand.reason);
                        Self::drive(ws)
                    }
                    Some(anchor) if anchor.at <= now => {
                        let next = next_max_rate_phase(anchor.at, now, period);
                        // This declaration itself consumes the expired phase.
                        // Remove the matching WaitUntil record so begin_frame
                        // cannot consume it again against the newly-future
                        // anchor.
                        ws.scheduled[demand.reason] = None;
                        ws.set_anchor(demand.reason, next, period);
                        ws.due.merge(demand.invalidation, demand.reason);
                        Self::drive(ws)
                    }
                    // Anchor in the future: schedule on the existing phase
                    // grid; resubmission is idempotent.
                    Some(anchor) => {
                        ws.scheduled[demand.reason] = Some(ScheduledDemand {
                            at: anchor.at,
                            invalidation: demand.invalidation,
                            period: Some(period),
                        });
                        PacingAction::WakeAt(anchor.at)
                    }
                }
            }
        }
    }

    fn drive(ws: &mut WindowSched) -> PacingAction {
        if !ws.eligible() {
            return PacingAction::Sleep;
        }
        if ws.request_pending {
            return PacingAction::Sleep;
        }
        ws.request_pending = true;
        PacingAction::RequestRedraw
    }

    /// May a scene that just arrived draw at once, ahead of the platform's
    /// pacing? A key's scene does, on a surface whose newest image replaces
    /// a queued one: it is what the user waits for, and drawing it builds no
    /// queue. Any other one a period does (`scene_drawn`): the evaluator
    /// paints when its last paint has drawn, so this is what holds a stream
    /// of scenes (streaming output, a timer's) to the display's rate. On FIFO
    /// a key's scene takes the slot too, since a second present inside the
    /// refresh would queue and the next acquire would wait for the refresh.
    pub(crate) fn scene_slot_open(&mut self, id: NativeWindowId, now: EventTime, scene: SceneArrival) -> bool {
        let ws = self.window(id);
        ws.eligible() && ((scene.input && scene.replaces_queued) || ws.next_scene_at.is_none_or(|at| now >= at))
    }

    /// A scene drew ahead of the redraw requested for ID, and did its work:
    /// the tick the platform delivers for it need draw nothing
    /// (`platform_redraw_plan`).
    pub(crate) fn tick_served_ahead(&mut self, id: NativeWindowId) {
        self.window(id).served_ahead = true;
    }

    /// A scene reached the surface, by either path: the next waits PERIOD.
    pub(crate) fn scene_drawn(&mut self, id: NativeWindowId, now: EventTime, period: Duration) {
        self.window(id).next_scene_at = Some(now.plus(period));
    }

    /// Withdraw a reason's demand (effect disabled, timer cancelled). Due
    /// work already merged from that reason stays merged; only its standing
    /// deadline and phase anchor are dropped.
    pub(crate) fn retract(&mut self, id: NativeWindowId, reason: DemandReason) {
        let ws = self.window(id);
        ws.scheduled[reason] = None;
        ws.anchors[reason] = None;
    }

    pub(crate) fn has_deadline(&self, id: NativeWindowId, reason: DemandReason) -> bool {
        self.windows.get(&id).is_some_and(|window| window.scheduled[reason].is_some())
    }

    /// Consume demand for one tick and decide the work.
    pub(crate) fn begin_frame(&mut self, id: NativeWindowId, tick: FrameTick) -> FramePlan {
        let ws = self.window(id);
        // This tick satisfies the outstanding request, whether it came from
        // our request or was platform-initiated (resize, expose).
        ws.request_pending = false;

        // Fold every ripe scheduled deadline into the due work. A very late
        // tick consumes the whole backlog as one plan; MaxRate anchors
        // advance by whole periods (from the scheduled record's own deadline,
        // not from mutable anchor state) so the phase grid survives.
        Self::collect_ripe(ws, tick.frame_time);

        if !ws.eligible() {
            // Retain demand; never present while ineligible.
            return FramePlan {
                tick,
                work: Invalidation::None,
                should_present: false,
                reasons: DemandReasonSet::empty(),
            };
        }

        let due = ws.due.take();
        let work = due.invalidation;
        // A tick with work of its own spends the redraw a scene drew ahead of.
        ws.served_ahead &= work == Invalidation::None;
        FramePlan {
            tick,
            work,
            should_present: work != Invalidation::None,
            reasons: due.reasons,
        }
    }

    /// Grant a frame for a platform-delivered redraw that no demand explains.
    ///
    /// The caller — and only the caller — knows a tick arrived from the window
    /// system rather than from a deadline of ours. Such a tick means the
    /// surface was invalidated (expose, resize, first map) or a runtime
    /// recovery path asked the window for a repaint directly (device loss, GPU
    /// reconfigure, both of which bypass the coordinator). Declining it leaves
    /// stale or absent content on screen, so the frame is granted and named:
    /// every present carries a demand reason (architectural invariant 12).
    ///
    /// Nothing is retained across a surface invalidation, hence a full repaint.
    /// Callers reach this only after [`begin_frame`](Self::begin_frame) planned
    /// no work, so it can never downgrade a real demand's work class.
    ///
    /// The exception is the tick of a redraw whose work a scene already did
    /// drawing ahead of it (`tick_served_ahead`): unless the window is DIRTY
    /// since (whatever asks the window directly marks it so), it draws nothing.
    pub(crate) fn platform_redraw_plan(
        &mut self,
        id: NativeWindowId,
        tick: FrameTick,
        dirty: bool,
    ) -> FramePlan {
        let ws = self.window(id);
        let served = std::mem::take(&mut ws.served_ahead);
        if !ws.eligible() || (served && !dirty) {
            return FramePlan {
                tick,
                work: Invalidation::None,
                should_present: false,
                reasons: DemandReasonSet::empty(),
            };
        }
        FramePlan {
            tick,
            work: Invalidation::Repaint,
            should_present: true,
            reasons: [DemandReason::PlatformRedraw].into_iter().collect(),
        }
    }

    /// Record the submission outcome and decide the next action.
    pub(crate) fn finish_frame(
        &mut self,
        id: NativeWindowId,
        plan: &FramePlan,
        result: SubmissionResult,
        now: EventTime,
    ) -> PacingAction {
        let ws = self.window(id);
        tracing::trace!(
            "finish_frame: id={id:?} work={:?} result={result:?} occluded={}",
            plan.work,
            ws.occluded
        );
        match result {
            SubmissionResult::Submitted => {}
            SubmissionResult::AwaitingContent => {
                // The plan has been consumed.  A committed frame arriving on
                // the display channel will submit Redisplay and drive the next
                // presentation; there is nothing useful to retry before then.
            }
            SubmissionResult::Skipped => {
                // The plan's work never reached the screen; re-queue it.
                ws.due.merge(plan.work, DemandReason::Expose);
            }
            SubmissionResult::Occluded => {
                ws.occluded = true;
                ws.due.merge(plan.work, DemandReason::Expose);
                return PacingAction::Sleep;
            }
            SubmissionResult::SurfaceLost => {
                // Retained content is gone; a full repaint is required once
                // the runtime reconfigures the surface.
                ws.due.merge(Invalidation::Repaint, DemandReason::Expose);
                return Self::drive(ws);
            }
            SubmissionResult::Timeout => {
                // Bounded retry; never an immediate spin. The retry is
                // scheduled (not just returned) so next_wake_deadline() keeps
                // the recovery alive even if the caller drops the action.
                if plan.work != Invalidation::None {
                    ws.scheduled[DemandReason::Expose] = Some(ScheduledDemand {
                        at: now.plus(TIMEOUT_BACKOFF),
                        invalidation: plan.work,
                        period: None,
                    });
                }
                return PacingAction::WakeAt(now.plus(TIMEOUT_BACKOFF));
            }
        }
        if !ws.due.is_empty() {
            return Self::drive(ws);
        }
        match ws.earliest_deadline() {
            Some(at) => PacingAction::WakeAt(at),
            None => PacingAction::Sleep,
        }
    }

    /// Mark a window occluded or exposed. Exposure with retained demand
    /// issues one recovery request; occlusion suspends presentation, and
    /// voids any outstanding request: platforms may drop a pending request
    /// when a window is covered and never redeliver it on exposure.
    pub(crate) fn set_occluded(&mut self, id: NativeWindowId, occluded: bool) -> PacingAction {
        let ws = self.window(id);
        let was_eligible = ws.eligible();
        ws.occluded = occluded;
        if was_eligible && occluded {
            ws.request_pending = false;
            ws.served_ahead = false;
        }
        if !was_eligible && !occluded && ws.has_any_demand() {
            return Self::drive(ws);
        }
        PacingAction::Sleep
    }

    /// Whether a window is eligible to present (not occluded).
    pub(crate) fn is_eligible(&self, id: NativeWindowId) -> bool {
        self.windows
            .get(&id)
            .map(WindowSched::eligible)
            .unwrap_or(true)
    }

    /// Fold every deadline that has come due into the window's due work,
    /// exactly as [`begin_frame`](Self::begin_frame) does for a tick.
    fn collect_ripe(ws: &mut WindowSched, now: EventTime) -> bool {
        let mut ripe = false;
        for (reason, slot) in &mut ws.scheduled {
            let Some(demand) = slot.take_if(|demand| demand.at <= now) else {
                continue;
            };
            ws.due.merge(demand.invalidation, reason);
            if let Some(period) = demand.period {
                let at = next_max_rate_phase(demand.at, now, period);
                ws.anchors[reason] = Some(MaxRateAnchor { at, period });
            }
            ripe = true;
        }
        ripe
    }

    /// Service the schedule for one event-loop pass and report the next wake.
    ///
    /// Every ripe frame deadline becomes due work and one platform redraw
    /// request. The returned [`LoopWake`] is therefore either `Idle` or an instant strictly after `now`. This is
    /// GNU's rule:
    /// `timer_check` runs every ripe timer and loops until the next fire time
    /// is non-zero (keyboard.c:4911-4945) before that value is handed to
    /// `pselect` as the wait (process.c:5490). A deadline used as a timeout
    /// without being run is a zero wait, and a zero wait every pass is a busy
    /// spin.
    ///
    /// This is the only way to obtain a wake instant from the coordinator:
    /// [`FutureDeadline`]'s field is private, so the "arm what you have not
    /// serviced" mistake cannot be written.
    pub(crate) fn service_deadlines(&mut self, now: EventTime) -> DeadlineService {
        let mut redraw = Vec::new();
        for (id, ws) in &mut self.windows {
            if Self::collect_ripe(ws, now) && Self::drive(ws) == PacingAction::RequestRedraw {
                redraw.push(*id);
            }
        }
        let wake = match self.next_wake_deadline() {
            // Post-condition of the fold above: nothing at or before `now`
            // survives in an eligible window's schedule.
            Some(at) => {
                debug_assert!(at > now, "a serviced deadline cannot still be ripe");
                LoopWake::At(FutureDeadline(at))
            }
            None => LoopWake::Idle,
        };
        DeadlineService { redraw, wake }
    }

    /// Earliest scheduled frame deadline. Private: the event loop reaches
    /// it only through [`service_deadlines`](Self::service_deadlines), which
    /// guarantees the value is not already elapsed.
    fn next_wake_deadline(&self) -> Option<EventTime> {
        self.windows
            .values()
            .filter(|ws| ws.eligible())
            .filter_map(WindowSched::earliest_deadline)
            .min()
    }

    /// Active demand reasons for diagnostics ("why is this window still
    /// rendering?"): due one-shots plus standing deadlines.
    #[cfg(test)]
    pub(crate) fn active_reasons(&self, id: NativeWindowId) -> Vec<DemandReason> {
        self.windows.get(&id).map_or_else(Vec::new, |ws| {
            let mut reasons = ws.due.reasons;
            reasons.extend(ws.scheduled.iter().filter(|(_, s)| s.is_some()).map(|(reason, _)| reason));
            reasons.iter().collect()
        })
    }

    /// Whether a redraw request is outstanding for this window.
    pub(crate) fn request_pending(&self, id: NativeWindowId) -> bool {
        self.windows
            .get(&id)
            .map(|ws| ws.request_pending)
            .unwrap_or(false)
    }
}

#[cfg(test)]
#[path = "tests/frame_sched_test.rs"]
mod frame_sched_test;
