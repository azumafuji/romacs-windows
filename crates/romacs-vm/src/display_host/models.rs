//! Native model surfaces on the open display (lisp/romacs/graphics/romacs-model.el). The
//! VM names each surface by an integer id it allocates, sends Lisp's
//! requests to the display host, and hands the renderer's events to Lisp as
//! special events `(romacs-model ID TYPE PLIST)`, which `special-event-map`
//! runs at once, inside a read or between commands. Lisp owns each handle
//! and frees its surface when the handle is collected (a finalizer) or
//! destroyed: the VM keeps only the ids still live, to refuse requests to a
//! freed one.
use crate::{Result, Value, Vm, prim::Leaf};
use romacs_display_protocol::model::{ModelEvent, ModelHit, ModelView};

/// The live native surfaces of one display: id -> mesh count.
#[derive(Default)]
pub(crate) struct Surfaces {
    next: u32,
    models: rustc_hash::FxHashMap<u32, usize>,
}

impl Surfaces {
    /// A fresh id, never 0 (layout's "no surface").
    pub(crate) fn allocate(&mut self) -> u32 {
        loop {
            self.next = self.next.wrapping_add(1);
            if self.next != 0 && !self.models.contains_key(&self.next) { return self.next; }
        }
    }
    pub(crate) fn insert(&mut self, id: u32, meshes: usize) {
        self.models.insert(id, meshes);
    }
    /// Whether ID is a live surface, with or without meshes.
    pub(crate) fn contains(&self, id: u32) -> bool {
        self.models.contains_key(&id)
    }
    /// Model ID's mesh count, None once freed.
    pub(crate) fn meshes(&self, id: u32) -> Option<usize> {
        self.models.get(&id).copied()
    }
    /// Forget ID: whether it was live.
    pub(crate) fn remove(&mut self, id: u32) -> bool {
        self.models.remove(&id).is_some()
    }
}

impl Vm {
    /// The renderer's EVENT about model ID as the special event Lisp reads:
    /// `(romacs-model ID TYPE PLIST)`.
    pub(crate) fn model_event_value(&mut self, id: u32, event: &ModelEvent) -> Value {
        let kind = self.intern("romacs-model");
        let id = Value::expect_fixnum(id);
        let ty = self.intern(event.kind());
        let mut items = Vec::with_capacity(5);
        match event {
            ModelEvent::Ready { triangles } => {
                let counts = triangles.iter().rev().fold(Value::NIL, |tail, &n| self.alloc_cons(Value::expect_fixnum(n), tail));
                items.push((":triangles", counts));
            }
            ModelEvent::Failed { error } => items.push((":error", self.event_text(error))),
            ModelEvent::Error { req, error } => {
                items.push((":req", req.map_or(Value::NIL, integer)));
                items.push((":error", self.event_text(error)));
            }
            ModelEvent::View { view, rev } => {
                self.push_view(&mut items, view);
                items.push((":rev", integer(*rev)));
            }
            ModelEvent::Readiness { current, rev, req } => {
                items.push((":current", Value::from_bool(*current)));
                items.push((":rev", integer(*rev)));
                items.push((":req", integer(*req)));
            }
            ModelEvent::Pick { hit, view, rev, req } => {
                items.push((":hit", hit.as_ref().map_or(Value::NIL, |hit| self.hit_value(hit))));
                self.push_view(&mut items, view);
                items.push((":rev", integer(*rev)));
                items.push((":req", integer(*req)));
            }
        }
        let plist = Leaf::new(self).plist(&items);
        self.list_value(&[kind, id, ty, plist])
    }

    /// `:view (YAW PITCH ZOOM)`, then `:target (X Y Z)` when the camera
    /// looks anywhere but the centre (a view from before panning has none).
    fn push_view(&mut self, items: &mut Vec<(&str, Value)>, view: &ModelView) {
        let values = [view.yaw, view.pitch, view.zoom].map(|n| self.allocate_float(n));
        items.push((":view", self.list_value(&values)));
        if view.target.iter().any(|&t| t != 0.0) {
            let target = view.target.map(|n| self.allocate_float(n));
            items.push((":target", self.list_value(&target)));
        }
    }

    /// `(:mesh INDEX :face N :barycentric [A B C] :point [X Y Z])`.
    fn hit_value(&mut self, hit: &ModelHit) -> Value {
        let mut leaf = Leaf::new(self);
        let mut vector = |xyz: [f64; 3]| {
            let numbers = xyz.map(|n| leaf.float(n));
            leaf.vector(&numbers)
        };
        let barycentric = vector(hit.barycentric);
        let point = vector(hit.point);
        leaf.plist(&[(":mesh", Value::expect_fixnum(hit.mesh)), (":face", Value::expect_fixnum(hit.face)),
                     (":barycentric", barycentric), (":point", point)])
    }

    /// Run the renderer's EVENT about model ID as the special event it is
    /// (keyboard.c `read_char`): its `special-event-map` binding, here
    /// between commands. Inside a read, the read runs it
    /// ([`crate::HostEvent::Model`]). A freed model's events still go:
    /// Lisp drops what names no live handle.  The embedder's top level
    /// calls it: an error or quit comes back as the result, with no engine
    /// above to hand an escape to.
    ///
    /// # Errors
    /// What the binding signalled, or a quit.
    pub fn run_model_event(&mut self, id: u32, event: &ModelEvent) -> Result<()> {
        let value = self.model_event_value(id, event);
        self.dispatch_display_event(value)
    }
}

fn integer(n: u64) -> Value {
    Value::fixnum(n).unwrap_or(Value::NIL)
}
