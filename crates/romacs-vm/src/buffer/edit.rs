//! Lisp edits, restrictions and position conversions over both buffer storage types.
use super::encoding::{append_properties, multibyte_storage, unibyte_storage};
use crate::{
    coordinates::{ByteOffset, CharOffset}, data::{self, Object}, lstring, properties::Key,
    text_access::TextRef, Primitive, Result, Value, Vm,
};

fn position(v: Value) -> Result<CharOffset> {
    CharOffset::from_position(v.as_integer()?).ok_or_else(|| "index out of range".into())
}

/// Character and byte positions are one-based in Lisp. A byte inside a
/// multibyte character names that character.
fn convert_position(text: TextRef<'_>, p: Primitive, value: Value) -> Result<Value> {
    let Some(mut at) = usize::try_from(value.as_integer()?).ok().and_then(|pos| pos.checked_sub(1)) else {
        return Ok(Value::NIL);
    };
    if !text.multibyte() {
        return Ok(if at <= text.len_bytes() { value } else { Value::NIL });
    }
    let result = if p == Primitive::CharToByte {
        text.byte_of_char(CharOffset(at)).map(|b| b.0)
    } else {
        if at <= text.len_bytes() {
            while at > 0 && !text.is_boundary(ByteOffset(at)) { at -= 1; }
        }
        text.char_of_byte(ByteOffset(at)).map(|c| c.0)
    };
    result.map_or(Ok(Value::NIL), |p| Value::integer(p + 1))
}

impl Vm {
    pub(crate) fn buffer_primitive(&mut self, p: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive::{DeleteRegion, Insert, InsertFileBytes, Narrow, Widen};
        let value = self.buffer_primitive_inner(p, start, n)?;
        if matches!(p, Insert | DeleteRegion | Narrow | Widen | InsertFileBytes) {
            self.display_state.version += 1;
        }
        Ok(value)
    }

    fn buffer_primitive_inner(&mut self, p: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive::{
            ByteToChar, CharToByte, DeleteRegion, GetProperty, Insert, MakeMarker, Narrow,
            SetMultibyte, Substring, Widen,
        };
        if (p as usize) >= MakeMarker as usize { return self.annotation_primitive(p, start, n); }
        if (p as usize) >= SetMultibyte as usize { return self.edge_primitive(p, start, n); }
        let mut args = self.buffer_primitive_args(p, start, n)?;
        let index = if p == GetProperty && n == 3 && args[2] != Value::NIL {
            let object = args[2];
            match self.object(object)? {
                Object::String(_) | Object::RawString(_) => return self.string_property_primitive(start, object),
                Object::Buffer(_) | Object::ByteBuffer(_) => object.object_index()?,
                _ => return Err("buffer or string required".into()),
            }
        } else {
            self.buffer_index()?
        };
        // A labeled widen can be a narrow (prim/leaf/labeled_restrictions.rs).
        if matches!(p, Narrow | Widen) {
            let (_, args) = self.labeled_bounds_call(index, p, args)?;
            return self.set_restriction(index, &args);
        }
        if matches!(p, Insert | DeleteRegion) { self.ensure_buffer_writable()?; }
        if !self.text_at(index)?.multibyte() {
            // The unibyte path checks every marker. Insert still takes
            // the original characters and strings, never their positions.
            for arg in &mut args {
                let value = self.byte_argument(*arg)?;
                if p != Insert { *arg = value; }
            }
        }
        match p {
            Insert => {
                self.insert_at_point(index, &args, false)?;
                Ok(Value::NIL)
            }
            DeleteRegion => self.delete_region(index, args[0], args[1]),
            Substring => {
                let range = self.checked_text_region(index, args[0], args[1])?;
                let object = self.text_substring_object(index, range, false)?;
                Ok(self.allocate_object(object))
            }
            CharToByte | ByteToChar => convert_position(self.text_at(index)?, p, args[0]),
            GetProperty => self.buffer_property(index, args[0], args[1]),
            _ => unreachable!(),
        }
    }

    fn byte_argument(&self, value: Value) -> Result<Value> {
        match self.object_if(value) {
            Some(Object::Marker(_)) => self.marker_position_value(value),
            _ => Ok(value),
        }
    }

    /// The arguments of a legacy buffer primitive, a marker in a position
    /// slot replaced by its position (`CHECK_FIXNUM_COERCE_MARKER`); other
    /// arguments, such as a property value, are left alone.
    fn buffer_primitive_args(&self, p: Primitive, start: usize, n: usize) -> Result<Vec<Value>> {
        use Primitive::{
            ByteToChar, CharToByte, DeleteRegion, GetProperty, Insert, Narrow, Substring, Widen,
        };
        let positions: &[usize] = match p {
            CharToByte | GetProperty => &[0],
            DeleteRegion | Substring | Narrow => &[0, 1],
            _ => &[],
        };
        let mut args = self.mutator.stack[start..start + n].to_vec();
        for &slot in positions {
            if let Some(&value) = args.get(slot)
                && matches!(self.object_if(value), Some(Object::Marker(_)))
            {
                let position = self.marker_position_value(value)?;
                if position == Value::NIL {
                    return Err("Marker does not point anywhere".into());
                }
                args[slot] = position;
            }
        }
        let valid = match p {
            DeleteRegion | Substring | Narrow => n == 2,
            CharToByte | ByteToChar => n == 1,
            Widen => n == 0,
            Insert => true,
            GetProperty => (2..=3).contains(&n),
            _ => false,
        };
        if !valid {
            return Err("wrong primitive arity".into());
        }
        Ok(args)
    }

    /// Ordered accessible byte range for Lisp character positions A and B of buffer INDEX.
    fn checked_text_region(&self, index: usize, a: Value, b: Value) -> Result<std::ops::Range<ByteOffset>> {
        let t = self.text_at(index)?;
        let accessible = t.accessible();
        let a = t.byte_of_char(position(a)?)?;
        let b = t.byte_of_char(position(b)?)?;
        let r = a.min(b)..a.max(b);
        if r.start < accessible.start || r.end > accessible.end {
            return Err("index out of range".into());
        }
        Ok(r)
    }

    /// `narrow-to-region` with ARGS, its two positions, or `widen` with
    /// none, on the buffer at object INDEX.
    fn set_restriction(&mut self, index: usize, args: &[Value]) -> Result<Value> {
        let mut text = self.text_at_mut(index)?;
        if let [start, end] = args {
            let a = text.read().byte_of_char(position(*start)?)?;
            let b = text.read().byte_of_char(position(*end)?)?;
            text.narrow(a.min(b)..a.max(b))?;
        } else {
            text.widen();
        }
        Ok(Value::NIL)
    }

    fn buffer_property(&self, index: usize, pos: Value, property: Value) -> Result<Value> {
        let key = Key::of(property).ok_or("symbol required")?;
        let text = self.text_at(index)?;
        let accessible = text.accessible();
        let at = text.byte_of_char(position(pos)?)?;
        if at < accessible.start || at > accessible.end {
            return Err("index out of range".into());
        }
        Ok(self.runs_get_property(self.buffer_cell(), at, key).unwrap_or(Value::NIL))
    }

    /// get-text-property on a string.
    fn string_property_primitive(
        &self,
        start: usize,
        object: Value,
    ) -> Result<Value> {
        let key = Key::of(self.mutator.stack[start + 1]).ok_or("symbol required")?;
        let at =
            usize::try_from(self.mutator.stack[start].as_integer()?).map_err(|_| "index out of range")?;
        let (Object::String(s) | Object::RawString(s)) = self.object(object)? else {
            return Err("string required".into());
        };
        let b = s.byte_offset(CharOffset(at)).ok_or("index out of range")?;
        if at == s.len() {
            return Ok(Value::NIL);
        }
        Ok(s.properties
            .runs()
            .at(b)
            .and_then(|(set, _)| set.get(crate::store_val::store_key(key)))
            .map_or(Value::NIL, |p| self.store_pool.resolve(&p.value)))
    }

    fn delete_region(&mut self, index: usize, start: Value, end: Value) -> Result<Value> {
        let marks = self.family_record(index);
        let edited = self.checked_text_region(index, start, end)
            .and_then(|range| self.text_at_mut(index)?.replace_emptied(range, b""));
        self.family_fetch(marks);
        self.evaporate_overlays(self.buffer_cell(), &edited?)?;
        Ok(Value::NIL)
    }

    /// Insert characters and strings, preserving their properties and the
    /// positions in other buffers sharing this text.
    pub(crate) fn insert_at_point(&mut self, index: usize, args: &[Value], before_markers: bool) -> Result<()> {
        let (bytes, properties) = if self.text_at(index)?.multibyte() {
            let mut properties = data::StringProperties::default();
            let bytes = self.insertion_text(args, &mut properties)?;
            (bytes, properties)
        } else {
            self.unibyte_insertion(args)?
        };
        let marks = self.family_record(index);
        let at = self.text_at(index)?.point();
        let edited = self.text_at_mut(index)?.replace_with_bias(at..at, &bytes, before_markers);
        if edited.is_ok() {
            self.splice_inserted_props(index, at, bytes.len(), properties);
        }
        self.family_fetch(marks);
        edited
    }

    /// `insert_from_string`'s text for VALUES, characters and strings, in a
    /// multibyte buffer: GNU's internal form, a unibyte string's bytes
    /// above 127 as raw-byte characters (`copy_text`). PROPERTIES
    /// receives each string's properties at its offset.
    fn insertion_text(&self, values: &[Value], properties: &mut data::StringProperties) -> Result<Vec<u8>> {
        let mut bytes = vec![];
        for &v in values {
            if let Some(code) = v.integer_value() {
                let code = u32::try_from(code).ok().filter(|&c| c <= lstring::MAX_CHAR).ok_or("invalid character")?;
                let mut encoded = [0; 5];
                let n = lstring::char_string(code, &mut encoded);
                bytes.extend_from_slice(&encoded[..n]);
                continue;
            }
            match self.object(v)? {
                Object::String(s) | Object::RawString(s) => {
                    append_properties(properties, bytes.len(), s, true);
                    if s.is_multibyte() || s.bytes().is_ascii() {
                        bytes.extend_from_slice(s.bytes());
                    } else {
                        crate::text::append_multibyte_octets(&mut bytes, s.bytes());
                    }
                }
                Object::Bytes(b) => crate::text::append_multibyte_octets(&mut bytes, b),
                _ => return Err("string required".into()),
            }
        }
        Ok(bytes)
    }
    /// A unibyte insertion of ARGS: their bytes, and each string's text
    /// properties at its offset in them (`insert_from_string_1` grafts them
    /// onto the new text).
    fn unibyte_insertion(&self, args: &[Value]) -> Result<(Vec<u8>, data::StringProperties)> {
        let (mut bytes, mut properties) = (Vec::new(), data::StringProperties::default());
        for &v in args {
            if let Some(Object::String(s) | Object::RawString(s)) = self.object_if(v) {
                append_properties(&mut properties, bytes.len(), s, false);
            }
            bytes.extend(self.unibyte_text(v)?);
        }
        Ok((bytes, properties))
    }
    /// The bytes TEXT, a character or a string, puts in a unibyte buffer:
    /// a unibyte string's bytes as they are; each character of multibyte
    /// text, its low byte (insdel.c's `copy_text`, `CHAR_TO_BYTE8`), so a raw
    /// byte's character is that byte and ASCII is itself.
    pub(crate) fn unibyte_text(&self, text: Value) -> Result<Vec<u8>> {
        if let Some(c) = text.integer_value() {
            if !(0..=i64::from(lstring::MAX_CHAR)).contains(&c) { return Err("invalid octet".into()); }
            return Ok(vec![c.to_le_bytes()[0]]);
        }
        match self.object(text)? {
            Object::Bytes(b) => Ok(b.clone()),
            Object::String(s) | Object::RawString(s) if !s.is_multibyte() || s.bytes().is_ascii() => Ok(s.bytes().to_vec()),
            Object::String(s) | Object::RawString(s) => Ok(s.view().chars().map(|c| c.to_le_bytes()[0]).collect()),
            _ => Err("string required".into()),
        }
    }

    /// Splice non-empty string properties onto buffer INDEX after inserting LEN bytes at AT.
    fn splice_inserted_props(
        &mut self,
        index: usize,
        at: ByteOffset,
        len: usize,
        props: data::StringProperties,
    ) {
        if props.is_empty() || len == 0 {
            return;
        }
        let (runs, uninterned) = props.into_runs_of_len(len);
        match self.objects.entry_mut(index) {
            Object::Buffer(t) => t.prop_splice(at.0..at.0 + len, runs, uninterned),
            Object::ByteBuffer(b) => {
                b.had_intervals = true;
                b.has_uninterned_key |= uninterned;
                b.store_mut().splice_props(at.0..at.0 + len, runs);
            }
            _ => {}
        }
    }

    /// I/O embeddings can retain arbitrary octets without passing through text.
    pub(crate) fn byte_string(&mut self, bytes: &[u8]) -> Value {
        self.allocate_object(data::unibyte_object(bytes.to_vec()))
    }
    pub(crate) fn bytes_value(&self, v: Value) -> Result<&[u8]> {
        match self.object(v)? {
            Object::Bytes(b) => Ok(b),
            Object::String(s) | Object::RawString(s) if !s.is_multibyte() => Ok(s.bytes()),
            _ => Err("bytes required".into()),
        }
    }

    pub(crate) fn string_bytes(&self, v: Value) -> Result<Vec<u8>> {
        match self.object(v)? {
            Object::String(s) => Ok(s.as_str().as_bytes().to_vec()),
            Object::Bytes(b) if b.is_ascii() => Ok(b.clone()),
            Object::RawString(_) | Object::Bytes(_) => Err("not-unicode-string".into()),
            _ => Err("string required".into()),
        }
    }
    pub(crate) fn string_as_unibyte<const SCOPED: bool>(&mut self, value: Value) -> Result<Value> {
        let view = self.str_view(value).ok_or("string required")?;
        if !view.is_multibyte() { return Ok(value); }
        let ascii = view.len() == view.bytes().len();
        let bytes = if let Ok(bytes) = lstring::unibyte_octets(view, || self.kernel_stop_due::<SCOPED>()) {
            bytes
        } else {
            self.kernel_poll::<SCOPED>()?;
            let view = self.str_view(value).ok_or("string required")?;
            lstring::unibyte_octets(view, || false).unwrap_or_else(|_| unreachable!())
        };
        let object = if ascii {
            data::string_object(data::LispString::from_ascii(bytes, false))
        } else {
            Object::Bytes(bytes)
        };
        Ok(self.allocate_object(object))
    }

    fn edge_primitive(&mut self, p: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive::{
            BufferString, ByteString, DecodeBufferUtf8, DecodeUtf8, EncodeBufferUtf8,
            InsertFileBytes, IsMultibyte, StringToBytes,
        };
        if matches!(p, EncodeBufferUtf8 | DecodeBufferUtf8) {
            if n != 0 {
                return Err("wrong primitive arity".into());
            }
            return self.convert_buffer_utf8(p == DecodeBufferUtf8);
        }
        if p == ByteString {
            let b = self.mutator.stack[start..start + n]
                .iter()
                .map(|v| u8::try_from(v.as_integer()?).map_err(|_| "invalid octet".into()))
                .collect::<Result<Vec<_>>>()?;
            return Ok(self.allocate_object(data::unibyte_object(b)));
        }
        if n != usize::from(p != BufferString) {
            return Err("wrong primitive arity".into());
        }
        if matches!(p, DecodeUtf8 | StringToBytes | IsMultibyte) {
            return self.convert_string(p, self.mutator.stack[start]);
        }
        let index = self.buffer_index()?;
        if p == BufferString {
            let accessible = self.text_at(index)?.accessible();
            let o = self.text_substring_object(index, accessible, true)?;
            return Ok(self.allocate_object(o));
        }
        if p == InsertFileBytes {
            return self.insert_file_bytes(index, start);
        }
        self.set_buffer_multibyte(self.mutator.stack[start])
    }

    fn convert_string(&mut self, p: Primitive, v: Value) -> Result<Value> {
        use Primitive::{DecodeUtf8, IsMultibyte};
        if p == IsMultibyte {
            return Ok(if self.str_view(v).is_some_and(|view| view.is_multibyte()) { Value::TRUE } else { Value::NIL });
        }
        let view = self.str_view(v).ok_or("string required")?;
        if p == DecodeUtf8 {
            if view.is_multibyte() { return Ok(v); }
            let (bytes, _) = crate::text::internal_as_multibyte(view.bytes());
            return Ok(self.make_lisp_string(bytes, true));
        }
        if !view.is_multibyte() { return Ok(v); }
        let mut bytes = Vec::with_capacity(view.len());
        for (index, code) in view.chars().enumerate() {
            if (128..=lstring::MAX_5_BYTE_CHAR).contains(&code) { return Err(format!("Cannot convert character at index {index} to unibyte")); }
            // ASCII and byte8 both carry the original octet in the low byte.
            bytes.push(code.to_le_bytes()[0]);
        }
        Ok(self.allocate_object(data::unibyte_object(bytes)))
    }

    fn insert_file_bytes(&mut self, index: usize, start: usize) -> Result<Value> {
        self.ensure_buffer_writable()?;
        if let Object::Buffer(text) = &self.objects[index] {
            // File insertion has no way to carry overlays across (VM2-MD2).
            if !text.overlay_values.is_empty() {
                return Err("cannot encode buffer with overlays".into());
            }
            let bytes = unibyte_storage(text, &mut [])?;
            self.objects.treesit_replace_buffer(index, self.buffer_cell(), Object::ByteBuffer(Box::new(bytes)));
        }
        let filename = self.byte_argument(self.mutator.stack[start])?;
        let path = String::from_utf8(self.string_bytes(filename)?).map_err(|_| "invalid filename")?;
        let inserted = crate::host::read_file(path).map_err(|e| e.to_string())?;
        let mut text = self.text_at_mut(index)?;
        let at = text.read().point();
        text.replace(at..at, &inserted)?;
        text.set_point(at);
        let count = Value::integer(inserted.len())?;
        Ok(self.list_value(&[filename, count]))
    }

    pub(super) fn convert_buffer_utf8(&mut self, text: bool) -> Result<Value> {
        self.set_buffer_multibyte(if text { Value::TRUE } else { Value::NIL })
    }

    fn set_buffer_multibyte(&mut self, flag: Value) -> Result<Value> {
        let index = self.buffer_index()?;
        if matches!(&self.objects[index], Object::Buffer(t) if t.base != Value::NIL) {
            return Err("Cannot do ‘set-buffer-multibyte’ on an indirect buffer".into());
        }
        let text = self.text_at(index)?;
        if text.multibyte() == (flag != Value::NIL) { return Ok(flag); }
        if text.accessible() != (ByteOffset(0)..ByteOffset(text.len_bytes())) {
            return Err("Changing multibyteness in a narrowed buffer".into());
        }
        // Build the replacement before changing either the buffer or its
        // undo list.  The conversion itself runs no ordinary text hooks.
        let buffer = self.buffer_cell();
        let mut overlays = self.overlay_ends(buffer)?;
        let replacement = match &self.objects[index] {
            Object::Buffer(t) => Object::ByteBuffer(Box::new(unibyte_storage(t, &mut overlays)?)),
            Object::ByteBuffer(b) => Object::Buffer(Box::new(multibyte_storage(b, flag == Value::TRUE, &mut overlays)?)),
            _ => unreachable!("checked buffer"),
        };
        self.objects.treesit_replace_buffer(index, buffer, replacement);
        self.record_multibyte_change(index, if flag == Value::NIL { Value::TRUE } else { Value::NIL });
        self.adopt_overlays(buffer, overlays)?;
        crate::prim::Leaf::new(self).setup_buffer_process_decoder(buffer)?;
        Ok(flag)
    }
}
