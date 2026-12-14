use super::*;
use crate::model::{assert_xyz, gpu::RawPick};

/// §6.2 trace 1 through the store: one `R{nil}` at the orbit's start, a
/// `View` at release, then `R{t}` once presented.
#[test]
fn an_orbit_reports_once_and_settles_with_a_view() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let hit = centre_hit();
    assert!(store.press(W, hit, (100.0, 100.0)));
    assert!(store.motion(W, (102.0, 101.0)), "consumed below threshold");
    assert!(!store.has_dirty(), "no orbit yet");
    assert!(store.motion(W, (110.0, 100.0)));
    assert!(store.motion(W, (120.0, 96.0)));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    let view = store.view(5).unwrap();
    // 20 px right, 4 px up from the press, 0.5 degree per pixel, wrapped.
    assert_eq!((view.yaw, view.pitch), (10.0, 358.0));
    shown(&mut store, &mut host);
    assert!(store.take_events().is_empty(), "interacting");
    store.release(W, Some(hit), Instant::now(), &mut host);
    assert_eq!(kinds(&store.take_events()), ["View{3}", "R{true,3,0}"]);
    assert!(host.picks.is_empty(), "an orbit does not pick");
}

#[test]
fn focus_loss_mid_orbit_keeps_the_orbit_and_reports_it() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let hit = centre_hit();
    store.press(W, hit, (0.0, 0.0));
    store.motion(W, (10.0, 0.0));
    store.cancel_capture();
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}", "View{2}"]);
    assert_eq!(store.view(5), Some(ModelView::new(5.0, 0.0, 1.0)));
}

#[test]
fn wheel_zooms_and_settles_on_the_quiet_deadline() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let t0 = Instant::now();
    assert!(store.wheel(5, 1, t0));
    assert!(store.wheel(5, 1, t0 + Duration::from_millis(100)));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    assert!((store.view(5).unwrap().zoom - 1.21).abs() < 1e-12);
    shown(&mut store, &mut host);
    store.tick(t0 + Duration::from_millis(200), Some(&mut host));
    assert!(store.take_events().is_empty(), "quiet not yet elapsed");
    assert_eq!(store.next_deadline(t0), Some(t0 + Duration::from_millis(250)));
    store.tick(t0 + Duration::from_millis(260), Some(&mut host));
    assert_eq!(kinds(&store.take_events()), ["View{3}", "R{true,3,0}"]);
}

#[test]
fn a_click_picks_the_presented_snapshot() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let hit = GlyphHit {
        id: 5,
        u: 0.25,
        v: 0.5,
    };
    let t0 = Instant::now();
    store.press(W, hit, (5.0, 5.0));
    store.release(W, Some(hit), t0, &mut host);
    assert_eq!(host.picks.len(), 1);
    assert_eq!(host.picks[0].texel, (16, 16));
    assert_eq!(host.picks[0].size_px, (64, 32));
    // The model changes before the answer: the pick still names what was
    // presented (rev 1), so Lisp can drop it as stale.
    store.update(5, 4, ModelChange::View(ModelView::default()), Some(&mut host));
    store.take_events();
    host.pick_answer = Some(PickPoll::Done(RawPick {
        hit: Some((3, [0.25, 0.25, 0.5])),
    }));
    store.tick(t0, Some(&mut host));
    let events = store.take_events();
    assert_eq!(kinds(&events), ["Pick{1,0,true}"]);
    let ModelEvent::Pick { hit: Some(hit), .. } = &events[0].1 else {
        unreachable!()
    };
    // Global face 3 is mesh 1's face 1 (two faces per quad).
    assert_eq!((hit.mesh, hit.face), (1, 1));
    // Face 1 fans (v0, v2, v3) = (-1,-1), (1,1), (-1,1).
    assert_xyz(hit.point, [-0.5, 0.5, 0.0]);
}

#[test]
fn a_release_off_the_model_or_after_drag_does_not_pick() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    let hit = centre_hit();
    store.press(W, hit, (5.0, 5.0));
    store.release(W, None, Instant::now(), &mut host);
    assert!(host.picks.is_empty());
}

#[test]
fn a_pick_times_out_and_its_late_answer_is_dropped() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let hit = centre_hit();
    let t0 = Instant::now();
    store.press(W, hit, (5.0, 5.0));
    store.release(W, Some(hit), t0, &mut host);
    store.tick(t0 + PICK_TIMEOUT, Some(&mut host));
    assert_eq!(kinds(&store.take_events()), ["Error{None}"]);
    // A second click waits for the first mapping to return.
    store.press(W, hit, (5.0, 5.0));
    store.release(W, Some(hit), t0 + PICK_TIMEOUT, &mut host);
    assert_eq!(host.picks.len(), 1);
    host.pick_answer = Some(PickPoll::Done(RawPick { hit: None }));
    store.tick(t0 + PICK_TIMEOUT, Some(&mut host));
    assert!(store.take_events().is_empty(), "late answer dropped");
    assert_eq!(host.picks.len(), 2, "the queued click starts");
}

#[test]
fn destroy_during_a_pick_and_a_load_releases_everything() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    let hit = centre_hit();
    store.press(W, hit, (5.0, 5.0));
    store.release(W, Some(hit), Instant::now(), &mut host);
    store.free(5, Some(&mut host));
    assert!(host.log.ends_with(&["free 5".to_owned()]));
    assert!(!store.contains(5));
    store.take_events();
    host.pick_answer = Some(PickPoll::Done(RawPick { hit: None }));
    store.tick(Instant::now(), Some(&mut host));
    assert!(store.take_events().is_empty());
    // A load result arriving after free is dropped.
    store.loaded(
        LoadResult {
            id: 5,
            token: 1,
            outcome: Ok(scene()),
        },
        Some(&mut host),
    );
    assert!(!store.contains(5));
}

/// A wheel burst that goes quiet while an orbit is still held settles
/// nothing: one `View` and the readiness follow the release (here outside
/// the glyph), not the wheel deadline.
#[test]
fn a_wheel_quiet_deadline_during_a_held_orbit_does_not_settle_it() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let t0 = Instant::now();
    assert!(store.press(W, centre_hit(), (100.0, 100.0)));
    assert!(store.motion(W, (110.0, 100.0)));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    assert!(store.wheel(5, 1, t0));
    // The wheel's revision is presented before its quiet deadline.
    shown(&mut store, &mut host);
    assert!(store.take_events().is_empty(), "interacting");
    store.tick(t0 + WHEEL_QUIET + Duration::from_millis(10), Some(&mut host));
    assert!(
        store.take_events().is_empty(),
        "the orbit is still held: no View, no readiness"
    );
    assert!(store.motion(W, (120.0, 100.0)), "the capture survives");
    shown(&mut store, &mut host);
    assert!(store.take_events().is_empty(), "still interacting");
    // Released outside the glyph: the orbit ends, and with it the last
    // active reason.
    store.release(W, None, t0 + Duration::from_millis(400), &mut host);
    assert_eq!(kinds(&store.take_events()), ["View{4}", "R{true,4,0}"]);
    assert!(host.picks.is_empty());
}

/// An orbit released during a wheel burst does not end the burst: the
/// wheel's quiet deadline still stands, and its expiry settles both.
#[test]
fn releasing_an_orbit_during_a_wheel_burst_waits_for_the_quiet_deadline() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let t0 = Instant::now();
    assert!(store.wheel(5, 1, t0));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    assert!(store.press(W, centre_hit(), (100.0, 100.0)));
    assert!(store.motion(W, (110.0, 100.0)));
    // Everything is presented before the wheel deadline.
    shown(&mut store, &mut host);
    assert!(store.take_events().is_empty(), "interacting");
    store.release(W, None, t0 + Duration::from_millis(50), &mut host);
    assert!(
        store.take_events().is_empty(),
        "the wheel burst is still active: no View, no readiness"
    );
    assert_eq!(
        store.next_deadline(t0 + Duration::from_millis(50)),
        Some(t0 + WHEEL_QUIET),
        "the wheel deadline survives the release"
    );
    store.tick(t0 + Duration::from_millis(100), Some(&mut host));
    assert!(store.take_events().is_empty(), "quiet not yet elapsed");
    store.tick(t0 + WHEEL_QUIET, Some(&mut host));
    assert_eq!(kinds(&store.take_events()), ["View{3}", "R{true,3,0}"]);
    assert_eq!(store.next_deadline(t0 + WHEEL_QUIET), None);
}

/// Wheel input that changes no camera (a sub-notch event, or a notch at
/// the zoom clamp) starts no interaction, but keeps a burst already
/// active alive: it settles a quiet period after the last input
/// (display-lane open item; pre-review NIT 3).
#[test]
fn wheel_input_without_a_zoom_change_keeps_a_burst_but_starts_none() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    store.update(
        5,
        1,
        ModelChange::View(ModelView {
            yaw: 0.0,
            pitch: 0.0,
            zoom: 64.0,
            target: [0.0; 3],
        }),
        Some(&mut host),
    );
    shown(&mut store, &mut host);
    store.take_events();
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    // A notch at the clamp, and a sub-notch event: consumed, no burst.
    assert!(store.wheel(5, 1, ms(0)));
    assert!(store.wheel(5, 0, ms(0)));
    assert!(store.take_events().is_empty(), "no R{{nil}} at the clamp");
    assert_eq!(store.next_deadline(ms(0)), None, "no burst started");

    // A burst zooming out; sub-notch input at 100 ms keeps it active.
    assert!(store.wheel(5, -1, ms(0)));
    assert_eq!(kinds(&store.take_events()), ["R{false,3,1}"]);
    assert!(store.wheel(5, 0, ms(100)));
    assert_eq!(store.next_deadline(ms(100)), Some(ms(100) + WHEEL_QUIET));
    shown(&mut store, &mut host);
    store.tick(ms(0) + WHEEL_QUIET, Some(&mut host));
    assert!(store.take_events().is_empty(), "the burst is still active");
    store.tick(ms(100) + WHEEL_QUIET, Some(&mut host));
    assert_eq!(kinds(&store.take_events()), ["View{3}", "R{true,3,1}"]);
}

/// A model failing mid-orbit ends its interaction with its `View` (design
/// §6.2: interacting lasts until its `View`), before `failed`.
#[test]
fn failing_mid_orbit_settles_the_interaction_with_a_view() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    assert!(store.press(W, centre_hit(), (0.0, 0.0)));
    assert!(store.motion(W, (10.0, 0.0)));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    host.refuse_render = true;
    store.render_dirty(&mut host);
    let events = kinds(&store.take_events());
    let view = events.iter().position(|e| e.starts_with("View"));
    let failed = events.iter().position(|e| e == "failed");
    assert!(view.is_some() && failed.is_some() && view < failed, "{events:?}");
    assert_eq!(
        events.iter().filter(|e| e.starts_with("View")).count(),
        1,
        "{events:?}"
    );
    assert!(!store.motion(W, (20.0, 0.0)), "the capture ended");
}

#[test]
fn shift_presses_pan_and_others_orbit_or_pass() {
    let shift = romacs_display_protocol::TransportModifierBit::Shift.mask();
    let ctrl = romacs_display_protocol::TransportModifierBit::Ctrl.mask();
    assert_eq!(ModelDrag::for_modifiers(0), Some(ModelDrag::Orbit));
    assert_eq!(ModelDrag::for_modifiers(shift), Some(ModelDrag::Pan));
    assert_eq!(ModelDrag::for_modifiers(ctrl), None);
    assert_eq!(ModelDrag::for_modifiers(shift | ctrl), None);
}

/// A pan drag moves the camera target, not the angles, and settles like
/// an orbit with one `View`; a press without travel still picks.
#[test]
fn a_pan_drag_moves_the_target_and_settles_with_a_view() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let hit = GlyphHit {
        id: 5,
        u: 0.5,
        v: 0.5,
    };
    assert!(store.press_as(W, hit, (100.0, 100.0), ModelDrag::Pan));
    assert!(store.motion(W, (102.0, 100.0)), "consumed below threshold");
    assert!(store.motion(W, (116.0, 100.0)));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    let view = store.view(5).unwrap();
    assert_eq!(
        (view.yaw, view.pitch, view.zoom),
        (0.0, 0.0, 1.0),
        "angles untouched"
    );
    // 16 px right on a 64x32 glyph: the shorter edge is 32 px.
    assert_eq!(view, ModelView::default().panned(16.0, 0.0, 32.0));
    assert!(view.target[0] < 0.0, "the target moves against the drag");
    store.release(W, Some(hit), Instant::now(), &mut host);
    assert_eq!(kinds(&store.take_events()), ["View{2}"]);
    assert!(host.picks.is_empty(), "a pan does not pick");
}
