//! Changes to the shared text body, its properties and its derived state.
//! The store operations also serve unibyte buffers.
use super::{StoreBuf, TextBody};
use crate::Result;
use crate::coordinates::ByteOffset;
use crate::store_val::{StoreVal, store_key};
use romacs_store::{Insert, Op, Piece, Place, PropSet, Runs, Typed};
use std::ops::Range;
use std::sync::Arc;

impl TextBody {
    /// The underlying store text.
    #[inline]
    pub(crate) fn store_text(&self) -> &romacs_store::Text {
        self.store.text()
    }
    /// The underlying store buffer.
    #[inline]
    pub(crate) fn store(&self) -> &StoreBuf {
        &self.store
    }
    /// Mutable access to the underlying store buffer.
    #[inline]
    pub(crate) fn store_mut(&mut self) -> &mut StoreBuf {
        &mut self.store
    }
    /// Whether this buffer ever had a text property interval.
    #[inline]
    pub(crate) fn has_intervals(&self) -> bool {
        self.had_intervals || !self.store.props_is_empty()
    }
    /// Whether any `syntax-table` property changed since `sync_syntax_properties`.
    #[inline]
    pub(crate) fn has_syntax_changes(&self) -> bool {
        self.syntax_changes.is_some()
    }
    #[cfg(test)]
    pub(crate) fn take_syntax_changes(&mut self) -> crate::properties::SyntaxChanges {
        self.syntax_changes.take().map(|c| *c).unwrap_or_default()
    }
    /// Current `syntax-table` generation and shared absent-span cache.
    #[inline]
    pub(crate) fn syntax_unset_cache(&self) -> (&std::cell::Cell<(u64, usize, usize)>, u64) {
        (&self.syntax_unset_cache, self.syntax_prop_gen)
    }
    #[inline]
    fn bump_syntax_gen(&mut self) {
        self.syntax_prop_gen = self.syntax_prop_gen.wrapping_add(1).max(1);
    }
    /// Note byte sub-runs of RANGE whose `syntax-table` value satisfies CHANGED.
    fn note_syntax_runs(&mut self, range: Range<usize>, changed: impl Fn(Option<&StoreVal>) -> bool) {
        self.bump_syntax_gen();
        let syn_k = store_key(crate::properties::Key::SYNTAX_TABLE);
        if !self.store.has_prop_key(syn_k) {
            if changed(None) && !range.is_empty() {
                crate::properties::SyntaxChanges::note(&mut self.syntax_changes, range);
            }
            return;
        }
        for (r, set) in self.store.prop_runs(range) {
            if changed(set.get(syn_k).map(|p| &p.value)) {
                crate::properties::SyntaxChanges::note(&mut self.syntax_changes, r);
            }
        }
    }
    /// Put PAIRS over RANGE, tracking `had_intervals`, `has_uninterned_key`, and `syntax_changes`.
    pub(crate) fn prop_put(
        &mut self,
        range: Range<usize>,
        pairs: &[(romacs_store::Key, StoreVal, Typed)],
        uninterned: bool,
    ) -> bool {
        if range.is_empty() || pairs.is_empty() {
            return false;
        }
        self.had_intervals = true;
        self.has_uninterned_key |= uninterned;
        let syn_k = store_key(crate::properties::Key::SYNTAX_TABLE);
        if let Some((_, val, _)) = pairs.iter().rev().find(|(k, _, _)| *k == syn_k) {
            self.note_syntax_runs(range.clone(), |had| had != Some(val));
        }
        self.store.put_props(range, pairs)
    }
    /// Remove store KEYS over RANGE.
    pub(crate) fn prop_remove(&mut self, range: Range<usize>, keys: &[romacs_store::Key]) -> bool {
        if range.is_empty() || keys.is_empty() {
            return false;
        }
        if keys.contains(&store_key(crate::properties::Key::SYNTAX_TABLE)) {
            self.note_syntax_runs(range.clone(), |had| had.is_some());
        }
        self.store.remove_props(range, keys)
    }
    /// Replace RANGE with a uniform property SET.
    pub(crate) fn prop_set(&mut self, range: Range<usize>, set: PropSet<StoreVal>, uninterned: bool) -> bool {
        if range.is_empty() {
            return false;
        }
        self.had_intervals = true;
        self.has_uninterned_key |= uninterned;
        let syn_k = store_key(crate::properties::Key::SYNTAX_TABLE);
        let new_syn = set.get(syn_k).map(|p| &p.value);
        if new_syn.is_some() || self.store.has_prop_key(syn_k) {
            self.note_syntax_runs(range.clone(), |had| had != new_syn);
        }
        self.store.set_prop_set(range, set)
    }
    /// Splice pre-built property RUNS onto RANGE.
    pub(crate) fn prop_splice(&mut self, range: Range<usize>, runs: Runs<PropSet<StoreVal>>, uninterned: bool) {
        if range.is_empty() {
            return;
        }
        let syn_k = store_key(crate::properties::Key::SYNTAX_TABLE);
        let has_new = (runs.summary_mask() & romacs_store::props::key_bit(syn_k)) != 0;
        let has_old = self.store.has_prop_key(syn_k);
        if has_new || has_old {
            self.bump_syntax_gen();
            crate::properties::SyntaxChanges::note(&mut self.syntax_changes, range.clone());
        }
        self.had_intervals |= runs.summary_mask() != 0;
        self.has_uninterned_key |= uninterned;
        self.store.splice_props(range, runs);
    }
    /// Clear all properties on the buffer.
    pub(crate) fn prop_reset(&mut self) {
        let syn_k = store_key(crate::properties::Key::SYNTAX_TABLE);
        if self.store.has_prop_key(syn_k) {
            self.bump_syntax_gen();
            self.syntax_changes = Some(Box::new(crate::properties::SyntaxChanges {
                all: true,
                ..crate::properties::SyntaxChanges::default()
            }));
        }
        self.store.reset_props();
    }
    /// Merge inherited sticky pairs under any own properties already on RANGE, each own one first (none inherited: reversed).
    pub(crate) fn prop_inherit(&mut self, range: Range<usize>, inherited: &[(crate::properties::Key, StoreVal)], uninterned: bool) {
        if range.is_empty() || (inherited.is_empty() && self.store.props_is_empty()) { return; }
        self.prop_merge(range, inherited, uninterned, false);
    }
    /// Apply category default pairs on RANGE without overriding own keys already present.
    pub(crate) fn prop_merge_defaults(&mut self, range: Range<usize>, defaults: &[(crate::properties::Key, StoreVal)], uninterned: bool) -> bool {
        if range.is_empty() || defaults.is_empty() { return false; }
        self.prop_merge(range, defaults, uninterned, true)
    }
    fn prop_merge(&mut self, range: Range<usize>, pairs: &[(crate::properties::Key, StoreVal)], uninterned: bool, own_wins: bool) -> bool {
        self.had_intervals = true;
        self.has_uninterned_key |= uninterned;
        if pairs.iter().any(|(k, _)| *k == crate::properties::Key::SYNTAX_TABLE) {
            self.bump_syntax_gen();
            crate::properties::SyntaxChanges::note(&mut self.syntax_changes, range.clone());
        }
        crate::store_val::merge_sticky_props(&mut self.store, range, pairs, own_wins)
    }
    /// Borrow the reusable store cursor (for tight sequential scans like skip-chars).
    #[inline]
    pub(crate) fn cursor_mut(&self) -> std::cell::RefMut<'_, romacs_store::ReadCursor> {
        self.cursor.borrow_mut()
    }

    /// The old cursor and syntax spans no longer describe the stored bytes.
    pub(super) fn invalidate_positions(&mut self) {
        self.cursor.get_mut().reset();
        self.bump_syntax_gen();
    }

    /// Translate the original byte range before writing. Publish the change
    /// to the character indexes only after the store has accepted the edit.
    fn edit_range<T>(
        &mut self,
        bytes: Range<usize>,
        piece: Piece,
        write: impl FnOnce(&mut StoreBuf, Range<usize>, Piece) -> Result<T>,
    ) -> Result<(usize, T)> {
        self.sync_syntax_properties();
        let start = self.store.text().char_of_byte(bytes.start);
        let end = self.store.text().char_of_byte(bytes.end);
        let inserted = piece.len_chars();
        let (byte_start, byte_end, ins_bytes) = (bytes.start, bytes.end, piece.len());
        let result = write(&mut self.store, bytes, piece)?;
        self.invalidate_positions();
        self.edit_derived(start..end, inserted, byte_start..byte_end, ins_bytes);
        Ok((end - start + inserted, result))
    }

    /// The revision of this text (typing.rs `EditEntry`).
    pub(crate) fn edits_revision(&self) -> u64 {
        self.edits.revision()
    }
    pub(super) fn edit_derived(
        &mut self,
        chars: Range<usize>,
        ins_chars: usize,
        bytes: Range<usize>,
        ins_bytes: usize,
    ) {
        // An append leaves every column up to the insertion point intact.
        if self.column_prefix.get().is_some_and(|prefix| bytes.start < prefix.end) {
            self.column_prefix.set(None);
        }
        self.syntax.get_mut().edit(chars.start, chars.end, ins_chars);
        self.markdown.get_mut().edit(chars.start, chars.end, ins_chars);
        self.spell.get_mut().edit(chars.start, chars.end, ins_chars);
        self.org.get_mut().edit(bytes.start, bytes.end, ins_bytes);
    }
    pub(super) fn append_body(&mut self, s: &str, chars: usize, before_markers: bool) -> Result<()> {
        self.sync_syntax_properties();
        let end = self.len_bytes();
        let end_chars = self.len_chars();
        let piece = Piece::plain(s);
        apply_store_replace(&mut self.store, end..end, piece, before_markers)?;
        self.invalidate_positions();
        self.edit_derived(end_chars..end_chars, chars, end..end, s.len());
        Ok(())
    }
    pub(super) fn replace_body(
        &mut self,
        r: &Range<ByteOffset>,
        piece: Piece,
        before_markers: bool,
    ) -> Result<(usize, Vec<romacs_store::overlays::OverlayId>)> {
        self.edit_range(r.start.0..r.end.0, piece, |store, bytes, text| {
            apply_store_replace(store, bytes, text, before_markers)
        })
    }
    pub(super) fn rewrite_body(&mut self, r: Range<ByteOffset>, piece: Piece) -> Result<()> {
        self.edit_range(r.start.0..r.end.0, piece, |store, bytes, text| {
            apply_store_rewrite(store, bytes, text, true)
        })?;
        Ok(())
    }
    /// Give the parse-state summaries the `syntax-table` property changes
    /// made since they last read them, while the byte ranges still mean
    /// what they did.
    pub(crate) fn sync_syntax_properties(&mut self) {
        let Some(changes) = self.syntax_changes.take() else { return };
        if changes.all {
            self.syntax.get_mut().forget();
        }
        self.syntax.get_mut().stats.log_overflows += u64::from(changes.hull);
        let len = self.len_bytes();
        let chars_len = self.len_chars();
        for range in changes.ranges {
            let char_of = |byte: usize| self.char_of_byte(ByteOffset(byte.min(len))).map_or(chars_len, |c| c.0);
            let (start, end) = (char_of(range.start), char_of(range.end));
            self.syntax.get_mut().touch(start, end);
        }
    }
    /// Overwrite the characters of R with characters of the same total byte
    /// length, keeping text properties, point and markers.
    pub(crate) fn overwrite(&mut self, r: Range<ByteOffset>, replacement: &[u8]) -> Result<()> {
        self.validate_range(&r)?;
        let piece = Piece::internal(replacement).map_err(|unheld| self.unheld(r.start, &unheld))?;
        if piece.len() != r.end.0 - r.start.0 {
            return Err("overwrite length differs".into());
        }
        self.edit_range(r.start.0..r.end.0, piece, apply_store_overwrite)?;
        Ok(())
    }
}

fn empty_props() -> romacs_store::ops::PropRuns<StoreVal> {
    static EMPTY: std::sync::OnceLock<romacs_store::ops::PropRuns<StoreVal>> = std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::from([])))
}

/// Apply a delete+insert edit to any store buffer (shared by multibyte and unibyte buffers).
pub(crate) fn apply_store_replace(
    store: &mut StoreBuf,
    r: Range<usize>,
    piece: Piece,
    before_markers: bool,
) -> Result<Vec<romacs_store::overlays::OverlayId>> {
    let len = store.text().len_bytes();
    let after = len
        .checked_sub(r.len())
        .and_then(|n| n.checked_add(piece.len()))
        .ok_or("buffer too large")?;
    if after > romacs_store::buffer::MAX_LEN {
        return Err("buffer too large".into());
    }
    let mut place = Place::whole(len);
    let mut emptied = Vec::new();
    if !r.is_empty() {
        let delta = store
            .apply(Op::Delete { range: r.clone(), keep: false }, &mut place)
            .map_err(|_| "index out of range")?;
        emptied = delta.emptied;
    }
    if !piece.is_empty() {
        store
            .apply(
                Op::Insert(Insert {
                    at: r.start,
                    piece,
                    props: empty_props(),
                    before_markers,
                    moves_point: false,
                }),
                &mut place,
            )
            .map_err(|e| match e {
                romacs_store::Error::TooLong(_) => "buffer too large".to_owned(),
                _ => "index out of range".to_owned(),
            })?;
    }
    Ok(emptied)
}

/// Coordinate-only rewrite (GNU `replace_range_2` for casing / byte-width
/// changes): insert PIECE at `r.end` before all markers, then delete `r` so
/// markers at `r.start` stay and markers at `r.end` follow PIECE. With
/// `STRETCH_PROPS`, stretches `r.start`'s properties over PIECE. Never reports
/// overlay evaporation candidates.
pub(crate) fn apply_store_rewrite(
    store: &mut StoreBuf,
    r: Range<usize>,
    piece: Piece,
    stretch_props: bool,
) -> Result<()> {
    let len = store.text().len_bytes();
    let piece_len = piece.len();
    let after = len
        .checked_sub(r.len())
        .and_then(|n| n.checked_add(piece_len))
        .ok_or("buffer too large")?;
    if after > romacs_store::buffer::MAX_LEN {
        return Err("buffer too large".into());
    }
    let kept = if stretch_props && !r.is_empty() && piece_len > 0 {
        store.props_at(r.start)
    } else {
        PropSet::default()
    };
    let mut place = Place::whole(len);
    if piece_len > 0 {
        store
            .apply(
                Op::Insert(Insert {
                    at: r.end,
                    piece,
                    props: empty_props(),
                    before_markers: true,
                    moves_point: false,
                }),
                &mut place,
            )
            .map_err(|e| match e {
                romacs_store::Error::TooLong(_) => "buffer too large".to_owned(),
                _ => "index out of range".to_owned(),
            })?;
    }
    let start = r.start;
    if !r.is_empty() {
        let _ = store
            .apply(Op::Delete { range: r, keep: false }, &mut place)
            .map_err(|_| "index out of range")?;
    }
    if !kept.is_empty() {
        store.set_prop_set(start..start + piece_len, kept);
    }
    Ok(())
}

/// Overwrite R in place with a same-byte-length PIECE without moving markers or overlays.
pub(crate) fn apply_store_overwrite(store: &mut StoreBuf, r: Range<usize>, piece: Piece) -> Result<()> {
    let mut place = Place::whole(store.text().len_bytes());
    store
        .apply(Op::Overwrite { range: r, piece }, &mut place)
        .map_err(|_| "index out of range".to_owned())?;
    Ok(())
}

/// Place or detach a marker in STORE directly (unlogged, like `park`/`unpark`).
pub(crate) fn apply_store_marker(
    store: &mut StoreBuf,
    id: romacs_store::AnchorId,
    at: Option<(usize, romacs_store::Bias)>,
) -> Result<()> {
    store
        .set_marker(id, at)
        .map_err(|_| "position out of range".to_owned())
}

/// Apply an overlay edit to STORE; returns any overlay IDs evaporated by it.
pub(crate) fn apply_store_overlay(
    store: &mut StoreBuf,
    id: romacs_store::overlays::OverlayId,
    edit: romacs_store::OverlayEdit,
) -> Result<Vec<romacs_store::overlays::OverlayId>> {
    let mut place = Place::whole(store.text().len_bytes());
    let delta = store
        .apply(Op::Overlay { id, edit }, &mut place)
        .map_err(|_| "position out of range".to_owned())?;
    Ok(delta.evaporated)
}
