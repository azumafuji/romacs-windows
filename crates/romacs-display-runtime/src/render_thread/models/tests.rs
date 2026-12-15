//! Model membership and presentation provenance through the render-thread
//! glue (design §6.2): the window events, presentations and pointer input
//! a native window delivers, observed on the ordered input channel; and
//! renderer loss published there at once (review MUST 9).

use std::time::{Duration, Instant};
use romacs_display_protocol::px;

use romacs_display_protocol::model::{ModelChange, ModelEvent, ModelMeshSpec, ModelView};
use romacs_renderer_wgpu::model::store::{GlyphHit, ModelGpuHost, ModelStatus};
use romacs_renderer_wgpu::model::{ModelDraw, ModelScene, PickPoll, PickRequest};

use super::RenderApp;
use crate::thread_comm::{EmacsComms, InputEvent, ThreadComms};

/// Records what the store asks of the GPU.
#[derive(Default)]
pub(super) struct FakeHost {
    pub draws: Vec<ModelDraw>,
    pub picks: Vec<PickRequest>,
}

impl ModelGpuHost for FakeHost {
    fn model_upload(
        &mut self,
        id: u32,
        _scene: &ModelScene,
        logical: (u32, u32),
        scale: f32,
    ) -> Result<(u32, u32), String> {
        self.model_resize(id, logical, scale)
    }
    fn model_resize(
        &mut self,
        _id: u32,
        logical: (u32, u32),
        scale: f32,
    ) -> Result<(u32, u32), String> {
        let scaled = |v| px::extent(px::of(v) * scale);
        Ok((scaled(logical.0), scaled(logical.1)))
    }
    fn model_render(&mut self, _id: u32, draw: &ModelDraw) -> Result<(), String> {
        self.draws.push(draw.clone());
        Ok(())
    }
    fn model_free(&mut self, _id: u32) {}
    fn model_pick_start(&mut self, _id: u32, request: &PickRequest) -> Result<(), String> {
        self.picks.push(*request);
        Ok(())
    }
    fn model_pick_poll(&mut self, _id: u32) -> PickPoll {
        PickPoll::Pending
    }
}

pub(super) const MODEL: u32 = 5;
/// Two top-level native windows.
pub(super) const A: u64 = 0xa;
pub(super) const B: u64 = 0xb;

pub(super) fn app_with_channel() -> (RenderApp, EmacsComms) {
    let comms = ThreadComms::new();
    let (emacs, render) = comms.split();
    let app = RenderApp::new(
        render,
        800,
        600,
        "test".to_string()
    );
    (app, emacs)
}

/// Model `MODEL` created from a real OBJ file and loaded through the real
/// loader thread, uploaded and drawn by `host`.
pub(super) fn with_ready_model(app: &mut RenderApp, host: &mut FakeHost) {
    create_model(app);
    finish_loading(app, host);
}

/// Model `MODEL` created from a real OBJ file: its load is queued on the
/// real loader thread, and it is still loading.
pub(super) fn create_model(app: &mut RenderApp) {
    let dir = std::env::temp_dir().join(format!(
        "romacs-model-runtime-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("quad.obj");
    std::fs::write(
        &path,
        b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\n",
    )
    .unwrap();
    app.models.create(
        MODEL,
        vec![ModelMeshSpec { path, sha256: None }],
        ModelView::default(),
        [0.0, 0.0, 0.0, 1.0],
        (64, 32),
    );
}

/// Wait for `MODEL`'s load, then upload and draw it with `host`.
pub(super) fn finish_loading(app: &mut RenderApp, host: &mut FakeHost) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.models.status(MODEL) == Some(ModelStatus::Loading) {
        assert!(Instant::now() < deadline, "model load timed out");
        std::thread::sleep(Duration::from_millis(2));
        app.models.poll_loads(Some(host as &mut dyn ModelGpuHost));
    }
    assert_eq!(app.models.status(MODEL), Some(ModelStatus::Ready));
    app.models.render_dirty(host);
    app.flush_model_events();
}

/// A Lisp request, as `handle_model_update` applies it.
pub(super) fn update(app: &mut RenderApp, host: &mut FakeHost, req: u64, change: ModelChange) {
    app.models.update(MODEL, req, change, Some(host));
    app.flush_model_events();
}

/// Every model event delivered so far, rendered compactly.
pub(super) fn delivered(emacs: &EmacsComms) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(event) = emacs.input_rx.try_recv() {
        if let InputEvent::Model { event, .. } = event {
            out.push(match event {
                ModelEvent::Readiness { current, rev, req } => {
                    format!("R{{{current},{rev},{req}}}")
                }
                ModelEvent::View { rev, .. } => format!("View{{{rev}}}"),
                ModelEvent::Error { req, .. } => format!("Error{{{req:?}}}"),
                ModelEvent::Pick { rev, .. } => format!("Pick{{{rev}}}"),
                other => other.kind().to_owned(),
            });
        }
    }
    out
}

pub(super) fn hit() -> GlyphHit {
    GlyphHit {
        id: MODEL,
        u: 0.5,
        v: 0.5,
    }
}

/// Window `window` fully renders a frame whose glyph passes composite the
/// model (as `render_pass` reports a full composition).
pub(super) fn present(app: &mut RenderApp, window: u64) {
    let picture = super::picture_of(
        Some(std::collections::HashSet::from([MODEL])),
        &app.model_picture(),
    );
    app.note_models_presented(window, &picture);
}

fn yaw(yaw: f64) -> ModelChange {
    ModelChange::View(ModelView {
        yaw,
        pitch: 0.0,
        zoom: 1.0,
        target: [0.0; 3],
    })
}

// ----------------------------------------------------------------------
// Review MUST 4: native occlusion and hide end membership and capture.

/// Hiding the sole showing window (through the `WindowEvent::Occluded`
/// handler) drops readiness, ends that window's orbit capture with one
/// `View`, flushes both, and the window rejoins only by presenting after
/// its exposure.
#[test]
fn occluding_the_sole_showing_window_ends_membership_and_its_capture() {
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
    assert!(app.models.press(A, hit(), (10.0, 10.0)));
    assert!(app.models.motion(A, (30.0, 10.0)), "orbiting");
    app.flush_model_events();
    assert_eq!(delivered(&emacs), ["R{false,2,0}"]);

    app.handle_window_occluded(A, true);
    // Flushed by the handler itself, ahead of any later input.
    assert_eq!(delivered(&emacs), ["View{2}"], "capture settled, A left");
    assert!(!app.models.motion(A, (40.0, 10.0)), "the capture ended");

    // A stray presentation while occluded does not rejoin; nor does the
    // exposure alone: only a presentation after it.
    app.models.render_dirty(&mut host);
    present(&mut app, A);
    assert!(delivered(&emacs).is_empty(), "occluded window rejoined");
    app.handle_window_occluded(A, false);
    assert!(
        delivered(&emacs).is_empty(),
        "exposure is not a presentation"
    );
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["R{true,2,0}"]);
}

/// Two windows show the model; B lags behind a new revision and is then
/// occluded: the visible A alone decides the fence, which comes up.
#[test]
fn occluding_a_lagging_second_window_releases_the_fence() {
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    present(&mut app, B);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
    update(&mut app, &mut host, 1, yaw(30.0));
    assert_eq!(delivered(&emacs), ["R{false,2,1}"]);
    app.models.render_dirty(&mut host);
    present(&mut app, A);
    assert!(delivered(&emacs).is_empty(), "B still shows rev 1");
    app.handle_window_occluded(B, true);
    assert_eq!(delivered(&emacs), ["R{true,2,1}"]);
}

// ----------------------------------------------------------------------
// Review MUST 5/6: the presented picture, root and child, decides
// membership and pick provenance.

/// A full frame whose model glyph is fully clipped composites nothing of
/// it: the window leaves even though the frame still carries the glyph.
#[test]
fn a_full_frame_with_the_model_fully_clipped_leaves() {
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    present(&mut app, B);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
    app.note_models_presented(A, &super::ModelPicture::new());
    assert!(delivered(&emacs).is_empty(), "B still shows it");
    app.note_models_presented(B, &super::ModelPicture::new());
    assert_eq!(delivered(&emacs), ["R{false,1,0}"]);
}

/// Review MUST 5: a Lisp change, a full presentation, then a cursor-only
/// frame in the same native window with no redisplay in between. The
/// picture from before the change must not come back, and a click picks
/// the camera on screen.
#[test]
fn a_cursor_frame_after_a_model_change_shows_and_picks_the_new_camera() {
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
    let before = app.models.rendered(MODEL).unwrap();

    update(&mut app, &mut host, 1, yaw(30.0));
    app.models.render_dirty(&mut host);
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["R{false,2,1}", "R{true,2,1}"]);

    // A cursor blink draws the scene again.
    present(&mut app, A);
    assert!(delivered(&emacs).is_empty(), "A still shows rev 2");

    assert!(app.models.press(A, hit(), (10.0, 10.0)));
    app.models
        .release(A, Some(hit()), Instant::now(), &mut host);
    let pick = host.picks.last().expect("a click picks");
    assert_eq!(pick.view.yaw.to_bits(), 30.0_f64.to_bits());
    assert_ne!(pick.view, before.view);
}

// ----------------------------------------------------------------------
// Review SHOULD 3: fractional wheel input over a model accumulates.

fn pixels(y: f64) -> winit::event::MouseScrollDelta {
    winit::event::MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, y))
}

fn zoom(app: &RenderApp) -> f64 {
    app.models.view(MODEL).unwrap().zoom
}

/// Touchpad deltas too small to be a notch each add up: the event that
/// crosses a notch zooms once, and the burst settles with one View 150 ms
/// after its last event, not before.
#[test]
fn sub_notch_touchpad_events_add_up_to_a_zoom_that_settles_after_the_quiet_period() {
    use romacs_renderer_wgpu::model::store::WHEEL_QUIET;
    use winit::event::{DeviceId, TouchPhase};
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
    let pad = Some(DeviceId::from_raw(1));
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    // 20 px is 0.4 notch: alone it rounds to nothing.
    app.wheel_over_model(pad, MODEL, pixels(20.0), TouchPhase::Started, ms(0));
    app.wheel_over_model(pad, MODEL, pixels(20.0), TouchPhase::Moved, ms(10));
    assert_eq!(zoom(&app).to_bits(), 1.0_f64.to_bits(), "0.8 notch is not yet a notch");
    app.wheel_over_model(pad, MODEL, pixels(20.0), TouchPhase::Moved, ms(20));
    assert!((zoom(&app) - 1.1).abs() < 1e-9, "1.2 notches zoom once");
    let events = delivered(&emacs);
    assert!(!events.iter().any(|e| e.starts_with("View")), "{events:?}");

    app.models
        .tick(ms(19) + WHEEL_QUIET, None);
    app.flush_model_events();
    assert!(delivered(&emacs).is_empty(), "the burst is not quiet yet");
    app.models.tick(ms(20) + WHEEL_QUIET, None);
    app.flush_model_events();
    assert_eq!(delivered(&emacs), ["View{2}"]);
}

/// A remainder belongs to one device, one model and one gesture: it does
/// not carry across a quiet period, a new gesture, another device or
/// another model.
#[test]
fn a_wheel_remainder_resets_on_quiet_gesture_device_and_model_changes() {
    use romacs_renderer_wgpu::model::store::WHEEL_QUIET;
    use winit::event::{DeviceId, TouchPhase};
    let (mut app, _emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    let pad = Some(DeviceId::from_raw(1));
    let other = Some(DeviceId::from_raw(2));
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    let wheel = |app: &mut RenderApp, device, id, y, phase, at| {
        app.model_wheel.notches(device, id, pixels(y), phase, at)
    };
    // 0.6 then 0.6 within one gesture: one notch.
    assert_eq!(
        wheel(&mut app, pad, MODEL, 30.0, TouchPhase::Started, ms(0)),
        0
    );
    assert_eq!(
        wheel(&mut app, pad, MODEL, 30.0, TouchPhase::Moved, ms(10)),
        1
    );
    // 0.2 carried; after a quiet period it is gone.
    assert_eq!(
        wheel(
            &mut app,
            pad,
            MODEL,
            40.0,
            TouchPhase::Moved,
            ms(10) + WHEEL_QUIET
        ),
        0,
        "a stale remainder joined a later burst"
    );
    // 0.8 carried; a new gesture starts from zero.
    assert_eq!(
        wheel(&mut app, pad, MODEL, 30.0, TouchPhase::Started, ms(200)),
        0
    );
    // 0.6 carried; another device does not inherit it.
    assert_eq!(
        wheel(&mut app, other, MODEL, 30.0, TouchPhase::Moved, ms(210)),
        0
    );
    // 0.6 carried for `other`; another model does not inherit it.
    assert_eq!(
        wheel(&mut app, other, MODEL + 1, 30.0, TouchPhase::Moved, ms(220)),
        0
    );
    // Negative deltas accumulate the same way, toward zoom-out.
    assert_eq!(
        wheel(&mut app, pad, MODEL, -30.0, TouchPhase::Started, ms(300)),
        0
    );
    assert_eq!(
        wheel(&mut app, pad, MODEL, -30.0, TouchPhase::Moved, ms(310)),
        -1
    );
    // A whole notch from a mouse wheel is still exactly one notch.
    assert_eq!(
        app.model_wheel.notches(
            None,
            MODEL,
            winit::event::MouseScrollDelta::LineDelta(0.0, 1.0),
            TouchPhase::Moved,
            ms(400)
        ),
        1
    );
}

// ----------------------------------------------------------------------
// Review MUST 9: renderer loss reaches the ordered input channel at once.

fn model_events(emacs: &EmacsComms) -> Vec<InputEvent> {
    emacs.input_rx.try_iter().collect()
}

/// current -> renderer loss -> a key typed afterwards: the evaluator sees
/// `Readiness{current: nil}` before that key, with no replacement renderer.
/// Runs on the fake GPU host: the ordering is the render thread's, not the
/// device's, so no adapter is needed (OPUS-REVIEW SHOULD 4).
#[test]
fn renderer_loss_reaches_the_input_channel_before_a_later_key() {
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    let current = model_events(&emacs);
    assert!(
        matches!(
            current.last(),
            Some(InputEvent::Model {
                id: MODEL,
                event: ModelEvent::Readiness { current: true, .. }
            })
        ),
        "current before the loss, got {current:?}"
    );

    app.renderer = None;
    app.note_models_renderer_lost();
    app.comms.send_input(InputEvent::Key {
        key: crate::host_types::FrontendKey::Character('x'),
        modifiers: 0,
        pressed: true,
        emacs_frame_id: A,
    });
    let after = model_events(&emacs);
    assert!(
        matches!(
            after.as_slice(),
            [
                InputEvent::Model {
                    id: MODEL,
                    event: ModelEvent::Readiness { current: false, .. }
                },
                InputEvent::Key { .. } | InputEvent::Tracked { .. }
            ]
        ),
        "R{{nil}} must precede the later key, got {after:?}"
    );
}

// ----------------------------------------------------------------------
// Round 2.

/// Display-lane open item: touchpad input too small to complete a notch
/// still extends the burst it belongs to; the burst settles a quiet
/// period after the last input, not after the last whole notch.
#[test]
fn sub_notch_input_keeps_the_wheel_burst_active() {
    use romacs_renderer_wgpu::model::store::WHEEL_QUIET;
    use winit::event::{DeviceId, TouchPhase};
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
    let pad = Some(DeviceId::from_raw(1));
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    // 50 px is one notch; 20 px (0.4 notch) completes none.
    app.wheel_over_model(pad, MODEL, pixels(50.0), TouchPhase::Started, ms(0));
    app.wheel_over_model(pad, MODEL, pixels(20.0), TouchPhase::Moved, ms(100));
    assert!((zoom(&app) - 1.1).abs() < 1e-9);
    assert_eq!(delivered(&emacs), ["R{false,2,0}"]);
    assert_eq!(app.model_deadline(ms(100)), Some(ms(100) + WHEEL_QUIET));
    app.models.tick(ms(0) + WHEEL_QUIET, None);
    app.flush_model_events();
    assert!(delivered(&emacs).is_empty(), "input kept arriving");
    app.models.tick(ms(100) + WHEEL_QUIET, None);
    app.flush_model_events();
    assert_eq!(delivered(&emacs), ["View{2}"]);
}

// ----------------------------------------------------------------------
// Round 3.

/// SOL-REVIEW-2 SHOULD 3: a fraction left over a model does not join a
/// later wheel event after the pointer left the window or the window lost
/// focus, even within the quiet period and with no wheel event between.
#[test]
fn a_wheel_remainder_does_not_survive_leaving_the_window_or_losing_focus() {
    use winit::event::{DeviceId, TouchPhase};
    let (mut app, _emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    let pad = Some(DeviceId::from_raw(1));
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    let wheel = |app: &mut RenderApp, y, phase, at| {
        app.model_wheel.notches(pad, MODEL, pixels(y), phase, at)
    };
    // 0.6 notch left over the model, then the pointer leaves the window.
    assert_eq!(wheel(&mut app, 30.0, TouchPhase::Started, ms(0)), 0);
    app.handle_cursor_left(winit::window::WindowId::from_raw(1));
    assert_eq!(
        wheel(&mut app, 30.0, TouchPhase::Moved, ms(10)),
        0,
        "the remainder survived leaving the window"
    );
    // 0.6 left again; the window loses focus.
    assert_eq!(wheel(&mut app, 30.0, TouchPhase::Started, ms(20)), 0);
    app.handle_window_focus_models(A, false);
    assert_eq!(
        wheel(&mut app, 30.0, TouchPhase::Moved, ms(30)),
        0,
        "the remainder survived focus loss"
    );
    // 0.6 left; the pointer moves within the model's glyph: the gesture
    // goes on.
    assert_eq!(wheel(&mut app, 30.0, TouchPhase::Started, ms(40)), 0);
    app.model_wheel.pointer_over(Some(MODEL));
    assert_eq!(wheel(&mut app, 30.0, TouchPhase::Moved, ms(50)), 1);
    // 0.2 left; the pointer moves off the model and back (what
    // `handle_cursor_moved` reports through `pointer_over`).
    app.model_wheel.pointer_over(None);
    app.model_wheel.pointer_over(Some(MODEL));
    assert_eq!(
        wheel(&mut app, 40.0, TouchPhase::Moved, ms(60)),
        0,
        "the remainder survived the pointer leaving the model"
    );
}

/// OPUS-REVIEW NIT 1: a window hidden while no model exists, then deleted,
/// leaves no hidden mark behind.
#[test]
fn a_window_hidden_while_no_model_exists_is_forgotten_when_it_goes() {
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    app.note_models_window_hidden(A);
    app.note_models_window_gone(A);
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
}

/// OPUS-REVIEW NIT 2: focus leaving one window does not end an orbit held
/// in another; focus leaving the capture's own window does.
#[test]
fn focus_loss_ends_only_the_capture_of_that_window() {
    let (mut app, emacs) = app_with_channel();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, A);
    assert_eq!(delivered(&emacs), ["ready", "R{true,1,0}"]);
    assert!(app.models.press(A, hit(), (10.0, 10.0)));
    assert!(app.models.motion(A, (30.0, 10.0)), "orbiting");
    app.flush_model_events();
    assert_eq!(delivered(&emacs), ["R{false,2,0}"]);
    app.handle_window_focus_models(B, false);
    assert!(delivered(&emacs).is_empty(), "A's orbit was ended by B");
    assert!(app.models.motion(A, (40.0, 10.0)), "A's orbit goes on");
    app.handle_window_focus_models(A, false);
    assert_eq!(delivered(&emacs), ["View{3}"]);
    assert!(!app.models.motion(A, (50.0, 10.0)), "the capture ended");
}

// ----------------------------------------------------------------------
// The evaluator's commands reach the store; liveness reaches the evaluator.

/// `ModelCreate` starts a load, `ModelUpdate` answers on the input channel,
/// and `ModelFree` frees the model; a second free is nothing.
#[test]
fn model_commands_create_update_and_free_a_model() {
    use crate::thread_comm::AssetCommand;
    let (mut app, emacs) = app_with_channel();
    let path = std::env::temp_dir().join(format!("romacs-model-command-{}.obj", std::process::id()));
    std::fs::write(&path, b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nf 1 2 3\n").unwrap();
    app.handle_asset(AssetCommand::ModelCreate {
        id: MODEL,
        meshes: vec![ModelMeshSpec { path, sha256: None }],
        view: ModelView::default(),
        background: [0.0, 0.0, 0.0, 1.0],
        width: 64,
        height: 32,
    });
    assert!(app.models.contains(MODEL));
    app.handle_asset(AssetCommand::ModelUpdate { id: MODEL, req: 1, change: yaw(0.5) });
    assert!(
        model_events(&emacs).iter().any(|e| matches!(e, InputEvent::Model { id: MODEL, .. })),
        "the update is answered on the input channel"
    );
    app.handle_asset(AssetCommand::ModelFree { id: MODEL });
    assert!(!app.models.contains(MODEL));
    app.handle_asset(AssetCommand::ModelFree { id: MODEL });
    assert!(!app.models.contains(MODEL));
}

/// The evaluator sees the renderer go and come back
/// (`romacs-model-available-p`).
#[test]
fn renderer_liveness_reaches_the_evaluator() {
    let (mut app, emacs) = app_with_channel();
    let liveness = |emacs: &crate::thread_comm::EmacsComms| emacs.facts_rx.try_iter()
        .filter_map(|fact| match fact { crate::thread_comm::Fact::ModelRenderer { live } => Some(live), _ => None }).collect::<Vec<_>>();
    assert_eq!(liveness(&emacs), Vec::<bool>::new());
    app.note_models_renderer_ready();
    assert_eq!(liveness(&emacs), vec![true]);
    app.note_models_renderer_lost();
    assert_eq!(liveness(&emacs), vec![false]);
}

/// An orbit begun before a pointer capture ends at that button's captured
/// release: its settling `View` waits in order behind the surface's
/// release on a full queue, never holding the render thread.
#[test]
fn an_orbit_ended_while_captured_waits_in_order_on_a_full_queue() {
    use crate::render_thread::surface_pointer::tests::WINDOW;
    use romacs_display_protocol::surface_pointer::{SurfacePointerEvent, SurfacePointerKind};
    let (mut app, emacs) = crate::render_thread::pointer_capture::tests::captured();
    let mut host = FakeHost::default();
    with_ready_model(&mut app, &mut host);
    present(&mut app, 0x42);
    assert!(app.models.press(0x42, hit(), (10.0, 10.0)));
    assert!(app.models.motion(0x42, (30.0, 10.0)), "orbiting");
    app.flush_model_events();
    let _ = delivered(&emacs);
    let filler = SurfacePointerEvent { surface_id: 0, kind: SurfacePointerKind::Leave, modifiers: 0, generation: 0 };
    while app.comms.input_tx.try_send(InputEvent::SurfacePointer(filler)).is_ok() {}
    let input = emacs.input_rx.clone();
    let reader = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::iter::from_fn(|| input.recv_timeout(Duration::from_millis(500)).ok()).collect::<Vec<_>>()
    });
    let start = Instant::now();
    app.handle_mouse_input(WINDOW, winit::event::ElementState::Released, winit::event::MouseButton::Left);
    let held = start.elapsed();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.flush_surface_pointer(romacs_display_protocol::frame_time::observe_platform_now());
        if app.surface_pointers.deadline().is_none() || Instant::now() > deadline { break }
        std::thread::sleep(Duration::from_millis(5));
    }
    let heard: Vec<String> = reader.join().expect("the reader").into_iter()
        .filter_map(|event| match event {
            InputEvent::SurfacePointer(e) if e.surface_id == 9 => Some(format!("surface {}", e.kind.name())),
            InputEvent::Model { event, .. } => Some(format!("model {}", event.kind())),
            _ => None,
        })
        .collect();
    assert!(held < Duration::from_millis(150), "the render thread waited {held:?}");
    assert_eq!(heard, ["surface up", "model view"]);
}
