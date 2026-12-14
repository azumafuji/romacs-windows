//! Marker anchors, insertion bias and Lisp positions in the owning buffer.
use crate::{
    Result, Value, Vm, annotations,
    annotations::Marker,
    coordinates::{ByteOffset, CharOffset},
    data::Object,
};
use romacs_store::Bias;

impl Marker {
    pub(super) fn detached(bias: Bias) -> Object {
        Object::Marker(Box::new(Self { buffer: Value::NIL, anchor: None, bias, last_position: 0 }))
    }
}

impl Vm {
    pub(crate) fn annotated_mut(&mut self, buffer: Value) -> Result<&mut annotations::AnnotatedBuffer> {
        let i = buffer.index(0)?.checked_sub(1).ok_or("buffer required")?;
        match self.objects.get_entry_mut(i) {
            Some(Object::Buffer(b)) => Ok(b),
            _ => Err("text buffer required".into()),
        }
    }

    /// Detach marker ID from BUFFER and return its last character position (1-based).
    fn remove_buffer_marker_position(&mut self, buffer: Value, id: romacs_store::AnchorId) -> Result<Option<i64>> {
        let Some(pos) = self.text_mut(buffer)?.remove_marker(id) else {
            return Ok(None);
        };
        self.text(buffer)?.position(ByteOffset(pos)).map(Some)
    }

    /// The byte offset MARKER points at in its buffer, or None if it points nowhere.
    pub(crate) fn marker_byte(&self, marker: &Marker) -> Result<Option<usize>> {
        let Some(anchor) = marker.anchor else { return Ok(None) };
        Ok(Some(
            self.marker_anchors(marker.buffer)?
                .resolve(anchor)
                .ok_or("invalid marker anchor")?,
        ))
    }

    pub(crate) fn marker(&self, v: Value) -> Result<&Marker> {
        match self.object(v)? {
            Object::Marker(m) => Ok(m),
            _ => Err("marker required".into()),
        }
    }

    /// The current buffer, where a marker given no buffer goes.
    pub(super) fn current_marker_buffer(&mut self) -> Result<Value> {
        self.buffer_index()?;
        Ok(self.buffer_cell())
    }

    /// MARKER's insertion type: Right advances it on insertion at its position.
    pub(crate) fn set_marker_bias(&mut self, x: Value, b: Bias) -> Result<()> {
        let m = self.marker(x)?.clone();
        if let Some(a) = m.anchor {
            let pos = self
                .marker_anchors(m.buffer)?
                .resolve(a)
                .ok_or("invalid marker anchor")?;
            self.set_buffer_marker(m.buffer, a, pos, b)?;
        }
        let Object::Marker(m) = self.object_mut(x)? else {
            unreachable!()
        };
        m.bias = b;
        Ok(())
    }

    pub(crate) fn attached_position(&self, marker: &Marker) -> Result<Option<i64>> {
        self.marker_byte(marker)?.map(|at| self.text(marker.buffer)?.position(ByteOffset(at))).transpose()
    }

    pub(crate) fn marker_position_value(&self, v: Value) -> Result<Value> {
        match self.attached_position(self.marker(v)?)? {
            Some(pos) => Value::integer(pos),
            None => Ok(Value::NIL),
        }
    }

    /// GNU `coerce_marker`: reject a detached marker before checking the
    /// types of the other operands. A non-marker leaves coercion to the caller.
    pub(crate) fn coerce_marker(&self, v: Value) -> Result<Option<i64>> {
        let Some(Object::Marker(m)) = self.object_if(v) else { return Ok(None) };
        let pos = self.attached_position(m)?.ok_or("Marker does not point anywhere")?;
        Ok(Some(pos))
    }

    pub(crate) fn scalar_position(&self, v: Value) -> Result<i64> {
        if let Ok(n) = v.as_integer() {
            return Ok(n);
        }
        self.marker_position_value(v)?.as_integer()
    }

    pub(super) fn buffer_position(&self, buffer: Value, v: Value, clip: bool) -> Result<usize> {
        self.require_live_buffer(buffer)?;
        let n = self.scalar_position(v)?;
        let text = self.text(buffer)?;
        let len = text.len_chars();
        let at = if clip {
            CharOffset::clipped(n, len)
        } else {
            CharOffset::from_position(n).filter(|c| c.0 <= len).ok_or("index out of range")?
        };
        Ok(text.byte_of_char(at)?.0)
    }

    pub(crate) fn set_marker_object(
        &mut self,
        v: Value,
        pos: Value,
        buffer: Value,
    ) -> Result<Value> {
        let m = self.marker(v)?.clone();
        // GNU set_marker_internal detaches on a dead destination before
        // inspecting POSITION; match-data can still refer to that buffer.
        let pos = if self.buffer_state(buffer).is_ok_and(|state| !state.live) {
            Value::NIL
        } else if pos != Value::NIL && pos.as_integer().is_err() {
            self.marker_position_value(pos)?
        } else {
            pos
        };
        let destination = if pos == Value::NIL {
            None
        } else {
            Some(self.buffer_position(buffer, pos, true)?)
        };
        if let (Some(a), Some(p)) = (m.anchor, destination)
            && m.buffer == buffer
        {
            self.set_buffer_marker(buffer, a, p, m.bias)?;
            return Ok(v);
        }
        let last_position = match m.anchor {
            Some(a) => self.remove_buffer_marker_position(m.buffer, a)?,
            None => None,
        };
        let anchor = match destination {
            Some(p) => Some(self.create_buffer_marker(buffer, 0, p, m.bias)?),
            None => None,
        };
        let Object::Marker(target) = self.object_mut(v)? else {
            unreachable!()
        };
        target.buffer = if anchor.is_some() { buffer } else { Value::NIL };
        target.anchor = anchor;
        if let Some(position) = last_position { target.last_position = position; }
        if anchor.is_some() { self.note_referrer(buffer, v.index(0)? - 1); }
        Ok(v)
    }
}
