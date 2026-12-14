//! Character access, in-place writes and property intervals on Lisp strings.
use super::{ASCII, LispString, MULTIBYTE, Object, PROP_HAD_INTERVALS, PROP_UNINTERNED_KEY, StrBytes, StringProperties, UTF8};
use crate::{Result, Value, Vm, coordinates};

impl StringProperties {
    pub(crate) fn from_runs(runs: romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>, uninterned: bool) -> Self {
        if runs.props_is_empty() { return Self::default(); }
        Self { runs, flags: PROP_HAD_INTERVALS | if uninterned { PROP_UNINTERNED_KEY } else { 0 } }
    }
    #[inline] pub(crate) fn is_absent(&self) -> bool { self.runs.is_empty() }
    #[inline] pub(crate) fn is_empty(&self) -> bool { self.runs.props_is_empty() }
    #[inline] pub(crate) fn has_intervals(&self) -> bool { self.flags & PROP_HAD_INTERVALS != 0 || !self.runs.props_is_empty() }
    #[inline] pub(crate) fn has_uninterned_key(&self) -> bool { self.flags & PROP_UNINTERNED_KEY != 0 }
    #[inline] pub(crate) fn runs(&self) -> &romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>> { &self.runs }
    #[inline] pub(crate) fn has_key(&self, key: crate::properties::Key) -> bool { self.runs.has_prop_key(crate::store_val::store_key(key)) }
    #[inline] pub(crate) fn reset(&mut self) { *self = Self::default(); }
    #[inline] pub(crate) fn storage_bytes(&self) -> usize { if self.runs.is_empty() { 0 } else { self.runs.count() * 64 } }

    fn ensure_len(&mut self, len: usize) {
        let cur = self.runs.len();
        if cur < len {
            self.runs.splice(cur..cur, romacs_store::Runs::new(len - cur, romacs_store::PropSet::default()));
        }
    }
    fn collapse_if_empty(&mut self) {
        if self.runs.props_is_empty() { self.runs = romacs_store::Runs::default(); }
    }
    pub(crate) fn into_for_len(mut self, len: usize) -> Self {
        if self.runs.props_is_empty() { self.runs = romacs_store::Runs::default(); } else { self.ensure_len(len); }
        self
    }
    pub(crate) fn into_runs_of_len(mut self, len: usize) -> (romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>, bool) {
        if self.runs.props_is_empty() { return (romacs_store::Runs::new(len, romacs_store::PropSet::default()), false); }
        self.ensure_len(len);
        let uninterned = self.has_uninterned_key();
        (self.runs, uninterned)
    }
    pub(crate) fn put_pairs(&mut self, str_len: usize, range: std::ops::Range<usize>, pairs: &[(romacs_store::Key, crate::store_val::StoreVal, romacs_store::Typed)], uninterned: bool) {
        if range.is_empty() || pairs.is_empty() { return; }
        self.flags |= PROP_HAD_INTERVALS | if uninterned { PROP_UNINTERNED_KEY } else { 0 };
        self.ensure_len(str_len.max(range.end));
        self.runs.put_props(range, pairs);
        self.collapse_if_empty();
    }
    pub(crate) fn put_value(&mut self, str_len: usize, range: std::ops::Range<usize>, key: crate::properties::Key, value: Value, uninterned: bool, pool: &mut crate::store_val::StorePool) {
        if !range.is_empty() {
            let sv = pool.intern(value);
            self.put_pairs(str_len, range, &[(crate::store_val::store_key(key), sv, romacs_store::Typed::None)], uninterned);
        }
    }
    pub(crate) fn remove_keys(&mut self, range: std::ops::Range<usize>, keys: &[romacs_store::Key]) {
        let end = range.end.min(self.runs.len());
        if range.start < end && !keys.is_empty() {
            self.runs.remove_props(range.start..end, keys);
            self.collapse_if_empty();
        }
    }
    pub(crate) fn set_props(&mut self, str_len: usize, range: std::ops::Range<usize>, set: romacs_store::PropSet<crate::store_val::StoreVal>, uninterned: bool) {
        if range.is_empty() { return; }
        if set.is_empty() {
            let end = range.end.min(self.runs.len());
            if range.start < end { self.runs.set_prop_set(range.start..end, set); self.collapse_if_empty(); }
            return;
        }
        self.flags |= PROP_HAD_INTERVALS | if uninterned { PROP_UNINTERNED_KEY } else { 0 };
        self.ensure_len(str_len.max(range.end));
        self.runs.set_prop_set(range, set);
        self.collapse_if_empty();
    }
    pub(crate) fn slice(&self, range: std::ops::Range<usize>) -> Self {
        let end = range.end.min(self.runs.len());
        if range.start >= end { return Self::default(); }
        Self::from_runs(self.runs.slice(range.start..end), self.has_uninterned_key())
    }
    pub(crate) fn resize_character(&mut self, range: std::ops::Range<usize>, width: usize) {
        let end = range.end.min(self.runs.len());
        if range.start >= end { return; }
        let set = self.runs.at(range.start).map(|(s, _)| s.clone()).unwrap_or_default();
        self.runs.splice(range.start..end, romacs_store::Runs::new(width, set));
        self.collapse_if_empty();
    }
    pub(crate) fn append_at(&mut self, at: usize, source: &Self) {
        if !source.is_empty() { self.append_runs_at(at, source.runs.clone(), source.has_uninterned_key()); }
    }
    pub(crate) fn append_runs_at(&mut self, at: usize, runs: romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>, uninterned: bool) {
        if runs.props_is_empty() { return; }
        self.flags |= PROP_HAD_INTERVALS | if uninterned { PROP_UNINTERNED_KEY } else { 0 };
        self.ensure_len(at);
        let end = at.min(self.runs.len());
        self.runs.splice(end..end, runs);
    }
}

impl LispString {
    pub fn new(text: &str) -> Self {
        Self::from_multibyte(StrBytes::from_slice(text.as_bytes()), text.chars().count(), true)
    }

    /// ASCII bytes validated by the caller, with their already-known metadata.
    #[inline]
    pub(crate) fn from_ascii(bytes: impl Into<StrBytes>, multibyte: bool) -> Self {
        let bytes = bytes.into();
        let chars = bytes.len();
        Self::with_metadata(bytes, chars, ASCII | UTF8 | if multibyte { MULTIBYTE } else { 0 })
    }

    /// Internal multibyte BYTES with a known character count and UTF-8 flag.
    pub(crate) fn from_multibyte(bytes: impl Into<StrBytes>, chars: usize, utf8: bool) -> Self {
        let bytes = bytes.into();
        if bytes.len() == chars { return Self::from_ascii(bytes, true); }
        Self::with_metadata(bytes, chars, MULTIBYTE | if utf8 { UTF8 } else { 0 })
    }

    pub(super) fn slice(&self, range: std::ops::Range<usize>) -> Self {
        use crate::coordinates::CharOffset;
        let chars = range.len();
        let (from, to) = if self.is_ascii() || !self.is_multibyte() {
            (range.start, range.end)
        } else {
            (self.byte_offset(CharOffset(range.start)).expect("checked range"),
             self.byte_offset(CharOffset(range.end)).expect("checked range"))
        };
        let bytes = StrBytes::from_slice(&self.bytes[from..to]);
        let mut result = if self.is_ascii() {
            Self::from_ascii(bytes, self.is_multibyte())
        } else if self.is_multibyte() {
            let utf8 = self.is_utf8() || std::str::from_utf8(&bytes).is_ok();
            Self::from_multibyte(bytes, chars, utf8)
        } else {
            Self::from_bytes(bytes, false)
        };
        if !self.properties.is_empty() {
            result.properties = self.properties.slice(from..to);
        }
        result
    }

    pub fn from_bytes(bytes: impl Into<StrBytes>, multibyte: bool) -> Self {
        let bytes = bytes.into();
        let (chars, flags) = Self::measure_bytes(&bytes, multibyte);
        Self::with_metadata(bytes, chars, flags)
    }

    /// The character count and UTF-8 validity of text before it acquires
    /// string storage, measured exactly as in `from_bytes`.
    pub(crate) fn encoding(bytes: &[u8], multibyte: bool) -> (usize, bool) {
        let (chars, flags) = Self::measure_bytes(bytes, multibyte);
        (chars, flags & UTF8 != 0)
    }

    fn measure_bytes(bytes: &[u8], multibyte: bool) -> (usize, u8) {
        let kind = if multibyte { MULTIBYTE } else { 0 };
        if bytes.is_ascii() { return (bytes.len(), kind | ASCII | UTF8); }
        if !multibyte { return (bytes.len(), kind); }
        if let Ok(text) = std::str::from_utf8(bytes) {
            return (text.chars().count(), kind | UTF8);
        }
        let mut rest = bytes;
        let mut count = 0;
        while !rest.is_empty() {
            let (_, width) = crate::lstring::decode_char(rest).expect("valid internal string encoding");
            rest = &rest[width..];
            count += 1;
        }
        (count, kind)
    }

    #[inline]
    fn with_metadata(bytes: StrBytes, chars: usize, flags: u8) -> Self {
        let byte_len = bytes.len();
        Self {
            bytes,
            chars,
            flags,
            properties: StringProperties::default(),
            cursors: [
                std::cell::Cell::new((0, 0)),
                std::cell::Cell::new((chars, byte_len)),
            ],
            #[cfg(test)]
            scanned: std::cell::Cell::new(0),
            #[cfg(test)]
            flag_scanned: std::cell::Cell::new(0),
        }
    }

    /// Keep the compact Bytes representation for an unpropertized unibyte result.
    pub(crate) fn into_concat_object(self, vm: &mut Vm) -> Object {
        if !self.is_multibyte() && !self.is_ascii() && self.properties.is_empty() {
            Object::Bytes(self.bytes.into_vec())
        } else {
            vm.string_object(self)
        }
    }
    /// Whether the sweep may keep this dead string's box for a new string:
    /// its bytes in the box and no properties, so it holds nothing else.
    #[inline]
    pub(crate) fn reusable(&self) -> bool {
        matches!(self.bytes, StrBytes::Inline(..)) && self.properties.is_absent()
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        assert!(self.is_utf8(), "String slot must contain UTF-8");
        // SAFETY: checked just above, and construction and every byte mutation
        // keep is_utf8 true only of valid UTF-8. Kept for this representation:
        // a checked conversion here would scan the whole string on every call
        // of a hot accessor. Holding valid UTF-8 as a `String` would remove
        // it, with the flag.
        unsafe { std::str::from_utf8_unchecked(&self.bytes) }
    }
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    #[inline]
    pub fn is_utf8(&self) -> bool { self.flags & UTF8 != 0 }
    pub(crate) fn is_ascii(&self) -> bool { self.flags & ASCII != 0 }
    #[inline]
    pub fn is_multibyte(&self) -> bool {
        self.flags & MULTIBYTE != 0
    }
    #[inline]
    pub fn view(&self) -> crate::lstring::StrView<'_> {
        crate::lstring::StrView {
            bytes: &self.bytes,
            chars: self.chars,
            multibyte: self.is_multibyte(),
        }
    }
    pub fn len(&self) -> usize {
        self.chars
    }
    #[cfg(test)]
    pub fn get(&self, c: coordinates::CharOffset) -> Option<char> {
        self.char_code(c).and_then(char::from_u32)
    }
    // Keep the byte-indexed path in callers: the full-range decoder otherwise
    // gives ASCII reads its call frame and Option<u32> return ABI overhead.
    #[inline]
    pub fn char_code(&self, c: coordinates::CharOffset) -> Option<u32> {
        if self.flags & (MULTIBYTE | ASCII) != MULTIBYTE {
            return self.bytes.get(c.0).map(|&b| u32::from(b));
        }
        self.multibyte_char_code(c)
    }
    #[inline(never)]
    fn multibyte_char_code(&self, c: coordinates::CharOffset) -> Option<u32> {
        if c.0 >= self.chars { return None; }
        let (next, byte) = self.cursors[0].get();
        if c.0 == next {
            let (ch, width) = crate::lstring::string_char(&self.bytes[byte..]);
            self.cursors[0].set((next + 1, byte + width));
            return Some(ch);
        }
        self.byte_offset(c)
            .map(|b| crate::lstring::string_char(&self.bytes[b..]).0)
    }
    /// Character C begins at byte B, as a reader that walked the unchanged
    /// string there found: kept as the cursor `byte_offset` starts from, so
    /// the next lookup at C costs nothing.
    pub(crate) fn note_offset(&self, c: coordinates::CharOffset, b: usize) {
        if c.0 <= self.chars && b <= self.bytes.len() {
            self.cursors[0].set((c.0, b));
        }
    }
    #[cfg(test)]
    pub fn set(&mut self, c: coordinates::CharOffset, ch: char) -> Result<()> {
        self.set_code(c, ch as u32)
    }
    pub fn set_code(&mut self, c: coordinates::CharOffset, code: u32) -> Result<()> {
        if code > crate::lstring::MAX_CHAR {
            return Err("character required".into());
        }
        if c.0 >= self.chars {
            return Err("index out of range".into());
        }
        let b = self.byte_offset(c).expect("character in range");
        let (old_code, old_width) = self.encoded_char(b);
        let mut encoded = [0; 5];
        let replacement = self.encode_code(code, &mut encoded)
            .ok_or("Attempt to store non-byte value into unibyte string")?;
        self.properties.resize_character(b..b + old_width, replacement.len());
        self.bytes.splice(b..b + old_width, replacement);
        self.refresh_encoding_flags(old_code, code);
        self.cursors[0].set((c.0, b));
        self.cursors[1].set((self.chars, self.bytes.len()));
        Ok(())
    }

    /// Replace a character when its byte span and property offsets stay put.
    #[inline]
    pub(super) fn try_set_code_in_place(&mut self, c: coordinates::CharOffset, code: u32) -> bool {
        if c.0 >= self.chars || !self.properties.is_empty() {
            return false;
        }
        if !self.is_multibyte() || (code < 128 && self.is_ascii()) {
            let Ok(byte) = u8::try_from(code) else { return false };
            let old = std::mem::replace(&mut self.bytes[c.0], byte);
            if old.is_ascii() != byte.is_ascii() {
                self.refresh_encoding_flags(u32::from(old), code);
            }
            return true;
        }
        self.replace_same_width(c, code)
    }

    #[inline(never)]
    fn replace_same_width(&mut self, c: coordinates::CharOffset, code: u32) -> bool {
        let b = self.byte_offset(c).expect("character in range");
        if code < 128 {
            let byte = &mut self.bytes[b];
            if !byte.is_ascii() {
                return false;
            }
            *byte = romacs_regex::emacs_char::char_to_byte8(code);
            return true;
        }
        let (old_code, old_width) = self.encoded_char(b);
        let mut encoded = [0; 5];
        let Some(replacement) = self.encode_code(code, &mut encoded) else { return false };
        if replacement.len() != old_width {
            return false;
        }
        self.bytes[b..b + old_width].copy_from_slice(replacement);
        self.refresh_encoding_flags(old_code, code);
        true
    }

    fn encoded_char(&self, byte: usize) -> (u32, usize) {
        if self.is_multibyte() {
            crate::lstring::string_char(&self.bytes[byte..])
        } else {
            (u32::from(self.bytes[byte]), 1)
        }
    }

    fn encode_code<'a>(&self, code: u32, encoded: &'a mut [u8; 5]) -> Option<&'a [u8]> {
        let width = if self.is_multibyte() {
            crate::lstring::char_string(code, encoded)
        } else {
            encoded[0] = u8::try_from(code).ok()?;
            1
        };
        Some(&encoded[..width])
    }

    pub(super) fn refresh_encoding_flags(&mut self, old_code: u32, code: u32) {
        // Only crossing a character class can invalidate these cached predicates.
        if code >= 128 {
            self.flags &= !ASCII;
        } else if old_code >= 128 {
            #[cfg(test)]
            self.flag_scanned.set(self.flag_scanned.get() + self.bytes.len());
            if self.bytes.is_ascii() { self.flags |= ASCII; }
        }
        let multibyte = self.is_multibyte();
        let valid_utf8_char = |c| c < 128 || (multibyte && char::from_u32(c).is_some());
        if !valid_utf8_char(code) {
            self.flags &= !UTF8;
        } else if !valid_utf8_char(old_code) {
            #[cfg(test)]
            self.flag_scanned.set(self.flag_scanned.get() + self.bytes.len());
            if std::str::from_utf8(&self.bytes).is_ok() { self.flags |= UTF8; }
        }
    }

    /// Overwrite the text's storage with zeros, spare capacity included:
    /// `clear-string` replaces the object afterwards, and dropping the old
    /// bytes unwiped would leave the text in freed memory.
    pub(crate) fn wipe(&mut self) {
        self.bytes.wipe();
    }
    #[inline]
    pub fn storage_bytes(&self, capacity: bool) -> usize {
        size_of::<Self>()
            + self.properties.storage_bytes()
            + match &self.bytes {
                // Inline bytes are part of the block counted above.
                StrBytes::Inline(..) => 0,
                StrBytes::Heap(bytes) => if capacity { bytes.capacity() } else { bytes.len() },
            }
    }
}
