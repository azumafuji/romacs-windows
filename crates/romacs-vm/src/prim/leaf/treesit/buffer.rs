//! Accessible buffer text, character and byte positions, and line/column caches.
use super::{Fault, Kind, Leaf, Out, R, Value, data, ts};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::treesit::{Linecol, owner::needs_multibyte};

/// The 1-based byte bounds of a buffer's accessible region.
pub(super) struct Region {
    pub(super) begv_byte: i64,
    pub(super) zv_byte: i64,
}

impl Leaf<'_> {
    pub(super) fn ts_buffer_text(&self, buffer: Value) -> Option<&crate::text::Text> {
        match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => Some(b),
            _ => None,
        }
    }
    /// BUFFER's text, which a unibyte buffer does not have.
    pub(super) fn ts_text(&self, buffer: Value) -> R<&crate::text::Text> {
        self.ts_buffer_text(buffer).ok_or_else(needs_multibyte)
    }
    pub(super) fn ts_text_mut(&mut self, buffer: Value) -> R<&mut crate::text::Text> {
        match self.vm.objects.entry_mut(buffer.object_index_if().ok_or_else(needs_multibyte)?) {
            data::Object::Buffer(b) => Ok(b),
            _ => Err(needs_multibyte()),
        }
    }
    pub(super) fn ts_base(&self, buffer: Value) -> Value {
        match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) if b.base != Value::NIL => b.base,
            _ => buffer,
        }
    }
    /// BUFFER, or the current buffer when nil, checked.
    pub(super) fn ts_buffer_arg(&mut self, buffer: Value) -> R<Value> {
        let buffer = if buffer == Value::NIL { self.current_buffer()? } else { buffer };
        match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(_)) => Ok(buffer),
            // A unibyte buffer's text is not a rope: Romacs parses multibyte
            // buffers only (VM2-TREESIT-RUNTIME).
            Some(data::Object::ByteBuffer(_)) => Err(needs_multibyte()),
            _ => Err(Fault::Wrong("bufferp", buffer)),
        }
    }
    pub(super) fn ts_region(&self, buffer: Value) -> R<Region> {
        let a = self.ts_text(buffer)?.accessible();
        Ok(Region { begv_byte: a.start.0 as i64 + 1, zv_byte: a.end.0 as i64 + 1 })
    }
    /// `BUF_BYTEPOS_TO_CHARPOS` for a 1-based byte.
    pub(super) fn ts_char(&self, buffer: Value, byte: i64) -> R<i64> {
        let text = self.ts_text(buffer)?;
        let byte = (byte - 1).clamp(0, text.len_bytes() as i64) as usize;
        Ok(text.char_of_byte(ByteOffset(byte)).map_or(1, |c| c.0 as i64 + 1))
    }
    /// `BUF_CHARPOS_TO_BYTEPOS` for a 1-based character.
    pub(super) fn ts_byte(&self, buffer: Value, pos: i64) -> R<i64> {
        let text = self.ts_text(buffer)?;
        let pos = (pos - 1).clamp(0, text.len_chars() as i64) as usize;
        Ok(text.byte_of_char(CharOffset(pos)).map_or(1, |b| b.0 as i64 + 1))
    }
    fn ts_position_arg(&self, pos: Value) -> R<i64> {
        match self.kind(pos) {
            Kind::Integer => Ok(pos.integer_value().unwrap_or(0)),
            Kind::Marker => self.marker_position(pos).flatten().ok_or_else(|| Fault::Error("Marker does not point anywhere".into())),
            _ => Err(Fault::Wrong("integer-or-marker-p", pos)),
        }
    }
    /// `ts_position` + `ts_byte` in one buffer lookup.
    pub(super) fn ts_position_byte(&mut self, pos: Value, buffer: Value) -> R<i64> {
        Ok(self.ts_position_bytes(pos, pos, buffer)?.0)
    }
    /// Validate BEG and END and convert both to 1-based bytes in one buffer lookup.
    pub(super) fn ts_position_bytes(&mut self, beg: Value, end: Value, buffer: Value) -> R<(i64, i64)> {
        let to_pos = |n: usize| i64::try_from(n).unwrap_or(i64::MAX - 1) + 1;
        let b = self.ts_position_arg(beg)?;
        let e = if beg == end { b } else { self.ts_position_arg(end)? };
        let text = self.ts_text(buffer)?;
        let a = text.accessible();
        let begv = if a.start.0 == 0 { 1 } else { text.char_of_byte(a.start).map_or(1, |c| to_pos(c.0)) };
        let zv = if a.end.0 == text.len_bytes() { to_pos(text.len_chars()) } else { text.char_of_byte(a.end).map_or(1, |c| to_pos(c.0)) };
        if b < begv || b > zv { return Err(Fault::Range1(beg)); }
        if e < begv || e > zv { return Err(Fault::Range1(end)); }
        let bb = text.byte_of_char(CharOffset(usize::try_from(b - 1).unwrap_or(0))).map_or(1, |x| to_pos(x.0));
        let eb = if b == e { bb } else { text.byte_of_char(CharOffset(usize::try_from(e - 1).unwrap_or(0))).map_or(1, |x| to_pos(x.0)) };
        Ok((bb, eb))
    }
    /// `treesit_check_position`: POS, an integer or marker, within BUFFER's
    /// accessible region.
    pub(super) fn ts_position(&mut self, pos: Value, buffer: Value) -> R<i64> {
        let n = self.ts_position_arg(pos)?;
        let region = self.ts_region(buffer)?;
        let (begv, zv) = (self.ts_char(buffer, region.begv_byte)?, self.ts_char(buffer, region.zv_byte)?);
        if n < begv || n > zv { return Err(Fault::Range1(pos)); }
        Ok(n)
    }
    /// `treesit_check_buffer_size`.
    pub(super) fn ts_check_size(&mut self, buffer: Value) -> R<()> {
        let bytes = self.ts_buffer_text(buffer).map_or(0, |t| t.len_bytes());
        if bytes > u32::MAX as usize {
            return Err(self.ts_message("treesit-buffer-too-large", "Buffer size cannot be larger than 4GB", &[Value::expect_fixnum(bytes)]));
        }
        Ok(())
    }
    /// The linecol caches (BEGV, POINT, ZV) of BUFFER.
    pub(super) fn ts_linecols(&self, buffer: Value) -> [Linecol; 3] {
        self.ts_buffer_text(buffer).map_or([ts::EMPTY_LINECOL; 3], |t| t.ts_linecols)
    }

    pub(crate) fn ts_linecol_at(&mut self, pos: Value) -> Out {
        let buffer = self.current_buffer()?;
        let pos = self.ts_position(pos, buffer)?;
        let byte = self.ts_byte(buffer, pos)?;
        let text = self.ts_text(buffer)?;
        let linecol = ts::linecol_of_pos(text, byte, text.ts_linecols[1]);
        Ok(self.cons(Value::expect_fixnum(linecol.line), Value::expect_fixnum(linecol.col)))
    }
    pub(crate) fn ts_linecol_cache_set(&mut self, line: Value, col: Value, bytepos: Value) -> Out {
        let mut fields = [0; 3];
        for (field, v) in fields.iter_mut().zip([line, col, bytepos]) {
            if self.kind(v) != Kind::Integer { return Err(Fault::Wrong("fixnump", v)); }
            *field = v.integer_value().unwrap_or(0);
        }
        let buffer = self.current_buffer()?;
        let text = self.ts_text_mut(buffer)?;
        text.ts_linecols[1] = Linecol { line: fields[0], col: fields[1], bytepos: fields[2] };
        Ok(Value::NIL)
    }
    pub(crate) fn ts_linecol_cache(&mut self) -> Out {
        let buffer = self.current_buffer()?;
        let cache = self.ts_linecols(buffer)[1];
        let keys = [self.intern(":line"), self.intern(":col"), self.intern(":bytepos")];
        let plist = [keys[0], Value::expect_fixnum(cache.line), keys[1], Value::expect_fixnum(cache.col), keys[2], Value::expect_fixnum(cache.bytepos)];
        Ok(self.list(&plist))
    }
}
