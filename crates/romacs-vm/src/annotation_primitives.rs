//! Marker and overlay primitive dispatch. Storage and property queries live
//! in the modules below.
mod changes;
mod keys;
mod markers;
mod overlays;
mod properties;
mod runs;
#[cfg(test)]
#[path = "annotation_primitives/primitive_tests.rs"]
mod tests;

use crate::{
    Primitive, Result, Value, Vm,
    annotations::{Marker, Overlay},
    coordinates::ByteOffset,
    data::Object,
};
use romacs_store::Bias;

/// Store origin tag for overlay IDs (0 = markers, 1 = match pins, 2 = change holds).
pub(crate) const OVERLAY_ORIGIN: u32 = 4;

impl Vm {
    pub(super) fn annotation_primitive(&mut self, p: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive as Op;
        if p == Op::GetCharProperty {
            if !(2..=3).contains(&n) { return Err("wrong primitive arity".into()); }
            let object = if n == 3 { self.mutator.stack[start + 2] } else { Value::NIL };
            return self.get_char_property_values(self.mutator.stack[start], self.mutator.stack[start + 1], object);
        }
        if (p as usize) < Op::MakeMarker as usize {
            return self.text_annotation_primitive(p, start, n);
        }
        if !annotation_arity(p, n) { return Err("wrong primitive arity".into()); }
        let mut fixed = [Value::NIL; 5];
        let variable = if n > 5 {
            Some(self.mutator.stack[start..start + n].to_vec())
        } else {
            fixed[..n].copy_from_slice(&self.mutator.stack[start..start + n]);
            None
        };
        let args = variable.as_deref().unwrap_or(&fixed[..n.min(5)]);
        let x = args.first().copied().unwrap_or(Value::NIL);
        match p {
            Op::InsertBeforeMarkers => self.insert_before_markers_primitive(args),
            Op::MakeOverlay => self.make_overlay_primitive(args),
            Op::MoveOverlay => self.move_overlay_primitive(x, args),
            Op::DeleteOverlay => self.delete_overlay_object(x).map(|()| Value::NIL),
            Op::OverlayStart | Op::OverlayEnd => self.overlay_position_value(p, x),
            Op::OverlayGet => self.overlay_get(x, args[1]),
            Op::OverlayPut => self.overlay_put_primitive(x, args),
            Op::RemoveOverlays => self.remove_overlays_primitive(args),
            Op::OverlaysAt | Op::OverlaysIn | Op::NextOverlayChange => self.query_overlays_primitive(p, args),
            _ => self.marker_primitive(p, x, args),
        }
    }

    fn marker_primitive(&mut self, p: Primitive, x: Value, args: &[Value]) -> Result<Value> {
        use Primitive::{CopyMarker, MakeMarker, MarkerBuffer, MarkerInsertionType, MarkerPosition, SetMarker, SetMarkerInsertionType};
        let n = args.len();
        match p {
            MakeMarker => Ok(self.allocate_object(Object::Marker(Box::new(Marker {
                buffer: Value::NIL,
                anchor: None,
                bias: Bias::Left, last_position: 0
            })))),
            SetMarker => {
                let buffer = if n == 3 && args[2] != Value::NIL {
                    args[2]
                } else {
                    self.current_marker_buffer()?
                };
                self.set_marker_object(x, args[1], buffer)
            }
            CopyMarker => self.copy_marker_primitive(x, args),
            MarkerPosition => self.marker_position_value(x),
            MarkerBuffer => Ok(self.marker(x)?.buffer),
            MarkerInsertionType => Ok(if self.marker(x)?.bias == Bias::Right {
                Value::TRUE
            } else {
                Value::NIL
            }),
            SetMarkerInsertionType => {
                self.set_marker_bias(x, annotation_bias(args[1]))?;
                Ok(args[1])
            }
            _ => Err("annotation primitive required".into()),
        }
    }

    fn copy_marker_primitive(&mut self, x: Value, args: &[Value]) -> Result<Value> {
        let n = args.len();
        // Fcopy_marker: no MARKER makes a marker pointing nowhere.
        if x == Value::NIL {
            let bias = if n == 2 { annotation_bias(args[1]) } else { Bias::Left };
            return Ok(self.allocate_object(Object::Marker(Box::new(Marker { buffer: Value::NIL, anchor: None, bias, last_position: 0 }))));
        }
        let pos = if x.as_integer().is_ok() {
            x
        } else {
            self.marker_position_value(x)?
        };
        let buffer = if x.as_integer().is_ok() {
            self.current_marker_buffer()?
        } else {
            self.marker(x)?.buffer
        };
        let m = self.allocate_object(Object::Marker(Box::new(Marker {
            buffer: Value::NIL,
            anchor: None,
            bias: if n == 2 { annotation_bias(args[1]) } else { Bias::Left },
            last_position: 0,
        })));
        self.set_marker_object(m, pos, buffer)
    }

    fn insert_before_markers_primitive(&mut self, args: &[Value]) -> Result<Value> {
        let index = self.buffer_index()?;
        let multibyte = self.text_at(index)?.multibyte();
        if multibyte { self.current_annotation_buffer()?; }
        self.insert_at_point(index, args, true)?;
        if !multibyte { self.display_state.version += 1; }
        // An insertion empties no overlay; GNU's evaporates nothing.
        Ok(Value::NIL)
    }

    fn make_overlay_primitive(&mut self, args: &[Value]) -> Result<Value> {
        let n = args.len();
        let buffer = if n > 2 && args[2] != Value::NIL {
            args[2]
        } else {
            self.current_annotation_buffer()?
        };
        // Validate before creating identity.
        self.require_live_buffer(buffer)?;
        self.mirror_shown(buffer)?;
        self.overlay_position(buffer, args[0], true)?;
        self.overlay_position(buffer, args[1], true)?;
        let o = self.allocate_object(Object::Overlay(Box::new(Overlay {
            buffer: Value::NIL,
            id: None,
            front: if n > 3 { annotation_bias(args[3]) } else { Bias::Left },
            rear: if n > 4 { annotation_bias(args[4]) } else { Bias::Left },
            properties: Vec::new(),
            inserted: 0,
        })));
        self.move_overlay_object(o, args[0], args[1], buffer)
    }

    fn move_overlay_primitive(&mut self, x: Value, args: &[Value]) -> Result<Value> {
        let n = args.len();
        let buffer = if n == 4 && args[3] != Value::NIL {
            args[3]
        } else {
            let b = self.overlay(x)?.buffer;
            if b == Value::NIL {
                self.current_annotation_buffer()?
            } else {
                b
            }
        };
        self.move_overlay_object(x, args[1], args[2], buffer)
    }

    fn overlay_position_value(&self, p: Primitive, x: Value) -> Result<Value> {
        if let Some((a, b)) = self.overlay_range(x)? {
            let buffer = self.annotated(self.overlay(x)?.buffer)?;
            let byte = if p == Primitive::OverlayStart { a } else { b };
            Value::integer(buffer.char_of_byte(ByteOffset(byte))?.position())
        } else {
            Ok(Value::NIL)
        }
    }

    fn overlay_put_primitive(&mut self, x: Value, args: &[Value]) -> Result<Value> {
        // Foverlay_put: nothing a window shows changes while the
        // value is `eq' both to the overlay's own, which display
        // reads for some properties, and to the one the overlay
        // gave, through its category when it had none of its own.
        let own = self.overlay(x)?.properties.iter().find(|(k, _)| *k == args[1]).map_or(Value::NIL, |&(_, v)| v);
        let changed = own != args[2] || self.overlay_get(x, args[1]).map_or(true, |old| old != args[2]);
        let Object::Overlay(o) = self.object_mut(x)? else {
            unreachable!()
        };
        if let Some((_, v)) = o.properties.iter_mut().find(|(k, _)| *k == args[1]) {
            *v = args[2];
        } else {
            o.properties.push((args[1], args[2]));
        }
        if changed { self.overlay_changed(x)?; }
        if self.overlay(x)?.buffer != Value::NIL
            && args[2] != Value::NIL
            && args[1]
                .index(7)
                .ok()
                .and_then(|i| i.checked_sub(1))
                .is_some_and(|i| self.names.get("evaporate") == Some(&i))
            && self.overlay_range(x)?.is_some_and(|(a, b)| a == b)
        {
            self.delete_overlay_object(x)?;
        }
        Ok(args[2])
    }

    fn query_overlays_primitive(&mut self, p: Primitive, args: &[Value]) -> Result<Value> {
        use Primitive::{NextOverlayChange, OverlaysAt, OverlaysIn};
        let buffer = self.current_annotation_buffer()?;
        let (a, b) = if p == OverlaysIn {
            let Some((beg, end)) = self.overlays_in_bounds(buffer, args[0], args[1])? else { return Ok(Value::NIL); };
            let a = self.overlay_position(buffer, beg, false)?;
            let b = self.overlay_position(buffer, end, false)?;
            (a.min(b), a.max(b))
        } else {
            let a = match self.overlay_position(buffer, args[0], false) {
                // No overlay contains a position outside the buffer.
                Err(e) if p == OverlaysAt && e == "index out of range" => return Ok(Value::NIL),
                a => a?,
            };
            (a, a)
        };
        let target = self.annotated(buffer)?;
        if p == NextOverlayChange {
            let next = target.store().overlays().next_change(
                target.overlay_owner,
                a,
                target.accessible().end.0,
            );
            return Value::integer(target.char_of_byte(ByteOffset(next))?.0 + 1);
        }
        let mut found = Vec::new();
        target.store().overlays().visit_in(
            target.overlay_owner,
            a,
            b,
            p == OverlaysAt,
            b == target.len_bytes(),
            &mut |id, _, _| {
                if let Some(&v) = target.overlay_values.get(&id) {
                    found.push(v);
                }
            },
        );
        let sorted = args.get(1).copied().unwrap_or(Value::NIL);
        if p == OverlaysAt && sorted != Value::NIL {
            let found = self.sort_overlays_for(found, sorted)?;
            return Ok(self.list_value(&found.into_iter().rev().collect::<Vec<_>>()));
        }
        Ok(self.list_value(&found))
    }

    fn remove_overlays_primitive(&mut self, args: &[Value]) -> Result<Value> {
        let buffer = self.current_annotation_buffer()?;
        let target = self.annotated(buffer)?;
        let bound = |i: usize, default: ByteOffset| {
            let value = args.get(i).copied().unwrap_or(Value::NIL);
            if value == Value::NIL { Ok(default.0) } else { self.overlay_position(buffer, value, false) }
        };
        let a = bound(0, target.accessible().start)?;
        let b = bound(1, target.accessible().end)?;
        let (a, b) = (a.min(b), a.max(b));
        let key = args.get(2).copied().unwrap_or(Value::NIL);
        let value = args.get(3).copied().unwrap_or(Value::NIL);
        if self.remove_covers_index(buffer, a, b, key, value)? {
            self.clear_overlay_index(buffer)?;
            return Ok(Value::NIL);
        }
        let mut found = Vec::new();
        target.store().overlays().visit_in(
            target.overlay_owner,
            a,
            b,
            false,
            b == target.len_bytes(),
            &mut |id, _, _| {
                if let Some(&v) = target.overlay_values.get(&id) {
                    found.push(v);
                }
            },
        );
        for overlay in found {
            if self.overlay_get(overlay, key)? == value {
                self.exclude_overlay_span(buffer, overlay, a, b)?;
            }
        }
        Ok(Value::NIL)
    }

    fn exclude_overlay_span(&mut self, buffer: Value, overlay: Value, a: usize, b: usize) -> Result<()> {
        let Some((s, e)) = self.overlay_range(overlay)? else { return Ok(()) };
        let position = |vm: &Self, at| {
            Value::integer(vm.annotated(buffer)?.char_of_byte(ByteOffset(at))?.0 + 1)
        };
        if s < a && e > b {
            let mut left = self.overlay(overlay)?.clone();
            left.buffer = Value::NIL;
            left.id = None;
            left.front = Bias::Left;
            left.rear = Bias::Left;
            let copy = self.allocate_object(Object::Overlay(Box::new(left)));
            self.move_overlay_object(copy, position(self, s)?, position(self, a)?, buffer)?;
            self.move_overlay_object(overlay, position(self, b)?, position(self, e)?, buffer)?;
        } else if s < a {
            self.move_overlay_object(overlay, position(self, s)?, position(self, a)?, buffer)?;
        } else if e > b {
            self.move_overlay_object(overlay, position(self, b)?, position(self, e)?, buffer)?;
        } else {
            self.delete_overlay_object(overlay)?;
        }
        Ok(())
    }
}

fn annotation_arity(p: Primitive, n: usize) -> bool {
    use Primitive as Op;
    match p {
        Op::MakeMarker => n == 0,
        Op::SetMarker => (2..=3).contains(&n),
        Op::MoveOverlay => (3..=4).contains(&n),
        Op::CopyMarker => n <= 2,
        Op::MarkerPosition | Op::MarkerBuffer | Op::MarkerInsertionType | Op::DeleteOverlay | Op::OverlayStart
        | Op::OverlayEnd | Op::NextOverlayChange => n == 1,
        Op::OverlaysAt => (1..=2).contains(&n),
        Op::SetMarkerInsertionType | Op::OverlayGet | Op::OverlaysIn => n == 2,
        Op::OverlayPut => n == 3,
        Op::MakeOverlay => (2..=5).contains(&n),
        Op::RemoveOverlays => n <= 4,
        Op::InsertBeforeMarkers => true,
        _ => false,
    }
}

fn annotation_bias(value: Value) -> Bias {
    if value == Value::NIL { Bias::Left } else { Bias::Right }
}
