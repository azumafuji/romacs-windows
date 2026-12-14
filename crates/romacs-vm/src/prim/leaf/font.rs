//! The open display's font host, fontsets and the frame's default face.
use super::*;

impl Leaf<'_> {
    pub(crate) fn set_font_alternative_families(&mut self, raw: Value, names: Vec<Vec<String>>) {
        let slot = self.vm.slot(crate::prim::FONT_ALTERNATIVE_FAMILIES);
        self.vm.set_var(slot, raw);
        self.vm.display_state.set_font_alternative_families(names);
    }
    pub(crate) fn set_font_alternative_registries(&mut self, raw: Value) {
        let slot = self.vm.slot(crate::prim::FONT_ALTERNATIVE_REGISTRIES);
        self.vm.set_var(slot, raw);
        self.vm.display_state.free_realized_faces();
    }

    pub(crate) fn set_font_selection_order(&mut self, order: [romacs_layout_input::FontSelectionAttribute; 4]) {
        self.vm.display_state.set_font_selection_order(order);
    }

    /// The fontset registry.
    pub fn fontsets(&self) -> &crate::fontsets::Registry { &self.vm.display_state.fontsets }
    pub fn fontsets_mut(&mut self) -> &mut crate::fontsets::Registry { &mut self.vm.display_state.fontsets }
    /// What painting reads, the host brought up to date.
    pub fn fontset_state(&mut self) -> std::sync::Arc<romacs_layout_input::FontsetState> { self.vm.fontset_state() }
    /// free_realized_fontsets: rules changed, so what was resolved from
    /// them goes, and every window lays out again.
    pub fn note_fontset_change(&mut self) {
        self.vm.fontset_state();
        self.clear_face_cache();
    }

    /// The one string naming font NAME: GNU's font-object holds its name,
    /// and face-font and query-font answer that very string, which
    /// display-fill-column-indicator.el compares with eq.
    pub fn font_name_string(&mut self, name: &str) -> crate::prim::Out {
        const NAMES: &str = "#:vm2-font-names";
        let table = match self.hidden_value(NAMES) {
            Value::NIL => {
                let table = self.vm.allocate_object(data::Object::HashTable(Box::new(crate::hash::HashTable::new(crate::hash::Test::Equal, crate::hash::Weakness::None, 0))));
                self.set_hidden_value(NAMES, table);
                table
            }
            table => table,
        };
        let text = self.string(name);
        match self.vm.declaration_hash_get(table, text).map_err(Fault::Error)? {
            Some(shared) => Ok(shared),
            None => {
                self.vm.declaration_hash_put(table, text, text).map_err(Fault::Error)?;
                Ok(text)
            }
        }
    }

    /// F on the open display's host, its fontsets brought up to date first;
    /// None while the frame is on the initial terminal.
    pub(crate) fn with_font_host<R>(&mut self, f: impl FnOnce(&mut (dyn crate::DisplayHost + 'static)) -> R) -> Option<R> {
        self.vm.fontset_state();
        self.vm.with_window_system_host(f)
    }
    /// Whether the frame is on an open display, its fontsets brought up to
    /// date first (`with_font_host`).
    pub(crate) fn has_font_host(&mut self) -> bool {
        self.with_font_host(|_| ()).is_some()
    }
    /// The open display's cached ASCII font name for KEY (a face's family
    /// and pixel-size bits), and its recording.
    pub(crate) fn cached_face_font(&self, key: &(String, u32, u16, bool, u16)) -> Option<String> {
        self.vm.ui_ref(|ui| ui.display.as_ref().filter(|d| d.open).and_then(|d| d.face_fonts.get(key).cloned())).flatten()
    }
    pub(crate) fn cache_face_font(&mut self, key: (String, u32, u16, bool, u16), name: String) {
        self.vm.with_display(|display| display.face_fonts.insert(key, name));
    }
    /// The font-object the open display made for ENTITY at its pixel size
    /// before, as font.c `font_open_entity` finds it on the entity's
    /// object list.
    pub(crate) fn cached_font_object(&mut self, entity: &crate::FontEntity, pixel_size: i64) -> Option<Value> {
        let index = self.vm.ui_ref(|ui| ui.display.as_ref().filter(|d| d.open)?.font_objects.index.get(entity)?.get(&pixel_size).copied()).flatten()?;
        let slot = self.vm.slot(crate::prim::FONT_OBJECTS);
        match self.vm.object_if(self.vm.var(slot)) {
            Some(data::Object::Vector(objects)) => objects.get(index).copied(),
            _ => None,
        }
    }
    /// Keep OBJECT as ENTITY's font-object at its pixel size while the
    /// display keeps its fonts.
    pub(crate) fn cache_font_object(&mut self, entity: crate::FontEntity, pixel_size: i64, object: Value) {
        let Some(len) = self.vm.ui_ref(|ui| ui.display.as_ref().filter(|d| d.open).map(|d| d.font_objects.len)).flatten() else { return };
        let slot = self.vm.slot(crate::prim::FONT_OBJECTS);
        let vector = self.vm.var(slot);
        let room = matches!(self.vm.object_if(vector), Some(data::Object::Vector(objects)) if objects.len() > len);
        if !room {
            let mut grown = match self.vm.object_if(vector) {
                Some(data::Object::Vector(objects)) => objects[..len].to_vec(),
                _ => Vec::new(),
            };
            grown.resize((2 * len).max(8), Value::NIL);
            let cell_value = self.vm.allocate_object(data::Object::Vector(grown));
            self.vm.set_var(slot, cell_value);
        }
        let (objects, Some(index)) = (self.vm.var(slot), i64::try_from(len).ok().and_then(|n| Value::integer(n).ok())) else { return };
        // A vector a world holds may refuse the write: the font goes uncached.
        if self.vector_set(objects, index, object).is_err() { return; }
        self.vm.with_display(|display| {
            display.font_objects.index.entry(entity).or_default().insert(pixel_size, len);
            display.font_objects.len = len + 1;
        });
    }
    /// The display forgot its fonts (`Fclear_font_cache`): so do their objects.
    pub(crate) fn forget_font_objects(&mut self) {
        let slot = self.vm.slot(crate::prim::FONT_OBJECTS);
        self.vm.set_var(slot, Value::NIL);
        self.vm.with_display(|display| display.font_objects = crate::display_host::FontObjects::default());
    }
    /// The frame's default face's font request, as painting realizes it.
    pub(crate) fn default_font_request(&self) -> std::result::Result<crate::FaceFont, Fault> {
        self.face_font_request("default")
    }
    /// FACE's font request (family, pixel size, weight, slant, width), as
    /// painting realizes it.
    pub(crate) fn face_font_request(&self, face: &str) -> std::result::Result<crate::FaceFont, Fault> {
        let face = self.vm.display_face(face).map_err(Fault::Error)?;
        Ok(crate::FaceFont { family: face.family, pixel_size: face.pixel_size, weight: face.weight, italic: face.italic, width: face.width })
    }
}

impl Vm {
    /// xdisp.c decode_mode_spec_coding: CODING's mnemonic (`-' while it is
    /// undecided, a space in a unibyte buffer) for a window-system frame's `%z'.
    pub(crate) fn mode_spec_coding(&mut self, coding: Value, multibyte: bool) -> crate::Result<String> {
        let mut leaf = Leaf { vm: self };
        let spec = if coding == Value::NIL { Value::NIL } else { leaf.coding_spec(coding).unwrap_or(Value::NIL) };
        let index = |n: i64| Value::integer(n).unwrap();
        let mnemonic = if spec == Value::NIL { None } else {
            let attrs = leaf.vector_get(spec, index(0)).map_err(|_| "coding spec")?;
            leaf.vector_get(attrs, index(2)).ok().and_then(|c| c.integer_value()).and_then(|c| char::from_u32(c as u32))
        };
        Ok(match (multibyte, spec != Value::NIL) { (false, _) => ' ', (true, false) => '-', (true, true) => mnemonic.unwrap_or('-') }.to_string())
    }
}
