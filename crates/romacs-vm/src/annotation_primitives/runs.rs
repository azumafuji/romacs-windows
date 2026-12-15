//! Indexed searches for a value or a single-property change.
use crate::{
    Result, Value, Vm,
    annotations::{Place, PropertyRuns, PropertyText, key_boundary}, coordinates::ByteOffset,
    prim::{Fault, Out}, properties::{Key, Plist}, store_val::{StorePool, StoreVal, store_key},
};
use romacs_store::{Dir::{self, Backward, Forward}, props::Prop};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) enum Search {
    Equal(Value),
    Unequal(Value),
    Change(Dir),
}

impl Search {
    fn matches(self, value: Value, first: Option<Value>) -> bool {
        match self {
            Self::Equal(want) => value == want,
            Self::Unequal(want) => value != want,
            Self::Change(_) => first.is_some_and(|v| v != value),
        }
    }

    /// A property's absence and an explicit nil compare equal in Lisp.
    fn indexed(self, runs: &PropertyRuns, pool: &StorePool, key: romacs_store::Key, bytes: Range<ByteOffset>) -> Option<ByteOffset> {
        let value = |p: Option<&Prop<StoreVal>>| p.map_or(Value::NIL, |p| pool.resolve(&p.value));
        match self {
            Self::Change(dir) => {
                let (at, limit) = match dir {
                    Forward => (bytes.start.0, bytes.end.0),
                    Backward => (bytes.end.0, bytes.start.0),
                };
                let (hit, _) = runs.single_prop_change_by_counted(dir, at, limit, key, |a, b| value(a) == value(b));
                (hit != limit).then_some(ByteOffset(hit))
            }
            Self::Equal(_) | Self::Unequal(_) => runs.prop_unlike_by(
                Forward, bytes.start.0..bytes.end.0, key, |p| !self.matches(value(p), None),
            ).map(ByteOffset),
        }
    }
}

impl Vm {
    pub(crate) fn object_prop_runs(&self, object: Value) -> Option<&PropertyRuns> {
        self.object_if(object).and_then(PropertyText::of)?.runs()
    }

    pub(super) fn property_previous_text_boundary(&self, object: Value, at: ByteOffset, floor: ByteOffset) -> ByteOffset {
        self.object_prop_runs(object).map_or(floor, |runs| key_boundary(runs, Backward, at, floor, None))
    }

    pub(crate) fn text_property_not_all_values(
        &mut self, start: Value, end: Value, property: Value, value: Value, object: Value,
    ) -> Out {
        self.text_property_scan(start, end, property, Search::Unequal(value), object)
    }

    pub(crate) fn text_property_any_values(
        &mut self, start: Value, end: Value, property: Value, value: Value, object: Value,
    ) -> Out {
        self.text_property_scan(start, end, property, Search::Equal(value), object)
    }

    fn text_property_scan(
        &mut self, start: Value, end: Value, property: Value, search: Search, object: Value,
    ) -> Out {
        let object = self.property_query_object(object)?;
        // validate_interval_range checks the object first, then accepts
        // equal endpoints before checking the range.
        let text = self.property_text(object)?;
        let (a, b) = (self.text_property_position(start)?, self.text_property_position(end)?);
        if a == b { return Ok(Value::NIL); }
        let (from, to) = (a.min(b), a.max(b));
        let (low, high) = text.bounds().map_err(Fault::Error)?;
        if from < low || to > high { return Err(Fault::Range(start, end)); }
        // Without any intervals GNU consults no plist, even the defaults.
        if text.runs().is_none_or(PropertyRuns::props_is_empty) {
            return if search.matches(Value::NIL, None) { Value::integer(from).map_err(Fault::Error) } else { Ok(Value::NIL) };
        }
        let bytes = text.byte(from).map_err(Fault::Error)?..text.byte(to).map_err(Fault::Error)?;
        let hit = self.find_property_run(object, bytes, property, search)?;
        let Some(byte) = hit else { return Ok(Value::NIL) };
        Value::integer(self.property_text(object)?.position(byte).map_err(Fault::Error)?).map_err(Fault::Error)
    }

    /// Use the key index if neither categories, aliases nor defaults can
    /// decide the value. Validate each consulted alias list before use.
    fn direct_prop_key(&self, runs: &PropertyRuns, prop: Value) -> Result<Option<romacs_store::Key>> {
        let Some(name) = Key::of(prop) else { return Ok(None) };
        if runs.has_prop_key(store_key(Key::CATEGORY)) { return Ok(None); }
        let (alist, defaults) = self.textget_variables();
        if defaults != Value::NIL && self.annotation_plist(defaults, prop)?.is_some_and(|v| v != Value::NIL) {
            return Ok(None);
        }
        if alist != Value::NIL {
            for alias in self.annotation_aliases(alist, prop)? {
                if Key::of(alias).is_none_or(|k| runs.has_prop_key(store_key(k))) {
                    return Ok(None);
                }
            }
        }
        Ok(Some(store_key(name)))
    }

    /// Textget is constant between changes of the deciding keys. Read the
    /// store set directly, even when malformed aliases require all boundaries.
    pub(super) fn find_property_run(
        &mut self, object: Value, bytes: Range<ByteOffset>, prop: Value, search: Search,
    ) -> std::result::Result<Option<ByteOffset>, Fault> {
        let Some(mut runs) = self.property_text(object)?.runs() else {
            // Plain byte strings have one value, but resolving it can signal.
            self.annotation_resolve(&Place::store(None, &self.store_pool), prop).map_err(Fault::Error)?;
            return Ok(None);
        };
        if let Some(key) = self.direct_prop_key(runs, prop).map_err(Fault::Error)? {
            return Ok(search.indexed(runs, &self.store_pool, key, bytes));
        }
        let (dir, mut at, limit) = match search {
            Search::Change(Backward) => (Backward, bytes.end, bytes.start),
            _ => (Forward, bytes.start, bytes.end),
        };
        let mut first = None;
        let mut unset = None;
        let name = Key::of(prop);
        let mut keys = name.map(|k| vec![k, Key::CATEGORY]);
        let mut aliases_read = false;
        let mut steps = 0u32;
        while at != limit {
            steps = steps.wrapping_add(1);
            if steps.is_multiple_of(1024) && self.native_stop_due() {
                self.native_poll()?;
                let Some(current) = self.property_text(object)?.runs() else { return Ok(None) };
                runs = current;
            }
            let sample = if dir == Forward { at } else { ByteOffset(at.0 - 1) };
            let place = Place::at(Some(runs), &self.store_pool, sample);
            // Own values shadow even an invalid alias list. Consult it
            // only after the first missing key, and skip absent keys.
            if !aliases_read && name.is_some_and(|k| place.property(k).is_none()) {
                keys = self.deciding_keys(prop).ok();
                if let Some(keys) = &mut keys {
                    keys.retain(|&key| runs.has_prop_key(store_key(key)));
                }
                aliases_read = true;
            }
            let empty = keys.as_ref().is_some_and(|keys| keys.iter().all(|&k| place.property(k).is_none()));
            let value = if empty && let Some(value) = unset { value } else {
                let value = self.annotation_resolve(&place, prop).map_err(Fault::Error)?;
                if empty { unset = Some(value); }
                value
            };
            if search.matches(value, first) { return Ok(Some(at)); }
            first.get_or_insert(value);
            at = key_boundary(runs, dir, at, limit, keys.as_deref());
        }
        Ok(None)
    }
}
