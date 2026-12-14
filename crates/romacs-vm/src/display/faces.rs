//! Face tables, face realization from Lisp lface vectors, and attribute
//! conversion to layout `Face` values.
use crate::{Result, Value, Vm, data::{self, Object}, overlay_order::SortItem};
use romacs_face::{
    Attribute, BoundedDatum, FaceDef, LispGraph, LiveView, NodeView,
    Slot as FaceSlot, Value as FaceValue,
};
use romacs_display_protocol::px;
use romacs_layout_input::{Face, FaceHandle};

mod attributes;
mod tables;
pub(crate) use tables::{TableRef, Tables};
pub(super) use attributes::face_of_attrs;

/// Table and band handles are 32-bit indices. An exhausted palette cannot
/// represent another face, so let its caller use the base face.
pub(super) fn append_face(faces: &mut Vec<Face>, face: Face) -> Option<FaceHandle> {
    let index = u32::try_from(faces.len()).ok()?;
    faces.push(face);
    Some(FaceHandle(index))
}

/// The faces a snapshot publishes: `default` first, then what has been
/// shown, realised from the lface vectors the first time something asks
/// (`Vm::named`). A handle means one face for the table's life, and a face
/// change drops the table: the work follows what shows, not what exists.
#[derive(romacs_snapshot::Snapshot)]
pub(crate) struct FaceTable {
    // CELL(Plain)
    pub(super) faces: std::cell::RefCell<Vec<Face>>,
    /// Each name asked for: its handle, or None for no such face.
    // CELL(Plain)
    index: std::cell::RefCell<std::collections::HashMap<String, Option<u32>>>,
    /// Each band's face asked for, then each name shown over it: its handle.
    // CELL(Plain)
    over: std::cell::RefCell<std::collections::HashMap<String, std::collections::HashMap<String, Option<u32>>>>,
    /// The faces merged for text, by content: windows share one index
    /// space, since a band's handle outlives the window text it came with.
    // CELL(Plain)
    merged: std::cell::RefCell<std::collections::HashMap<u64, Vec<u32>>>,
    /// The faces of the face reference lists text and overlays show, by
    /// the lists as data (`Vm::known_face`), for a query, which cannot
    /// make a face.
    // CELL(Plain)
    layered: std::cell::RefCell<std::collections::HashMap<String, u32>>,
    /// The definitions and the buffer's `face-remapping-alist` its faces
    /// realize through (xfaces.c `lookup_basic_face`, `get_lface_attributes`).
    // CELL(Plain)
    pub(super) view: std::cell::RefCell<LiveView>,
    /// Which table this is: a window's text is laid out again when its
    /// buffer's remapping makes it another.
    pub(crate) id: u64,
    /// The top-level frame whose faces it realizes, by id: that frame's own
    /// lface vectors, whatever frame is selected when a face is first
    /// shown; 0 for none (a VM without windows).
    pub(crate) frame: u64,
    /// The host row height of its default face (the row floor), once asked.
    // CELL(Plain)
    pub(super) floor: std::cell::Cell<Option<(u64, u32)>>,
    /// The distinct faces each window showing it last showed through it,
    /// by window id (`Tables::note_shown`), and their sum: it keeps room for
    /// twice that (`DisplayState::table_serves`), which falls as their text leaves view.
    // CELL(Plain)
    shown: std::cell::RefCell<(std::collections::HashMap<u64, usize>, usize)>,
}

impl FaceTable {
    pub(crate) fn face(&self, handle: FaceHandle) -> Face {
        self.faces.borrow()[handle.0 as usize].clone()
    }
    pub(crate) fn faces_borrow(&self) -> std::cell::Ref<'_, [Face]> {
        std::cell::Ref::map(self.faces.borrow(), Vec::as_slice)
    }
    pub(crate) fn len(&self) -> usize {
        self.faces.borrow().len()
    }
    /// That WINDOW shows FACES of this table's faces, or None for none.
    pub(super) fn showing(&self, window: u64, faces: Option<usize>) {
        let (by_window, total) = &mut *self.shown.borrow_mut();
        let old = match faces { Some(faces) => by_window.insert(window, faces), None => by_window.remove(&window) };
        *total = *total - old.unwrap_or(0) + faces.unwrap_or(0);
    }
    /// FACE's handle, made once for equal faces.
    pub(super) fn add(&self, face: Face) -> FaceHandle {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (face.foreground, face.background, &face.family, face.pixel_size.to_bits(), face.weight, face.italic, face.width, face.decor).hash(&mut hasher);
        let mut merged = self.merged.borrow_mut();
        let bucket = merged.entry(hasher.finish()).or_default();
        let mut faces = self.faces.borrow_mut();
        if let Some(&known) = bucket.iter().find(|&&i| faces[i as usize] == face) { return FaceHandle(known); }
        let Some(handle) = append_face(&mut faces, face) else { return FaceHandle(0) };
        bucket.push(handle.0);
        handle
    }
}

/// A window's faces: its table's, given with each use, with the window's
/// own `default` where a terminal gives it one.
#[derive(Clone, romacs_snapshot::Snapshot)]
pub(crate) struct WindowFaces {
    pub(super) default: Face,
}

impl WindowFaces {
    pub(super) fn new(table: &FaceTable) -> WindowFaces {
        WindowFaces { default: table.face(FaceHandle(0)) }
    }
    pub(super) fn get(&self, table: &FaceTable, handle: FaceHandle) -> Face {
        if handle.0 == 0 { self.default.clone() } else { table.face(handle) }
    }
    /// The list a snapshot carries.
    pub(super) fn published(&self, table: &FaceTable) -> Vec<Face> {
        let mut faces = table.faces.borrow().clone();
        faces[0] = self.default.clone();
        faces
    }
}

/// The sort item carries the overlay's byte bounds and priority.
pub(crate) type FaceOverlay = (SortItem, Value);

/// The faces of OVERLAYS covering AT, the highest priority first, and
/// the first byte after AT, at most END, where one starts or ends.
pub(crate) fn overlay_layers(overlays: &[FaceOverlay], end: usize, at: usize) -> (Vec<Value>, usize) {
    let mut next = end.max(at + 1);
    let mut covering = Vec::new();
    for &(item, face) in overlays {
        if at < item.start {
            next = next.min(item.start);
        } else if at < item.end {
            next = next.min(item.end);
            covering.push((item, face));
        }
    }
    let layers = crate::overlay_order::sort_overlays(covering, |o| o.0).into_iter().rev()
        .map(|(_, face)| face).filter(|&face| face != Value::NIL).collect();
    (layers, next)
}

pub(super) struct Graph<'a>(pub(super) &'a Vm);

impl LispGraph for Graph<'_> {
    type Node = u64;
    fn view(&self, n: u64) -> NodeView<'_, u64> {
        let v = Value(n);
        if v == Value::NIL {
            return NodeView::Nil;
        }
        if v == Value::TRUE {
            return NodeView::T;
        }
        if let Some(i) = v.integer_value() {
            return NodeView::Int(i);
        }
        if let Some(s) = self.0.source_string_if(v) {
            return NodeView::Str(s);
        }
        if self.0.str_view(v).is_some() {
            return NodeView::Other("not-unicode-string");
        }
        if v.tag() == 7 {
            let i = v.payload();
            if i > 0
                && self.0.slots.identity(i - 1).is_none()
                && let Some(s) = self.0.symbol_names.get(i - 1)
            {
                return NodeView::Symbol(s);
            }
        }
        if let Ok((a, b)) = self.0.cons_pair(v) {
            return NodeView::Cons(a.0, b.0);
        }
        if let Some(Object::Float(f)) = self.0.object_if(v) {
            return NodeView::Float(*f);
        }
        NodeView::Other("unsupported face datum")
    }
}

impl Vm {
    /// The handle TABLE holds for the face references LAYERS (no nil
    /// among them), as `layered_face` makes it, or None while it holds
    /// none: a lookup that realizes nothing, for a query reading faces
    /// while TABLE's rows are lent to it (`layout_view::ViewFaces`).
    pub(crate) fn known_face(&self, table: &FaceTable, layers: &[Value]) -> Option<FaceHandle> {
        if layers.is_empty() { return Some(FaceHandle(0)); }
        if let [one] = layers && let NodeView::Symbol(name) = Graph(self).view(one.0) {
            return table.index.borrow().get(name).map(|known| FaceHandle(known.unwrap_or(0)));
        }
        match self.layers_key(layers) {
            Some(key) => table.layered.borrow().get(&key).map(|&handle| FaceHandle(handle)),
            None => Some(FaceHandle(0)),
        }
    }
    /// Make in TABLE the face `known_face` lacked for LAYERS.
    pub(crate) fn realize_face(&self, table: &FaceTable, layers: &[Value]) {
        if let [one] = layers && let NodeView::Symbol(name) = Graph(self).view(one.0) {
            self.named(table, name);
        } else if let Some(key) = self.layers_key(layers) {
            let handle = self.layers_face(table, layers);
            table.layered.borrow_mut().insert(key, handle.0);
        }
    }
    /// LAYERS' face references as data, the key `known_face` finds their
    /// face by: None where one is no face reference.
    fn layers_key(&self, layers: &[Value]) -> Option<String> {
        use std::fmt::Write;
        let graph = Graph(self);
        let mut key = String::new();
        for layer in layers {
            let datum = BoundedDatum::from_graph(&graph, layer.0).ok()?;
            let _ = write!(key, "{:?}\u{1}", *datum);
        }
        Some(key)
    }
    /// The face of the face references LAYERS (one, or several, the
    /// first taking precedence), made in TABLE; the default's handle where
    /// they make no face.
    pub(super) fn layers_face(&self, table: &FaceTable, layers: &[Value]) -> FaceHandle {
        let graph = Graph(self);
        let datum = match layers {
            [one] => BoundedDatum::from_graph(&graph, one.0).ok(),
            _ => layers.iter().map(|v| BoundedDatum::from_graph(&graph, v.0).ok().map(|d| (*d).clone())).collect::<Option<Vec<_>>>()
                .and_then(|items| BoundedDatum::new(&romacs_face::Datum::List(items)).ok()),
        };
        datum.and_then(|datum| romacs_face::remap::parse_face_ref(&datum).ok())
            .and_then(|face_ref| face_of_attrs(&self.realized_ref(table, &face_ref), "merged face").ok())
            .map_or(FaceHandle(0), |face| table.add(face))
    }
    /// The row of FACES for a `face` property VALUE: a face symbol's own
    /// row, and for a list of faces or an attribute list a row merged as
    /// GNU's C merges them (xfaces.c `merge_face_ref`), added once per value
    /// to FACES and MERGED. What the display cannot realize shows as default.
    pub(super) fn face_handle(&self, table: &FaceTable,
                              merged: &mut std::collections::HashMap<u64, FaceHandle>, value: Value) -> FaceHandle {
        let graph = Graph(self);
        match graph.view(value.0) {
            NodeView::Symbol(name) => return self.named(table, name).unwrap_or(FaceHandle(0)),
            NodeView::Cons(..) => {}
            _ => return FaceHandle(0),
        }
        if let Some(&handle) = merged.get(&value.0) { return handle; }
        let handle = self.layers_face(table, &[value]);
        merged.insert(value.0, handle);
        handle
    }
    /// The top-level frame whose faces the display paints, by id: the one
    /// `frame_snapshot_of` freezes while it does (`painting_frame`), else
    /// the selected frame's (a child frame shows its top-level frame's,
    /// VM2-CHILD-FRAME); 0 before there is one.
    pub(crate) fn painted_frame_id(&self) -> u64 {
        self.display_state.painted.unwrap_or_else(|| self.frame(self.selected_top_frame()).map_or(0, |f| f.id))
    }
    /// PAINT run with the top-level frame whose id is FRAME the painted
    /// one (`painted_frame_id`), and the one before after it. Nothing is
    /// selected: no Lisp sees it, and no hook runs.
    pub(crate) fn painting_frame<R>(&mut self, frame: u64, paint: impl FnOnce(&mut Vm) -> R) -> R {
        let outer = self.display_state.painted.replace(frame);
        let painted = paint(self);
        self.display_state.painted = outer;
        painted
    }
    /// The top-level frame whose faces WINDOW's text paints in, by id: the
    /// frame being frozen (`painting_frame`), as GNU paints a frame's glyphs
    /// from its own face cache whatever window they show (a minibuffer
    /// another frame lends); else the one WINDOW shows in.
    fn window_painted_frame(&self, window: Value) -> u64 {
        if let Some(painted) = self.display_state.painted { return painted; }
        let top = self.window(window).ok().map(|w| self.top_frame(w.frame));
        top.and_then(|top| self.frame(top).ok()).map_or_else(|| self.painted_frame_id(), |f| f.id)
    }
    /// The lface vector FACE paints from in FRAME, without touching the tables.
    fn painted_lface(&self, frame: Value, face: Value) -> Option<Value> {
        let tables = self.names.get("#:vm2-frame-face-tables").map(|&slot| self.var(slot))?;
        let local = self.eq_hash_get(tables, frame)?;
        self.eq_hash_get(local, face)
    }
    /// The definition the lface vector LFACE of the face NAME holds. A value
    /// the model cannot represent stays in Lisp and is reported, never
    /// signalled.
    fn lface_definition(&self, name: &str, lface: Value) -> FaceDef {
        use crate::prim::FaceKeys;
        let keys: FaceKeys = self.display_state.faces.keys;
        let mut def = FaceDef::default();
        let Some(data::Object::Vector(slots)) = self.object_if(lface) else { return def };
        for (index, keyword) in romacs_face::registry::LFACE_ATTRIBUTES.iter().enumerate() {
            let Some(&value) = slots.get(index + 1) else { continue };
            if value == keys.unspecified || value == keys.ignore_defface { continue; }
            // faces.el gives a frame without a window system the terminal's
            // own colours; these realize as the base colours.
            if self.str_view(value).is_some_and(|v| matches!(v.bytes(), b"unspecified-fg" | b"unspecified-bg")) { continue; }
            let is_height = *keyword == ":height" && value.integer_value().is_none() && !matches!(self.object_if(value), Some(data::Object::Float(_)));
            let datum = if is_height {
                match self.display_state.faces.heights.get(name) {
                    Some(height) => BoundedDatum::parse(&height.to_string()),
                    None => continue,
                }
            } else { BoundedDatum::from_graph(&Graph(self), value.0) };
            let set = datum.map_err(|error| error.to_string())
                .and_then(|datum| def.set(name, keyword, &datum).map_err(|error| error.to_string()));
            if let Err(error) = set { self.display_state.diagnostics.borrow_mut().push(format!("face {name} {keyword}: {error}")); }
        }
        if name == "default" { def.reset_default(); }
        def
    }
    /// Give VIEW the faces NAMES and all they inherit, read from the lface
    /// vectors of the top-level frame whose id is FRAME. What is known
    /// already is not read again.
    pub(super) fn define_faces(&self, view: &mut LiveView, frame: u64, names: Vec<std::sync::Arc<str>>) {
        let frame = self.frame_of_id(frame).ok();
        let mut work = names;
        while let Some(name) = work.pop() {
            if view.known(&name) { continue; }
            let symbol = self.names.get(&name).map(|&slot| Value::reference(slot + 1, 7));
            let alias = symbol.and_then(|s| self.symbol_property(s, self.display_state.faces.keys.face_alias).ok()).filter(|&v| v != Value::NIL);
            if let Some(alias) = alias.and_then(|a| match Graph(self).view(a.0) { NodeView::Symbol(target) => Some(std::sync::Arc::<str>::from(target)), _ => None }) {
                view.alias(name, alias.clone());
                work.push(alias);
                continue;
            }
            let definition = if let Some(lface) = symbol.zip(frame).and_then(|(s, frame)| self.painted_lface(frame, s)) {
                let def = self.lface_definition(&name, lface);
                work.extend(def.inherit().unwrap_or(&[]).iter().cloned());
                Some(def)
            } else {
                // What a VM without faces.el paints: its two basic faces.
                match &*name {
                    "default" => { let mut def = FaceDef::default(); def.reset_default(); Some(def) }
                    "mode-line" => {
                        let mut def = FaceDef::default();
                        let colour = BoundedDatum::parse("\"#303030\"").expect("a colour");
                        def.set("mode-line", ":background", &colour).expect("a colour");
                        Some(def)
                    }
                    _ => None,
                }
            };
            view.define(name, definition);
        }
    }
    /// A table of `default` under REMAP in the top-level frame whose id is
    /// FRAME, the face height rounded as a font rounds it first where
    /// ROUNDED: relative heights in a remapping multiply what the frame
    /// shows (font.c `POINT_TO_PIXEL`, `PIXEL_TO_POINT`).
    pub(super) fn face_table_for(&self, id: u64, frame: u64, remap: &std::sync::Arc<romacs_face::Remap>, rounded: bool) -> Result<FaceTable> {
        let mut view = LiveView::new(&self.display_state.faces.base);
        let mut names = remap.names();
        names.push("default".into());
        self.define_faces(&mut view, frame, names);
        if rounded {
            view.bind(&romacs_face::Remap::empty()).map_err(|e| e.to_string())?;
            if let FaceSlot::Set(FaceValue::Height(romacs_face::Height::Absolute(height))) = view.realize("default").get(Attribute::Height) {
                let pixels = ((px::signed64(*height) / 10.0) * 96.0 / 72.0 + 0.5).floor();
                let realized = px::truncate64((pixels * 10.0 * 72.0 / 96.0 + 0.5).floor());
                if realized != *height {
                    let mut def = romacs_face::FaceSource::def(&view, "default").cloned().unwrap_or_default();
                    if let Ok(value) = BoundedDatum::parse(&realized.to_string()) && def.set("default", ":height", &value).is_ok() {
                        view.define("default".into(), Some(def));
                    }
                }
            }
        }
        // A remapping that cannot bind paints as none (VM2-FACE-REMAP).
        if view.bind(remap).is_err() { view.bind(&romacs_face::Remap::empty()).map_err(|e| e.to_string())?; }
        let default = face_of_attrs(&view.realize("default"), "default")?;
        Ok(FaceTable {
            faces: std::cell::RefCell::new(vec![default]),
            index: std::cell::RefCell::new(std::iter::once(("default".to_owned(), Some(0))).collect()),
            over: std::cell::RefCell::default(),
            merged: std::cell::RefCell::default(),
            layered: std::cell::RefCell::default(),
            view: std::cell::RefCell::new(view),
            id,
            frame,
            floor: std::cell::Cell::default(),
            shown: std::cell::RefCell::default(),
        })
    }
    /// The handle of the face NAME in TABLE, realised the first time
    /// something shows it; None for no such face, and the default row for
    /// one that sets nothing.
    pub(crate) fn named(&self, table: &FaceTable, name: &str) -> Option<FaceHandle> {
        if let Some(known) = table.index.borrow().get(name) { return known.map(FaceHandle); }
        let handle = {
            let mut view = table.view.borrow_mut();
            self.define_faces(&mut view, table.frame, vec![name.into()]);
            if !view.contains(name) { None }
            else if view.blank(name) { Some(0) }
            else {
                face_of_attrs(&view.realize(name), name).ok()
                    .and_then(|face| append_face(&mut table.faces.borrow_mut(), face)).map(|h| h.0)
            }
        };
        table.index.borrow_mut().insert(name.to_owned(), handle);
        handle.map(FaceHandle)
    }
    /// The handle of the face NAME for text in a band of the face BASE,
    /// which gives what NAME leaves unset; None where BASE shows as it is:
    /// no such face, or one that sets nothing.
    pub(crate) fn band_face(&self, table: &FaceTable, name: &str, base: &str) -> Option<FaceHandle> {
        self.named(table, name).filter(|handle| handle.0 != 0 || name == "default")?;
        if let Some(known) = table.over.borrow().get(base).and_then(|names| names.get(name)) { return known.map(FaceHandle); }
        let face = {
            let mut view = table.view.borrow_mut();
            self.define_faces(&mut view, table.frame, vec![base.into()]);
            face_of_attrs(&view.realize_over(name, base), name).ok()
        };
        let handle = face.map(|face| table.add(face).0);
        table.over.borrow_mut().entry(base.to_owned()).or_default().insert(name.to_owned(), handle);
        handle.map(FaceHandle)
    }
    /// `FACE_REF`'s face in TABLE, its faces read first.
    pub(super) fn realized_ref(&self, table: &FaceTable, face_ref: &romacs_face::FaceRef) -> romacs_face::Attrs {
        let mut view = table.view.borrow_mut();
        self.define_faces(&mut view, table.frame, face_ref.names());
        view.realize_ref(face_ref)
    }
    /// The face table TABLE names.
    pub(crate) fn face_table(&self, table: &TableRef) -> &FaceTable {
        self.display_state.faces.get(table)
    }
    fn new_face_table(&mut self, frame: u64, remap: &std::sync::Arc<romacs_face::Remap>, rounded: bool) -> Result<TableRef> {
        self.display_state.faces.last_id += 1;
        let table = self.face_table_for(self.display_state.faces.last_id, frame, remap, rounded)?;
        Ok(self.display_state.faces.adopt(table))
    }
    /// The faces shown so far in the painted frame (`painted_frame_id`),
    /// with no remapping.
    pub(crate) fn display_faces(&mut self) -> Result<TableRef> {
        self.frame_faces(self.painted_frame_id())
    }
    /// The faces shown so far in the top-level frame whose id is FRAME,
    /// with no remapping: each frame's own table, as a frame's faces may
    /// differ from another's (`set-face-attribute` given a frame).
    pub(crate) fn frame_faces(&mut self, frame: u64) -> Result<TableRef> {
        self.plain_faces(frame, None)
    }

    fn plain_faces(&mut self, frame: u64, terminal: Option<u64>) -> Result<TableRef> {
        let key = (frame, terminal);
        if let Some(table) = self.display_state.faces.by_frame.get(&key)
            && self.display_state.table_serves(table) {
            return Ok(table.clone());
        }
        let table = self.new_face_table(frame, &romacs_face::Remap::empty(), false)?;
        let faces = &mut self.display_state.faces;
        if faces.by_frame.insert(key, table.clone()).is_some() { faces.reap(); }
        Ok(table)
    }
    /// READ over the painted frame's plain table (`painted_frame_id`), or
    /// over a fresh one while it has none yet.
    pub(super) fn with_painted_table<R>(&self, read: impl FnOnce(&FaceTable) -> R) -> Result<R> {
        let frame = self.painted_frame_id();
        let state = &self.display_state.faces;
        if let Some(table) = state.by_frame.get(&(frame, None)) {
            return Ok(read(state.get(table)));
        }
        Ok(read(&self.face_table_for(0, frame, &romacs_face::Remap::empty(), false)?))
    }
    /// The faces WINDOW shows BUFFER in: the plain table, or with the
    /// buffer's `face-remapping-alist` one realized through it (xfaces.c
    /// `lookup_basic_face` and `get_lface_attributes` remap every face, the
    /// default one included), its `:filtered` faces as WINDOW's parameters
    /// select them (`filter_face_ref`), in WINDOW's top-level frame's faces.
    /// Realized once per face revision, frame, remapping and filter
    /// values, not per redisplay.
    pub(crate) fn display_faces_for(&mut self, window: Value, buffer: Value) -> Result<TableRef> {
        let frame = self.window_painted_frame(window);
        let alist = self.buffer_known(buffer, crate::known::Known::FaceRemappingAlist)?;
        if alist == Value::NIL || alist == Value::UNBOUND { return self.plain_faces_for(frame, buffer); }
        // A remapping the faces cannot read paints as none (VM2-FACE-REMAP).
        let Ok(datum) = BoundedDatum::from_graph(&Graph(self), alist.0) else { return self.plain_faces_for(frame, buffer) };
        let Ok(remap) = romacs_face::Remap::from_alist(&datum) else { return self.plain_faces_for(frame, buffer) };
        let parameters = remap.filter_parameters();
        let values: Vec<Option<romacs_face::Datum>> = parameters.iter().map(|name| self.window_parameter_datum(window, name)).collect();
        let revision = self.display_state.face_revision;
        let state = &self.display_state.faces;
        if let Some(at) = state.remapped.iter().position(|(r, d, v, t)| *r == revision && *d == datum && *v == values && state.get(t).frame == frame) {
            let table = &state.remapped[at].3;
            if self.display_state.table_serves(table) { return Ok(table.clone()); }
            self.display_state.faces.remapped.remove(at);
        }
        // evaluate_face_filter compares with EQ: only a symbol, a fixnum, nil or
        // t can be the window's own value; a string or list never is (another
        // object), however equal.
        let eq = |a: &romacs_face::Datum, b: &romacs_face::Datum| a == b && matches!(a,
            romacs_face::Datum::Nil | romacs_face::Datum::T | romacs_face::Datum::Int(_) | romacs_face::Datum::Symbol(_));
        let remap = if parameters.is_empty() { remap } else {
            remap.for_window(&|name, value| parameters.iter().position(|p| &**p == name).and_then(|i| values[i].as_ref()).is_some_and(|v| eq(v, value)))
        };
        let table = self.new_face_table(frame, &remap, true)?;
        let faces = &mut self.display_state.faces;
        faces.remapped.insert(0, (revision, datum, values, table.clone()));
        if faces.remapped.len() > 8 {
            faces.remapped.truncate(8);
            faces.reap();
        }
        Ok(table)
    }
    /// BUFFER's faces with no remapping in the top-level frame whose id is
    /// FRAME: the frame's shared table, or a terminal's own there, since
    /// any colour a program prints makes a row there.
    fn plain_faces_for(&mut self, frame: u64, buffer: Value) -> Result<TableRef> {
        let terminal = self.buffer_state(buffer).ok().and_then(|state| state.terminal);
        self.plain_faces(frame, terminal)
    }
    /// SESSION no longer shows in BUFFER, which may be dead.
    pub(crate) fn terminal_ended(&mut self, session: u64, buffer: Value) {
        if let Ok(state) = self.buffer_state_mut(buffer) { state.terminal = None; }
        self.display_state.faces.end_terminal(session);
    }
    /// The current buffer's default face in WINDOW where its
    /// `face-remapping-alist` remaps faces, else None.
    pub(crate) fn remapped_default_face(&mut self, window: Value) -> Result<Option<Face>> {
        let buffer = self.buffer_cell();
        let alist = self.buffer_known(buffer, crate::known::Known::FaceRemappingAlist)?;
        if alist == Value::NIL || alist == Value::UNBOUND { return Ok(None); }
        let table = self.display_faces_for(window, buffer)?;
        Ok(Some(self.face_table(&table).face(FaceHandle(0))))
    }
    /// The faces of WINDOW's buffer, as `display_faces_for`.
    pub(crate) fn window_faces(&mut self, window: Value) -> Result<TableRef> {
        let buffer = self.window(window)?.buffer;
        self.display_faces_for(window, buffer)
    }
    /// The faces of the current buffer in WINDOW, else the selected window.
    pub(super) fn current_faces(&mut self, window: Option<Value>) -> Result<TableRef> {
        let window = match window { Some(window) => window, None => self.selected_window_value()? };
        let buffer = self.buffer_cell();
        self.display_faces_for(window, buffer)
    }
    /// WINDOW's parameter NAME's value, as a face filter compares it.
    fn window_parameter_datum(&self, window: Value, name: &str) -> Option<romacs_face::Datum> {
        let w = self.window(window).ok()?;
        let (_, value) = w.parameters.iter().find(|(key, _)| matches!(Graph(self).view(key.0), NodeView::Symbol(n) if n == name))?;
        BoundedDatum::from_graph(&Graph(self), value.0).ok().map(|d| (*d).clone())
    }
    /// The face NAME in the painted frame (`with_painted_table`).
    pub(super) fn snapshot_face(&self, name: &str) -> Result<Face> {
        self.with_painted_table(|table| self.named(table, name).map(|handle| table.face(handle)))?
            .ok_or_else(|| "unknown face".into())
    }
}

pub(super) fn decorated(face: &Face) -> bool {
    face.decor != romacs_layout_input::Decor::default()
}
