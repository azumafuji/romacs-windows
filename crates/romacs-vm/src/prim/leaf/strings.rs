//! Lisp string views, construction and mutation. Borrowed views stay inside the leaf.
use super::{Fault, Leaf, Value, Vm, data};
use crate::prim::Out;

/// The encoding facts and annotations a concat source already holds.
pub(crate) struct ConcatPart<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) chars: usize,
    pub(crate) multibyte: bool,
    // False for an octet vector whose bytes have no stored ASCII flag.
    pub(crate) ascii: bool,
    pub(crate) utf8: bool,
    pub(crate) properties: Option<&'a data::StringProperties>,
}

impl Leaf<'_> {
    pub fn string(&mut self, text: &str) -> Value {
        self.vm
            .allocate_object(data::Object::String(Box::new(data::LispString::new(text))))
    }

    /// Whether `string_view`, `string_bytes` and the other text readers
    /// accept V, with nothing copied and no error built: `is_string`, and
    /// for an executable-image string, its pages readable and its text
    /// valid.
    pub fn is_readable_string(&self, v: Value) -> bool {
        self.vm.str_view(v).is_some()
    }
    /// String V's text, borrowed: nothing copied, None for a value that
    /// is no readable string (`is_readable_string`).
    #[inline(always)]
    pub(crate) fn string_ref(&self, v: Value) -> Option<crate::lstring::StrView<'_>> {
        self.vm.str_view(v)
    }
    pub fn string_view(
        &self,
        v: Value,
    ) -> std::result::Result<crate::lstring::OwnedStr, Fault> {
        self.vm
            .str_view(v)
            .map(crate::lstring::StrView::to_owned)
            .ok_or_else(|| Fault::Wrong("stringp", v))
    }
    /// String V's text from character FROM on, through its own cursor
    /// (`Vm::str_view_from`), borrowed.
    pub(crate) fn string_view_from(&self, v: Value, from: usize) -> std::result::Result<crate::lstring::StrView<'_>, Fault> {
        self.vm.str_view_from(v, from).ok_or_else(|| Fault::Wrong("stringp", v))
    }
    /// String V's length in characters and whether it is multibyte, with
    /// nothing copied.
    pub(crate) fn string_shape(&self, v: Value) -> std::result::Result<(usize, bool), Fault> {
        self.vm.str_view(v).map(|view| (view.chars, view.multibyte)).ok_or_else(|| Fault::Wrong("stringp", v))
    }
    /// The character at index N of string V, read through the string's
    /// own cursor (`Vm::str_view_from`), with nothing copied; None past
    /// the end.
    pub(crate) fn string_char(&self, v: Value, n: usize) -> std::result::Result<Option<u32>, Fault> {
        Ok(self.vm.str_view_from(v, n).ok_or_else(|| Fault::Wrong("stringp", v))?.chars().next())
    }
    /// GNU string-lessp's order, compared in place: a symbol orders by
    /// its name, a string by its characters.
    pub(crate) fn string_order(&self, a: Value, b: Value) -> std::result::Result<std::cmp::Ordering, Fault> {
        self.with_text(a, |a| self.with_text(b, |b| a.chars().cmp(b.chars())))?
    }
    /// GNU string-equal's test (fns.c:339) on V and W as text, a symbol by
    /// its name: the same character count, byte count and bytes, read in
    /// place, with nothing copied but an escaped symbol name's decoding.
    pub(crate) fn string_equal(&self, v: Value, w: Value) -> std::result::Result<bool, Fault> {
        self.with_text(v, |a| self.with_text(w, |b| (a.chars, a.bytes) == (b.chars, b.bytes)))?
    }
    /// F of V's text, read where it lies: a symbol's name as `symbol-name`
    /// gives it (`read_symbol_name`), or a string's.
    pub(crate) fn with_text<R>(&self, v: Value, f: impl FnOnce(crate::lstring::StrView<'_>) -> R) -> std::result::Result<R, Fault> {
        // A string first: the common case, and no symbol is one.
        if let Some(view) = self.vm.str_view(v) { return Ok(f(view)); }
        match self.symbol_key(v) {
            Some(key) => Ok(self.read_symbol_name(v, key, f)),
            None => Err(Fault::Wrong("stringp", v)),
        }
    }

    pub fn make_string(&mut self, bytes: impl Into<data::StrBytes>, multibyte: bool) -> Value {
        self.vm.make_lisp_string(bytes, multibyte)
    }
    pub fn make_multibyte_string(&mut self, bytes: impl Into<data::StrBytes>, chars: usize, utf8: bool) -> Value {
        self.vm.make_multibyte_lisp_string(bytes, chars, utf8)
    }
    pub fn byte_string(&mut self, bytes: &[u8]) -> Value {
        self.vm.byte_string(bytes)
    }
    /// Owned Unicode text; non-ASCII unibyte data requires `string_bytes`.
    pub fn string_text(&self, v: Value) -> std::result::Result<String, Fault> {
        self.vm
            .str_view(v)
            .ok_or_else(|| Fault::Wrong("stringp", v))?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Fault::NotUnicode(v))
    }
    /// Owned storage bytes (UTF-8 for multibyte strings, raw for unibyte).
    pub fn string_bytes(&self, v: Value) -> std::result::Result<Vec<u8>, Fault> {
        self.vm
            .str_view(v)
            .map(|view| view.bytes().to_vec())
            .ok_or_else(|| Fault::Wrong("stringp", v))
    }
    /// GNU `fetch_string_char_advance` at byte offset AT of the string V
    /// as it is NOW, without copying it: the raw byte on unibyte storage,
    /// `STRING_CHAR` on multibyte. Returns the code and its byte width, or
    /// None when V is no longer a string or AT is not the start of a
    /// whole character in it. A caller that saved AT across Lisp gets
    /// None, never a panic, if that Lisp changed the string's bytes.
    pub fn string_char_at(&self, v: Value, at: usize) -> Option<(u32, usize)> {
        let view = self.vm.str_view(v)?;
        let bytes = view.bytes().get(at..).filter(|b| !b.is_empty())?;
        if !view.is_multibyte() {
            return Some((u32::from(bytes[0]), 1));
        }
        let width = match bytes[0] {
            0x00..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            0xf8 => 5,
            _ => return None,
        };
        let whole = bytes.get(..width)?;
        whole[1..].iter().all(|b| b & 0xc0 == 0x80).then(|| crate::lstring::string_char(whole))
    }
    pub(crate) fn concat_part(&self, value: Value) -> Option<ConcatPart<'_>> {
        match self.vm.object_if(value) {
            Some(data::Object::String(s) | data::Object::RawString(s)) => Some(ConcatPart {
                bytes: s.bytes(), chars: s.len(), multibyte: s.is_multibyte(),
                ascii: s.is_ascii(), utf8: s.is_utf8(), properties: Some(&s.properties),
            }),
            Some(data::Object::Bytes(bytes)) => Some(ConcatPart {
                bytes, chars: bytes.len(), multibyte: false, ascii: false, utf8: false, properties: None,
            }),
            None => self.vm.str_view(value).map(|view| ConcatPart {
                bytes: view.bytes(), chars: view.len(), multibyte: view.is_multibyte(),
                ascii: !view.is_multibyte(), utf8: true, properties: None,
            }),
            _ => None,
        }
    }
    pub(crate) fn concat_stop_due(&self) -> bool {
        self.vm.own_stop_due()
    }
    pub(crate) fn concat_result(&mut self, string: data::LispString) -> Value {
        let object = string.into_concat_object(self.vm);
        self.vm.allocate_object(object)
    }

    pub fn concat_ascii(&mut self, args: &[Value]) -> Option<Value> {
        self.concat_ascii_joined::<false>(args, None).unwrap_or_else(|_| unreachable!())
    }
    /// Join ASCII parts, or return None to use concat's general path.
    /// The result-list caller can stop while assembling its long output.
    pub fn concat_ascii_joined<const POLL: bool>(&mut self, args: &[Value], separator: Option<Value>)
        -> std::result::Result<Option<Value>, Fault> {
        use crate::quit::{KERNEL_CHUNK, POLL_STEPS};
        let part = |value| self.concat_part(value).filter(|part| part.ascii)
            .map(|part| (part.bytes, part.properties));
        let separator = match separator {
            Some(value) => {
                let Some(separator) = part(value) else { return Ok(None); };
                separator
            }
            None => (&[][..], None),
        };
        let mut size = separator.0.len().saturating_mul(args.len().saturating_sub(1));
        for (index, &arg) in args.iter().enumerate() {
            if POLL && index != 0 && index.is_multiple_of(POLL_STEPS as usize) && self.vm.own_stop_due() {
                self.quittable(Self::native_poll)?;
                return Ok(None);
            }
            let Some((text, _)) = part(arg) else { return Ok(None); };
            size = size.saturating_add(text.len());
        }
        let mut bytes = data::StrBytes::with_capacity(size);
        let mut properties = data::StringProperties::default();
        let mut append = |(text, props): (&[u8], Option<&data::StringProperties>)| {
            if let Some(props) = props.filter(|props| !props.is_empty()) { properties.append_at(bytes.len(), props); }
            if POLL && text.len() > KERNEL_CHUNK {
                for (index, chunk) in text.chunks(KERNEL_CHUNK).enumerate() {
                    if index != 0 && self.vm.own_stop_due() { return false; }
                    bytes.extend_from_slice(chunk);
                }
            } else {
                bytes.extend_from_slice(text);
            }
            true
        };
        for (index, &arg) in args.iter().enumerate() {
            if index > 0 && ((POLL && index.is_multiple_of(POLL_STEPS as usize) && self.vm.own_stop_due())
                || !append(separator))
                || !append(part(arg).expect("validated ASCII argument"))
            {
                self.quittable(Self::native_poll)?;
                return Ok(None);
            }
        }
        let mut string = data::LispString::from_ascii(bytes, false);
        let len = string.bytes().len();
        string.properties = properties.into_for_len(len);
        Ok(Some(self.concat_result(string)))
    }

    pub fn clear_string(&mut self, value: Value) -> std::result::Result<Value, Fault> {
        if Vm::image_value(value) { return Err(self.read_only(value)); }
        self.vm.display_state.string_writes += 1;
        let bytes=self.string_view(value)?.bytes.len();
        // The old text is wiped where it lies, not only replaced.
        let i = self.writable_object(value)?;
        let entry = self.vm.objects.unlogged_entry_mut(i);
        match entry {
            data::Object::String(string) | data::Object::RawString(string) => string.wipe(),
            data::Object::Bytes(old) => zeroize::Zeroize::zeroize(old),
            _ => {}
        }
        *entry = data::Object::Bytes(vec![0;bytes]);
        Ok(Value::NIL)
    }

    pub fn fill_string(&mut self, value: Value, code: u32) -> std::result::Result<Value, Fault> {
        if Vm::image_value(value) { return Err(self.read_only(value)); }
        self.vm.display_state.string_writes += 1;
        let view = self.string_view(value)?;
        let mut bytes = Vec::new();
        if view.multibyte {
            let mut encoded=[0;5]; let width=crate::lstring::char_string(code,&mut encoded);
            if width * view.chars != view.bytes.len() { return Err(Fault::Error("Attempt to change byte length of a string".into())); }
            for _ in 0..view.chars { bytes.extend_from_slice(&encoded[..width]); }
        } else { bytes.resize(view.chars, code as u8); }
        let old = self.object_mut(value)?;
        let properties = match old { data::Object::String(s) | data::Object::RawString(s) => Some(s.properties.clone()), _=>None };
        let mut string = data::LispString::from_bytes(bytes, view.multibyte);
        if let Some(mut properties) = properties {
            // Resize the original layers, retaining stamps, ordering and run identity.
            // After each resize, the following old character starts at the new offset.
            if !properties.is_empty() {
                let mut byte = 0;
                let new_width = if view.multibyte { string.bytes().len() / view.chars } else { 1 };
                for code in view.chars() {
                    let old_width = if view.multibyte {
                        let mut encoded = [0; 5];
                        crate::lstring::char_string(code, &mut encoded)
                    } else { 1 };
                    if old_width != new_width {
                        properties.resize_character(byte..byte + old_width, new_width);
                    }
                    byte += new_width;
                }
            }
            string.properties = properties;
        }
        *old = if !view.multibyte && matches!(old,data::Object::Bytes(_)) { data::Object::Bytes(string.bytes().to_vec()) }
            else if string.is_utf8() { data::Object::String(Box::new(string)) } else { data::Object::RawString(Box::new(string)) };
        Ok(value)
    }

    /// GNU editfns.c Fpropertize: `Fcopy_sequence (STRING)` (bytes,
    /// multibyteness and existing text properties), then
    /// `Fadd_text_properties` over the whole copy, one property at a time
    /// in PROPERTIES order. A key already present keeps its place (its
    /// stamp) and takes the new value; a new key goes first, as
    /// textprop.c `add_properties` prepends it.
    pub fn propertized_copy(
        &mut self,
        string: Value,
        properties: &[(crate::properties::Key, Value)],
    ) -> std::result::Result<Value, Fault> {
        let view = self.string_ref(string).ok_or_else(|| Fault::Wrong("stringp", string))?;
        let mut copy = data::LispString::from_bytes(data::StrBytes::from_slice(view.bytes), view.multibyte);
        if let Some(data::Object::String(s) | data::Object::RawString(s)) = self.vm.object_if(string) {
            copy.properties = s.properties.clone();
        }
        let len = copy.bytes().len();
        if len > 0 && !properties.is_empty() {
            let uninterned = properties.iter().any(|(k, _)| self.vm.is_uninterned_key(*k));
            let pairs: Vec<_> = properties.iter().map(|&(k, v)| (crate::store_val::store_key(k), self.vm.intern_store_val(v), romacs_store::Typed::None)).collect();
            copy.properties.put_pairs(len, 0..len, &pairs, uninterned);
        }
        let object = self.vm.string_object(copy);
        Ok(self.vm.allocate_object(object))
    }
    /// A string of TEXT whose `face` is each run's value over its byte
    /// range (UTF-8 offsets), as `propertize` would give each piece.
    pub fn faced_text(&mut self, text: String, runs: &[(std::ops::Range<usize>, Value)]) -> Value {
        let multibyte = !text.is_ascii();
        let mut string = data::LispString::from_bytes(text.into_bytes(), multibyte);
        let len = string.bytes().len();
        for (range, face) in runs {
            string.properties.put_value(len, range.clone(), crate::properties::Key::FACE, *face, false, &mut self.vm.store_pool);
        }
        let object = self.vm.string_object(string);
        self.vm.allocate_object(object)
    }

    /// A copy of STRING's already-validated character range.
    pub(crate) fn string_slice(&mut self, string: Value, from: usize, to: usize) -> Out {
        let Some(source @ (data::ArraySource::String(_) | data::ArraySource::Plain(_))) = self.vm.array_source(string) else {
            return Err(Fault::Wrong("arrayp", string));
        };
        let copied = source.copy(from..to);
        let result = self.vm.copied(copied);
        Ok(self.vm.allocate_object(result))
    }
}
