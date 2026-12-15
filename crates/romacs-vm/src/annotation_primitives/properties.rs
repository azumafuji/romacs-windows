//! Character and insertion properties from overlays and text.
use super::overlays::Query;
use crate::{
    Result, Value, Vm, annotations::{AnnotatedBuffer, PropertyText},
    coordinates::{ByteOffset, CharOffset},
    data::Object, properties::Key,
};
use std::ops::Range;

impl Vm {
    pub(crate) fn get_char_property_values(
        &mut self,
        position: Value,
        property: Value,
        object: Value,
    ) -> Result<Value> {
        Ok(self.get_char_property_and_overlay_values(position, property, object)?.0)
    }

    /// textprop.c `get_char_property_and_overlay`: POSITION's PROPERTY in
    /// OBJECT and the overlay that supplied it, nil for a text property.
    pub(crate) fn get_char_property_and_overlay_values(
        &mut self,
        position: Value,
        property: Value,
        object: Value,
    ) -> Result<(Value, Value)> {
        // A window means its buffer, seeing only overlays whose `window'
        // property is nil or that window.
        let (object, window) = match self.object_if(object) {
            _ if object == Value::NIL => {
                self.buffer_index()?;
                (self.buffer_cell(), None)
            }
            Some(Object::Window(w)) => (w.buffer, Some(object)),
            _ => (object, None),
        };
        if self.overlay_store(object).is_some() {
            let byte = self.overlay_position(object, position, false)?;
            return self.char_property_at_byte(object, byte, property, window);
        }
        let at = position.as_integer()?;
        if at < 0 { return Err("index out of range".into()); }
        let place = self.annotation_place(object, at)?;
        Ok((self.annotation_resolve(&place, property)?, Value::NIL))
    }

    /// `Fget_text_property` (POSITION, PROPERTY, OBJECT) for a buffer of
    /// either kind or a string: args-out-of-range outside its text.
    pub(crate) fn text_property_at(&self, object: Value, position: i64, property: Value) -> std::result::Result<Value, crate::prim::Fault> {
        use crate::prim::Fault;
        let place = match (position >= 0).then(|| self.annotation_place(object, position)) {
            Some(Ok(place)) => place,
            Some(Err(e)) if e != "index out of range" => return Err(Fault::Error(e)),
            _ => {
                let at = Value::integer(position).map_err(Fault::Error)?;
                return Err(Fault::Range(at, at));
            }
        };
        self.annotation_resolve(&place, property).map_err(Fault::Error)
    }

    /// textprop.c `get_char_property_and_overlay` at BYTE of BUFFER's overlay
    /// store, as the display iterator and the field checks ask: PROPERTY
    /// of the character there from the highest overlay that applies to
    /// WINDOW (any overlay when None; one whose `window` property is
    /// another window does not), read as `overlay-get` reads it, else from
    /// the text, together with that overlay or nil. A multibyte buffer is
    /// read at BYTE, with no position converted.
    pub(crate) fn char_property_at_byte(&self, buffer: Value, byte: usize, property: Value, window: Option<Value>) -> Result<(Value, Value)> {
        self.char_property_at_byte_masked(buffer, byte, property, window, None)
    }

    /// Reuse a walk's overlay mask across its property lookups.
    pub(super) fn char_property_at_byte_masked(
        &self, buffer: Value, byte: usize, property: Value, window: Option<Value>, mask: Option<u64>,
    ) -> Result<(Value, Value)> {
        let mask = mask.unwrap_or_else(|| self.overlay_query_mask_for(buffer, property));
        let buffer = self.text(buffer)?;
        let text = buffer.overlay_text().ok_or("unibyte buffer not mirrored")?;
        let hit = self.overlay_hit(text, Query::At(byte), mask, |overlay, _| {
            if window.is_some_and(|w| !self.overlay_applies_to(overlay, w)) { return Ok(Value::NIL); }
            self.overlay_get(overlay, property)
        })?;
        if let Some(hit) = hit { return Ok(hit); }
        let at = if buffer.multibyte() { ByteOffset(byte) } else { ByteOffset(text.char_of_byte(ByteOffset(byte))?.0) };
        let place = PropertyText::Buffer(buffer).place_at_byte(&self.store_pool, at)?;
        Ok((self.annotation_resolve(&place, property)?, Value::NIL))
    }

    /// The highest non-nil value and the overlay that supplied it. Reuse
    /// the bounds from the tree for both character and insertion queries.
    fn overlay_hit(
        &self, text: &AnnotatedBuffer, query: Query, mask: u64,
        mut read: impl FnMut(Value, &Range<usize>) -> Result<Value>,
    ) -> Result<Option<(Value, Value)>> {
        if mask == 0 { return Ok(None); }
        let mut having = Vec::new();
        text.visit_owned_masked(query, mask, |overlay, span| {
            let value = read(overlay, &span)?;
            if value != Value::NIL {
                having.push((self.overlay_item_in(overlay, span.start, span.end)?, value));
            }
            Ok(())
        })?;
        Ok(crate::overlay_order::highest_overlay(having, |h| h.0).map(|(item, value)| (value, item.overlay)))
    }

    /// Whether PROPERTY reads nil at every byte in BYTES of BUFFER, a
    /// multibyte buffer, as known without reading any one: no overlay
    /// there has it, no text there has a key that decides it (its own,
    /// `category`, its aliases), and it has no default. False where that
    /// is not known, or where reading the variables would signal (a reader
    /// then signals as it would have).
    pub(crate) fn char_property_absent(&self, buffer: Value, property: Value, bytes: std::ops::Range<usize>) -> bool {
        let Ok(Object::Buffer(b)) = self.object(buffer) else { return false };
        let mask = self.overlay_query_mask_for(buffer, property);
        if mask != 0 {
            let mut present = false;
            let visit = b.visit_owned_masked(Query::IncludingEnd(bytes.clone()), mask, |overlay, _| {
                if !present { present = self.overlay_get(overlay, property)? != Value::NIL; }
                Ok(())
            });
            if present || visit.is_err() { return false; }
        }
        let (aliases, defaults) = self.textget_variables();
        if defaults != Value::NIL && !matches!(self.annotation_plist(defaults, property), Ok(None | Some(Value::NIL))) {
            return false;
        }
        let range = bytes.start..bytes.end;
        let unset = |key: Key| {
            b.store().props().prop_unlike_by(romacs_store::Dir::Forward, range.clone(), crate::store_val::store_key(key), |p| p.is_none()).is_none()
        };
        if aliases == Value::NIL {
            return Key::of(property).is_none_or(unset) && unset(Key::CATEGORY);
        }
        self.deciding_keys(property).is_ok_and(|keys| keys.into_iter().all(unset))
    }

    /// The text properties whose runs decide PROPERTY's char-property
    /// value: its own, `category`, and its `char-property-alias-alist`
    /// aliases. A PROPERTY that is no symbol has no runs of its own.
    pub(crate) fn deciding_keys(&self, property: Value) -> Result<Vec<Key>> {
        let mut keys: Vec<_> = Key::of(property).into_iter().collect();
        let aliases = self.annotation_aliases(self.textget_variables().0, property)?;
        for key in std::iter::once(Key::CATEGORY).chain(aliases.filter_map(Key::of)) {
            if !keys.contains(&key) { keys.push(key); }
        }
        Ok(keys)
    }

    /// editfns.c `Fget_pos_property`: the PROPERTY a character inserted at
    /// POSITION would get, from the highest overlay that would cover it,
    /// else from the text property it would inherit (textprop.c
    /// `text_property_stickiness`).
    pub(crate) fn get_pos_property_values(
        &mut self,
        position: Value,
        property: Value,
        object: Value,
    ) -> std::result::Result<Value, crate::prim::Fault> {
        use crate::prim::Fault;
        let pos = self.scalar_position(position).map_err(Fault::Error)?;
        let object = match self.object_if(object) {
            _ if object == Value::NIL => self.current_annotation_buffer().map_err(Fault::Error)?,
            Some(Object::Window(w)) => w.buffer,
            _ => object,
        };
        // A unibyte buffer's overlays and its narrowing are its mirror's.
        if matches!(self.object_if(object), Some(Object::ByteBuffer(_))) {
            self.mirror_shown(object).map_err(Fault::Error)?;
        }
        let Some(text) = self.overlay_store(object) else {
            return self.text_property_at(object, pos, property);
        };
        let begv = text.char_of_byte(text.accessible().start).map_err(Fault::Error)?.position();
        // ITREE_FOREACH (posn - 1, posn + 1): every overlay meeting that span.
        let byte = |n| text.byte_of_char(CharOffset::clipped(n, text.len_chars())).map(|b| b.0).map_err(Fault::Error);
        let at = byte(pos)?;
        let range = byte(pos - 1)?..byte(pos + 1)?;
        let hit = self.overlay_hit(text, Query::In(range), u64::MAX, |overlay, span| {
            let o = self.overlay(overlay)?;
            Ok(if o.covers_insertion(span, at) { o.own(property) } else { Value::NIL })
        }).map_err(Fault::Error)?;
        if let Some((value, _)) = hit { return Ok(value); }
        self.inherited_property(object, pos, begv, property)
    }

    /// textprop.c `text_property_stickiness`: rear-sticky by default.
    /// When both sides pass on the property, prefer a non-nil rear value.
    fn inherited_property(&mut self, object: Value, pos: i64, begv: i64, property: Value) -> crate::prim::Out {
        use crate::prim::Fault;
        let slot = self.slot("text-property-default-nonsticky");
        let defaults = self.variable_value(slot).map_err(Fault::Error)?;
        let skip = self.assq_cdr(property, defaults).is_some_and(|v| v != Value::NIL);
        let rear_sticky = pos > begv && !skip && {
            let key = self.intern("rear-nonsticky");
            let rear = self.text_property_at(object, pos - 1, key)?;
            rear == Value::NIL || (rear.tag_is(3) && !self.list_prefix(rear).any(|v| v == property))
        };
        let key = self.intern("front-sticky");
        let front = self.text_property_at(object, pos, key)?;
        let front_sticky = front == Value::TRUE || self.list_prefix(front).any(|v| v == property);
        if rear_sticky {
            let previous = self.text_property_at(object, pos - 1, property)?;
            if previous != Value::NIL || !front_sticky { return Ok(previous); }
        }
        if front_sticky { self.text_property_at(object, pos, property) } else { Ok(Value::NIL) }
    }
}
