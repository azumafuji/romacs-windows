use super::{Fault, Leaf, Value};
use crate::{buffer::detached_marker, data::Object, prim::Out};
use romacs_store::Bias;

impl Leaf<'_> {
    /// An attached marker's position, when the caller can use a fallback.
    pub(crate) fn marker_position(&self, v: Value) -> Option<i64> {
        let Object::Marker(m) = self.vm.object_if(v)? else { return None };
        self.vm.attached_position(m).ok().flatten()
    }

    /// As a numeric or position argument a detached marker signals an error.
    pub(crate) fn coerce_marker(&self, v: Value) -> Result<Option<i64>, Fault> {
        self.vm.coerce_marker(v).map_err(Fault::Error)
    }

    /// `CHECK_FIXNUM_COERCE_MARKER` for operations that reject bignums.
    pub(crate) fn fixnum_or_marker(&self, value: Value) -> Result<i64, Fault> {
        if let Some(n) = value.integer_value() { return Ok(n); }
        self.coerce_marker(value)?.ok_or_else(|| Fault::Wrong("integer-or-marker-p", value))
    }

    /// GNU `fix_position` puts a bignum beyond either end of any buffer.
    pub(crate) fn fix_position(&self, value: Value) -> Result<i64, Fault> {
        if let Some(n) = self.bignum_ref(value) {
            return Ok(if n.is_negative() { Value::MIN_FIXNUM } else { Value::MAX_FIXNUM });
        }
        self.fixnum_or_marker(value)
    }

    /// The marker’s position, or its last position when detached.
    pub fn marker_last_position(&mut self, marker: Value) -> Out {
        let last = match self.vm.object_if(marker) {
            Some(Object::Marker(m)) => m.last_position,
            _ => return Err(Fault::Wrong("markerp", marker)),
        };
        match self.vm.marker_position_value(marker).map_err(Fault::Error)? {
            Value::NIL => Value::integer(last).map_err(Fault::Error),
            position => Ok(position),
        }
    }

    pub(crate) fn editor_mark_marker(&mut self) -> Out {
        let buffer = self.current_buffer()?;
        if let Some(marker) = self.vm.buffer_mark_value(buffer) { return Ok(marker); }
        let marker = self.vm.allocate_object(detached_marker(Bias::Left));
        let index = buffer.object_index().map_err(Fault::Error)?;
        let Some(fields) = self.vm.objects.per_buffer_mut(index) else { unreachable!("current buffer") };
        fields.set_editor_mark(marker);
        Ok(marker)
    }
    pub(crate) fn editor_point_marker(&mut self) -> Out {
        let point = self.point()?;
        self.editor_position_marker(point)
    }
    pub(crate) fn editor_position_marker(&mut self, position: i64) -> Out {
        let buffer = self.current_buffer()?;
        let point = Value::integer(position).map_err(Fault::Error)?;
        let marker = self.vm.allocate_object(detached_marker(Bias::Left));
        self.vm.set_marker_object(marker, point, buffer).map_err(Fault::Error)
    }
    fn editor_check_activation(&mut self) -> std::result::Result<(), Fault> {
        // HOST(delayed-variable): reads through variable_value, which checks the fence
        let transient = self.intern("transient-mark-mode");
        let even = self.intern("mark-even-if-inactive");
        let active = self.intern("mark-active");
        if self.variable_value(transient)?.unwrap_or(Value::NIL) != Value::NIL
            && self.variable_value(even)?.unwrap_or(Value::NIL) == Value::NIL
            && self.variable_value(active)?.unwrap_or(Value::NIL) == Value::NIL {
            let condition = self.intern("mark-inactive");
            return Err(Fault::Signal(condition, Value::NIL));
        }
        Ok(())
    }
    pub(crate) fn editor_checked_mark(&mut self, region: bool) -> Out {
        let buffer = self.current_buffer()?;
        let marker = self.editor_mark_marker()?;
        let belongs = matches!(self.vm.object_if(marker), Some(Object::Marker(m)) if m.buffer == buffer);
        if !belongs {
            return Err(Fault::Error(if region { "The mark is not set now, so there is no region" }
                                   else { "The mark is not set now" }.into()));
        }
        self.editor_check_activation()?;
        self.vm.marker_position_value(marker).map_err(Fault::Error)
    }
    pub(crate) fn editor_region_limit(&mut self, beginning: bool) -> Out {
        self.editor_check_activation()?;
        let buffer = self.current_buffer()?;
        let marker = self.vm.buffer_mark_value(buffer).unwrap_or(Value::NIL);
        let mark = self.marker_position(marker)
            .ok_or_else(|| Fault::Error("The mark is not set now, so there is no region".into()))?;
        let point = self.point()?;
        let shape = self.buffer_shape()?;
        let mark = mark.clamp(shape.begv, shape.zv);
        Value::integer(if beginning { point.min(mark) } else { point.max(mark) }).map_err(Fault::Error)
    }
}
