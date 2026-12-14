//! Array operations use the checked character or slot index throughout.
//! A write to a vector or record passes through the slot barrier.
use super::{LispString, Object, StrBytes, object_text};
use crate::{Primitive, Result, Value, Vm, coordinates};

/// A string or vector from which substring and match-string copy a range.
pub(crate) enum ArraySource<'a> {
    Vector(&'a [Value]),
    String(&'a LispString),
    Plain(crate::lstring::StrView<'a>),
}

impl ArraySource<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Vector(v) => v.len(),
            Self::String(s) => s.len(),
            Self::Plain(view) => view.len(),
        }
    }

    /// RANGE has been checked against the length in characters.
    #[inline]
    pub(crate) fn copy(self, range: std::ops::Range<usize>) -> Copied {
        match self {
            Self::Vector(v) => Copied::Object(Object::Vector(v[range].to_vec())),
            Self::String(s) => Copied::String(s.slice(range)),
            Self::Plain(view) if !view.multibyte => {
                let bytes = StrBytes::from_slice(&view.bytes[range]);
                if bytes.is_ascii() { Copied::String(LispString::from_ascii(bytes, false)) } else { Copied::Object(Object::Bytes(bytes.into_vec())) }
            }
            Self::Plain(view) => Copied::String(literal_range(view.bytes, range)),
        }
    }
}

/// RANGE of a UTF-8 executable-image literal, which has no cursor.
#[inline(never)]
fn literal_range(bytes: &[u8], range: std::ops::Range<usize>) -> LispString {
    let mut offsets = bytes.iter().enumerate()
        .filter(|&(_, byte)| byte & 0xc0 != 0x80)
        .map(|(index, _)| index);
    let start = offsets.nth(range.start).unwrap_or(bytes.len());
    let end = if range.is_empty() { start }
        else { offsets.nth(range.len() - 1).unwrap_or(bytes.len()) };
    LispString::from_multibyte(StrBytes::from_slice(&bytes[start..end]), range.len(), true)
}

/// A range `ArraySource::copy` copied: a string still to box (`Vm::copied`,
/// which may give it a kept box), or the object itself.
pub(crate) enum Copied {
    String(LispString),
    Object(Object),
}

impl Vm {
    /// The object COPIED makes.
    #[inline]
    pub(crate) fn copied(&mut self, copied: Copied) -> Object {
        match copied {
            Copied::String(string) => self.string_object(string),
            Copied::Object(object) => object,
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
    #[inline]
    pub(crate) fn array_source(&self, value: Value) -> Option<ArraySource<'_>> {
        match self.object_if(value) {
            Some(Object::Vector(v)) => Some(ArraySource::Vector(v)),
            Some(Object::String(s) | Object::RawString(s)) => Some(ArraySource::String(s)),
            Some(object @ Object::Bytes(_)) => object_text(object).map(ArraySource::Plain),
            _ => None,
        }
    }

    /// Store VALUE at index AT of private ARRAY when `aset` needs an in-place write.
    #[inline(never)]
    pub(crate) fn aset_kernel(&mut self, array: Value, at: Value, value: Value) -> bool {
        let Some(at) = at.index_value() else { return false };
        let Some(i) = self.private_object_quiet(array) else { return false };
        let slot = self.objects.entry_mut(i);
        match slot {
            Object::Vector(items) | Object::Record(items) => {
                let Some(slot) = items.get_mut(at) else { return false };
                *slot = value; true
            }
            Object::Bytes(bytes) => {
                let Some(octet) = value.integer_value().and_then(|c| u8::try_from(c).ok()) else { return false };
                let Some(byte) = bytes.get_mut(at) else { return false };
                *byte = octet; self.display_state.string_writes += 1; true
            }
            Object::String(s) | Object::RawString(s) => {
                let Some(code) = string_write_code(value) else { return false };
                let ok = if let Ok(octet) = u8::try_from(code)
                    && at < s.chars && s.properties.is_absent()
                    && (!s.is_multibyte() || (octet.is_ascii() && s.is_ascii()))
                {
                    let old = std::mem::replace(&mut s.bytes[at], octet);
                    if (old ^ octet) >= 128 { s.refresh_encoding_flags(u32::from(old), code); slot.reclassify_string(); }
                    true
                } else { aset_string_slow(slot, at, code) };
                if ok { self.display_state.string_writes += 1; }
                ok
            }
            Object::CharTable(_) => self.aset_char_table(i, at, value),
            _ => false,
        }
    }
    #[inline(never)]
    fn aset_char_table(&mut self, i: usize, at: usize, value: Value) -> bool {
        let slot = self.literal_table_slot(value);
        self.char_table_at_mut(i).is_some_and(|table| table.set_range_slot(at, at, slot).is_ok())
    }
    /// The index of the private object ARRAY names, with no refusal left pending.
    fn private_object_quiet(&self, array: Value) -> Option<usize> {
        let index = array.index_if(0)?;
        if index & crate::frozen::IMAGE != 0 { return None; }
        index.checked_sub(1).filter(|&i| i < self.objects.len())
    }

    pub(crate) fn data_primitive(&mut self, op: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive::{Aref, Aset, Vector};
        let stack = &self.mutator.stack;
        match (op, n) {
            (Vector, _) => Ok(self.allocate_object(Object::Vector(stack[start..start + n].to_vec()))),
            (Aref, 2) | (Aset, 3) => {
                let array = stack[start];
                let index = stack[start + 1].as_integer()?;
                if op == Aset && array.tag() == 4 { return Err("array required".into()); }
                // data.c Faref, Faset: a char-table's index is a character.
                if matches!(self.object_if(array), Some(Object::CharTable(_)))
                    && !(0..=i64::from(crate::lstring::MAX_CHAR)).contains(&index) {
                    return Err("character index required".into());
                }
                let index = usize::try_from(index).map_err(|_| "index out of range")?;
                if op == Aref {
                    self.array_element(array, index)
                } else {
                    self.store_array_element(array, index, stack[start + 2])
                }
            }
            _ => Err("wrong primitive arity".into()),
        }
    }

    fn array_element(&mut self, array: Value, index: usize) -> Result<Value> {
        if array.tag() == 4 { return self.closure_slot(array, index); }
        match self.object(array)? {
            Object::String(text) | Object::RawString(text) => {
                let code = text.char_code(coordinates::CharOffset(index)).ok_or("index out of range")?;
                Value::integer(code)
            }
            Object::BoolVector(bits) => bits.get(index).map(Value::from_bool).ok_or_else(|| "index out of range".into()),
            Object::CharTable(_) => self.char_table_get(array, index),
            Object::Vector(items) | Object::Record(items) => items.get(index).copied().ok_or_else(|| "index out of range".into()),
            Object::Bytes(bytes) => Value::integer(*bytes.get(index).ok_or("index out of range")?),
            _ => Err("array required".into()),
        }
    }

    fn store_array_element(&mut self, array: Value, index: usize, value: Value) -> Result<Value> {
        self.object(array)?;
        let table_slot = self.literal_table_slot(value);
        let object = self.writable_object(array)?;
        match self.update_element(object, index, value) {
            Ok(()) => return Ok(value),
            Err(crate::table::SlotFault::OutOfRange) => return Err("index out of range".into()),
            Err(crate::table::SlotFault::NotSlots) => {}
        }
        let slot = self.objects.entry_mut(object);
        match slot {
            Object::String(text) | Object::RawString(text) => {
                if index >= text.len() { return Err("index out of range".into()); }
                let code = string_write_code(value).ok_or("character required")?;
                text.set_code(coordinates::CharOffset(index), code)?;
                self.display_state.string_writes += 1;
                slot.reclassify_string();
            }
            Object::BoolVector(bits) => {
                if index >= bits.len { return Err("index out of range".into()); }
                bits.set(index, value != Value::NIL);
            }
            Object::CharTable(table) => {
                self.char_table_writes += 1;
                table.set_range_slot(index, index, table_slot)?;
            }
            Object::Bytes(bytes) => {
                let byte = bytes.get_mut(index).ok_or("index out of range")?;
                let code = string_write_code(value).ok_or("character required")?;
                *byte = u8::try_from(code).map_err(|_| "Attempt to store non-byte value into unibyte string")?;
                self.display_state.string_writes += 1;
            }
            _ => return Err("array required".into()),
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
