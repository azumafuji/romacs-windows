//! Text property lookup, range validation, hooks, undo and installation.
use super::{plan::{Change, Region}, PropertyEdit, PropertyPlan};
use crate::{
    annotations, coordinates::{ByteOffset, CharOffset}, data::{self, Object}, prim::{Fault, Out},
    properties::{Key, Plist}, HashSet, Known, Value, Vm,
};
use std::ops::Range;

impl Vm {
    pub(crate) fn object_prop_runs(&self, object: Value) -> Option<&romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>> {
        match self.object_if(object) {
            Some(Object::Buffer(b)) => Some(b.store().props()),
            Some(Object::ByteBuffer(b)) => Some(b.store().props()),
            Some(Object::String(s) | Object::RawString(s)) => Some(s.properties.runs()),
            _ => None,
        }
    }
    pub(super) fn runs_get_property(&self, object: Value, at: ByteOffset, key: Key) -> Option<Value> {
        self.object_prop_runs(object)?.at(at.0).and_then(|(s, _)| s.get(crate::store_val::store_key(key))).map(|p| self.store_pool.resolve(&p.value))
    }
    fn runs_properties_at(&self, object: Value, at: ByteOffset) -> Vec<(Key, Value)> {
        self.object_prop_runs(object).and_then(|r| r.at(at.0)).map_or_else(Vec::new, |(set, _)| {
            set.props().iter().map(|p| (crate::store_val::key_from_store(p.key), self.store_pool.resolve(&p.value))).collect()
        })
    }
    fn runs_next_change(&self, object: Value, at: ByteOffset, limit: ByteOffset) -> ByteOffset {
        self.object_prop_runs(object).map_or(limit, |r| ByteOffset(r.next_change(at.0, limit.0)))
    }
    fn runs_first_unlike(&self, object: Value, range: Range<ByteOffset>, key: Key, value: Option<Value>) -> Option<ByteOffset> {
        if range.is_empty() { return None; }
        let Some(runs) = self.object_prop_runs(object).filter(|r| !r.is_empty()) else { return value.is_some().then_some(range.start); };
        let (sk, pool) = (crate::store_val::store_key(key), &self.store_pool);
        runs.prop_unlike_by(romacs_store::Dir::Forward, range.start.0..range.end.0, sk, |p| p.map(|x| pool.resolve(&x.value)) == value).map(ByteOffset)
    }

    /// The pending change of a property primitive: what textprop.c's
    /// `add_text_properties_1` (Add, Put), `set_text_properties` (Set) and
    /// `Fremove_text_properties` / `Fremove_list_of_text_properties` (Remove)
    /// would do to OBJECT's START..END, or None when GNU returns nil before
    /// touching the buffer. With FORCE, the change hooks have already run
    /// and the plan stands even when nothing differs any more.
    pub(crate) fn property_plan(
        &mut self,
        edit: &PropertyEdit,
        start: Value,
        end: Value,
        object: Value,
        force: bool,
    ) -> Result<Option<PropertyPlan>, Fault> {
        let object = if object == Value::NIL {
            self.buffer_index().map_err(Fault::Error)?;
            self.buffer_cell()
        } else {
            object
        };
        // validate_plist comes before the range.
        let plist = self.text_property_pairs(edit)?;
        let nothing = match edit {
            PropertyEdit::Add(_) => plist.is_empty(),
            PropertyEdit::Remove(names) => names.is_empty(),
            _ => false,
        };
        if nothing && !force { return Ok(None); }
        let Some(region) = self.text_property_region(start, end, object)? else { return Ok(None) };
        region.plan(object, edit, &plist, force, |range, key, value| {
            self.runs_first_unlike(object, range, key, value)
        })
    }

    /// EDIT over BYTES of BUFFER whatever its restriction, with no change
    /// hooks: how a buffer's owner (a terminal) decorates its own text, as
    /// it edits that text in full-buffer coordinates.
    pub(crate) fn property_plan_whole(
        &mut self,
        edit: &PropertyEdit,
        buffer: Value,
        bytes: Range<ByteOffset>,
    ) -> Result<Option<PropertyPlan>, Fault> {
        let plist = self.text_property_pairs(edit)?;
        let Some(Object::Buffer(text)) = self.object_if(buffer) else { return Err(Fault::Wrong("bufferp", buffer)) };
        if bytes.is_empty() || bytes.end > ByteOffset(text.len_bytes()) {
            return Ok(None);
        }
        let char_of = |at| text.char_of_byte(at).map(|c| i64::try_from(c.0).unwrap_or(i64::MAX) + 1).map_err(Fault::Error);
        let chars = (char_of(bytes.start)?, char_of(bytes.end)?);
        let region = Region::buffer(bytes, chars, text.has_intervals());
        region.plan(buffer, edit, &plist, false, |range, key, value| {
            self.runs_first_unlike(buffer, range, key, value)
        })
    }

    /// The undo entries (BEG END PROP OLD-VALUE) of CHANGE over RANGE of a
    /// buffer, interval by interval in order, as `add_properties`,
    /// `remove_properties` and `set_properties` record them.
    fn property_undo(&self, object: Value, range: Range<ByteOffset>, change: &Change) -> Result<Vec<(i64, i64, Value, Value)>, Fault> {
        let mut undo = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let next = self.runs_next_change(object, at, range.end);
            let (b, e) = (self.char_position(object, at)?, self.char_position(object, next)?);
            let mut record = |key: Key, old: Option<Value>| undo.push((b, e, key.symbol(), old.unwrap_or(Value::NIL)));
            match change {
                Change::Reset => {}
                Change::Add(pairs) => for &(key, value) in pairs.iter() {
                    let before = self.runs_get_property(object, at, key);
                    if before != Some(value) { record(key, before); }
                },
                Change::Remove(keys) => for &key in keys {
                    let before = self.runs_get_property(object, at, key);
                    if before.is_some() { record(key, before); }
                },
                Change::Face { face, .. } => {
                    let before = self.runs_get_property(object, at, Key::FACE);
                    if before != Some(*face) { record(Key::FACE, before); }
                }
                Change::Set(pairs) => {
                    // set_properties: each old property PROPERTIES gives
                    // another value, then each new one the text lacked.
                    let present = self.runs_properties_at(object, at);
                    for &(key, value) in &present {
                        // property_value is Qunbound for a key PROPERTIES lacks.
                        if pairs.property(key) != Some(value) { record(key, Some(value)); }
                    }
                    for &(key, _) in pairs.iter() {
                        if present.property(key).is_none() { record(key, None); }
                    }
                }
            }
            at = next;
        }
        Ok(undo)
    }

    /// The `face` of `add_properties` over RANGE of OBJECT: each interval whose face
    /// is not FACE, with the list that combines them.
    fn combined_faces(&mut self, object: Value, range: Range<ByteOffset>, face: Value, append: bool) -> Vec<(Range<ByteOffset>, Value)> {
        let mut runs = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let next = self.runs_next_change(object, at, range.end);
            let before = self.runs_get_property(object, at, Key::FACE);
            if before != Some(face) { runs.push((at..next, before)); }
            at = next;
        }
        runs.into_iter().map(|(run, before)| (run, match before {
            None => face,
            Some(old) => self.combined_face(old, face, append),
        })).collect()
    }

    /// modify_text_properties' tail for BUFFER, after its hooks: with HOOKS
    /// (modification hooks not inhibited) deactivate-mark is set; then the
    /// first-change entry and the modification count.
    pub(crate) fn property_modify_tail(&mut self, buffer: Value, hooks: bool) -> Result<(), Fault> {
        let current = self.buffer_cell();
        self.set_buffer_cell(buffer);
        let result = (|| -> Result<(), Fault> {
            if hooks {
                self.mark_deactivated()?;
            }
            if !self.buffer_state(buffer).map_err(Fault::Error)?.modified() {
                self.record_first_change().map_err(Fault::Error)?;
            }
            self.buffer_state_mut(buffer).map_err(Fault::Error)?.record_change(false);
            Ok(())
        })();
        self.set_buffer_cell(current);
        result
    }

    /// Whether BUFFER keeps undo: its undo list is not t.
    pub(crate) fn keeps_undo(&mut self, buffer: Value) -> Result<bool, Fault> {
        let index = buffer.object_index().map_err(Fault::Error)?;
        Ok(self.undo_list_of(index) != Value::TRUE)
    }

    /// Install PLAN, recording its undo entries first with UNDO, for a
    /// buffer that keeps undo.
    pub(crate) fn property_install(&mut self, plan: PropertyPlan, undo: bool) -> Result<(), Fault> {
        if Self::image_value(plan.object) {
            let (condition, data) = self.read_only_signal(plan.object);
            return Err(Fault::Signal(condition, data));
        }
        let index = plan.object.object_index().map_err(Fault::Error)?;
        if undo {
            let undo = self.property_undo(plan.object, plan.range.clone(), &plan.change)?;
            let current = self.buffer_cell();
            self.set_buffer_cell(plan.object);
            let result = undo.iter().try_for_each(|(beg, end, prop, value)| {
                self.record_property_change(*beg, *end, *prop, *value).map_err(Fault::Error)
            });
            self.set_buffer_cell(current);
            result?;
        }
        let faces = match plan.change {
            Change::Face { face, append } => self.combined_faces(plan.object, plan.range.clone(), face, append),
            _ => Vec::new(),
        };
        let (change, range) = (plan.change, plan.range);
        if let Object::Bytes(bytes) = self.objects.entry_mut(index) {
            let string = Box::new(data::LispString::from_bytes(bytes.clone(), false));
            *self.objects.entry_mut(index) = if string.is_utf8() { Object::String(string) } else { Object::RawString(string) };
        }
        let is_buffer = self.buffer_state_if(plan.object).is_some();
        self.install_property_change(index, change, range, faces);
        if is_buffer {
            self.display_state.version += 1;
        } else {
            self.display_state.string_writes += 1;
        }
        Ok(())
    }

    fn install_property_change(
        &mut self,
        index: usize,
        change: Change,
        range: Range<ByteOffset>,
        faces: Vec<(Range<ByteOffset>, Value)>,
    ) {
        use crate::store_val::store_key;
        use romacs_store::{PropSet, Typed};
        let bytes = range.start.0..range.end.0;
        match change {
            Change::Reset => match self.objects.entry_mut(index) {
                Object::Buffer(b) => b.prop_reset(),
                Object::ByteBuffer(b) => b.store_mut().reset_props(),
                Object::String(s) | Object::RawString(s) => s.properties.reset(),
                _ => unreachable!(),
            },
            Change::Add(ref pairs) | Change::Set(ref pairs) => {
                let uninterned = pairs.iter().any(|&(k, _)| self.is_uninterned_key(k));
                let mut encode = |&(k, v): &(Key, Value)| (store_key(k), self.intern_store_val(v), Typed::None);
                let many;
                let stored: &[_] = match &**pairs {
                    [pair] => &[encode(pair)],
                    pairs => {
                        many = pairs.iter().map(encode).collect::<Vec<_>>();
                        &many
                    }
                };
                if matches!(change, Change::Add(_)) {
                    self.apply_prop_put(index, bytes, stored, uninterned);
                } else {
                    self.apply_prop_set(index, bytes, PropSet::from_pairs(stored), uninterned);
                }
            }
            Change::Remove(keys) => self.apply_prop_remove(index, bytes, &keys),
            Change::Face { .. } => {
                let fk = store_key(Key::FACE);
                let sv_faces: Vec<_> = faces.into_iter().map(|(r, f)| (r.start.0..r.end.0, self.intern_store_val(f))).collect();
                for (r, f) in sv_faces {
                    self.apply_prop_put(index, r, &[(fk, f, Typed::None)], false);
                }
            }
        }
    }

    fn apply_prop_set(
        &mut self,
        index: usize,
        bytes: Range<usize>,
        set: romacs_store::PropSet<crate::store_val::StoreVal>,
        uninterned: bool,
    ) {
        match self.objects.entry_mut(index) {
            Object::Buffer(b) => { b.prop_set(bytes, set, uninterned); }
            Object::ByteBuffer(b) => b.prop_set(bytes, set, uninterned),
            Object::String(s) | Object::RawString(s) => {
                let len = s.bytes().len();
                s.properties.set_props(len, bytes, set, uninterned);
            }
            _ => unreachable!(),
        }
    }

    fn apply_prop_remove(&mut self, index: usize, bytes: Range<usize>, keys: &[Key]) {
        use crate::store_val::store_key;
        let many;
        let slice: &[_] = match keys {
            [key] => &[store_key(*key)],
            keys => {
                many = keys.iter().copied().map(store_key).collect::<Vec<_>>();
                &many
            }
        };
        match self.objects.entry_mut(index) {
            Object::Buffer(b) => { b.prop_remove(bytes, slice); }
            Object::ByteBuffer(b) => b.prop_remove(bytes, slice),
            Object::String(s) | Object::RawString(s) => s.properties.remove_keys(bytes, slice),
            _ => unreachable!(),
        }
    }

    fn apply_prop_put(
        &mut self,
        index: usize,
        bytes: Range<usize>,
        pairs: &[(romacs_store::Key, crate::store_val::StoreVal, romacs_store::Typed)],
        uninterned: bool,
    ) {
        match self.objects.entry_mut(index) {
            Object::Buffer(b) => { b.prop_put(bytes, pairs, uninterned); }
            Object::ByteBuffer(b) => b.prop_put(bytes, pairs, uninterned),
            Object::String(s) | Object::RawString(s) => {
                let len = s.bytes().len();
                s.properties.put_pairs(len, bytes, pairs, uninterned);
            }
            _ => unreachable!(),
        }
    }

    /// The whole of a property change that runs no Lisp: HOOKS says whether
    /// modification hooks were not inhibited (none being set), UNDO whether
    /// a buffer keeps undo.
    pub(crate) fn property_apply(&mut self, plan: PropertyPlan, hooks: bool, undo: bool) -> Result<(), Fault> {
        if self.buffer_state_if(plan.object).is_some() { self.property_modify_tail(plan.object, hooks)?; }
        self.property_install(plan, undo)
    }

    /// A property edit on a string, which has no change hooks.
    pub(crate) fn property_edit_now(&mut self, edit: &PropertyEdit, start: Value, end: Value, object: Value) -> Out {
        match self.property_plan(edit, start, end, object, false)? {
            Some(plan) => {
                let undo = self.buffer_state_if(plan.object).is_some() && self.keeps_undo(plan.object)?;
                self.property_apply(plan, false, undo)?;
                Ok(Value::TRUE)
            }
            None => Ok(Value::NIL),
        }
    }

    /// The run of BUFFER's properties at AT: where it ends, and its
    /// properties as a plist (symbols and values, traced once returned).
    pub(crate) fn property_run_at(&mut self, buffer: Value, at: ByteOffset) -> Result<(ByteOffset, Value), Fault> {
        let end = ByteOffset(self.text(buffer).map_err(Fault::Error)?.len_bytes());
        let run_end = if at < end { self.runs_next_change(buffer, at, end) } else { end };
        let items: Vec<Value> = self.runs_properties_at(buffer, at).into_iter().flat_map(|(key, value)| [key.symbol(), value]).collect();
        Ok((run_end, self.list_value(&items)))
    }

    /// add_properties' face combination: a list (other than an anonymous
    /// face, which starts with a keyword) gains FACE in front or, copied, at
    /// the end; a single face becomes a two-element list.
    fn combined_face(&mut self, old: Value, face: Value, append: bool) -> Value {
        let cons = |vm: &mut Self, car, cdr| vm.alloc_cons(car, cdr);
        let anonymous = self.cons_pair(old).ok().is_some_and(|(head, _)| {
            head.index_if(7).and_then(|n| n.checked_sub(1)).and_then(|n| self.symbol_names.get(n)).is_some_and(|n| n.starts_with(':'))
        });
        if self.cons_pair(old).is_ok() && !anonymous {
            if !append { return cons(self, face, old); }
            let items = self.list_values(old).unwrap_or_default();
            let tail = cons(self, face, Value::NIL);
            return items.into_iter().rev().fold(tail, |rest, item| cons(self, item, rest));
        }
        let tail = cons(self, if append { face } else { old }, Value::NIL);
        cons(self, if append { old } else { face }, tail)
    }

    /// verify_interval_modification's hooks: the distinct `modification-hooks'
    /// values of the characters in RANGE of BUFFER, in order.
    pub(crate) fn modification_hooks_in(&mut self, buffer: Value, range: Range<ByteOffset>) -> Result<Vec<Value>, Fault> {
        if self.textget_nowhere(buffer, &[Key::MODIFICATION_HOOKS]) { return Ok(Vec::new()); }
        let runs = self.property_runs(buffer, range, &[Key::MODIFICATION_HOOKS]);
        let current = self.buffer_cell();
        self.set_buffer_cell(buffer);
        let mut hooks = Vec::new();
        let result = runs.iter().try_for_each(|(_, plist)| {
            let value = self.text_property_in(plist, Key::MODIFICATION_HOOKS)?;
            if value != Value::NIL && hooks.last() != Some(&value) { hooks.push(value); }
            Ok(())
        });
        self.set_buffer_cell(current);
        result.map(|()| hooks)
    }

    fn text_property_pairs(&self, edit: &PropertyEdit) -> Result<Vec<(Value, Value)>, Fault> {
        let (PropertyEdit::Add(plist) | PropertyEdit::Set(plist)) = *edit else {
            return Ok(Vec::new());
        };
        if plist == Value::NIL {
            return Ok(vec![]);
        }
        if self.cons_pair(plist).is_err() {
            return Ok(vec![(plist, Value::NIL)]);
        }
        let mut pairs = Vec::new();
        let mut tail = plist;
        let mut seen = HashSet::default();
        while let Ok((key, rest)) = self.cons_pair(tail) {
            if !seen.insert(tail.0) {
                return Err(Fault::Circular(plist));
            }
            let (value, next) = self
                .cons_pair(rest)
                .map_err(|_| Fault::Error("Odd length text property list".into()))?;
            pairs.push((key, value));
            tail = next;
        }
        Ok(pairs)
    }

    /// The name of KEY's symbol when the initial obarray holds it: what a
    /// format that writes keys by name can read back as the same key.
    pub(crate) fn property_key_name(&self, key: Key) -> Option<&str> {
        let symbol = key.symbol();
        if symbol == Value::NIL {
            return Some("nil");
        }
        if symbol == Value::TRUE {
            return Some("t");
        }
        let slot = symbol.index_if(7)?.checked_sub(1)?;
        let name = self.symbol_names.get(slot)?;
        (self.names.get(name) == Some(&slot)).then_some(name.as_str())
    }

    /// The key of the initial obarray's symbol NAME, if there is one: no
    /// text has a property under a name never interned.
    pub(crate) fn property_key(&self, name: &str) -> Option<Key> {
        match name {
            "nil" => Key::of(Value::NIL),
            "t" => Key::of(Value::TRUE),
            _ => self.names.get(name).and_then(|&slot| Key::of(Value::reference(slot + 1, 7))),
        }
    }

    /// The key of the symbol NAME, interned if need be.
    pub(crate) fn intern_property_key(&mut self, name: &str) -> Key {
        Key::of(self.property_key_symbol(name)).expect("a symbol")
    }

    pub(crate) fn text_property_position(
        &self,
        value: Value,
    ) -> Result<i64, Fault> {
        if let Some(number) = value.integer_value() {
            return Ok(number);
        }
        if let Some(Object::Bignum(number)) = self.object_if(value) {
            return Ok(if number.sign() == num_bigint::Sign::Minus {
                Value::MIN_FIXNUM
            } else {
                Value::MAX_FIXNUM
            });
        }
        if matches!(self.object_if(value), Some(Object::Marker(_))) {
            return self
                .marker_position_value(value)
                .map_err(Fault::Error)?
                .integer_value()
                .ok_or_else(|| Fault::Error("Marker does not point anywhere".into()));
        }
        Err(Fault::Wrong("integer-or-marker-p", value))
    }

    fn text_property_region(&self, start: Value, end: Value, object: Value) -> Result<Option<Region>, Fault> {
        // CHECK_STRING_OR_BUFFER comes before the positions.
        let string = if self.buffer_state_if(object).is_some() {
            None
        } else {
            Some(self.str_view(object).ok_or_else(|| Fault::Wrong("buffer-or-string-p", object))?)
        };
        let a = self.text_property_position(start)?;
        let z = self.text_property_position(end)?;
        if a == z { return Ok(None); }
        let (a, z) = (a.min(z), a.max(z));
        let range_error = || Fault::Range(start, end);
        let region = if let Some(string) = string {
            let (a, z) = (
                usize::try_from(a).map_err(|_| range_error())?,
                usize::try_from(z).map_err(|_| range_error())?,
            );
            if z > string.len() { return Err(range_error()); }
            let obj = self.object_if(object);
            let offset = |index| match obj {
                Some(Object::String(s) | Object::RawString(s)) => {
                    s.byte_offset(CharOffset(index)).map(ByteOffset).ok_or_else(range_error)
                }
                _ => Ok(ByteOffset(index)),
            };
            let range = offset(a)?..offset(z)?;
            let whole = range.start.0 == 0 && range.end.0 == string.bytes().len();
            let has = matches!(obj, Some(Object::String(s) | Object::RawString(s)) if s.properties.has_intervals());
            Region::string(range, whole, has)
        } else {
            if a < 1 { return Err(range_error()); }
            let text = self.text(object).map_err(Fault::Error)?;
            let offset = |pos: i64| text.byte_of_char(CharOffset(pos as usize - 1)).map_err(|_| range_error());
            let range = offset(a)?..offset(z)?;
            let accessible = text.accessible();
            if range.start < accessible.start || range.end > accessible.end { return Err(range_error()); }
            Region::buffer(range, (a, z), self.buffer_has_intervals(object))
        };
        Ok(Some(region))
    }

    pub(crate) fn text_property_find(
        &self,
        list: Value,
        matches: impl Fn(Value) -> bool,
    ) -> Result<Option<Value>, Fault> {
        let mut tail = list;
        let mut walk = annotations::TailWalk::new(list);
        // A tail that is no cons ends the walk; testing the tag first spares
        // the error `cons_pair' would format for it.
        while tail.index_if(3).is_some() && let Ok((value, next)) = self.cons_pair(tail) {
            if matches(value) {
                return Ok(Some(value));
            }
            tail = next;
            if walk.cycle(tail) {
                return Err(Fault::Circular(list));
            }
        }
        if tail != Value::NIL {
            return Err(Fault::Wrong("listp", list));
        }
        Ok(None)
    }

    /// textget over one character's properties PLIST (`char_properties'):
    /// the property itself, else its category's, an alias's, or the default.
    pub(crate) fn text_property_in(
        &mut self,
        plist: &[(Key, Value)],
        key: Key,
    ) -> Result<Value, Fault> {
        if let Some(value) = plist.property(key) {
            return Ok(value);
        }
        let symbol = key.symbol();
        if let Some(category) = plist.property(Key::CATEGORY)
            && Key::of(category).is_some()
        {
            let value = self.get_property(category, symbol)?;
            if value != Value::NIL {
                return Ok(value);
            }
        }
        let (aliases, defaults) = self.textget_variables();
        if let Some(entry) = self.text_property_find(aliases, |entry| {
            entry.index_if(3).is_some() && self.cons_pair(entry).is_ok_and(|(key, _)| key == symbol)
        })? {
            let (_, mut tail) = self.cons_pair(entry).map_err(Fault::Error)?;
            let mut walk = annotations::TailWalk::new(tail);
            while tail.index_if(3).is_some() && let Ok((alias, next)) = self.cons_pair(tail) {
                // GNU aliases consult the direct plist, never the category.
                if let Some(value) = Key::of(alias).and_then(|alias| plist.property(alias))
                    && value != Value::NIL
                {
                    return Ok(value);
                }
                tail = next;
                if walk.cycle(tail) {
                    return Err(Fault::Circular(tail));
                }
            }
        }
        Ok(self.plist_lookup(defaults, symbol))
    }

    /// The properties of BUFFER's character at AT, newest first.
    pub(crate) fn char_properties(&self, buffer: Value, at: ByteOffset) -> Vec<(Key, Value)> {
        self.runs_properties_at(buffer, at)
    }

    /// The property runs of BUFFER over RANGE as `text_property_in' sees
    /// PROPERTIES: each run's start and its characters' values of the keys
    /// that textget reads for them, so a run ends only where one could change.
    pub(crate) fn property_runs(
        &mut self,
        buffer: Value,
        range: Range<ByteOffset>,
        properties: &[Key],
    ) -> Vec<(ByteOffset, Vec<(Key, Value)>)> {
        let keys = self.textget_keys(properties);
        let Some(runs) = self.object_prop_runs(buffer) else { return Vec::new() };
        let pool = &self.store_pool;
        match &keys {
            Some(keys) => {
                let mut out = Vec::new();
                let mut at = range.start.0;
                while at < range.end.0 {
                    let next = keys.iter().fold(range.end.0, |lim, &k| {
                        lim.min(runs.single_prop_change(romacs_store::Dir::Forward, at, lim, crate::store_val::store_key(k)).0)
                    });
                    let pairs = runs.at(at).map_or_else(Vec::new, |(set, _)| {
                        keys.iter().filter_map(|&k| set.get(crate::store_val::store_key(k)).map(|p| (k, pool.resolve(&p.value)))).collect()
                    });
                    out.push((ByteOffset(at), pairs));
                    at = next;
                }
                out
            }
            None => runs
                .iter(range.start.0..range.end.0)
                .map(|(r, set)| {
                    let pairs = set.props().iter().map(|p| (crate::store_val::key_from_store(p.key), pool.resolve(&p.value))).collect();
                    (ByteOffset(r.start), pairs)
                })
                .collect(),
        }
    }

    /// The keys `text_property_in' reads for PROPERTIES: each, `category',
    /// and their `char-property-alias-alist' aliases.  None, meaning every
    /// key, when that list is malformed, so its error surfaces as before.
    fn textget_keys(&self, properties: &[Key]) -> Option<Vec<Key>> {
        let aliases = self.textget_variables().0;
        let mut keys = vec![Key::CATEGORY];
        for &property in properties {
            keys.push(property);
            let entry = self.text_property_find(aliases, |entry| entry.index_if(3).is_some() && self.cons_pair(entry).is_ok_and(|(key, _)| key == property.symbol())).ok()?;
            let Some(entry) = entry else { continue };
            let (_, mut tail) = self.cons_pair(entry).ok()?;
            let mut walk = annotations::TailWalk::new(tail);
            while tail.index_if(3).is_some() && let Ok((alias, next)) = self.cons_pair(tail) {
                keys.extend(Key::of(alias));
                tail = next;
                if walk.cycle(tail) {
                    return None;
                }
            }
        }
        Some(keys)
    }

    /// Whether textget reads nil for each of PROPERTIES at every character
    /// of BUFFER: the text has none of them, nor `category`, nor one of
    /// their aliases, and no default gives one.  One look at the text's
    /// keys, whatever its runs; false when in doubt.
    fn textget_nowhere(&self, buffer: Value, properties: &[Key]) -> bool {
        let (aliases, defaults) = self.textget_variables();
        let has_key = |k: Key| self.object_prop_runs(buffer).is_some_and(|r| r.has_prop_key(crate::store_val::store_key(k)));
        if has_key(Key::CATEGORY) || properties.iter().any(|&property| has_key(property)) { return false; }
        // Without an alias or a default, the text's own keys were all there
        // is to ask.
        if aliases == Value::NIL && defaults == Value::NIL { return true; }
        properties.iter().all(|&property| {
            if self.plist_lookup(defaults, property.symbol()) != Value::NIL { return false; }
            let Ok(entry) = self.text_property_find(aliases, |entry| entry.index_if(3).is_some() && self.cons_pair(entry).is_ok_and(|(key, _)| key == property.symbol())) else { return false };
            let Some(Ok((_, mut tail))) = entry.map(|entry| self.cons_pair(entry)) else { return entry.is_none() };
            let mut walk = annotations::TailWalk::new(tail);
            while tail.index_if(3).is_some() && let Ok((alias, next)) = self.cons_pair(tail) {
                if Key::of(alias).is_some_and(has_key) { return false; }
                tail = next;
                if walk.cycle(tail) { return false; }
            }
            true
        })
    }

    /// Whether BUFFER's text has an interval tree (verify_interval_modification
    /// checks nothing without one).
    pub(crate) fn buffer_has_intervals(&self, buffer: Value) -> bool {
        match self.object_if(buffer) {
            Some(Object::Buffer(b)) => b.has_intervals(),
            Some(Object::ByteBuffer(b)) => b.has_intervals(),
            _ => false,
        }
    }

    pub(crate) fn text_property_signal(&mut self, name: &str, data: &[Value]) -> Fault {
        let symbol = Value::reference(self.slot(name) + 1, 7);
        Fault::Signal(symbol, self.list_value(data))
    }

    /// prepare_to_modify_buffer's read-only checks over RANGE of buffer
    /// OBJECT (verify_interval_modification's text-read-only, and
    /// buffer-read-only).
    pub(crate) fn check_text_property_edit(
        &mut self,
        object: Value,
        range: Range<ByteOffset>,
    ) -> Result<(), Fault> {
        let slot = self.known_slot(Known::BufferReadOnly);
        let read_only = self.change_value(slot)?;
        self.check_text_edit(object, range, read_only)
    }

    /// `check_text_property_edit' given `buffer-read-only', which the
    /// caller has read.
    pub(crate) fn check_text_edit(
        &mut self,
        object: Value,
        range: Range<ByteOffset>,
        read_only: Value,
    ) -> Result<(), Fault> {
        // No character reads either property: the buffer's own state decides.
        let nowhere = self.textget_nowhere(object, &[Key::READ_ONLY, Key::INHIBIT_READ_ONLY]);
        if nowhere && read_only == Value::NIL { return Ok(()); }
        let slot = self.known_slot(Known::InhibitReadOnly);
        let inhibit = self.change_value(slot)?;
        let read_only = read_only != Value::NIL && inhibit == Value::NIL;
        if nowhere {
            return if read_only { Err(self.text_property_signal("buffer-read-only", &[object])) } else { Ok(()) };
        }
        let runs = self.property_runs(object, range.clone(), &[Key::READ_ONLY, Key::INHIBIT_READ_ONLY]);
        let first = self.char_properties(object, range.start);
        if read_only && self.text_property_in(&first, Key::INHIBIT_READ_ONLY)? == Value::NIL {
            return Err(self.text_property_signal("buffer-read-only", &[object]));
        }
        let selective = self.cons_pair(inhibit).is_ok();
        let ignore = inhibit != Value::NIL && !selective;
        for (_, plist) in &runs {
            let value = self.text_property_in(plist, Key::READ_ONLY)?;
            let express = self.text_property_in(plist, Key::INHIBIT_READ_ONLY)?
                != Value::NIL
                || (value != Value::NIL
                    && selective
                    && self
                        .text_property_find(inhibit, |item| item == value)?
                        .is_some());
            if value != Value::NIL && !ignore && !express {
                let data = if self.str_view(value).is_some() {
                    vec![value]
                } else {
                    vec![]
                };
                return Err(self.text_property_signal("text-read-only", &data));
            }
            if read_only && !express {
                return Err(self.text_property_signal("buffer-read-only", &[object]));
            }
        }
        Ok(())
    }
}
