//! Character and insertion properties from overlays and text.
use crate::{
    Result, Value, Vm,
    coordinates::{ByteOffset, CharOffset},
    data::Object,
};
use romacs_store::Bias;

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
        let at = usize::try_from(position.as_integer()?).map_err(|_| "index out of range")?;
        let raw = self.annotation_raw(object, at)?;
        Ok((self.annotation_resolve(&raw, property)?, Value::NIL))
    }

    /// `Fget_text_property` (POSITION, PROPERTY, OBJECT) for a buffer of
    /// either kind or a string: args-out-of-range outside its text.
    pub(crate) fn text_property_at(&self, object: Value, position: i64, property: Value) -> std::result::Result<Value, crate::prim::Fault> {
        use crate::prim::Fault;
        let place = match usize::try_from(position).ok().map(|at| self.annotation_place(object, at)) {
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
        let object = self.object(buffer)?;
        let text = match object {
            Object::Buffer(b) => b,
            Object::ByteBuffer(b) => b.shown().ok_or("unibyte buffer not mirrored")?,
            _ => return Err("buffer required".into()),
        };
        let mut found = Vec::new();
        text.store().overlays().visit_in(
            text.overlay_owner,
            byte,
            byte,
            true,
            byte == text.len_bytes(),
            &mut |id, _, _| {
                if let Some(&overlay) = text.overlay_values.get(&id)
                    && window.is_none_or(|w| self.overlay_applies_to(overlay, w))
                {
                    found.push(overlay);
                }
            },
        );
        let hit = self.ordered_overlay_hit(found, property)?;
        if hit.0 != Value::NIL { return Ok(hit); }
        let place = match object {
            Object::Buffer(b) => Self::annotation_place_at_byte(b, &self.store_pool, ByteOffset(byte))?,
            // A unibyte buffer keeps its properties by its own positions,
            // not its mirror's bytes.
            _ => self.annotation_place(buffer, text.char_of_byte(ByteOffset(byte))?.0 + 1)?,
        };
        Ok((self.annotation_resolve(&place, property)?, Value::NIL))
    }

    /// Whether PROPERTY reads nil at every byte in BYTES of BUFFER, a
    /// multibyte buffer, as known without reading any one: no overlay
    /// there has it, no text there has a key that decides it (its own,
    /// `category`, its aliases), and it has no default. False where that
    /// is not known, or where reading the variables would signal (a reader
    /// then signals as it would have).
    pub(crate) fn char_property_absent(&self, buffer: Value, property: Value, bytes: std::ops::Range<usize>) -> bool {
        let Ok(Object::Buffer(b)) = self.object(buffer) else { return false };
        if !b.overlay_values.is_empty() {
            let mut present = false;
            b.store().overlays().visit_in(
                b.overlay_owner,
                bytes.start,
                bytes.end,
                false,
                true,
                &mut |id, _, _| {
                    if !present
                        && let Some(&overlay) = b.overlay_values.get(&id)
                        && !self.overlay_get(overlay, property).is_ok_and(|v| v == Value::NIL)
                    {
                        present = true;
                    }
                },
            );
            if present {
                return false;
            }
        }
        let (aliases, defaults) = self.textget_variables();
        if defaults != Value::NIL && !matches!(self.annotation_plist(defaults, property), Ok(None | Some(Value::NIL))) {
            return false;
        }
        let range = bytes.start..bytes.end;
        let unset = |key: crate::properties::Key| {
            b.store().props().prop_unlike_by(romacs_store::Dir::Forward, range.clone(), crate::store_val::store_key(key), |p| p.is_none()).is_none()
        };
        if aliases == Value::NIL {
            return crate::properties::Key::of(property).is_none_or(unset) && unset(crate::properties::Key::CATEGORY);
        }
        self.deciding_keys(property).is_ok_and(|keys| keys.into_iter().all(unset))
    }

    /// The text properties whose runs decide PROPERTY's char-property
    /// value: its own, `category`, and its `char-property-alias-alist`
    /// aliases. A PROPERTY that is no symbol has no runs of its own.
    pub(crate) fn deciding_keys(&self, property: Value) -> Result<Vec<crate::properties::Key>> {
        let mut keys: Vec<_> = crate::properties::Key::of(property).into_iter().collect();
        for key in std::iter::once(crate::properties::Key::CATEGORY).chain(self.annotation_alias_keys(property)?) {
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
        if let Some(value) = self.insertion_overlay(object, pos, property).map_err(Fault::Error)? {
            return Ok(value);
        }
        self.inherited_property(object, pos, begv, property)
    }

    /// The highest-precedence overlay that would cover an insertion at POS.
    /// Its endpoint biases decide whether the new text is inside the overlay.
    fn insertion_overlay(&self, object: Value, pos: i64, property: Value) -> Result<Option<Value>> {
        let text = self.annotated(object)?;
        let byte = |n| text.byte_of_char(CharOffset::clipped(n, text.len_chars()));
        let at = byte(pos)?;
        let mut candidates = Vec::new();
        // ITREE_FOREACH (posn - 1, posn + 1): every overlay meeting that span.
        self.visit_overlay_bytes(object, byte(pos - 1)?..byte(pos + 1)?, false, |overlay, span| {
            candidates.push((overlay, span));
        })?;
        let mut having = Vec::new();
        for (overlay, span) in candidates {
            let value = self.overlay_property(overlay, property)?;
            if value == Value::NIL { continue; }
            let o = self.overlay(overlay)?;
            let covers = span.start <= at && at <= span.end
                && !(span.start == at && o.front == Bias::Right)
                && !(span.end == at && o.rear != Bias::Right);
            if covers { having.push((self.overlay_item_in(overlay, span.start.0, span.end.0)?, value)); }
        }
        Ok(crate::overlay_order::highest_overlay(having, |h| h.0).map(|(_, value)| value))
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
