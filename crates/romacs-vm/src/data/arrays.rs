//! Array operations use the checked character or slot index throughout.
//! A write to a vector or record passes through the slot barrier.
use super::{LispString, Object, StrBytes};
use crate::{Primitive, Result, Value, Vm, coordinates};

/// A string or vector from which substring and match-string copy a range.
pub(crate) enum ArraySource<'a> {
    Vector(&'a [Value]),
    String(&'a LispString),
    Plain(&'a [u8]),
}

impl ArraySource<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Vector(v) => v.len(),
            Self::String(s) => s.len(),
            Self::Plain(bytes) => bytes.len(),
        }
    }

    /// RANGE has been checked against the length in characters.
    #[inline]
    pub(crate) fn copy(self, range: std::ops::Range<usize>) -> Copied {
        match self {
            Self::Vector(v) => Copied::Object(Object::Vector(v[range].to_vec())),
            Self::String(s) => Copied::String(s.slice(range)),
            Self::Plain(bytes) => Copied::unibyte(StrBytes::from_slice(&bytes[range])),
        }
    }
}

/// A range `ArraySource::copy` copied: a string still to box (`Vm::copied`,
/// which may give it a kept box), or the object itself.
pub(crate) enum Copied {
    String(LispString),
    Object(Object),
}

impl Copied {
    /// Only non-ASCII unibyte text needs a byte string.
    #[inline]
    pub(super) fn unibyte(bytes: StrBytes) -> Self {
        if bytes.is_ascii() {
            Self::String(LispString::from_ascii(bytes, false))
        } else {
            Self::Object(Object::Bytes(bytes.into_vec()))
        }
    }

    /// Box a string using the caller's allocator. Other objects are ready to use.
    pub(super) fn into_object(self, box_string: impl FnOnce(LispString) -> Object) -> Object {
        match self {
            Self::String(string) => box_string(string),
            Self::Object(object) => object,
        }
    }
}

#[inline]
fn string_write_code(value: Value) -> Option<u32> {
    value.integer_value().and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n <= crate::lstring::MAX_CHAR)
}
#[cold]
#[inline(never)]
fn aset_string_slow(slot: &mut Object, at: usize, code: u32) -> bool {
    let (Object::String(s) | Object::RawString(s)) = slot else { return false };
    if !s.try_set_code_in_place(coordinates::CharOffset(at), code) { return false; }
    slot.reclassify_string();
    true
}

impl Vm {
    /// The object COPIED makes.
    #[inline]
    pub(crate) fn copied(&mut self, copied: Copied) -> Object {
        copied.into_object(|string| self.string_object(string))
    }

    #[inline]
    pub(crate) fn array_source(&self, value: Value) -> Option<ArraySource<'_>> {
        match self.object_if(value) {
            Some(Object::Vector(v)) => Some(ArraySource::Vector(v)),
            Some(Object::String(s) | Object::RawString(s)) => Some(ArraySource::String(s)),
            Some(Object::Bytes(bytes)) => Some(ArraySource::Plain(bytes)),
            _ => None,
        }
    }

    /// Store VALUE at index AT of private ARRAY when `aset` needs an in-place write.
    #[inline(never)]
    pub(crate) fn aset_kernel(&mut self, array: Value, at: Value, value: Value) -> bool {
        let Some(at) = at.index_value() else { return false };
        let Some(i) = array.object_index_if() else { return false };
        let Some(slot) = self.objects.get_entry_mut(i) else { return false };
        match slot {
            Object::Vector(items) | Object::Record(items) => {
                let Some(slot) = items.get_mut(at) else { return false };
                *slot = value; true
            }
            Object::CharTable(_) => self.aset_char_table(i, at, value).is_ok(),
            _ => {
                if !slot.try_store_character(at, value) { return false; }
                self.display_state.string_writes += 1;
                true
            }
        }
    }
    #[inline(never)]
    fn aset_char_table(&mut self, i: usize, at: usize, value: Value) -> Result<()> {
        let slot = self.literal_table_slot(value);
        self.char_table_at_mut(i).ok_or("char-table required")?.set_range_slot(at, at, slot)
    }

    pub(crate) fn data_primitive(&mut self, op: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive::{Aref, Aset, Vector};
        let stack = &self.mutator.stack;
        match (op, n) {
            (Vector, _) => return Ok(self.allocate_object(Object::Vector(stack[start..start + n].to_vec()))),
            (Aref, 2) | (Aset, 3) => {}
            _ => return Err("wrong primitive arity".into()),
        }
        let array = stack[start];
        let index = stack[start + 1].as_integer()?;
        if array.tag_is(4) {
            if op == Aset { return Err("array required".into()); }
            return self.closure_slot(array, usize::try_from(index).map_err(|_| "index out of range")?);
        }
        let object = self.object_if(array);
        // data.c Faref, Faset: a char-table's index is a character.
        if matches!(object, Some(Object::CharTable(_))) && !(0..=i64::from(crate::lstring::MAX_CHAR)).contains(&index) {
            return Err("character index required".into());
        }
        let index = usize::try_from(index).map_err(|_| "index out of range")?;
        let object = object.ok_or_else(|| Self::object_refusal(array))?;
        match (op, object) {
            (Aset, _) => self.store_array_element(array, index, stack[start + 2]),
            (_, Object::CharTable(_)) => self.char_table_get(array, index),
            _ => object.array_element(index),
        }
    }

    fn store_array_element(&mut self, array: Value, index: usize, value: Value) -> Result<Value> {
        let i = self.writable_object(array)?;
        match self.update_element(i, index, value) {
            Ok(()) => return Ok(value),
            Err(crate::table::SlotFault::OutOfRange) => return Err("index out of range".into()),
            Err(crate::table::SlotFault::NotSlots) => {}
        }
        match self.objects.entry_mut(i) {
            Object::CharTable(_) => self.aset_char_table(i, index, value)?,
            Object::BoolVector(bits) => {
                if index >= bits.len { return Err("index out of range".into()); }
                bits.set(index, value != Value::NIL);
            }
            slot => {
                slot.store_character(index, value)?;
                self.display_state.string_writes += 1;
            }
        }
        Ok(value)
    }

    pub(crate) fn copy_sequence<const ENGINE: bool>(
        &mut self, _: Primitive, start: usize, n: usize,
    ) -> Result<Value> {
        if n != 1 { return Err("wrong primitive arity".into()); }
        let sequence = self.mutator.stack[start];
        if sequence == Value::NIL { return Ok(sequence); }
        if sequence.tag() == 3 { return self.copy_list::<ENGINE>(sequence); }
        let copy = match self.object(sequence)? {
            Object::String(text) | Object::RawString(text) => self.string_object((**text).clone()),
            object @ (Object::Vector(_) | Object::Record(_) | Object::CharTable(_)
                | Object::BoolVector(_) | Object::Bytes(_)) => object.clone(),
            _ => return Err("sequence required".into()),
        };
        Ok(self.allocate_object(copy))
    }
}

impl Object {
    fn array_element(&self, index: usize) -> Result<Value> {
        match self {
            Self::String(text) | Self::RawString(text) => {
                let code = text.char_code(coordinates::CharOffset(index)).ok_or("index out of range")?;
                Value::integer(code)
            }
            Self::BoolVector(bits) => bits.get(index).map(Value::from_bool).ok_or_else(|| "index out of range".into()),
            Self::Vector(items) | Self::Record(items) => items.get(index).copied().ok_or_else(|| "index out of range".into()),
            Self::Bytes(bytes) => Value::integer(*bytes.get(index).ok_or("index out of range")?),
            _ => Err("array required".into()),
        }
    }

    /// Keep the common ASCII write in the kernel. A width or property
    /// change needs the full primitive, which can move the text.
    #[inline]
    fn try_store_character(&mut self, at: usize, value: Value) -> bool {
        if let Self::Bytes(bytes) = self {
            let Some(octet) = value.integer_value().and_then(|c| u8::try_from(c).ok()) else { return false };
            let Some(byte) = bytes.get_mut(at) else { return false };
            *byte = octet;
            return true;
        }
        let (Self::String(s) | Self::RawString(s)) = self else { return false };
        let Some(code) = string_write_code(value) else { return false };
        if let Ok(octet) = u8::try_from(code)
            && at < s.chars && s.properties.is_absent()
            && (!s.is_multibyte() || (octet.is_ascii() && s.is_ascii()))
        {
            let old = std::mem::replace(&mut s.bytes[at], octet);
            if (old ^ octet) >= 128 {
                s.refresh_encoding_flags(u32::from(old), code);
                self.reclassify_string();
            }
            return true;
        }
        aset_string_slow(self, at, code)
    }

    fn store_character(&mut self, index: usize, value: Value) -> Result<()> {
        match self {
            Self::String(text) | Self::RawString(text) => {
                if index >= text.len() { return Err("index out of range".into()); }
                let code = string_write_code(value).ok_or("character required")?;
                text.set_code(coordinates::CharOffset(index), code)?;
                self.reclassify_string();
            }
            Self::Bytes(bytes) => {
                let byte = bytes.get_mut(index).ok_or("index out of range")?;
                let code = string_write_code(value).ok_or("character required")?;
                *byte = u8::try_from(code).map_err(|_| "Attempt to store non-byte value into unibyte string")?;
            }
            _ => return Err("array required".into()),
        }
        Ok(())
    }
}
