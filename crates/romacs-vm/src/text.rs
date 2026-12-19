//! Buffer text and properties backed by `romacs_store::Buffer<StoreVal>`.
//! A buffer owns its view. Indirect buffers share the body and its edits.
mod edit;
mod encoding;
mod newlines;
mod read;
pub(crate) mod spans;

use crate::coordinates::ByteOffset;
use crate::indirect::Shared;
use crate::store_val::StoreVal;
use crate::treesit::byte_position;
use crate::{Result, Value};
use romacs_store::{Buffer as StoreBuffer, Piece, PropSet, Runs, Slice};
use std::ops::Range;

pub(crate) use edit::{
    apply_store_marker, apply_store_overlay, apply_store_overwrite, apply_store_replace, apply_store_rewrite,
};
use encoding::collect_unibyte_bytes;
pub(crate) use encoding::{
    COLUMN_STAND_INS, LETTER_STAND_INS, append_multibyte_octets, check_held, internal_as_multibyte,
    octets_as_multibyte, octets_to_multibyte, unheld_message,
};
pub(crate) use newlines::{Found, Newlines, newline_count};

/// The store buffer type backing both multibyte and unibyte VM buffers.
pub(crate) type StoreBuf = StoreBuffer<StoreVal>;

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    /// Bytes this thread's texts copied whole or moved: search views built
    /// and their gap moves (the scaling probes).
    static COPIED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// Count N bytes copied (test builds and the `test-hooks` feature only).
pub(crate) fn count_copied(n: usize) {
    #[cfg(any(test, feature = "test-hooks"))]
    COPIED.with(|c| c.set(c.get() + n));
    #[cfg(not(any(test, feature = "test-hooks")))]
    let _ = n;
}
/// The bytes this thread's texts have copied so far. Only under the
/// `test-hooks` feature, which only test targets enable.
#[cfg(any(test, feature = "test-hooks"))]
pub fn copied_bytes() -> usize {
    COPIED.with(std::cell::Cell::get)
}
#[cfg(test)]
thread_local! {
    /// Byte positions this thread's texts converted to characters.
    static CHAR_CONVERSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Non-printable chunk bytes scanned by `TextBody::column_range` on this thread.
    static COLUMN_SCANNED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// The byte positions this thread's texts have converted so far.
#[cfg(test)]
pub(crate) fn char_conversions() -> usize {
    CHAR_CONVERSIONS.with(std::cell::Cell::get)
}
/// The non-printable chunk bytes `TextBody::column_range` has scanned so far.
#[cfg(test)]
fn column_scanned_bytes() -> usize {
    COLUMN_SCANNED_BYTES.with(std::cell::Cell::get)
}

/// One cached column count for a long byte prefix `start..end` under an exact
/// [`WidthIdentity`](crate::width_rule::WidthIdentity).
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
struct ColumnPrefix {
    start: usize,
    end: usize,
    column: usize,
    rule: crate::width_rule::WidthIdentity,
}

/// What redisplay owes a text (`Vm::defer_parse`): the bytes inserted
/// and deleted, or an overwrite's that differ, since a frame last
/// fontified a window of it, and that count when a frame last showed it
/// before its parse or fontification.
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Unshown {
    // CELL(Plain)
    edited: std::cell::Cell<usize>,
    // CELL(Plain)
    kept: std::cell::Cell<usize>,
}
impl Unshown {
    fn charge(&self, bytes: usize) {
        self.edited.set(self.edited.get().saturating_add(bytes));
    }
    /// The bytes edited since a frame last fontified a window of the text.
    pub(crate) fn edited(&self) -> usize {
        self.edited.get()
    }
    /// Whether the edits since a frame last fontified the text are LIMIT
    /// bytes at most, some of them since a frame last kept it.
    pub(crate) fn small(&self, limit: i64) -> bool {
        let edited = self.edited.get();
        usize::try_from(limit).is_ok_and(|limit| (1..=limit).contains(&edited)) && edited != self.kept.get()
    }
    /// A frame showed the text before its parse or fontification.
    pub(crate) fn kept(&self) {
        self.kept.set(self.edited.get());
    }
    /// A frame fontifies a window of the text: the next edit counts from here.
    pub(crate) fn fontified(&self) {
        self.edited.set(0);
        self.kept.set(0);
    }
}

/// The text of a buffer and its indirect buffers (GNU's `struct
/// buffer_text`): the characters, their properties and the caches that
/// read them. Each buffer's view of it is a [`Text`].
#[derive(Clone, romacs_snapshot::Snapshot)]
pub struct TextBody {
    store: StoreBuf,
    /// The open edit entry: the revision and the unchanged bounds of the
    /// writes since a command step last took it (typing.rs).
    edits: crate::typing::EditEntry,
    /// Reusable store cursor caching one bounded chunk (`<= 32 KiB`) and a
    /// char/byte/raw position for O(1) sequential scans and bounded random misses.
    #[snapshot(fresh)]
    // CELL(Plain)
    cursor: std::cell::RefCell<romacs_store::ReadCursor>,
    /// GNU keeps a buffer's interval tree once it ever held a property.
    pub(crate) had_intervals: bool,
    /// Whether an uninterned/private-obarray symbol has been stored as a property key.
    pub(crate) has_uninterned_key: bool,
    /// Where `syntax-table` changed since `syntax` last synced.
    syntax_changes: Option<Box<crate::properties::SyntaxChanges>>,
    /// Generation bumped on every text edit or `syntax-table` property change.
    syntax_prop_gen: u64,
    /// Cached `syntax-table`-absent byte span `(gen, start, end)` across syntax scans.
    #[snapshot(fresh)]
    // CELL(Plain)
    syntax_unset_cache: std::cell::Cell<(u64, usize, usize)>,
    /// Cached column count of one previous long prefix `(start..end)` under an
    /// exact [`WidthRule`](crate::width_rule::WidthRule) identity.
    #[snapshot(fresh)]
    // CELL(Plain)
    column_prefix: std::cell::Cell<Option<ColumnPrefix>>,
    /// The tree-sitter parsers of this text (GNU's base buffer
    /// `ts_parser_list`), whose trees every change edits.
    pub(crate) treesit: crate::treesit::Registry,
    /// What redisplay owes this text (`Vm::defer_parse`).
    pub(crate) unshown: Unshown,
    /// The parse-state summaries of this text, which every change edits.
    // CELL(Plain): Parse-state summaries: positions and syntax codes, no Value.
    pub(crate) syntax: std::cell::RefCell<crate::syntax_index::SyntaxIndex>,
    /// The Markdown block index of this text, empty until Markdown is asked
    /// of it (`crate::markdown::Index`), which every change edits.
    // CELL(Plain)
    pub(crate) markdown: std::cell::RefCell<crate::markdown::Index>,
    /// The Org-mode structural index of this text, empty until Org asks for
    /// it (`crate::org::Index`), which every change edits in byte offsets.
    // CELL(Plain)
    pub(crate) org: std::cell::RefCell<crate::org::Index>,
    /// The spell checking of this text (`crate::spell`), off until a
    /// language is set, which every change edits. A copy keeps the
    /// languages and checks anew (`SpellText::copied`).
    // CELL(Plain)
    pub(crate) spell: std::cell::RefCell<crate::spell::SpellText>,
}

impl TextBody {
    fn from_store(store: StoreBuf) -> Self {
        let had_intervals = !store.props_is_empty();
        Self {
            store,
            edits: crate::typing::EditEntry::default(),
            cursor: std::cell::RefCell::new(romacs_store::ReadCursor::default()),
            had_intervals,
            has_uninterned_key: false,
            syntax_changes: None,
            syntax_prop_gen: 1,
            syntax_unset_cache: std::cell::Cell::new((0, 0, 0)),
            column_prefix: std::cell::Cell::new(None),
            treesit: crate::treesit::Registry::default(),
            unshown: Unshown::default(),
            syntax: std::cell::RefCell::default(),
            markdown: std::cell::RefCell::new(crate::markdown::Index::default()),
            org: std::cell::RefCell::new(crate::org::Index::default()),
            spell: std::cell::RefCell::default(),
        }
    }
    fn empty() -> Self {
        Self::from_store(StoreBuf::new(&Piece::default(), true))
    }
    pub(crate) fn visit_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        self.treesit.visit_values(visit);
    }
}

/// The byte where the character before END starts, for BYTES that lie at
/// BASE, begin on a character and hold the byte before END.
#[inline]
pub(crate) fn char_start_in(bytes: &[u8], base: usize, end: usize) -> usize {
    let mut i = end - 1 - base;
    while i > 0 && bytes[i] & 0xc0 == 0x80 {
        i -= 1;
    }
    base + i
}

/// Borrow the contiguous GNU-internal bytes from AT to the end of its chunk;
/// for a multibyte raw chunk, returns the leading ASCII prefix (empty on a raw byte).
pub(crate) fn store_chunk_from(text: &romacs_store::Text, at: usize) -> &[u8] {
    if at >= text.len_bytes() { return &[]; }
    let mut cur = text.cursor();
    if let Some((b, start)) = cur.internal_bytes_at(at) { return b.get(at - start..).unwrap_or(&[]); }
    let Some((Slice::Raw(b), _)) = cur.chunks_in(at..text.len_bytes()).next() else { return &[]; };
    &b[..b.iter().take_while(|&&c| c < 0x80).count()]
}

/// Borrow the contiguous GNU-internal bytes of the chunk holding the byte
/// before END, up to END, and its GNU start byte.
pub(crate) fn store_chunk_before(text: &romacs_store::Text, end: usize) -> (&[u8], usize) {
    if end == 0 || end > text.len_bytes() { return (&[], end); }
    let mut cur = text.cursor();
    if let Some((b, start)) = cur.internal_bytes_at(end - 1) { return (&b[..end - start], start); }
    let Some((_, start)) = cur.slice_at(end - 1) else { return (&[], end); };
    let Some((Slice::Raw(b), _)) = cur.chunks_in(start..end).next() else { return (&[], end); };
    let ascii = b.iter().rev().take_while(|&&c| c < 0x80).count();
    (&b[b.len() - ascii..], end - ascii)
}

/// A text as it stood, for a thread of its own: O(1) persistent store snapshot.
#[derive(Clone)]
pub(crate) struct FrozenText(romacs_store::Text);

impl FrozenText {
    /// Underlying store text.
    pub(crate) fn store_text(&self) -> &romacs_store::Text {
        &self.0
    }
}

impl crate::treesit::Chunks for FrozenText {
    fn store_text(&self) -> &romacs_store::Text {
        &self.0
    }
}
impl crate::treesit::Chunks for TextBody {
    fn store_text(&self) -> &romacs_store::Text {
        self.store.text()
    }
}

/// One buffer's view of its text: the shared [`TextBody`], and this
/// buffer's own point, narrowing, syntax and category tables and identity.
#[derive(Clone, romacs_snapshot::Snapshot)]
pub struct Text {
    // CELL(Held): Text shared by indirect buffers (`treesit` holds Lisp Values; properties live in `StorePool`).
    // methods.
    pub(crate) body: Shared<TextBody>,
    restriction: Range<ByteOffset>,
    pub(crate) state: crate::bytes::BufferState,
    pub(crate) point: ByteOffset,
    pub(crate) syntax_table: Value,
    /// The buffer's category table; nil means the standard one (category.c).
    pub(crate) category_table: Value,
    /// GNU's `ts_linecol_begv/point/zv` caches; tracking once BEGV's is
    /// set (treesit.c).
    pub(crate) ts_linecols: [crate::treesit::Linecol; 3],
}
impl std::ops::Deref for Text {
    type Target = TextBody;
    #[inline]
    fn deref(&self) -> &TextBody {
        &self.body
    }
}
impl Text {
    /// Mutable fast path for `point_reads::move_multibyte`.
    #[inline]
    pub(crate) fn step_chars_mut(&mut self, from: ByteOffset, n: i64) -> Option<ByteOffset> {
        self.body.step_chars_mut(from, n)
    }
}
impl std::ops::DerefMut for Text {
    #[inline]
    fn deref_mut(&mut self) -> &mut TextBody {
        &mut self.body
    }
}

impl Text {
    /// Create a multibyte buffer view from GNU-internal bytes.
    ///
    /// # Errors
    /// Malformed text and five-byte characters cannot be stored.
    pub fn new(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() { return Ok(Self::empty()); }
        let piece = Piece::internal(bytes).map_err(|unheld| unheld_message(&unheld, 1))?;
        Ok(Self::from_piece(&piece))
    }
    /// A new multibyte text from a store PIECE.
    pub(crate) fn from_piece(piece: &Piece) -> Self {
        Self::of(TextBody::from_store(StoreBuffer::new(piece, true)))
    }
    /// An empty text, a new buffer's.
    pub(crate) fn empty() -> Self {
        Self::of(TextBody::empty())
    }
    fn of(body: TextBody) -> Self {
        let len = body.len_bytes();
        Self {
            body: Shared::new(body),
            restriction: ByteOffset(0)..ByteOffset(len),
            state: crate::bytes::BufferState::default(),
            point: ByteOffset(0),
            syntax_table: Value::NIL,
            category_table: Value::NIL,
            ts_linecols: [crate::treesit::EMPTY_LINECOL; 3],
        }
    }
    /// This view emptied, as a killed buffer's is: its text and all that
    /// reads it dropped, in place when no other buffer shares the body
    /// (an indirect relative keeps the shared one); STATE kept.
    pub(crate) fn clear(&mut self) {
        if self.body.is_unique() { *self.body = TextBody::empty(); } else { self.body = Shared::new(TextBody::empty()); }
        self.restriction = ByteOffset(0)..ByteOffset(0);
        self.point = ByteOffset(0);
        self.syntax_table = Value::NIL;
        self.category_table = Value::NIL;
        self.ts_linecols = [crate::treesit::EMPTY_LINECOL; 3];
    }
    /// A view of this text for a new indirect buffer: the same body and
    /// modification counts, with this view's point and narrowing and its own identity.
    pub(crate) fn share(&self) -> Self {
        let mut state = crate::bytes::BufferState::default();
        state.modification = self.state.modification.share();
        Self {
            body: self.body.share(),
            restriction: self.restriction.clone(),
            state,
            point: self.point,
            syntax_table: Value::NIL,
            category_table: Value::NIL,
            ts_linecols: [crate::treesit::EMPTY_LINECOL; 3],
        }
    }
    /// Whether byte AT is a newline.
    pub(crate) fn newline_at(&self, at: usize) -> bool {
        self.body().newline_at(at)
    }
    pub(crate) fn body(&self) -> &TextBody {
        &self.body
    }
    /// The body's open edit entry, which a command step takes (typing.rs).
    pub(crate) fn edit_entry(&mut self) -> &mut crate::typing::EditEntry {
        &mut self.body.edits
    }
    /// Whether THIS and OTHER are views of one body.
    #[cfg(test)]
    pub(crate) fn shares_body(&self, other: &Self) -> bool {
        self.body.same(&other.body)
    }
    /// The unibyte storage of this text (set-buffer-multibyte nil): each
    /// raw-byte character becomes its byte. Return the original offsets
    /// that shrank so the caller can adjust its markers and overlays.
    pub(crate) fn binary(&self) -> (crate::bytes::ByteBuffer, Vec<usize>) {
        let (bytes, raw_bytes) = collect_unibyte_bytes(self.store.text());
        let map = |at: ByteOffset| ByteOffset(at.0 - raw_bytes.partition_point(|&p| p < at.0));
        let mut out = crate::bytes::ByteBuffer::from_bytes(
            self.state.clone(),
            crate::forwarded::PerBuffer::default(),
            &bytes,
        );
        if !self.store.props_is_empty() {
            let mut runs: Vec<(usize, PropSet<StoreVal>)> = Vec::new();
            let mut cursor = 0usize;
            for (r, set) in self.store.prop_runs(0..self.len_bytes()) {
                if set.is_empty() {
                    continue;
                }
                let mut at = r.start;
                while at < r.end {
                    let width = self.char_width_at(at);
                    let dst = map(ByteOffset(at)).0;
                    if dst > cursor {
                        runs.push((dst - cursor, PropSet::default()));
                    }
                    runs.push((1, set.clone()));
                    cursor = dst + 1;
                    at += width;
                }
            }
            if cursor < bytes.len() {
                runs.push((bytes.len() - cursor, PropSet::default()));
            }
            out.store_mut().splice_props(0..bytes.len(), Runs::from_runs(runs));
        }
        out.syntax_table = self.syntax_table;
        out.category_table = self.category_table;
        out.point = map(self.point);
        out.restriction = map(self.restriction.start)..map(self.restriction.end);
        out.had_intervals = self.has_intervals();
        out.has_uninterned_key = self.has_uninterned_key;
        (out, raw_bytes)
    }
    /// The multibyte text of unibyte B (set-buffer-multibyte t): valid
    /// UTF-8 stays, other bytes become raw-byte characters, two bytes
    /// each, so positions after one move forward. Returns the text and
    /// the octet indices that grew, for the caller's anchors.
    pub(crate) fn decode_binary(b: &crate::bytes::ByteBuffer) -> Result<(Self, Vec<usize>)> {
        Self::multibyte_from_bytes(b, true)
    }

    /// Only FLAG t joins a run of octets into a single character.  For
    /// `to`, each high byte expands to a distinct raw-byte character.
    pub(crate) fn multibyte_from_bytes(b: &crate::bytes::ByteBuffer, combine: bool) -> Result<(Self, Vec<usize>)> {
        let octets = b.all_bytes();
        let (internal, grown) = if combine {
            internal_as_multibyte(&octets)
        } else {
            let grown = octets.iter().enumerate().filter_map(|(i, &b)| (b >= 128).then_some(i)).collect();
            (octets_to_multibyte(&octets), grown)
        };
        let map = |at: ByteOffset| ByteOffset(at.0 + grown.partition_point(|&g| g < at.0));
        let mut text = Self::new(&internal)?;
        let len = text.len_bytes();
        // Point and the narrowing inside a character move past it, as
        // GNU's advance_to_char_boundary does.
        let past = |at: ByteOffset| {
            ByteOffset((map(at).0..=len).find(|&i| text.store_text().is_boundary(i)).unwrap_or(len))
        };
        let (point, restriction) = (past(b.point), past(b.restriction.start)..past(b.restriction.end));
        if !b.store().props_is_empty() {
            let mut runs: Vec<(usize, PropSet<StoreVal>)> = Vec::new();
            let mut cursor = 0usize;
            for (r, set) in b.store().prop_runs(0..b.len_bytes()) {
                if set.is_empty() {
                    continue;
                }
                for p in r {
                    let dst = map(ByteOffset(p));
                    text.boundary(dst)?;
                    if dst.0 < len {
                        let width = text.char_width_at(dst.0);
                        if dst.0 > cursor {
                            runs.push((dst.0 - cursor, PropSet::default()));
                        }
                        runs.push((width, set.clone()));
                        cursor = dst.0 + width;
                    }
                }
            }
            if cursor < len {
                runs.push((len - cursor, PropSet::default()));
            }
            text.store_mut().splice_props(0..len, Runs::from_runs(runs));
        }
        text.point = point;
        text.state = b.state.clone();
        text.syntax_table = b.syntax_table;
        text.category_table = b.category_table;
        text.restriction = restriction;
        text.had_intervals = b.had_intervals || !b.store().props_is_empty();
        text.has_uninterned_key = b.has_uninterned_key;
        Ok((text, grown))
    }
    #[must_use]
    pub fn accessible(&self) -> Range<ByteOffset> {
        self.restriction.clone()
    }
    /// Restrict the accessible bytes and clip point to the new range.
    ///
    /// # Errors
    /// The range must be ordered and both ends must be character boundaries in the text.
    pub fn narrow(&mut self, r: Range<ByteOffset>) -> Result<()> {
        self.validate_range(&r)?;
        self.point = self.point.clamp(r.start, r.end);
        self.restriction = r;
        Ok(())
    }
    pub fn widen(&mut self) {
        self.restriction = ByteOffset(0)..ByteOffset(self.len_bytes());
    }
    /// Set this view's narrowing and point, where another view's edit of
    /// the shared body moved them (`Vm::family_fetch`).
    pub(crate) fn set_view(&mut self, restriction: Range<ByteOffset>, point: ByteOffset) {
        debug_assert!(restriction.start <= point && point <= restriction.end && restriction.end.0 <= self.len_bytes());
        self.restriction = restriction;
        self.point = point;
    }
    #[cfg(test)]
    pub(crate) fn append_utf8(&mut self, s: &str) -> bool {
        self.append_utf8_with_bias(s, false)
    }
    #[inline(never)]
    pub(crate) fn append_utf8_with_bias(&mut self, s: &str, before_markers: bool) -> bool {
        if s.len() > 512 || self.point.0 != self.len_bytes() {
            return false;
        }
        let chars = s.chars().count();
        if chars > 128 {
            return false;
        }
        if s.is_empty() {
            return true;
        }
        let at = self.point.0;
        let linecols = self.ts_linecols_before(at..at);
        if self.body.append_body(s, chars, before_markers).is_err() {
            return false;
        }
        self.point.0 += s.len();
        self.restriction.end.0 += s.len();
        self.state.record_text_change(chars);
        self.ts_record(at..at, s.len(), linecols, s.len());
        true
    }
    /// Replace a byte range with GNU-internal text.
    ///
    /// # Errors
    /// The range must be ordered and end on character boundaries. Invalid
    /// text, five-byte characters and edits rejected by the store fail.
    pub fn replace(&mut self, r: Range<ByteOffset>, inserted: &[u8]) -> Result<()> {
        self.replace_with_bias(r, inserted, false)
    }
    pub(crate) fn replace_with_bias(&mut self, r: Range<ByteOffset>, inserted: &[u8], before_markers: bool) -> Result<()> {
        self.replace_with_bias_emptied(r, inserted, before_markers).map(drop)
    }
    /// Replace R with INSERTED, returning overlays left zero-sized by any deletion.
    pub(crate) fn replace_with_bias_emptied(
        &mut self,
        r: Range<ByteOffset>,
        inserted: &[u8],
        before_markers: bool,
    ) -> Result<Vec<romacs_store::overlays::OverlayId>> {
        self.validate_range(&r)?;
        let piece = Piece::internal(inserted).map_err(|unheld| self.body.unheld(r.start, &unheld))?;
        self.replace_piece_checked(r, piece, before_markers)
    }
    #[cfg(test)]
    pub(crate) fn replace_piece(&mut self, r: Range<ByteOffset>, piece: Piece) -> Result<()> {
        self.replace_piece_with_bias(r, piece, false)
    }
    /// Replace character-boundary range R with a pre-built store PIECE and explicit marker bias.
    pub(crate) fn replace_piece_with_bias(&mut self, r: Range<ByteOffset>, piece: Piece, before_markers: bool) -> Result<()> {
        self.validate_range(&r)?;
        let _ = self.replace_piece_checked(r, piece, before_markers)?;
        Ok(())
    }
    fn replace_piece_checked(
        &mut self,
        r: Range<ByteOffset>,
        piece: Piece,
        before_markers: bool,
    ) -> Result<Vec<romacs_store::overlays::OverlayId>> {
        if r.is_empty() && piece.is_empty() {
            return Ok(Vec::new());
        }
        let ins_len = piece.len();
        let shift = |p: ByteOffset| {
            ByteOffset(if p < r.start {
                p.0
            } else if p <= r.end {
                r.start.0 + ins_len
            } else {
                p.0 - (r.end.0 - r.start.0) + ins_len
            })
        };
        let linecols = self.ts_linecols_before(r.start.0..r.end.0);
        let (changed, emptied) = self.body.replace_body(&r, piece, before_markers)?;
        self.ts_record(r.start.0..r.end.0, ins_len, linecols, r.end.0 - r.start.0 + ins_len);
        self.point = shift(self.point);
        let old = self.restriction.clone();
        self.restriction = (if old.start <= r.start {
            old.start
        } else {
            shift(old.start)
        })..shift(old.end);
        self.state.record_text_change(changed);
        Ok(emptied)
    }
    /// Rewrite the one character of R as REPLACEMENT, of another byte
    /// length, its properties stretched over the new text and point and
    /// the restriction kept at their characters.
    pub(crate) fn rewrite_unanchored(&mut self, r: Range<ByteOffset>, replacement: &[u8]) -> Result<()> {
        self.validate_range(&r)?;
        let piece = Piece::internal(replacement).map_err(|unheld| self.body.unheld(r.start, &unheld))?;
        let ins_len = piece.len();
        let (start, old) = (r.start.0, r.end.0);
        let shift = |p: ByteOffset| if p.0 < old { p } else { ByteOffset(p.0 - (old - start) + ins_len) };
        let linecols = self.ts_linecols_before(start..old);
        self.body.rewrite_body(r, piece)?;
        self.point = shift(self.point);
        self.restriction = shift(self.restriction.start)..shift(self.restriction.end);
        self.ts_record(start..old, ins_len, linecols, old - start + ins_len);
        Ok(())
    }
    /// `TextBody::overwrite` of R by REPLACEMENT, character for character
    /// (casing, subst-char-in-region, translate-region), recorded for
    /// tree-sitter.
    pub(crate) fn overwrite(&mut self, r: Range<ByteOffset>, replacement: &[u8]) -> Result<()> {
        let charge = if self.body.treesit.is_empty() { 0 } else { self.body.changed_characters_width(r.clone(), replacement)? };
        self.overwrite_charged(r, replacement, charge)
    }
    /// `overwrite` of R where characters move (transpose-regions): the
    /// budget is charged the whole span, old and new.
    pub(crate) fn overwrite_moving(&mut self, r: Range<ByteOffset>, replacement: &[u8]) -> Result<()> {
        let charge = 2 * (r.end.0 - r.start.0);
        self.overwrite_charged(r, replacement, charge)
    }
    fn overwrite_charged(&mut self, r: Range<ByteOffset>, replacement: &[u8], charge: usize) -> Result<()> {
        let linecols = self.ts_linecols_before(r.start.0..r.end.0);
        self.body.overwrite(r.clone(), replacement)?;
        self.ts_record(r.start.0..r.end.0, r.end.0 - r.start.0, linecols, charge);
        Ok(())
    }
    fn ts_linecols_before(&self, r: Range<usize>) -> Option<(crate::treesit::Linecol, crate::treesit::Linecol)> {
        if self.body.treesit.is_empty() || self.ts_linecols[0].bytepos == 0 {
            return None;
        }
        let start = crate::treesit::linecol_of_pos(&self.body, byte_position(ByteOffset(r.start)), self.ts_linecols[1]);
        Some((start, crate::treesit::linecol_of_pos(&self.body, byte_position(ByteOffset(r.end)), start)))
    }
    fn ts_record(&mut self, old: Range<usize>, inserted: usize, linecols: Option<(crate::treesit::Linecol, crate::treesit::Linecol)>, charge: usize) {
        let len = self.len_bytes();
        self.body.edits.record(old.start, inserted, len);
        self.body.unshown.charge(charge);
        if self.body.treesit.is_empty() {
            return;
        }
        let [start, old_end, new_end] = [old.start, old.end, old.start + inserted].map(|at| byte_position(ByteOffset(at)));
        let linecols = linecols.map(|(s, o)| (s, o, crate::treesit::linecol_of_pos(&self.body, new_end, s)));
        self.body.treesit.record(crate::treesit::Change { start, old_end, new_end, linecols }, &self.body);
        if let Some(change) = linecols {
            let (begv, zv) = crate::treesit::visible_bytes(self);
            let body = &*self.body;
            self.ts_linecols = [
                crate::treesit::linecol_by_change(body, self.ts_linecols[0], change, begv),
                change.2,
                crate::treesit::linecol_by_change(body, self.ts_linecols[2], change, zv),
            ];
        }
    }
    /// This view's own values; the body's are its owner's to visit.
    pub(crate) fn visit_view_values(&mut self, visit: &mut impl FnMut(&mut Value)) {
        visit(&mut self.syntax_table);
        visit(&mut self.category_table);
    }
}

#[cfg(test)]
#[path = "text/contract_tests.rs"]
mod contract;

#[cfg(test)]
mod tests;
