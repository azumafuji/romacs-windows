//! Store behaviour over a recording fake GPU host: loads, requests while
//! loading, settlement, readiness through presentation, the applied
//! fallback, resize refusal, freeze, interaction and picks.

use super::*;
use crate::model::gpu::GpuHighlight;
use crate::model::obj::parse_obj;
use crate::model::scene::remaining_limits;
use romacs_display_protocol::model::{MODEL_MAX_MESHES, ModelChange, ModelMeshMode, ModelTarget};
use romacs_display_protocol::px;

mod highlight;
mod interaction;

fn physical_size((w, h): (u32, u32), scale: f32) -> (u32, u32) {
    (px::extent(px::of(w) * scale), px::extent(px::of(h) * scale))
}

#[derive(Default)]
struct FakeHost {
    log: Vec<String>,
    refuse_resize: bool,
    refuse_upload: bool,
    refuse_render: bool,
    draws: Vec<ModelDraw>,
    picks: Vec<PickRequest>,
    pick_answer: Option<PickPoll>,
}

impl ModelGpuHost for FakeHost {
    fn model_upload(
        &mut self,
        id: u32,
        _scene: &ModelScene,
        logical: (u32, u32),
        scale: f32,
    ) -> Result<(u32, u32), String> {
        self.log.push(format!("upload {id}"));
        if self.refuse_upload {
            return Err("over model budget".to_owned());
        }
        Ok(physical_size(logical, scale))
    }
    fn model_resize(&mut self, id: u32, logical: (u32, u32), scale: f32) -> Result<(u32, u32), String> {
        self.log.push(format!("resize {id} {logical:?}"));
        if self.refuse_resize {
            return Err("over model budget".to_owned());
        }
        Ok(physical_size(logical, scale))
    }
    fn model_render(&mut self, id: u32, draw: &ModelDraw) -> Result<(), String> {
        self.log.push(format!("render {id}"));
        if self.refuse_render {
            return Err("device lost".to_owned());
        }
        self.draws.push(draw.clone());
        Ok(())
    }
    fn model_free(&mut self, id: u32) {
        self.log.push(format!("free {id}"));
    }
    fn model_pick_start(&mut self, _id: u32, request: &PickRequest) -> Result<(), String> {
        self.picks.push(*request);
        Ok(())
    }
    fn model_pick_poll(&mut self, _id: u32) -> PickPoll {
        self.pick_answer.take().unwrap_or(PickPoll::Pending)
    }
}

const QUAD: &[u8] = b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\n";
const W: WindowKey = 1;

fn scene() -> Arc<ModelScene> {
    let a = parse_obj(QUAD, remaining_limits(&[])).unwrap();
    let b = parse_obj(QUAD, remaining_limits(&[])).unwrap();
    Arc::new(ModelScene::new(vec![a, b]).unwrap())
}

/// A store with model 5 created and its load delivered (no loader thread:
/// the result is injected as the loader would answer it).
fn loaded_store(host: &mut FakeHost) -> ModelStore {
    let mut store = ModelStore::new();
    store.entries.insert(5, loading_entry(1));
    store.loaded(
        LoadResult {
            id: 5,
            token: 1,
            outcome: Ok(scene()),
        },
        Some(host),
    );
    store
}

fn loading_entry(token: u64) -> Entry {
    Entry::loading(token, ModelView::default(), [0.0, 0.0, 0.0, 1.0], (64, 32))
}

fn shown(store: &mut ModelStore, host: &mut FakeHost) {
    store.render_dirty(host);
    let picture = store.rendered_snapshots();
    store.presented(W, &picture);
}

fn kinds(events: &[(u32, ModelEvent)]) -> Vec<String> {
    events
        .iter()
        .map(|(_, e)| match e {
            ModelEvent::Readiness { current, rev, req } => format!("R{{{current},{rev},{req}}}"),
            ModelEvent::Error { req, .. } => format!("Error{{{req:?}}}"),
            ModelEvent::View { rev, .. } => format!("View{{{rev}}}"),
            ModelEvent::Pick { rev, req, hit, .. } => {
                format!("Pick{{{rev},{req},{}}}", hit.is_some())
            }
            other => other.kind().to_owned(),
        })
        .collect()
}

#[test]
fn an_idle_load_becomes_ready_and_current_once_presented() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    assert_eq!(store.status(5), Some(ModelStatus::Ready));
    assert_eq!(kinds(&store.take_events()), ["ready"]);
    assert!(store.has_dirty());
    shown(&mut store, &mut host);
    assert_eq!(kinds(&store.take_events()), ["R{true,1,0}"]);
    assert_eq!(host.draws[0].logical, (64, 32));
}

#[test]
fn a_stale_load_result_is_dropped() {
    let mut host = FakeHost::default();
    let mut store = ModelStore::new();
    store.entries.insert(5, loading_entry(2));
    store.loaded(
        LoadResult {
            id: 5,
            token: 1,
            outcome: Ok(scene()),
        },
        Some(&mut host),
    );
    assert_eq!(store.status(5), Some(ModelStatus::Loading));
    assert!(host.log.is_empty());
}

#[test]
fn an_upload_over_budget_fails_the_model_and_frees_it() {
    let mut host = FakeHost {
        refuse_upload: true,
        ..FakeHost::default()
    };
    let store = &mut loaded_store(&mut host);
    assert_eq!(store.status(5), Some(ModelStatus::Failed));
    assert_eq!(kinds(&store.take_events()), ["failed"]);
    assert_eq!(host.log, ["upload 5", "free 5"]);
}

#[test]
fn requests_while_loading_are_kept_and_the_latest_applies() {
    let mut host = FakeHost::default();
    let mut store = ModelStore::new();
    store.entries.insert(5, loading_entry(1));
    let view = |yaw| ModelView {
        yaw,
        pitch: 0.0,
        zoom: 1.0,
        target: [0.0; 3],
    };
    store.update(5, 1, ModelChange::View(view(10.0)), None);
    store.update(5, 2, ModelChange::View(view(20.0)), None);
    store.update(
        5,
        3,
        ModelChange::Highlight {
            target: Some(ModelTarget::Region {
                mesh: 1,
                faces: vec![9],
            }),
            selected: None,
        },
        None,
    );
    store.take_events();
    store.loaded(
        LoadResult {
            id: 5,
            token: 1,
            outcome: Ok(scene()),
        },
        Some(&mut host),
    );
    // Face 9 does not exist: validated at upload, cleared, Error{3}.
    assert_eq!(kinds(&store.take_events()), ["ready", "Error{Some(3)}"]);
    shown(&mut store, &mut host);
    let draw = host.draws.last().unwrap();
    assert_eq!(draw.view, view(20.0));
    assert_eq!(draw.highlight, GpuHighlight::default());
    assert_eq!(kinds(&store.take_events()), ["R{true,2,3}"]);
}

#[test]
fn a_new_request_settles_and_restores_readiness_after_presentation() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    store.update(
        5,
        1,
        ModelChange::Highlight {
            target: Some(ModelTarget::Object { mesh: 1 }),
            selected: Some(0),
        },
        Some(&mut host),
    );
    assert_eq!(kinds(&store.take_events()), ["R{false,2,1}"]);
    shown(&mut store, &mut host);
    assert_eq!(kinds(&store.take_events()), ["R{true,2,1}"]);
    // The target suppresses the selection.
    assert_eq!(host.draws.last().unwrap().highlight.mesh, Some(1));
}

/// §6.2 trace 5: an idle rejected resize settles with no redraw.
#[test]
fn a_refused_resize_keeps_the_texture_and_settles() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    host.refuse_resize = true;
    store.update(
        5,
        8,
        ModelChange::Resize {
            width: 512,
            height: 512,
        },
        Some(&mut host),
    );
    assert_eq!(kinds(&store.take_events()), ["Error{Some(8)}", "R{true,1,8}"]);
    assert!(!store.has_dirty());
}

/// §6.2 trace 6: an invalid highlight replacing a visible one.
#[test]
fn an_invalid_highlight_is_cleared_redrawn_and_reported() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    store.update(
        5,
        1,
        ModelChange::Highlight {
            target: Some(ModelTarget::Object { mesh: 0 }),
            selected: None,
        },
        Some(&mut host),
    );
    shown(&mut store, &mut host);
    store.take_events();
    store.update(
        5,
        9,
        ModelChange::Highlight {
            target: Some(ModelTarget::Point {
                mesh: 0,
                face: 99,
                barycentric: [1.0, 0.0, 0.0],
                tolerance: 0.1,
            }),
            selected: None,
        },
        Some(&mut host),
    );
    assert_eq!(kinds(&store.take_events()), ["Error{Some(9)}", "R{false,4,9}"]);
    shown(&mut store, &mut host);
    assert_eq!(kinds(&store.take_events()), ["R{true,4,9}"]);
    assert_eq!(host.draws.last().unwrap().highlight, GpuHighlight::default());
}

#[test]
fn frozen_models_reject_requests_and_interaction() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.update(5, 1, ModelChange::Freeze, Some(&mut host));
    store.take_events();
    store.update(5, 2, ModelChange::View(ModelView::default()), Some(&mut host));
    assert_eq!(kinds(&store.take_events()), ["Error{Some(2)}", "R{true,1,2}"]);
    let hit = centre_hit();
    assert!(!store.press(W, hit, (10.0, 10.0)));
    assert!(!store.wheel(5, 1, Instant::now()));
}

#[test]
fn hiding_every_window_drops_and_reshowing_restores() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    store.window_gone(W);
    assert_eq!(kinds(&store.take_events()), ["R{false,1,0}"]);
    let picture = store.rendered_snapshots();
    store.presented(W, &picture);
    assert_eq!(kinds(&store.take_events()), ["R{true,1,0}"]);
}

/// Review MUST 6: a presented frame whose picture holds none of the model's
/// pixels (its glyph fully clipped, so the composite skipped it) is not a
/// showing, even though the frame still carries the glyph.
#[test]
fn a_full_frame_with_the_model_fully_clipped_leaves() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    store.presented(W, &BTreeMap::new());
    assert_eq!(kinds(&store.take_events()), ["R{false,1,0}"]);
}

/// A window picturing an older snapshot (a retained raster) is a member
/// behind the current rev, and a click there picks that snapshot's camera.
#[test]
fn a_presentation_reports_the_snapshot_its_pixels_came_from() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    let old = store.rendered(5).unwrap();
    store.update(
        5,
        1,
        ModelChange::View(ModelView {
            yaw: 40.0,
            pitch: 0.0,
            zoom: 1.0,
            target: [0.0; 3],
        }),
        Some(&mut host),
    );
    store.render_dirty(&mut host);
    store.take_events();
    store.presented(W, &BTreeMap::from([(5, old)]));
    assert!(store.take_events().is_empty(), "behind: fence stays down");
    let hit = centre_hit();
    store.press(W, hit, (1.0, 1.0));
    store.release(W, Some(hit), Instant::now(), &mut host);
    assert_eq!(host.picks.last().unwrap().view, old.view);
    shown(&mut store, &mut host);
    assert_eq!(kinds(&store.take_events()), ["R{true,2,1}"]);
}

#[test]
fn a_rescale_rebuilds_targets_and_bumps_the_revision() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    store.set_scale(2.0, &mut host);
    assert!(host.log.contains(&"resize 5 (64, 32)".to_owned()));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    shown(&mut store, &mut host);
    assert_eq!(kinds(&store.take_events()), ["R{true,2,0}"]);
}

#[test]
fn renderer_loss_then_a_new_renderer_reuploads() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.renderer_lost();
    assert!(!store.has_dirty());
    let mut fresh = FakeHost::default();
    store.upload_pending(&mut fresh);
    assert_eq!(fresh.log, ["upload 5"]);
    assert!(store.has_dirty());
    // Ready is reported once, not again on re-upload.
    assert_eq!(
        kinds(&store.take_events())
            .iter()
            .filter(|k| *k == "ready")
            .count(),
        1
    );
}

// ----------------------------------------------------------------------
// Common pointer fixture for interaction and renderer loss.

fn centre_hit() -> GlyphHit {
    GlyphHit {
        id: 5,
        u: 0.5,
        v: 0.5,
    }
}

// ----------------------------------------------------------------------
// Review MUST 9: renderer loss invalidates at once.

/// current -> renderer loss: the false level is published immediately (no
/// replacement renderer, no later upload needed), then a re-upload and a
/// presentation restore it.
#[test]
fn renderer_loss_publishes_the_false_level_at_once() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    assert_eq!(kinds(&store.take_events()), ["ready", "R{true,1,0}"]);
    let stale = store.rendered_snapshots();
    store.renderer_lost();
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    // A presentation report arriving after the loss (no texture exists any
    // more) cannot rejoin the old provenance.
    store.presented(W, &stale);
    assert!(store.take_events().is_empty(), "no stale rejoin");
    assert!(!store.is_interactive(5));
    let mut fresh = FakeHost::default();
    store.upload_pending(&mut fresh);
    shown(&mut store, &mut fresh);
    assert_eq!(kinds(&store.take_events()), ["R{true,3,0}"]);
}

/// An orbit and a wheel burst active at the loss end with one `View` (the
/// applied view stays), the capture is gone, and no later deadline fires.
#[test]
fn renderer_loss_settles_an_active_interaction() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let t0 = Instant::now();
    assert!(store.press(W, centre_hit(), (0.0, 0.0)));
    assert!(store.motion(W, (10.0, 0.0)));
    assert!(store.wheel(5, 1, t0));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,0}"]);
    // Everything was presented while still interacting.
    shown(&mut store, &mut host);
    assert!(store.take_events().is_empty());
    store.renderer_lost();
    // The View names the interaction's last revision. No transient
    // R{t} for the presented revision: the provenance is dropped before
    // settling, and the fence was already down (no second R{nil}).
    assert_eq!(kinds(&store.take_events()), ["View{3}"]);
    assert!(!store.motion(W, (20.0, 0.0)), "the capture ended");
    store.tick(t0 + WHEEL_QUIET, None);
    assert!(store.take_events().is_empty(), "nothing left to settle");
    assert_eq!(store.next_deadline(t0), None);
}

// ----------------------------------------------------------------------
// Review MUST 1: live aggregate geometry caps (design §4.3).

/// A scene of `vertices` vertices (a fan of distinct points) and
/// `triangles` repetitions of one nondegenerate triangle.
fn geometry(vertices: usize, triangles: usize) -> Arc<ModelScene> {
    let mut points = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    points.extend((3..u32::try_from(vertices).unwrap()).map(|i| [f64::from(i), 2.0, 0.0]));
    let mesh = crate::model::obj::ObjMesh {
        vertices: points,
        triangles: vec![[0, 1, 2]; triangles],
    };
    Arc::new(ModelScene::new(vec![mesh]).unwrap())
}

fn deliver(store: &mut ModelStore, id: u32, scene: &Arc<ModelScene>, host: Option<&mut dyn ModelGpuHost>) {
    store.entries.insert(id, loading_entry(1));
    store.loaded(
        LoadResult {
            id,
            token: 1,
            outcome: Ok(scene.clone()),
        },
        host,
    );
}

/// Live models are admitted by GPU host capacity, not a fixed aggregate
/// triangle count.
#[test]
fn live_models_have_no_fixed_aggregate_triangle_cap() {
    let big = geometry(3, crate::model::scene::MAX_MODEL_TRIANGLES);
    let mut store = ModelStore::new();
    for id in 1..=5 {
        deliver(&mut store, id, &big, None);
        assert!(store.entries[&id].scene.is_some(), "model {id} admitted");
    }
}

/// Live models have no fixed aggregate vertex cap, and a failed GPU upload
/// releases its entry so later uploads still succeed.
#[test]
fn failed_upload_does_not_block_later_large_models() {
    let big = geometry(crate::model::scene::MAX_MODEL_VERTICES, 1);
    let small = geometry(3, 1);
    let mut host = FakeHost::default();
    let mut store = ModelStore::new();
    for id in 1..=4 {
        deliver(&mut store, id, &big, Some(&mut host));
        assert_eq!(store.status(id), Some(ModelStatus::Ready), "model {id}");
    }
    deliver(&mut store, 5, &small, Some(&mut host));
    assert_eq!(store.status(5), Some(ModelStatus::Ready));
    host.refuse_upload = true;
    deliver(&mut store, 6, &big, Some(&mut host));
    assert_eq!(store.status(6), Some(ModelStatus::Failed));
    host.refuse_upload = false;
    deliver(&mut store, 7, &big, Some(&mut host));
    assert_eq!(store.status(7), Some(ModelStatus::Ready), "exactly 8,000,000");
}

// ----------------------------------------------------------------------
// Round 2: a load freed while loading, and wheel input that changes no
// camera.

/// Pre-review MUST 1 (store level): the result of a load freed while it
/// was loading is drained with the store empty, emits nothing, and the
/// poll stops once it is.
#[test]
fn a_load_freed_while_loading_is_drained_and_stops_the_poll() {
    let dir = std::env::temp_dir().join(format!(
        "romacs-model-store-freed-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("quad.obj");
    std::fs::write(&path, QUAD).unwrap();
    let mut store = ModelStore::new();
    store.create(
        5,
        vec![ModelMeshSpec { path, sha256: None }],
        ModelView::default(),
        [0.0, 0.0, 0.0, 1.0],
        (64, 32),
    );
    store.free(5, None);
    assert!(store.is_empty());
    let t0 = Instant::now();
    assert_eq!(
        store.next_deadline(t0),
        Some(t0 + POLL_INTERVAL),
        "the freed load's result is still owed"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while store.has_pending_loads() {
        assert!(Instant::now() < deadline, "the result never arrived");
        std::thread::sleep(Duration::from_millis(2));
        store.poll_loads(None);
    }
    assert!(store.take_events().is_empty());
    assert_eq!(store.next_deadline(Instant::now()), None);
}

// ----------------------------------------------------------------------
// Round 3: OPUS-REVIEW NIT 3-4.

// ----------------------------------------------------------------------
// Per-mesh display and panning.

/// A display request is a request like any other: applied (the next draw
/// carries it) and settled, or refused whole with `Error{req}`, leaving
/// the display it had; an unchanged display draws nothing new.
#[test]
fn display_requests_apply_or_refuse_whole() {
    let mut host = FakeHost::default();
    let mut store = loaded_store(&mut host);
    shown(&mut store, &mut host);
    store.take_events();
    let ghost = ModelMeshDisplay::new(ModelMeshMode::Ghost, false, Some([0.0, 1.0, 0.0]), None);
    store.update(5, 1, ModelChange::Display(vec![ghost]), Some(&mut host));
    assert_eq!(kinds(&store.take_events()), ["R{false,2,1}"]);
    shown(&mut store, &mut host);
    assert_eq!(host.draws.last().unwrap().display, vec![ghost]);
    store.take_events();

    let mut bad = ghost;
    bad.rgba[3] = f32::NAN;
    store.update(
        5,
        2,
        ModelChange::Display(vec![ModelMeshDisplay::default(), bad]),
        Some(&mut host),
    );
    let too_many = vec![ModelMeshDisplay::default(); MODEL_MAX_MESHES + 1];
    store.update(5, 3, ModelChange::Display(too_many), Some(&mut host));
    store.update(5, 4, ModelChange::Display(vec![ghost]), Some(&mut host));
    assert_eq!(
        kinds(&store.take_events()),
        [
            "Error{Some(2)}",
            "R{true,2,2}",
            "Error{Some(3)}",
            "R{true,2,3}",
            "R{true,2,4}"
        ],
        "refusals and an unchanged display keep the picture current"
    );
    assert!(!store.has_dirty());
    store.update(5, 5, ModelChange::Display(Vec::new()), Some(&mut host));
    shown(&mut store, &mut host);
    assert!(
        host.draws.last().unwrap().display.is_empty(),
        "empty restores the default"
    );
}
