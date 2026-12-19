//! Deterministic tests for the pure frame scheduler. No window, GPU, or
//! wall-clock dependency: one observation anchors a synthetic timeline and all
//! other times are derived from it by `Duration` arithmetic.

use super::*;

fn win(n: u64) -> NativeWindowId {
    NativeWindowId(n)
}

fn t0() -> EventTime {
    romacs_display_protocol::frame_time::observe_platform_now()
}

fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

fn tick_at(at: EventTime) -> FrameTick {
    FrameTick { frame_time: at, estimated_interval: ms(16) }
}

fn composite_overlay() -> FrameDemand {
    FrameDemand {
        invalidation: Invalidation::CompositeOnly,
        cadence: Cadence::NextPresentation,
        reason: DemandReason::BusyLogo,
    }
}

fn editor_commit() -> FrameDemand {
    FrameDemand {
        invalidation: Invalidation::Repaint,
        cadence: Cadence::NextPresentation,
        reason: DemandReason::Redisplay,
    }
}

#[test]
fn no_demand_means_sleep_and_no_deadline() {
    let mut c = FrameCoordinator::new();
    assert_eq!(c.next_wake_deadline(), None);
    // A platform-initiated tick with no demand plans no work.
    let plan = c.begin_frame(win(1), tick_at(t0()));
    assert_eq!(plan.work, Invalidation::None);
    assert!(!plan.should_present());
}

#[test]
fn duplicate_demand_coalesces_into_one_request() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    assert_eq!(
        c.submit_demand(win(1), composite_overlay(), now),
        PacingAction::RequestRedraw
    );
    for _ in 0..9 {
        assert_eq!(
            c.submit_demand(win(1), composite_overlay(), now),
            PacingAction::Sleep
        );
    }
    assert!(c.request_pending(win(1)));
    // The tick consumes the request; a new demand may request again.
    let _ = c.begin_frame(win(1), tick_at(now.plus(ms(5))));
    assert!(!c.request_pending(win(1)));
    assert_eq!(
        c.submit_demand(win(1), composite_overlay(), now.plus(ms(6))),
        PacingAction::RequestRedraw
    );
}

#[test]
fn editor_commit_dominates_compositor_only_demand() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    c.submit_demand(win(1), editor_commit(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert_eq!(plan.work, Invalidation::Repaint);
    assert!(plan.should_present());
}

#[test]
fn composite_demands_merge_with_both_reasons() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::NextPresentation,
            reason: DemandReason::ShaderSurface,
        },
        now,
    );
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert_eq!(plan.work, Invalidation::CompositeOnly);
    assert_eq!(
        plan.reasons.iter().collect::<Vec<_>>(),
        vec![DemandReason::ShaderSurface, DemandReason::BusyLogo]
    );
}

#[test]
fn earliest_deadline_wins() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(500))),
            reason: DemandReason::BusyLogo,
        },
        now,
    );
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(200))),
            reason: DemandReason::FiniteEffect,
        },
        now,
    );
    assert_eq!(c.next_wake_deadline(), Some(now.plus(ms(200))));
}



#[test]
fn deadline_not_consumed_before_it_is_ripe() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(500))),
            reason: DemandReason::BusyLogo,
        },
        now,
    );
    let early = c.begin_frame(win(1), tick_at(now.plus(ms(100))));
    assert_eq!(early.work, Invalidation::None);
    assert_eq!(c.next_wake_deadline(), Some(now.plus(ms(500))));
    let ripe = c.begin_frame(win(1), tick_at(now.plus(ms(500))));
    assert_eq!(
        ripe.work,
        Invalidation::CompositeOnly
    );
    assert_eq!(c.next_wake_deadline(), None);
}

#[test]
fn late_tick_consumes_backlog_as_one_plan() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(100))),
            reason: DemandReason::BusyLogo,
        },
        now,
    );
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::Repaint,
            cadence: Cadence::At(now.plus(ms(200))),
            reason: DemandReason::FiniteEffect,
        },
        now,
    );
    // The tick arrives far after both deadlines: one plan, no backlog left.
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(5000))));
    assert_eq!(
        plan.work,
        Invalidation::Repaint
    );
    assert_eq!(c.next_wake_deadline(), None);
    let next = c.begin_frame(win(1), tick_at(now.plus(ms(5016))));
    assert_eq!(next.work, Invalidation::None);
}

#[test]
fn occluded_window_retains_demand_and_does_not_present() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.set_occluded(win(1), true);
    assert_eq!(
        c.submit_demand(win(1), composite_overlay(), now),
        PacingAction::Sleep
    );
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert!(!plan.should_present());
    assert_eq!(plan.work, Invalidation::None);
    // Demand survives occlusion.
    assert_eq!(
        c.active_reasons(win(1)),
        vec![DemandReason::BusyLogo]
    );
    // Occluded windows contribute no wake deadline.
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(100))),
            reason: DemandReason::FiniteEffect,
        },
        now,
    );
    assert_eq!(c.next_wake_deadline(), None);
}

#[test]
fn max_rate_phase_survives_interleaved_commits() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    let rate = NonZeroU16::new(10).unwrap(); // 100 ms period
    let ambient = |c: &mut FrameCoordinator, at: EventTime| {
        c.submit_demand(
            win(1),
            FrameDemand {
                invalidation: Invalidation::CompositeOnly,
                cadence: Cadence::MaxRate(rate),
                reason: DemandReason::BusyLogo,
            },
            at,
        )
    };

    // First submission fires immediately and anchors the grid at now+100ms.
    assert_eq!(ambient(&mut c, now), PacingAction::RequestRedraw);
    let _ = c.begin_frame(win(1), tick_at(now.plus(ms(1))));

    // Standing resubmission lands on the anchor.
    assert_eq!(
        ambient(&mut c, now.plus(ms(2))),
        PacingAction::WakeAt(now.plus(ms(100)))
    );

    // An editor commit interleaves at t+30ms and renders its own frame.
    c.submit_demand(win(1), editor_commit(), now.plus(ms(30)));
    let commit_plan = c.begin_frame(win(1), tick_at(now.plus(ms(31))));
    assert_eq!(commit_plan.work, Invalidation::Repaint);

    // The ambient deadline is still the original grid point, not 30ms+100ms.
    assert_eq!(c.next_wake_deadline(), Some(now.plus(ms(100))));

    // Consuming the ambient tick advances the anchor by a whole period.
    let ambient_plan = c.begin_frame(win(1), tick_at(now.plus(ms(101))));
    assert_eq!(
        ambient_plan.work,
        Invalidation::CompositeOnly
    );
    assert_eq!(
        ambient(&mut c, now.plus(ms(102))),
        PacingAction::WakeAt(now.plus(ms(200)))
    );
}

#[test]
fn an_immediate_frame_preserves_the_same_reasons_one_shot_deadline() {
    let now = t0();
    let at = now.plus(ms(10));
    let later = FrameDemand { cadence: Cadence::At(at), ..composite_overlay() };
    for cadence in [Cadence::NextPresentation, Cadence::MaxRate(NonZeroU16::new(24).unwrap())] {
        let mut c = FrameCoordinator::new();
        assert_eq!(c.submit_demand(win(1), later, now), PacingAction::WakeAt(at));
        let immediate = FrameDemand { cadence, ..composite_overlay() };
        assert_eq!(c.submit_demand(win(1), immediate, now), PacingAction::RequestRedraw);
        assert!(c.begin_frame(win(1), tick_at(now)).should_present());
        assert_eq!(c.service_deadlines(at).redraw, [win(1)]);
        assert!(c.begin_frame(win(1), tick_at(at)).reasons.contains(later.reason));
    }
}

#[test]
fn changing_max_rate_reanchors_without_waiting_for_the_old_period() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    let demand = |rate| FrameDemand {
        invalidation: Invalidation::CompositeOnly,
        cadence: Cadence::MaxRate(NonZeroU16::new(rate).unwrap()),
        reason: DemandReason::BusyLogo,
    };

    assert_eq!(
        c.submit_demand(win(1), demand(1), now),
        PacingAction::RequestRedraw
    );
    let _ = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert_eq!(
        c.submit_demand(win(1), demand(1), now.plus(ms(2))),
        PacingAction::WakeAt(now.plus(Duration::from_secs(1)))
    );

    let changed_at = now.plus(ms(10));
    assert_eq!(
        c.submit_demand(win(1), demand(24), changed_at),
        PacingAction::RequestRedraw
    );
    let _ = c.begin_frame(win(1), tick_at(changed_at.plus(ms(1))));
    let next = changed_at.plus(Duration::from_secs_f64(1.0 / 24.0));
    assert_eq!(
        c.submit_demand(win(1), demand(24), changed_at.plus(ms(2))),
        PacingAction::WakeAt(next)
    );
    assert_eq!(c.next_wake_deadline(), Some(next));
}

#[test]
fn max_rate_preserves_its_phase_after_a_year_of_missed_frames() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    let rate = std::num::NonZeroU16::new(1).unwrap();
    let demand = FrameDemand {
        invalidation: Invalidation::CompositeOnly,
        cadence: Cadence::MaxRate(rate),
        reason: DemandReason::BusyLogo,
    };

    c.submit_demand(win(1), demand, now);
    let _ = c.begin_frame(win(1), tick_at(now));

    let resumed_at = now
        .plus(Duration::from_hours(365 * 24))
        .plus(Duration::from_millis(250));
    assert_eq!(
        c.submit_demand(win(1), demand, resumed_at),
        PacingAction::RequestRedraw
    );
    let _ = c.begin_frame(win(1), tick_at(resumed_at));
    let next = match c.submit_demand(win(1), demand, resumed_at.plus(Duration::from_nanos(1))) {
        PacingAction::WakeAt(next) => next,
        action => panic!("expected a phase-aligned deadline after resume, got {action:?}"),
    };

    assert_eq!(
        next,
        resumed_at.plus(Duration::from_millis(750)),
        "missed frames must advance on the original phase grid, not re-anchor at resume time"
    );
}

#[test]
fn late_reconciliation_consumes_the_expired_schedule_exactly_once() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    let demand = FrameDemand {
        invalidation: Invalidation::CompositeOnly,
        cadence: Cadence::MaxRate(std::num::NonZeroU16::new(1).unwrap()),
        reason: DemandReason::BusyLogo,
    };

    assert_eq!(
        c.submit_demand(win(1), demand, now),
        PacingAction::RequestRedraw
    );
    let _ = c.begin_frame(win(1), tick_at(now));
    assert_eq!(
        c.submit_demand(win(1), demand, now.plus(ms(100))),
        PacingAction::WakeAt(now.plus(Duration::from_secs(1)))
    );

    let late = now.plus(Duration::from_millis(1_250));
    assert_eq!(
        c.submit_demand(win(1), demand, late),
        PacingAction::RequestRedraw
    );
    let plan = c.begin_frame(win(1), tick_at(late));
    assert!(plan.reasons.contains(DemandReason::BusyLogo));
    assert_eq!(
        c.submit_demand(win(1), demand, late.plus(Duration::from_nanos(1))),
        PacingAction::WakeAt(now.plus(Duration::from_secs(2))),
        "the expired scheduled record must not be consumed twice or re-anchor the phase"
    );
}

#[test]
fn commit_wakes_immediately_despite_future_deadline() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(400))),
            reason: DemandReason::BusyLogo,
        },
        now,
    );
    // The commit does not wait for the 400ms deadline.
    assert_eq!(
        c.submit_demand(win(1), editor_commit(), now.plus(ms(10))),
        PacingAction::RequestRedraw
    );
}

#[test]
fn windows_are_independent() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    assert!(c.request_pending(win(1)));
    assert!(!c.request_pending(win(2)));
    c.submit_demand(
        win(2),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(300))),
            reason: DemandReason::ShaderSurface,
        },
        now,
    );
    // Window 1's tick consumes only window 1's demand.
    let plan1 = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert_eq!(plan1.work, Invalidation::CompositeOnly);
    assert_eq!(plan1.reasons.iter().collect::<Vec<_>>(), vec![DemandReason::BusyLogo]);
    assert_eq!(c.next_wake_deadline(), Some(now.plus(ms(300))));
    let plan2 = c.begin_frame(win(2), tick_at(now.plus(ms(300))));
    assert_eq!(plan2.work, Invalidation::CompositeOnly);
    assert_eq!(plan2.reasons.iter().collect::<Vec<_>>(), vec![DemandReason::ShaderSurface]);
}

#[test]
fn demand_submitted_during_render_requests_followup() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    // New demand arrives while the frame is being rendered.
    c.submit_demand(win(1), editor_commit(), now.plus(ms(2)));
    // request_pending was set again by the mid-render submit; finish_frame
    // must not request twice but the demand must survive.
    let action = c.finish_frame(win(1), &plan, SubmissionResult::Submitted, now.plus(ms(3)));
    assert_eq!(action, PacingAction::Sleep);
    let next = c.begin_frame(win(1), tick_at(now.plus(ms(17))));
    assert_eq!(next.work, Invalidation::Repaint);
}

#[test]
fn timeout_backs_off_instead_of_retrying_immediately() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    let action = c.finish_frame(win(1), &plan, SubmissionResult::Timeout, now.plus(ms(2)));
    match action {
        PacingAction::WakeAt(at) => assert!(at > now.plus(ms(2))),
        other => panic!("expected bounded backoff, got {other:?}"),
    }
    assert!(!c.request_pending(win(1)));
    // The retry survives as a scheduled deadline and delivers the work.
    let deadline = c.next_wake_deadline().expect("recovery deadline");
    assert!(deadline > now.plus(ms(2)));
    let retry = c.begin_frame(win(1), tick_at(deadline));
    assert_eq!(
        retry.work,
        Invalidation::CompositeOnly
    );
}

#[test]
fn awaiting_content_sleeps_until_a_content_producer_submits_new_demand() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), editor_commit(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));

    let action = c.finish_frame(
        win(1),
        &plan,
        SubmissionResult::AwaitingContent,
        now.plus(ms(2)),
    );

    assert_eq!(action, PacingAction::Sleep);
    assert_eq!(c.active_reasons(win(1)), Vec::new());
    assert_eq!(c.next_wake_deadline(), None);
    assert_eq!(
        c.submit_demand(win(1), editor_commit(), now.plus(ms(3))),
        PacingAction::RequestRedraw
    );
}

#[test]
fn surface_lost_requeues_full_repaint() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    let action = c.finish_frame(
        win(1),
        &plan,
        SubmissionResult::SurfaceLost,
        now.plus(ms(2)),
    );
    assert_eq!(action, PacingAction::RequestRedraw);
    let next = c.begin_frame(win(1), tick_at(now.plus(ms(10))));
    assert_eq!(
        next.work,
        Invalidation::Repaint
    );
}

#[test]
fn skipped_present_requeues_work() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), editor_commit(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert_eq!(plan.work, Invalidation::Repaint);
    let action = c.finish_frame(win(1), &plan, SubmissionResult::Skipped, now.plus(ms(2)));
    assert_eq!(action, PacingAction::RequestRedraw);
    let next = c.begin_frame(win(1), tick_at(now.plus(ms(17))));
    assert_eq!(next.work, Invalidation::Repaint);
}

#[test]
fn retract_withdraws_standing_deadline() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(250))),
            reason: DemandReason::BusyLogo,
        },
        now,
    );
    assert_eq!(c.next_wake_deadline(), Some(now.plus(ms(250))));
    c.retract(win(1), DemandReason::BusyLogo);
    assert_eq!(c.next_wake_deadline(), None);
}

#[test]
fn set_occluded_issues_single_recovery() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    // Exposure with demand issues one recovery.
    c.submit_demand(win(1), composite_overlay(), now);
    assert_eq!(c.set_occluded(win(1), true), PacingAction::Sleep);
    assert!(!c.is_eligible(win(1)));
    // No wake deadline while occluded even with a scheduled demand.
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(50))),
            reason: DemandReason::FiniteEffect,
        },
        now,
    );
    assert_eq!(c.next_wake_deadline(), None);
    // Exposure issues exactly one recovery request, then goes quiet.
    assert_eq!(c.set_occluded(win(1), false), PacingAction::RequestRedraw);
    assert!(c.is_eligible(win(1)));
    assert_eq!(c.set_occluded(win(1), false), PacingAction::Sleep);
}

#[test]
fn removed_window_contributes_nothing() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(100))),
            reason: DemandReason::BusyLogo,
        },
        now,
    );
    c.remove_window(win(1));
    assert_eq!(c.next_wake_deadline(), None);
    assert_eq!(c.active_reasons(win(1)), Vec::new());
}

#[test]
fn a_platform_redraw_presents_with_an_explicit_reason() {
    // A window-system RedrawRequested (expose, resize, first map) or a direct
    // request_redraw from device-lost recovery carries no coordinator demand.
    // The surface must still be repainted, so the plan presents -- and names
    // why, per architectural invariant 12 (every scheduled frame has at least
    // one inspectable demand reason).
    let mut c = FrameCoordinator::new();
    let now = t0();
    let planned = c.begin_frame(win(1), tick_at(now));
    assert!(!planned.should_present(), "no demand explains this tick");
    assert!(planned.reasons.is_empty());

    let plan = c.platform_redraw_plan(win(1), tick_at(now), false);
    assert!(plan.should_present());
    assert_eq!(
        plan.work,
        Invalidation::Repaint,
        "nothing survives a surface invalidation, so the repaint is full"
    );
    assert_eq!(
        plan.reasons.iter().collect::<Vec<_>>(),
        vec![DemandReason::PlatformRedraw]
    );
}

#[test]
fn a_platform_redraw_presents_nothing_while_ineligible() {
    // An occluded surface shows nothing; a platform redraw for it is still not
    // a licence to present.
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.set_occluded(win(1), true);
    let plan = c.platform_redraw_plan(win(1), tick_at(now), false);
    assert!(!plan.should_present());
    assert_eq!(plan.work, Invalidation::None);
    assert!(plan.reasons.is_empty());
}

#[test]
fn a_planned_frame_with_real_demand_never_reaches_the_platform_redraw_path() {
    // Attribution must not upgrade work: a tick carrying a pending
    // composite-only overlay demand plans that work, so the caller never falls through
    // to the full repaint and the retained-static fast path keeps engaging.
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert!(plan.should_present());
    assert_eq!(
        plan.work,
        Invalidation::CompositeOnly
    );
    assert_eq!(
        plan.reasons.iter().collect::<Vec<_>>(),
        vec![DemandReason::BusyLogo]
    );
}

#[test]
fn demand_reason_names_are_an_explicit_golden_in_index_order() {
    // The names are the diagnostics vocabulary (/metrics frame.demand_reasons),
    // so reordering or renaming a reason silently reinterprets recorded
    // captures. Spelled out rather than derived from the enum.
    assert_eq!(
        DemandReason::ALL
            .into_iter()
            .map(DemandReason::name)
            .collect::<Vec<_>>(),
        vec![
            "finite_effect",
            "shader_surface",
            "expose",
            "platform_redraw",
            "redisplay",
            "busy_logo",
            "external_surface",
        ]
    );
    assert_eq!(DemandReason::COUNT, 7);
}

#[test]
fn demand_reason_indices_are_dense() {
    let mut seen = [false; DemandReason::COUNT];
    for reason in DemandReason::ALL {
        assert!(!seen[reason.index()], "duplicate index for {reason:?}");
        seen[reason.index()] = true;
    }
    assert!(
        seen.iter().all(|s| *s),
        "DemandReason::ALL must list every reason exactly once"
    );
}

#[test]
fn plan_attributes_the_frame_to_its_driving_reasons() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    c.submit_demand(win(1), editor_commit(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert!(plan.reasons.contains(DemandReason::BusyLogo));
    assert!(plan.reasons.contains(DemandReason::Redisplay));
    assert_eq!(
        plan.reasons.iter().collect::<Vec<_>>(),
        vec![DemandReason::Redisplay, DemandReason::BusyLogo]
    );
    // Consumed demand is not re-attributed to the next frame.
    let next = c.begin_frame(win(1), tick_at(now.plus(ms(2))));
    assert!(next.reasons.is_empty());
}

#[test]
fn an_ambient_24_hz_demand_attributes_every_frame_it_drives() {
    // One standing MaxRate demand paces a frame per period, and each of
    // those frames names it.
    let mut c = FrameCoordinator::new();
    let now = t0();
    let cycle = FrameDemand {
        invalidation: Invalidation::CompositeOnly,
        cadence: Cadence::MaxRate(std::num::NonZeroU16::new(24).unwrap()),
        reason: DemandReason::BusyLogo,
    };
    let mut attributed = 0;
    for i in 0..10 {
        let at = now.plus(ms(42 * i));
        c.submit_demand(win(1), cycle, at);
        let plan = c.begin_frame(win(1), tick_at(at));
        if plan.reasons.contains(DemandReason::BusyLogo) {
            attributed += 1;
        }
    }
    assert_eq!(attributed, 10);
}

#[test]
fn an_elapsed_recovery_deadline_becomes_a_redraw_request() {
    // GNU never uses a ripe deadline as a select timeout: timer_check runs
    // every ripe timer and only then returns the wait (keyboard.c:4911-4945,
    // consumed as the pselect timeout at process.c:5490). Our loop's wake
    // deadline must obey the same rule, because a deadline nobody converts
    // into work is armed again on the next pass -- already elapsed -- and the
    // loop then spins at zero wait forever.
    //
    // A present that produced nothing schedules a bounded Expose retry, and
    // Expose has no producer in the demand reconciliation: servicing the
    // deadline is the only thing that can turn it into a frame.
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), composite_overlay(), now);
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    c.finish_frame(win(1), &plan, SubmissionResult::Timeout, now.plus(ms(2)));

    let woke = now.plus(ms(60));
    // The state that produced the spin: an elapsed deadline sitting in the
    // schedule with nothing to convert it into a frame.
    assert!(
        c.next_wake_deadline()
            .is_some_and(|at| at <= woke),
        "the retry deadline has come due"
    );
    let service = c.service_deadlines(woke);
    assert_eq!(
        service.redraw,
        vec![win(1)],
        "the ripe retry must be driven into one platform redraw request"
    );
    assert_eq!(
        service.wake,
        LoopWake::Idle,
        "nothing is left to wait for once the retry has been serviced"
    );

    // And the work survives to the frame that request delivers.
    let retry = c.begin_frame(win(1), tick_at(woke));
    assert_eq!(
        retry.work,
        Invalidation::CompositeOnly
    );
}

#[test]
fn servicing_never_leaves_an_elapsed_wake_deadline() {
    // The structural invariant the busy-spin violated: whatever the loop is
    // told to wait for is strictly in the future, so `WaitUntil` can never
    // degenerate into a zero wait. Asserted over every deadline-bearing
    // cadence, serviced repeatedly at times well past all of them.
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::Repaint,
            cadence: Cadence::At(now.plus(ms(10))),
            reason: DemandReason::Redisplay,
        },
        now,
    );
    c.submit_demand(
        win(2),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::MaxRate(std::num::NonZeroU16::new(60).unwrap()),
            reason: DemandReason::BusyLogo,
        },
        now,
    );
    let plan = c.begin_frame(win(2), tick_at(now));
    c.finish_frame(win(2), &plan, SubmissionResult::Timeout, now);

    for step in [500u64, 1_000, 5_000] {
        let woke = now.plus(ms(step));
        let service = c.service_deadlines(woke);
        if let LoopWake::At(deadline) = service.wake {
            assert!(
                deadline.event_time() > woke,
                "a serviced wake deadline must be strictly in the future"
            );
        }
    }
}

#[test]
fn a_ripe_at_demand_does_not_leave_its_old_deadline_behind() {
    // Submitting Cadence::At in the future records a deadline; submitting the
    // same reason again once that instant has passed fires it immediately.
    // The stale record must go with it -- otherwise it stays ripe forever in
    // the schedule and every pass re-arms an already-elapsed wake. This is the
    // same hazard the MaxRate expired-anchor branch clears explicitly.
    let mut c = FrameCoordinator::new();
    let now = t0();
    let at = now.plus(ms(10));
    let demand = FrameDemand {
        invalidation: Invalidation::CompositeOnly,
        cadence: Cadence::At(at),
        reason: DemandReason::BusyLogo,
    };
    assert_eq!(
        c.submit_demand(win(1), demand, now),
        PacingAction::WakeAt(at)
    );
    assert_eq!(
        c.submit_demand(win(1), demand, at.plus(ms(1))),
        PacingAction::RequestRedraw
    );
    assert_eq!(
        c.next_wake_deadline(),
        None,
        "the deadline that just fired must not stay in the schedule"
    );
}

// =======================================================================
// One observation per about_to_wait pass
// =======================================================================
//
// The event loop used to read the clock four separate times in a single pass:
// once for stats, once for media, once for cursor ticks, once for scheduling.
// Servicing now happens at the pass's own timestamp, which is earlier than the
// separate read it replaced. These tests pin the consequence: a deadline that
// falls inside the collapsed window is deferred by exactly one pass and the
// loop is armed to wake for it — it is never dropped, and the loop never spins.

#[test]
fn a_deadline_just_after_the_service_time_defers_and_arms_the_wake() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    let deadline = now.plus(ms(5));

    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(deadline),
            reason: DemandReason::BusyLogo,
        },
        now,
    );

    // Serviced before it is due: no redraw, but the loop is told to wake at
    // exactly the deadline rather than sleeping past it.
    let service = c.service_deadlines(now.plus(ms(4)));
    assert!(service.redraw.is_empty(), "not ripe yet");
    assert_eq!(service.wake, LoopWake::At(FutureDeadline(deadline)));
}

#[test]
fn the_deferred_deadline_is_serviced_on_the_next_pass() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    let deadline = now.plus(ms(5));

    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(deadline),
            reason: DemandReason::BusyLogo,
        },
        now,
    );

    let early = c.service_deadlines(now.plus(ms(4)));
    assert!(early.redraw.is_empty());

    let ripe = c.service_deadlines(deadline);
    assert_eq!(ripe.redraw, vec![win(1)], "deferred, never dropped");
    assert_eq!(ripe.wake, LoopWake::Idle, "and not rearmed once consumed");
}

#[test]
fn servicing_twice_at_one_timestamp_is_idempotent() {
    // Servicing again at the *same* timestamp must find nothing ripe.
    let mut c = FrameCoordinator::new();
    let now = t0();

    c.submit_demand(
        win(1),
        FrameDemand {
            invalidation: Invalidation::CompositeOnly,
            cadence: Cadence::At(now.plus(ms(5))),
            reason: DemandReason::BusyLogo,
        },
        now,
    );

    let first = c.service_deadlines(now.plus(ms(5)));
    assert_eq!(first.redraw, vec![win(1)]);
    let second = c.service_deadlines(now.plus(ms(5)));
    assert!(
        second.redraw.is_empty(),
        "nothing ripe survives one service"
    );
}

#[test]
fn a_scene_drawn_by_either_path_closes_the_slot_for_a_period() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let t = t0();
    assert!(c.scene_slot_open(w, t, PACED), "the first scene draws at once");
    c.scene_drawn(w, t, ms(16));
    assert!(!c.scene_slot_open(w, t.plus(ms(8)), PACED), "the next takes the platform's pace");
    // That one draws on the callback, and spends the slot as a direct draw does.
    c.scene_drawn(w, t.plus(ms(17)), ms(16));
    assert!(!c.scene_slot_open(w, t.plus(ms(18)), PACED), "a scene right after it waits too");
    assert!(c.scene_slot_open(w, t.plus(ms(33)), PACED), "the period over, a scene draws at once");
    c.set_occluded(w, true);
    assert!(!c.scene_slot_open(w, t.plus(ms(60)), PACED), "a window not shown has no slot");
}

/// A key's scene on a surface whose newest image replaces a queued one.
const KEY_ON_MAILBOX: SceneArrival = SceneArrival { input: true, replaces_queued: true };
/// A key's scene on a FIFO surface.
const KEY_ON_FIFO: SceneArrival = SceneArrival { input: true, replaces_queued: false };
/// A scene no key caused (a timer, process output), on a mailbox surface.
const PACED: SceneArrival = SceneArrival { input: false, replaces_queued: true };

#[test]
fn a_keys_scene_right_after_a_drawn_scene_draws_at_once() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let t = t0();
    c.scene_drawn(w, t, ms(8));
    assert!(c.scene_slot_open(w, t.plus(ms(3)), KEY_ON_MAILBOX), "a key 3 ms later does not wait for the refresh");
    assert!(!c.scene_slot_open(w, t.plus(ms(3)), PACED), "a scene no key caused still waits");
}

#[test]
fn a_burst_of_keys_draws_each_scene_as_it_arrives() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let t = t0();
    c.scene_drawn(w, t, ms(8));
    for n in 1..=5 {
        let at = t.plus(Duration::from_micros(1_500 * n));
        assert!(c.scene_slot_open(w, at, KEY_ON_MAILBOX), "key {n} draws as it arrives");
        c.scene_drawn(w, at, ms(8));
    }
    // Each early draw spent the slot: what follows the burst takes the pace.
    assert!(!c.scene_slot_open(w, t.plus(ms(9)), PACED));
    assert!(c.scene_slot_open(w, t.plus(ms(16)), PACED));
}

#[test]
fn a_keys_scene_on_fifo_waits_for_the_slot() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let t = t0();
    c.scene_drawn(w, t, ms(8));
    // A second present inside the refresh would queue behind the first, and
    // the next acquire would wait for the refresh on the render thread.
    assert!(!c.scene_slot_open(w, t.plus(ms(3)), KEY_ON_FIFO));
    assert!(c.scene_slot_open(w, t.plus(ms(8)), KEY_ON_FIFO));
}

#[test]
fn a_keys_scene_does_not_draw_in_a_window_not_shown() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let t = t0();
    c.set_occluded(w, true);
    assert!(!c.scene_slot_open(w, t, KEY_ON_MAILBOX));
}

/// A scene drawn ahead of a redraw the coordinator had asked for does that
/// redraw's work: the platform's tick, when it comes, finds nothing due and
/// nothing dirty, and draws nothing.
#[test]
fn a_tick_whose_work_a_scene_drew_ahead_draws_nothing() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let now = t0();
    assert_eq!(c.submit_demand(w, composite_overlay(), now), PacingAction::RequestRedraw);
    assert!(c.request_pending(w), "the cursor's redraw is asked for");
    c.submit_demand(w, editor_commit(), now);
    assert!(c.begin_frame(w, tick_at(now)).should_present(), "the scene draws, the cursor with it");
    c.tick_served_ahead(w);
    let later = now.plus(ms(4));
    assert!(!c.begin_frame(w, tick_at(later)).should_present());
    assert!(!c.platform_redraw_plan(w, tick_at(later), false).should_present(), "the tick asked for was served");
    let unexplained = now.plus(ms(30));
    assert!(!c.begin_frame(w, tick_at(unexplained)).should_present());
    assert!(c.platform_redraw_plan(w, tick_at(unexplained), false).should_present(), "the next is the platform's own");
}

/// A window made dirty meanwhile (a text animation, a pane, a resize: each
/// asks the window directly) still has its tick drawn in full.
#[test]
fn a_dirty_window_still_draws_the_tick_a_scene_drew_ahead_of() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let now = t0();
    c.submit_demand(w, composite_overlay(), now);
    c.begin_frame(w, tick_at(now));
    c.tick_served_ahead(w);
    let later = now.plus(ms(4));
    assert!(!c.begin_frame(w, tick_at(later)).should_present());
    assert!(c.platform_redraw_plan(w, tick_at(later), true).should_present());
}

/// A tick that has work of its own spends what a scene drew ahead of it.
#[test]
fn a_tick_with_work_spends_the_served_redraw() {
    let mut c = FrameCoordinator::new();
    let w = win(1);
    let now = t0();
    c.tick_served_ahead(w);
    c.submit_demand(w, composite_overlay(), now);
    assert!(c.begin_frame(w, tick_at(now)).should_present());
    let later = now.plus(ms(9));
    assert!(!c.begin_frame(w, tick_at(later)).should_present());
    assert!(c.platform_redraw_plan(w, tick_at(later), false).should_present());
}

#[test]
fn an_external_surface_write_draws_the_tick_a_scene_drew_ahead_of() {
    let mut c = FrameCoordinator::new();
    let now = t0();
    c.submit_demand(win(1), editor_commit(), now);
    c.tick_served_ahead(win(1));
    let written = FrameDemand {
        invalidation: Invalidation::Repaint,
        cadence: Cadence::NextPresentation,
        reason: DemandReason::ExternalSurface,
    };
    assert_eq!(c.submit_demand(win(1), written, now), PacingAction::Sleep, "the redraw already asked serves it");
    let plan = c.begin_frame(win(1), tick_at(now.plus(ms(1))));
    assert!(plan.should_present());
    assert!(plan.reasons.contains(DemandReason::ExternalSurface));
}
