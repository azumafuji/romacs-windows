//! The render-thread model store (design §4.1, §4.6, §5, §6.2).
//!
//! `ModelStore` lives outside the renderer and survives renderer loss: per
//! model it keeps the validated CPU scene, camera, highlight, background,
//! logical size, status, the readiness fence and the interaction state. GPU
//! work goes through [`ModelGpuHost`], implemented by the renderer (its
//! `ModelCache`) and by a recording fake in the tests.
//!
//! Everything the store learns for Lisp becomes a `(id, ModelEvent)` in
//! [`ModelStore::take_events`], in the order the state changes happened; the
//! render thread forwards them on the one ordered input channel.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use romacs_display_protocol::TransportModifierBit;
use romacs_display_protocol::model::{ModelEvent, ModelMeshDisplay, ModelMeshSpec, ModelView};

use super::gpu::{ModelDraw, PickPoll, PickRequest};
use super::loader::{LoadRequest, LoadResult, ModelLoader};
use super::readiness::{Readiness, WindowKey};
use super::scene::ModelScene;

mod interaction;
mod requests;
use requests::Highlight;

type Events = Vec<(u32, ModelEvent)>;

/// Pointer travel (logical px) before a press becomes a drag.
pub(crate) const ORBIT_THRESHOLD: f64 = 4.0;
/// Quiet time after the last wheel input of a burst before its `View` is
/// reported.
pub const WHEEL_QUIET: Duration = Duration::from_millis(150);
/// A pick not answered by then is dropped with `Error{req: None}`.
pub(crate) const PICK_TIMEOUT: Duration = Duration::from_millis(500);
/// Poll interval while a load or a pick is outstanding.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(16);

/// The GPU operations the store needs. Each `Err` leaves the model's GPU
/// state as it was before the call.
pub trait ModelGpuHost {
    /// Reserve budget, upload `scene` and install its texture as surface
    /// `id`; answers the physical size.
    ///
    /// # Errors
    /// Returns an error if the scene and targets cannot be allocated.
    fn model_upload(
        &mut self,
        id: u32,
        scene: &ModelScene,
        logical: (u32, u32),
        scale: f32,
    ) -> Result<(u32, u32), String>;
    /// New render targets for a new logical size or scale (old and new
    /// overlap in the budget until the new ones exist).
    ///
    /// # Errors
    /// Returns an error if the replacement targets cannot be allocated.
    fn model_resize(&mut self, id: u32, logical: (u32, u32), scale: f32) -> Result<(u32, u32), String>;
    /// # Errors
    /// Returns an error if the model cannot be drawn into its texture.
    fn model_render(&mut self, id: u32, draw: &ModelDraw) -> Result<(), String>;
    /// Release every GPU resource and reservation of `id`. Idempotent.
    fn model_free(&mut self, id: u32);
    /// # Errors
    /// Returns an error if a pick cannot be submitted for this model.
    fn model_pick_start(&mut self, id: u32, request: &PickRequest) -> Result<(), String>;
    fn model_pick_poll(&mut self, id: u32) -> PickPoll;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStatus {
    Loading,
    Ready,
    Failed,
}

/// What a texture shows: the state it was drawn from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapshot {
    pub rev: u64,
    pub req: u64,
    pub view: ModelView,
    pub logical: (u32, u32),
    pub size_px: (u32, u32),
}

struct PendingPick {
    started: Instant,
    snapshot: Snapshot,
    /// Timed out: its answer, when the mapping finally returns, is dropped.
    abandoned: bool,
}

struct Entry {
    token: u64,
    status: ModelStatus,
    scene: Option<Arc<ModelScene>>,
    /// The GPU resources of the current renderer exist.
    uploaded: bool,
    view: ModelView,
    highlight: Highlight,
    /// A highlight request made while loading, validated at upload.
    unvalidated_highlight: Option<u64>,
    /// Each mesh's display, by mesh index; missing ones are the default.
    display: Vec<ModelMeshDisplay>,
    background: [f32; 4],
    logical: (u32, u32),
    size_px: (u32, u32),
    frozen: bool,
    dirty: bool,
    readiness: Readiness,
    /// What the texture shows now.
    rendered: Option<Snapshot>,
    /// What each showing window presented, for picks.
    presented: BTreeMap<WindowKey, Snapshot>,
    pick: Option<PendingPick>,
    queued_pick: Option<(Snapshot, (u32, u32))>,
    wheel_deadline: Option<Instant>,
}

/// What a drag on a model glyph does to its camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelDrag {
    /// Turn the model (an unmodified press).
    Orbit,
    /// Move the camera target in the screen plane (a Shift press).
    Pan,
}

impl ModelDrag {
    /// The drag a press with transport modifier `bits` starts, if any.
    #[must_use]
    pub fn for_modifiers(bits: u32) -> Option<Self> {
        match bits {
            0 => Some(Self::Orbit),
            bits if bits == TransportModifierBit::Shift.mask() => Some(Self::Pan),
            _ => None,
        }
    }
}

/// A left-button press on a model glyph, until release.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Capture {
    id: u32,
    window: WindowKey,
    start: (f64, f64),
    last: (f64, f64),
    drag: ModelDrag,
    /// Past the threshold: the press drags and will not pick.
    orbiting: bool,
}

/// Where a pointer event landed on a model glyph: the model, the window
/// and the normalised position inside the composited quad (top-left 0,0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphHit {
    pub id: u32,
    pub u: f32,
    pub v: f32,
}

pub struct ModelStore {
    entries: BTreeMap<u32, Entry>,
    next_token: u64,
    loader: Option<ModelLoader>,
    events: Events,
    capture: Option<Capture>,
    /// Device scale models are rendered at (the largest of the windows).
    scale: f32,
    /// Windows hidden, iconified or occluded: their presentations are not
    /// showings until the window system shows them again.
    hidden: HashSet<WindowKey>,
}

impl Default for ModelStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelStore {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            next_token: 1,
            loader: None,
            events: Vec::new(),
            capture: None,
            scale: 1.0,
            hidden: HashSet::new(),
        }
    }

    #[must_use]
    pub fn contains(&self, id: u32) -> bool {
        self.entries.contains_key(&id)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn status(&self, id: u32) -> Option<ModelStatus> {
        self.entries.get(&id).map(|e| e.status)
    }

    #[must_use]
    pub fn view(&self, id: u32) -> Option<ModelView> {
        self.entries.get(&id).map(|e| e.view)
    }

    pub fn take_events(&mut self) -> Vec<(u32, ModelEvent)> {
        std::mem::take(&mut self.events)
    }

    // ------------------------------------------------------------------
    // Lifecycle

    /// A new model: queue its load. A full loader queue fails it at once.
    pub fn create(
        &mut self,
        id: u32,
        meshes: Vec<ModelMeshSpec>,
        view: ModelView,
        background: [f32; 4],
        logical: (u32, u32),
    ) {
        let token = self.next_token;
        self.next_token += 1;
        let mut entry = Entry::loading(token, view, background, logical);
        if let Err(error) = self.submit(id, token, meshes) {
            entry.fail(id, error, None, &mut self.capture, &mut self.events);
        }
        self.entries.insert(id, entry);
    }

    fn submit(&mut self, id: u32, token: u64, meshes: Vec<ModelMeshSpec>) -> Result<(), String> {
        let loader = match &mut self.loader {
            Some(loader) => loader,
            None => self
                .loader
                .insert(ModelLoader::spawn().map_err(|error| format!("model loader: {error}"))?),
        };
        let request = LoadRequest {
            id,
            token,
            meshes,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        loader.submit(request)
    }

    /// Free `id` now: cancel its load, drop its picks, capture and wheel
    /// deadline, and release its GPU resources and budget. Idempotent.
    pub fn free(&mut self, id: u32, host: Option<&mut dyn ModelGpuHost>) {
        if self.entries.remove(&id).is_none() {
            return;
        }
        if let Some(loader) = self.loader.as_mut() {
            loader.cancel(id);
        }
        if self.capture.is_some_and(|c| c.id == id) {
            self.capture = None;
        }
        if let Some(host) = host {
            host.model_free(id);
        }
    }

    /// Whether a load is outstanding (the loop then polls every 16 ms).
    pub fn has_pending_loads(&self) -> bool {
        self.loader.as_ref().is_some_and(ModelLoader::has_pending)
    }

    /// Collect finished loads and upload them (when a renderer is live).
    pub fn poll_loads(&mut self, mut host: Option<&mut dyn ModelGpuHost>) {
        let results = match self.loader.as_mut() {
            Some(loader) => loader.drain(),
            None => return,
        };
        for result in results {
            let host: Option<&mut dyn ModelGpuHost> = match host {
                Some(ref mut h) => Some(&mut **h),
                None => None,
            };
            self.loaded(result, host);
        }
    }

    /// A result whose (id, token) is no longer live is dropped.
    fn loaded(&mut self, result: LoadResult, host: Option<&mut dyn ModelGpuHost>) {
        let LoadResult { id, token, outcome } = result;
        let Some(entry) = self.entries.get_mut(&id).filter(|e| e.token == token) else {
            return;
        };
        match outcome {
            Err(error) => entry.fail(id, error, host, &mut self.capture, &mut self.events),
            Ok(scene) => {
                entry.scene = Some(scene);
                if let Some(host) = host {
                    entry.upload(id, host, self.scale, &mut self.capture, &mut self.events);
                }
            }
        }
    }

    /// Upload every loaded scene the current renderer lacks (a load that
    /// finished with no renderer, or a renderer replaced since).
    pub fn upload_pending(&mut self, host: &mut dyn ModelGpuHost) {
        for (&id, entry) in &mut self.entries {
            if !entry.uploaded && entry.status != ModelStatus::Failed {
                entry.upload(id, host, self.scale, &mut self.capture, &mut self.events);
            }
        }
    }

    /// The renderer is gone: its GPU resources went with it.
    ///
    /// Invalidated at once (design §4.6, §6.2), not at the next upload: an
    /// active orbit or wheel burst settles with its `View` (the applied view
    /// stays); every model with pixels gets a new revision; what each window
    /// presented, and what the lost texture showed, is forgotten; the fence
    /// is evaluated, so a model that was current reports `Readiness{current:
    /// nil}` now. The caller sends these events on the ordered input channel
    /// before any later input.
    pub fn renderer_lost(&mut self) {
        let orbiting = self.capture.take().filter(|c| c.orbiting).map(|c| c.id);
        for (&id, entry) in &mut self.entries {
            let had_pixels = entry.uploaded;
            entry.uploaded = false;
            entry.pick = None;
            entry.queued_pick = None;
            entry.rendered = None;
            entry.presented.clear();
            entry.readiness.left_all();
            // Provenance is gone first, so settling cannot report a stale
            // true level on the way.
            let wheel = entry.wheel_deadline.take().is_some();
            if wheel || orbiting == Some(id) {
                entry.settle_interaction(id, &mut self.events);
            }
            if had_pixels {
                entry.readiness.bump();
            }
            entry.evaluate(id, &mut self.events);
        }
    }

    /// The device scale models render at changed (DPI change or a move to
    /// another monitor): new targets for every uploaded model.
    pub fn set_scale(&mut self, scale: f32, host: &mut dyn ModelGpuHost) {
        if !(scale.is_finite() && scale > 0.0) || (scale - self.scale).abs() <= 0.001 {
            return;
        }
        self.scale = scale;
        for (&id, entry) in &mut self.entries {
            if !entry.uploaded {
                continue;
            }
            match host.model_resize(id, entry.logical, scale) {
                Ok(size_px) => {
                    entry.size_px = size_px;
                    entry.changed();
                }
                Err(error) => self.events.push((id, ModelEvent::Error { req: None, error })),
            }
            entry.evaluate(id, &mut self.events);
        }
    }

    // ------------------------------------------------------------------
    // Drawing and presentation

    /// Whether any model needs drawing (the loop then requests a redraw).
    #[must_use]
    pub fn has_dirty(&self) -> bool {
        self.entries.values().any(Entry::needs_render)
    }

    /// Draw every dirty model into its texture.
    pub fn render_dirty(&mut self, host: &mut dyn ModelGpuHost) {
        for (&id, entry) in &mut self.entries {
            if entry.needs_render()
                && let Err(error) = entry.render(id, host)
            {
                entry.fail(id, error, Some(host), &mut self.capture, &mut self.events);
            }
        }
    }

    /// What model `id`'s texture shows now, if it can be composited.
    #[must_use]
    pub fn rendered(&self, id: u32) -> Option<Snapshot> {
        self.entries
            .get(&id)
            .filter(|e| e.status == ModelStatus::Ready && e.uploaded)
            .and_then(|e| e.rendered)
    }

    /// [`Self::rendered`] for every model that has one: what a composite
    /// drawing now would picture of each.
    #[must_use]
    pub fn rendered_snapshots(&self) -> BTreeMap<u32, Snapshot> {
        self.entries
            .keys()
            .filter_map(|id| Some((*id, self.rendered(*id)?)))
            .collect()
    }

    /// `window` presented a frame whose whole picture (root and child
    /// frames, freshly composited or retained) holds exactly the models in
    /// `shown`, each at the snapshot its pixels came from. Those join (or
    /// stay) at that snapshot's rev, which is also what a click there
    /// picks; every other model leaves, including one whose glyph the
    /// frame carries fully clipped.
    pub fn presented(&mut self, window: WindowKey, shown: &BTreeMap<u32, Snapshot>) {
        if self.hidden.contains(&window) {
            return;
        }
        for (&id, entry) in &mut self.entries {
            if entry.status != ModelStatus::Ready {
                continue;
            }
            if let Some(snapshot) = shown.get(&id) {
                entry.readiness.presented(window, snapshot.rev);
                entry.presented.insert(window, *snapshot);
            } else {
                entry.readiness.left(window);
                entry.presented.remove(&window);
            }
            entry.evaluate(id, &mut self.events);
        }
    }

    /// `window` showed nothing in its last attempt, or is hidden: it leaves
    /// every showing set and its capture ends.
    pub fn window_gone(&mut self, window: WindowKey) {
        self.hidden.remove(&window);
        self.cancel_capture_in(window);
        for (&id, entry) in &mut self.entries {
            entry.readiness.left(window);
            entry.presented.remove(&window);
            entry.evaluate(id, &mut self.events);
        }
    }

    /// `window` is hidden, iconified or occluded: it leaves at once (as
    /// [`Self::window_gone`]) and its presentations are ignored until
    /// [`Self::window_shown`], so it rejoins only by presenting after that.
    pub fn window_hidden(&mut self, window: WindowKey) {
        self.window_gone(window);
        self.hidden.insert(window);
    }

    /// `window` is shown (exposed) again; its next presentation rejoins.
    pub fn window_shown(&mut self, window: WindowKey) {
        self.hidden.remove(&window);
    }
}

impl Entry {
    fn loading(token: u64, view: ModelView, background: [f32; 4], logical: (u32, u32)) -> Self {
        Self {
            token,
            status: ModelStatus::Loading,
            scene: None,
            uploaded: false,
            view,
            highlight: Highlight::default(),
            unvalidated_highlight: None,
            display: Vec::new(),
            background,
            logical,
            size_px: (0, 0),
            frozen: false,
            dirty: false,
            readiness: Readiness::default(),
            rendered: None,
            presented: BTreeMap::new(),
            pick: None,
            queued_pick: None,
            wheel_deadline: None,
        }
    }

    /// Evaluate the fence and emit `Readiness` if its value changed.
    fn evaluate(&mut self, id: u32, events: &mut Events) {
        if let Some((current, rev, req)) = self.readiness.evaluate() {
            events.push((id, ModelEvent::Readiness { current, rev, req }));
        }
    }

    fn fail(
        &mut self,
        id: u32,
        error: String,
        host: Option<&mut dyn ModelGpuHost>,
        capture: &mut Option<Capture>,
        events: &mut Events,
    ) {
        if let Some(host) = host {
            host.model_free(id);
        }
        // An interaction it ends settles first with its View (design §6.2).
        self.finish_view(id, events);
        self.status = ModelStatus::Failed;
        self.scene = None;
        self.uploaded = false;
        self.dirty = false;
        self.pick = None;
        self.queued_pick = None;
        self.wheel_deadline = None;
        if capture.is_some_and(|c| c.id == id) {
            *capture = None;
        }
        events.push((id, ModelEvent::Failed { error }));
        self.evaluate(id, events);
    }

    fn upload(
        &mut self,
        id: u32,
        host: &mut dyn ModelGpuHost,
        scale: f32,
        capture: &mut Option<Capture>,
        events: &mut Events,
    ) {
        let Some(scene) = self.scene.as_deref() else {
            return;
        };
        let size_px = match host.model_upload(id, scene, self.logical, scale) {
            Ok(size_px) => size_px,
            Err(error) => return self.fail(id, error, Some(host), capture, events),
        };
        if self.status == ModelStatus::Loading {
            let triangles = scene.triangle_counts();
            events.push((id, ModelEvent::Ready { triangles }));
        }
        self.status = ModelStatus::Ready;
        self.uploaded = true;
        self.size_px = size_px;
        self.changed();
        if let Some(req) = self.unvalidated_highlight.take()
            && let Err(error) = self.validate_highlight()
        {
            events.push((
                id,
                ModelEvent::Error {
                    req: Some(req),
                    error,
                },
            ));
        }
        self.evaluate(id, events);
    }

    fn changed(&mut self) {
        if self.status == ModelStatus::Ready {
            self.dirty = true;
            self.readiness.bump();
        }
    }

    fn needs_render(&self) -> bool {
        self.dirty && self.uploaded && self.status == ModelStatus::Ready
    }

    fn render(&mut self, id: u32, host: &mut dyn ModelGpuHost) -> Result<(), String> {
        let scene = self.scene.as_deref().ok_or("model has no loaded scene")?;
        let draw = ModelDraw {
            view: self.view,
            logical: self.logical,
            background: self.background,
            highlight: self.highlight.resolved(scene),
            display: self.display.clone(),
        };
        host.model_render(id, &draw)?;
        self.dirty = false;
        self.rendered = Some(Snapshot {
            rev: self.readiness.rev(),
            req: self.readiness.settled(),
            view: self.view,
            logical: self.logical,
            size_px: self.size_px,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
