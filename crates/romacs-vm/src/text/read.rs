//! Reading chunks, characters and byte ranges of the shared text.
use super::encoding::{internal_to_placeholders, internal_with_stand_ins, unheld_message};
use super::{ColumnPrefix, FrozenText, TextBody, store_chunk_before, store_chunk_from};
use crate::Result;
use crate::coordinates::{ByteOffset, CharOffset};
use romacs_store::Slice;
use std::borrow::Cow;
use std::ops::Range;

#[cfg(test)]
use crate::{Value, properties::Key, store_val::{StoreVal, store_key}};
#[cfg(test)]
use romacs_store::Typed;

/// Minimum byte length of a cached column prefix and the printable-ASCII
/// shortcut so short lines incur no tree descent or cache churn.
const COLUMN_PREFIX_MIN_BYTES: usize = 256;

/// Count BYTES scanned by `TextBody::column_range` (test builds only).
#[inline]
fn note_column_scanned_bytes(bytes: usize) {
    #[cfg(test)]
    super::COLUMN_SCANNED_BYTES.with(|c| c.set(c.get() + bytes));
    #[cfg(not(test))]
    let _ = bytes;
}

/// Outcome of attempting to reuse `TextBody::column_prefix` for a range.
enum PrefixReuse {
    Stopped,
    Done(usize),
    Continue(usize, usize),
}

/// Width from the preceding tab stop to END, if that tab is nearby.
/// Only long prefixes reach here, so the lookback stays inside the line
/// even after narrowing. Skip any partial character at the left edge.
fn width_since_tab(
    text: &romacs_store::Text,
    end: usize,
    rule: &crate::width_rule::WidthRule,
) -> Option<usize> {
    let mut start = end.checked_sub(COLUMN_PREFIX_MIN_BYTES)?;
    while start < end && !text.is_boundary(start) {
        start += 1;
    }
    let mut width = None;
    for (slice, _) in text.chunks(start..end).ok()? {
        let Slice::Utf8(s) = slice else { return None };
        note_column_scanned_bytes(s.len());
        if let Some((_, tail)) = s.rsplit_once('\t') {
            width = Some(rule.advance(0, tail));
        } else if let Some(column) = width {
            width = Some(rule.advance(column, s));
        }
    }
    width
}

/// The width removed by a short retreat. Until the first tab all widths
/// are additive. At a tab we need the starting column only modulo tab
/// width, since shifting by a whole tab stop preserves every advance.
fn utf8_suffix_columns(
    text: &romacs_store::Text,
    r: Range<usize>,
    rule: &crate::width_rule::WidthRule,
) -> Result<Option<usize>> {
    let end = r.start;
    let mut origin = None;
    let mut delta = 0;
    for (slice, _) in text.chunks(r).map_err(|_| "index out of range")? {
        let Slice::Utf8(s) = slice else { return Ok(None); };
        if origin.is_none() && s.as_bytes().contains(&b'\t') {
            let Some(width) = width_since_tab(text, end, rule) else { return Ok(None) };
            origin = Some(width);
        }
        note_column_scanned_bytes(s.len());
        let start = origin.unwrap_or(0);
        delta = rule.advance(start + delta, s) - start;
    }
    Ok(Some(delta))
}

/// Advance COLUMN across one store chunk SLICE under RULE, returning the new
/// column and GNU byte length consumed.
fn advance_slice(mut column: usize, slice: Slice<'_>, rule: &crate::width_rule::WidthRule) -> (usize, usize) {
    match slice {
        Slice::Utf8(s) => (rule.advance(column, s), s.len()),
        Slice::Raw(b) => {
            let mut bytes = 0;
            for &byte in b {
                let code = if byte < 0x80 { u32::from(byte) } else { 0x80 };
                column += rule.columns(code, column);
                bytes += if byte < 0x80 { 1 } else { 2 };
            }
            (column, bytes)
        }
        Slice::Verbatim(b) => {
            let mut rest = b;
            while let Some((code, width)) = crate::lstring::decode_char(rest) {
                let col_code = if code > crate::lstring::MAX_5_BYTE_CHAR { 0x80 } else { code };
                column += rule.columns(col_code, column);
                rest = &rest[width..];
            }
            (column, b.len())
        }
    }
}

impl TextBody {
    /// The contiguous bytes from AT to the end of its chunk (or leading ASCII
    /// run of a multibyte raw chunk); empty at the end or on an expanded raw byte.
    #[inline]
    pub(crate) fn chunk_from(&self, at: usize) -> &[u8] {
        store_chunk_from(self.store.text(), at)
    }
    /// The bytes of the chunk holding the byte before END, up to END, and
    /// where that chunk starts.
    pub(crate) fn chunk_before(&self, end: usize) -> (&[u8], usize) {
        store_chunk_before(self.store.text(), end)
    }
    /// What a parse on another thread reads of this text (O(1) snapshot).
    pub(crate) fn frozen(&self) -> FrozenText {
        FrozenText(self.store.text().clone())
    }
    /// Whether byte AT holds a newline (`\n`).
    #[inline]
    pub(crate) fn newline_at(&self, at: usize) -> bool {
        self.chunk_from(at).first() == Some(&b'\n')
    }
    /// The first newline in FROM..LIMIT (0-based bytes).
    pub(crate) fn newline_after(&self, from: usize, limit: usize) -> Option<usize> {
        self.store.text().newline_after(from, limit)
    }
    /// The last newline in LIMIT..FROM (0-based bytes).
    pub(crate) fn newline_before(&self, from: usize, limit: usize) -> Option<usize> {
        self.store.text().newline_before(from, limit)
    }
    /// The byte where the character before byte AT starts; 0 at the start.
    /// When AT lies inside a character, returns that character's start.
    pub(crate) fn char_start_before(&self, at: usize) -> usize {
        if at == 0 {
            return 0;
        }
        let text = self.store.text();
        let at = at.min(text.len_bytes());
        let mut cursor = self.cursor.borrow_mut();
        if !cursor.is_boundary(text, at) {
            let mut b = at - 1;
            while b > 0 && !cursor.is_boundary(text, b) {
                b -= 1;
            }
            return b;
        }
        cursor.char_before_byte(text, at).map_or(0, |(_, w)| at - w)
    }
    /// GNU byte width of the character starting at AT; 0 at/past EOF.
    #[inline]
    pub(crate) fn char_width_at(&self, at: usize) -> usize {
        self.cursor
            .borrow_mut()
            .char_at_byte(self.store.text(), at)
            .map_or(0, |(_, w)| w)
    }
    /// End byte of the character at AT (AT itself at/past EOF).
    #[inline]
    pub(crate) fn char_end_at(&self, at: usize) -> usize {
        at + self.char_width_at(at)
    }
    /// R of the text in GNU's internal form; borrowed when one non-expanded chunk holds it.
    ///
    /// # Errors
    /// The range must be ordered and both ends must be character boundaries in the text.
    pub fn internal(&self, r: Range<ByteOffset>) -> Result<Cow<'_, [u8]>> {
        self.validate_range(&r)?;
        Ok(self.store.text().bytes(r.start.0..r.end.0))
    }
    /// The old and new widths, in internal form, of each character of R
    /// that REPLACEMENT changes; when they do not pair up, both whole.
    pub(crate) fn changed_characters_width(&self, r: Range<ByteOffset>, replacement: &[u8]) -> Result<usize> {
        let width = |s: &[u8]| match s[0] { 0..=0x7f => 1, 0xc0..=0xdf => 2, 0xe0..=0xef => 3, 0xf0..=0xf7 => 4, 0xf8 => 5, _ => 0 };
        let old = self.internal(r)?;
        let (mut before, mut after, mut changed) = (&old[..], replacement, 0);
        // NOPOLL: the overwrite's span, walked once beside the overwrite's own copy of it, only in a buffer
        // with parsers, inside an edit whose hooks ran and which a quit must not cut (a3 REPORT C8, row 1 parsed).
        while !before.is_empty() && !after.is_empty() {
            let (removed, inserted) = (width(before), width(after));
            if removed == 0 || inserted == 0 || removed > before.len() || inserted > after.len() { break; }
            if before[..removed] != after[..inserted] { changed += removed + inserted; }
            (before, after) = (&before[removed..], &after[inserted..]);
        }
        Ok(if before.is_empty() && after.is_empty() { changed } else { old.len() + replacement.len() })
    }
    /// R of the text as a multibyte Lisp string with its properties, raw bytes kept.
    pub(crate) fn lisp_string(&self, r: Range<ByteOffset>) -> Result<crate::data::LispString> {
        use crate::data::{LispString, StringProperties};
        self.validate_range(&r)?;
        let bytes = self.store.text().bytes(r.start.0..r.end.0);
        let mut s = if self.is_ascii() {
            LispString::from_ascii(crate::data::StrBytes::from_slice(&bytes), true)
        } else {
            LispString::from_bytes(crate::data::StrBytes::from_slice(&bytes), true)
        };
        if !self.store.props_is_empty() {
            s.properties = StringProperties::from_runs(self.store.props().slice(r.start.0..r.end.0), self.has_uninterned_key);
        }
        Ok(s)
    }
    /// R of the text as valid UTF-8 (substituting placeholders for any
    /// non-Unicode characters, preserving GNU byte offsets).
    ///
    /// # Errors
    /// The range must be ordered and both ends must be character boundaries in the text.
    pub fn slice(&self, r: Range<ByteOffset>) -> Result<Cow<'_, str>> {
        self.shown_slice(r).map(|(text, _)| text)
    }
    /// R of the text as valid UTF-8 with same-width placeholders, plus the
    /// sorted offsets (from R's start) of every non-Unicode character.
    pub(crate) fn shown_slice(&self, r: Range<ByteOffset>) -> Result<(Cow<'_, str>, Vec<usize>)> {
        self.validate_range(&r)?;
        if let Some(s) = self.store.text().contiguous(r.start.0..r.end.0).map_err(|_| "index out of range")? {
            return Ok((s, Vec::new()));
        }
        let bytes = self.store.text().bytes(r.start.0..r.end.0);
        let (text, raw) = internal_to_placeholders(&bytes);
        Ok((Cow::Owned(text), raw))
    }
    /// R of the text with each non-Unicode character replaced by the stand-in
    /// of its width from `STAND_INS`.
    pub(crate) fn slice_standing_in(&self, r: Range<ByteOffset>, stand_ins: &[&str; 3]) -> Result<Cow<'_, str>> {
        self.validate_range(&r)?;
        if let Some(s) = self.store.text().contiguous(r.start.0..r.end.0).map_err(|_| "index out of range")? {
            return Ok(s);
        }
        let bytes = self.store.text().bytes(r.start.0..r.end.0);
        Ok(Cow::Owned(internal_with_stand_ins(&bytes, stand_ins)))
    }
    /// Reuse a matching `column_prefix` for `prefix.start..r_end` by exact hit,
    /// forward extension, or nearby UTF-8 backwards subtraction.
    fn reuse_column_prefix(
        &self,
        prefix: ColumnPrefix,
        r_end: usize,
        rule: &crate::width_rule::WidthRule,
        stop: Option<&crate::quit::NativeStop>,
    ) -> Result<PrefixReuse> {
        if prefix.end <= r_end {
            if stop.is_some_and(crate::quit::NativeStop::due) {
                return Ok(PrefixReuse::Stopped);
            }
            if prefix.end == r_end {
                return Ok(PrefixReuse::Done(prefix.column));
            }
            if r_end - prefix.end > COLUMN_PREFIX_MIN_BYTES && self.store.text().printable_ascii(prefix.end..r_end) {
                let total = prefix.column + (r_end - prefix.end);
                self.column_prefix.set(Some(ColumnPrefix { end: r_end, column: total, ..prefix }));
                return Ok(PrefixReuse::Done(total));
            }
            return Ok(PrefixReuse::Continue(prefix.end, prefix.column));
        }
        if prefix.end - r_end <= COLUMN_PREFIX_MIN_BYTES {
            if stop.is_some_and(crate::quit::NativeStop::due) {
                return Ok(PrefixReuse::Stopped);
            }
            if let Some(delta) = utf8_suffix_columns(self.store.text(), r_end..prefix.end, rule)?
                && let Some(total) = prefix.column.checked_sub(delta)
            {
                self.column_prefix.set(Some(ColumnPrefix { end: r_end, column: total, ..prefix }));
                return Ok(PrefixReuse::Done(total));
            }
        }
        Ok(PrefixReuse::Continue(prefix.start, 0))
    }
    /// Fold GNU display columns across byte range R using RULE, polling STOP
    /// between chunks (None when STOP fires).
    pub(crate) fn column_range(
        &self,
        r: Range<usize>,
        rule: &crate::width_rule::WidthRule,
        stop: Option<&crate::quit::NativeStop>,
    ) -> Result<Option<usize>> {
        let long = r.len() > COLUMN_PREFIX_MIN_BYTES;
        if long && self.store.text().printable_ascii(r.clone()) {
            return Ok((!stop.is_some_and(crate::quit::NativeStop::due)).then_some(r.len()));
        }
        let identity = if long { rule.exact_identity() } else { None };
        let (mut end, mut column) = (r.start, 0);
        if let Some(id) = identity
            && let Some(prefix) = self.column_prefix.get()
            && prefix.rule == id && prefix.start == r.start
        {
            match self.reuse_column_prefix(prefix, r.end, rule, stop)? {
                PrefixReuse::Stopped => return Ok(None),
                PrefixReuse::Done(total) => return Ok(Some(total)),
                PrefixReuse::Continue(next_end, next_col) => (end, column) = (next_end, next_col),
            }
        }
        let chunks = self.store.text().non_printable_chunks(end..r.end).map_err(|_| "index out of range")?;
        for (slice, at) in chunks {
            column += at - end;
            let (next_col, width) = advance_slice(column, slice, rule);
            note_column_scanned_bytes(width);
            column = next_col;
            end = at + width;
            if end < r.end && stop.is_some_and(crate::quit::NativeStop::due) {
                return Ok(None);
            }
        }
        let total = column + (r.end - end);
        if let Some(rule) = identity {
            self.column_prefix.set(Some(ColumnPrefix { start: r.start, end: r.end, column: total, rule }));
        }
        Ok(Some(total))
    }
    pub(super) fn unheld(&self, at: ByteOffset, unheld: &romacs_store::internal::Unheld) -> String {
        unheld_message(unheld, self.char_of_byte(at).map_or(0, |c| c.0) + 1)
    }
    /// Whether any non-Unicode character is in the text.
    #[inline]
    pub fn has_raw(&self) -> bool {
        self.store.text().has_raw()
    }
    /// Whether any non-Unicode character lies in byte range R.
    pub(crate) fn has_non_utf8_in(&self, r: Range<usize>) -> bool {
        if !self.store.text().has_raw() || r.is_empty() {
            return false;
        }
        self.store
            .text()
            .chunks(r)
            .is_ok_and(|mut it| it.any(|(s, _)| !matches!(s, Slice::Utf8(_))))
    }
    /// Whether the character starting at byte B is non-Unicode (raw byte,
    /// lone surrogate, or code above U+10FFFF).
    #[inline]
    pub fn is_raw_at(&self, b: usize) -> bool {
        self.store.text().has_raw()
            && self.store.text().code_at(b).is_some_and(|code| char::from_u32(code).is_none())
    }
    #[inline]
    pub fn len_chars(&self) -> usize {
        self.store.text().len_chars()
    }
    #[inline]
    pub fn len_bytes(&self) -> usize {
        self.store.text().len_bytes()
    }
    #[inline]
    pub fn is_ascii(&self) -> bool {
        self.store.text().is_ascii()
    }
    /// The byte offset of character C, including the end of the text.
    ///
    /// # Errors
    /// Returns an error when C exceeds the character count.
    #[inline]
    pub fn byte_of_char(&self, c: CharOffset) -> Result<ByteOffset> {
        let chars_len = self.len_chars();
        if c.0 > chars_len {
            return Err("index out of range".into());
        }
        if self.is_ascii() || c.0 == 0 {
            return Ok(ByteOffset(c.0));
        }
        if c.0 == chars_len {
            return Ok(ByteOffset(self.len_bytes()));
        }
        Ok(ByteOffset(self.cursor.borrow_mut().byte_of_char(self.store.text(), c.0)))
    }
    /// The byte N characters from byte FROM when `|N|` is small; None falls
    /// back to `char_of_byte`/`byte_of_char`.
    #[inline]
    pub fn step_chars(&self, from: ByteOffset, n: i64) -> Option<ByteOffset> {
        if n.unsigned_abs() > 16 || self.is_ascii() {
            return None;
        }
        self.cursor
            .borrow_mut()
            .step_chars(self.store.text(), from.0, n)
            .map(ByteOffset)
    }
    /// Faster mutable variant for `point_reads::move_multibyte` (caller already checked `!is_ascii()`).
    #[inline]
    pub(crate) fn step_chars_mut(&mut self, from: ByteOffset, n: i64) -> Option<ByteOffset> {
        if n.unsigned_abs() > 16 {
            return None;
        }
        self.cursor
            .get_mut()
            .step_chars(self.store.text(), from.0, n)
            .map(ByteOffset)
    }
    /// The character offset of byte B, including the end of the text.
    ///
    /// # Errors
    /// B must be a character boundary within the text.
    pub fn char_of_byte(&self, b: ByteOffset) -> Result<CharOffset> {
        #[cfg(test)]
        super::CHAR_CONVERSIONS.with(|c| c.set(c.get() + 1));
        let bytes_len = self.len_bytes();
        if b.0 > bytes_len {
            return Err("index out of range".into());
        }
        if self.is_ascii() || b.0 == 0 {
            return Ok(CharOffset(b.0));
        }
        if b.0 == bytes_len {
            return Ok(CharOffset(self.len_chars()));
        }
        self.cursor
            .borrow_mut()
            .char_of_byte(self.store.text(), b.0)
            .map(CharOffset)
            .ok_or_else(|| "index out of range".into())
    }
    pub(crate) fn boundary(&self, b: ByteOffset) -> Result<()> {
        if self.cursor.borrow_mut().is_boundary(self.store.text(), b.0) {
            Ok(())
        } else {
            Err("index out of range".into())
        }
    }
    /// GNU internal byte AT of the text, None at or past its end.
    #[inline]
    pub(crate) fn byte_at(&self, at: usize) -> Option<u8> {
        if at >= self.len_bytes() {
            return None;
        }
        if let Some(&b) = self.chunk_from(at).first() {
            return Some(b);
        }
        self.store.text().bytes(at..at + 1).first().copied()
    }
    /// The character starting at B, or None at the end of the text.
    ///
    /// # Errors
    /// B must be a character boundary within the text.
    #[inline]
    pub fn character_at(&self, b: ByteOffset) -> Result<Option<i64>> {
        if b.0 > self.len_bytes() {
            return Err("index out of range".into());
        }
        if b.0 == self.len_bytes() {
            return Ok(None);
        }
        let (code, _) = self
            .cursor
            .borrow_mut()
            .char_at_byte(self.store.text(), b.0)
            .ok_or_else(|| "index out of range".to_owned())?;
        Ok(Some(i64::from(code)))
    }
    /// The character code at 0-based character offset C.
    #[inline]
    pub(crate) fn character_of_char(&self, c: CharOffset) -> Result<Option<u32>> {
        let chars_len = self.len_chars();
        if c.0 > chars_len {
            return Err("index out of range".into());
        }
        if c.0 == chars_len {
            return Ok(None);
        }
        let code = self
            .cursor
            .borrow_mut()
            .char_at_char(self.store.text(), c.0)
            .ok_or_else(|| "index out of range".to_owned())?;
        Ok(Some(code))
    }
    pub(super) fn validate_range(&self, r: &Range<ByteOffset>) -> Result<()> {
        if r.start > r.end {
            return Err("index out of range".into());
        }
        self.boundary(r.start)?;
        self.boundary(r.end)
    }
    /// LF-based 0-based line index of byte B; CR is ordinary text.
    ///
    /// # Errors
    /// B must be a character boundary within the text.
    pub fn line_of_byte(&self, b: ByteOffset) -> Result<usize> {
        self.boundary(b)?;
        Ok(self.store.text().line_of_byte(b.0))
    }
    /// Byte offset where 0-based line LINE starts.
    ///
    /// # Errors
    /// Returns an error for a line past the last line.
    pub fn byte_of_line(&self, line: usize) -> Result<ByteOffset> {
        if line >= self.store.text().len_lines() {
            return Err("index out of range".into());
        }
        Ok(ByteOffset(self.store.text().byte_of_line(line)))
    }
    pub(crate) fn storage_bytes(&self, _capacity: bool) -> usize {
        self.store.props().count() * 64 + self.len_bytes()
    }

    /// Raw stored annotations, including explicit nil; no visual defaults.
    #[cfg(test)]
    pub(crate) fn property(&self, at: ByteOffset, key: &str) -> Result<Option<Value>> {
        self.boundary(at)?;
        let sk = store_key(Key::test(key));
        Ok(self.store.props_ref_at(at.0).and_then(|(s, _)| s.get(sk)).map(|p| match &p.value {
            StoreVal::Nil => Value::NIL,
            StoreVal::Int(n) => Value::fixnum(*n).unwrap(),
            _ => unreachable!("Text::property test helper only stores immediates"),
        }))
    }
    #[cfg(test)]
    pub(crate) fn put_property(
        &mut self,
        range: Range<ByteOffset>,
        key: &str,
        value: Value,
    ) -> Result<()> {
        self.validate_range(&range)?;
        let sv = if value == Value::NIL {
            StoreVal::Nil
        } else {
            StoreVal::Int(value.integer_value().expect("Text::put_property test helper only stores immediates"))
        };
        self.prop_put(range.start.0..range.end.0, &[(store_key(Key::test(key)), sv, Typed::None)], false);
        Ok(())
    }
    /// The next property boundary after AT, up to LIMIT.
    ///
    /// # Errors
    /// AT and LIMIT must be ordered character boundaries within the text.
    pub fn next_property_change(&self, at: ByteOffset, limit: ByteOffset) -> Result<ByteOffset> {
        self.validate_range(&(at..limit))?;
        Ok(ByteOffset(self.store.props().next_change(at.0, limit.0)))
    }
    #[cfg(test)]
    pub(crate) fn find_character(
        &self,
        ch: u32,
        from: ByteOffset,
        to: ByteOffset,
    ) -> Option<ByteOffset> {
        let mut cursor = self.store.text().cursor();
        let mut at = from.0;
        while at < to.0 {
            let (code, width) = cursor.char_at(at)?;
            if code == ch {
                return Some(ByteOffset(at));
            }
            at += width;
        }
        None
    }
}
