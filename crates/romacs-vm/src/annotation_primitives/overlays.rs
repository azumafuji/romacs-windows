//! Live overlay ranges, index membership, precedence and property lookup.
use super::{OVERLAY_ORIGIN, overlay_mask::overlay_prop_mask};
use crate::{
    Result, Value, Vm, annotations,
    annotations::{AnnotatedBuffer, Overlay},
    coordinates::{ByteOffset, CharOffset},
    data::Object,
    overlay_order::SortItem,
};
use romacs_store::{Bias, Dir};
use std::ops::Range;

pub(super) enum Query {
    At(usize),
    In(Range<usize>),
    IncludingEnd(Range<usize>),
}

impl AnnotatedBuffer {
    /// Resolve the tree's ids in this buffer's overlay table. Callers
    /// that already have checked byte offsets need no character conversion.
    pub(super) fn visit_owned(
        &self, query: Query, visit: impl FnMut(Value, Range<usize>) -> Result<()>,
    ) -> Result<()> {
        self.visit_owned_masked(query, u64::MAX, visit)
    }

    pub(super) fn visit_owned_masked(
        &self, query: Query, mask: u64, mut visit: impl FnMut(Value, Range<usize>) -> Result<()>,
    ) -> Result<()> {
        let (beg, end, point, include_end) = match query {
            Query::At(at) => (at, at, true, false),
            Query::In(r) => (r.start, r.end, false, r.end == self.len_bytes()),
            Query::IncludingEnd(r) => (r.start, r.end, false, true),
        };
        let mut result = Ok(());
        self.store().overlays().visit_in_masked(
            self.overlay_owner, beg, end, point, include_end, mask,
            &mut |id, start, end| {
                if result.is_ok() && let Some(&v) = self.overlay_values.get(&id) {
                    result = visit(v, start..end);
                }
            },
        );
        result
    }

    pub(super) fn matching_overlays(&self, query: Query) -> Result<Vec<Value>> {
        self.matching_overlays_masked(query, u64::MAX)
    }

    pub(super) fn matching_overlays_masked(&self, query: Query, mask: u64) -> Result<Vec<Value>> {
        let mut found = Vec::new();
        self.visit_owned_masked(query, mask, |v, _| { found.push(v); Ok(()) })?;
        Ok(found)
    }

    fn visit_overlay_bytes_masked(
        &self, range: Range<ByteOffset>, point: bool, mask: u64, mut visitor: impl FnMut(Value, Range<ByteOffset>),
    ) -> Result<()> {
        if range.start > range.end { return Err("invalid range".into()); }
        self.char_of_byte(range.start)?;
        self.char_of_byte(range.end)?;
        let query = if point { Query::At(range.start.0) } else { Query::In(range.start.0..range.end.0) };
        self.visit_owned_masked(query, mask, |value, span| {
            visitor(value, ByteOffset(span.start)..ByteOffset(span.end));
            Ok(())
        })
    }

    fn add_overlay(
        &mut self, id: romacs_store::AnchorId, overlay: Value, range: Range<usize>, bias: (Bias, Bias), mask: u64,
    ) -> Result<()> {
        let owner = self.overlay_owner;
        self.store_mut().make_overlay_masked(id, range, bias.0 == Bias::Right, bias.1 == Bias::Right, owner, mask)
            .map_err(|_| "position out of range".to_owned())?;
        self.overlay_values.insert(id, overlay);
        Ok(())
    }
}

impl Overlay {
    pub(super) fn own(&self, key: Value) -> Value {
        self.properties.iter().find(|(k, _)| *k == key).map_or(Value::NIL, |&(_, value)| value)
    }

    pub(super) fn put(&mut self, key: Value, value: Value) {
        if let Some((_, v)) = self.properties.iter_mut().find(|(k, _)| *k == key) {
            *v = value;
        } else {
            self.properties.push((key, value));
        }
    }

    pub(super) fn covers_insertion(&self, span: &Range<usize>, at: usize) -> bool {
        span.start <= at && at <= span.end
            && !(span.start == at && self.front == Bias::Right)
            && !(span.end == at && self.rear != Bias::Right)
    }
}

impl Vm {
    /// Use the bounds already supplied by an overlay-tree visit.
    pub(crate) fn overlay_item_in(&self, overlay: Value, start: usize, end: usize) -> Result<SortItem> {
        let priority = match self.names.get("priority") {
            Some(&slot) => self.overlay_get(overlay, Value::reference(slot + 1, 7))?,
            None => Value::NIL,
        };
        let (priority, secondary) = self.sort_priority(priority);
        Ok(SortItem { overlay, start, end, priority, secondary, inserted: self.overlay(overlay)?.inserted })
    }

    /// An overlay's `priority` PRIORITY as it sorts: (PRIMARY . SECONDARY),
    /// or a number with no secondary.
    pub(crate) fn sort_priority(&self, priority: Value) -> (i64, i64) {
        let fixnum = |v: Value| v.integer_value().unwrap_or(0);
        match self.cons_pair(priority) {
            Ok((primary, secondary)) => (fixnum(primary), fixnum(secondary)),
            Err(_) => (fixnum(priority), 0),
        }
    }

    /// Visit covering overlays without allocating a result list or Lisp conses.
    /// Positions and emitted ranges are zero-based UTF-8 byte boundaries.
    /// Identities must be rooted/re-written across collection like other Values.
    pub(crate) fn visit_overlays_at(
        &self,
        buffer: Value,
        position: ByteOffset,
        visitor: impl FnMut(Value, std::ops::Range<ByteOffset>),
    ) -> Result<()> {
        self.annotated(buffer)?.visit_overlay_bytes_masked(position..position, true, u64::MAX, visitor)
    }

    /// Visit intersecting overlays, including empty overlays in the half-open range.
    /// Empty overlays at buffer end are included when the query ends there.
    /// An empty query excludes non-empty overlays starting at that boundary.
    /// Traversal order is unspecified; the visitor cannot mutate or collect this VM.
    pub(crate) fn visit_overlays_in(
        &self,
        buffer: Value,
        range: std::ops::Range<ByteOffset>,
        visitor: impl FnMut(Value, std::ops::Range<ByteOffset>),
    ) -> Result<()> {
        self.visit_overlays_in_masked(buffer, range, u64::MAX, visitor)
    }

    /// Masked [`visit_overlays_in`]: skips overlay subtrees whose conservative
    /// `subtree_prop_mask & mask == 0` (`u64::MAX` = unmasked).
    pub(crate) fn visit_overlays_in_masked(
        &self,
        buffer: Value,
        range: std::ops::Range<ByteOffset>,
        mask: u64,
        visitor: impl FnMut(Value, std::ops::Range<ByteOffset>),
    ) -> Result<()> {
        self.annotated(buffer)?.visit_overlay_bytes_masked(range, false, mask, visitor)
    }

    /// Next overlay endpoint strictly after a checked UTF-8 byte boundary, or buffer end.
    /// This uses start- and end-ordered indexes, not an overlapping-identity scan.
    pub(crate) fn next_overlay_change_byte(
        &self,
        buffer: Value,
        position: ByteOffset,
    ) -> Result<ByteOffset> {
        if self.overlay_store(buffer).is_none() && matches!(self.object_if(buffer), Some(Object::ByteBuffer(_))) {
            return Ok(ByteOffset(usize::MAX));
        }
        let b = self.annotated(buffer)?;
        b.char_of_byte(position)?;
        Ok(b.overlay_boundary(Dir::Forward, position, ByteOffset(b.len_bytes())))
    }

    /// Read one overlay property by symbol name without Lisp evaluation or interning.
    /// An absent property returns nil; the returned Value follows normal GC rooting rules.
    pub(crate) fn overlay_property_named(&self, overlay: Value, key: &str) -> Result<Value> {
        let o = self.overlay(overlay)?;
        let Some(&slot) = self.names.get(key) else {
            return Ok(Value::NIL);
        };
        let key = Value::reference(slot + 1, 7);
        Ok(o.own(key))
    }

    pub(super) fn annotated(&self, buffer: Value) -> Result<&annotations::AnnotatedBuffer> {
        self.shown_text(buffer).map_err(|_| "text buffer required".into())
    }

    /// What holds BUFFER's overlays: a text buffer, or a unibyte buffer's
    /// mirror once it has one (before that it has no overlays).
    pub(crate) fn overlay_store(&self, buffer: Value) -> Option<&annotations::AnnotatedBuffer> {
        match self.object_if(buffer)? {
            Object::Buffer(b) => Some(b),
            Object::ByteBuffer(b) => b.shown(),
            _ => None,
        }
    }

    pub(crate) fn overlay_store_mut(&mut self, buffer: Value) -> Result<&mut annotations::AnnotatedBuffer> {
        let i = buffer.index(0)?.checked_sub(1).ok_or("buffer required")?;
        match self.objects.get_entry_mut(i) {
            Some(Object::Buffer(b)) => Ok(b),
            Some(Object::ByteBuffer(b)) => b.shown_mut().ok_or_else(|| "unibyte buffer not mirrored".into()),
            _ => Err("text buffer required".into()),
        }
    }

    /// `buffer_position` in the coordinates of BUFFER's overlay store.
    pub(super) fn overlay_position(&self, buffer: Value, v: Value, clip: bool) -> Result<usize> {
        if clip && let Some(Object::Bignum(n)) = self.object_if(v) {
            return if n.sign() == num_bigint::Sign::Minus {
                Ok(0)
            } else {
                Ok(self.annotated(buffer)?.len_bytes())
            };
        }
        let at = self.buffer_position(buffer, v, clip)?;
        let Object::ByteBuffer(b) = self.object(buffer)? else { return Ok(at) };
        let text = b.shown().ok_or("unibyte buffer not mirrored")?;
        Ok(text.byte_of_char(CharOffset(at))?.0)
    }

    /// Every overlay of BUFFER with its ends in BUFFER's own text: bytes,
    /// which for a unibyte buffer are its characters.
    pub(crate) fn overlay_ends(&self, buffer: Value) -> Result<Vec<(Value, usize, usize)>> {
        let Some(t) = self.overlay_store(buffer) else { return Ok(vec![]) };
        let unibyte = matches!(self.object(buffer)?, Object::ByteBuffer(_));
        let own = |at: usize| if unibyte { t.char_of_byte(ByteOffset(at)).map(|c| c.0) } else { Ok(at) };
        let mut out = Vec::with_capacity(t.overlay_values.len());
        for (&id, &v) in &t.overlay_values {
            let r = t.store().overlays().range(id).ok_or("overlay without a buffer")?;
            out.push((v, own(r.start)?, own(r.end)?));
        }
        Ok(out)
    }

    /// OVERLAYS, as `overlay_ends` gave them, into BUFFER's store: the text
    /// that held them was replaced.
    pub(crate) fn adopt_overlays(&mut self, buffer: Value, overlays: Vec<(Value, usize, usize)>) -> Result<()> {
        if overlays.is_empty() { return Ok(()); }
        self.mirror_shown(buffer)?;
        let unibyte = matches!(self.object(buffer)?, Object::ByteBuffer(_));
        for (v, start, end) in overlays {
            let o = self.overlay(v)?;
            let bias = (o.front, o.rear);
            let mask = overlay_prop_mask(&o.properties);
            let id = self.anchor_ids.allocate(OVERLAY_ORIGIN);
            let target = self.overlay_store_mut(buffer)?;
            let byte = |at| target.byte_of_char(CharOffset(at)).map(|b| b.0);
            let range = if unibyte { byte(start)?..byte(end)? } else { start..end };
            target.add_overlay(id, v, range, bias, mask)?;
            let Object::Overlay(o) = self.object_mut(v)? else { unreachable!() };
            o.id = Some(id);
            self.overlay_changed(v)?;
        }
        Ok(())
    }

    pub(crate) fn overlay(&self, v: Value) -> Result<&Overlay> {
        match self.object(v)? {
            Object::Overlay(o) => Ok(o),
            _ => Err("overlay required".into()),
        }
    }

    pub(super) fn current_annotation_buffer(&mut self) -> Result<Value> {
        self.buffer_index()?;
        let v = self.buffer_cell();
        self.mirror_shown(v)?;
        self.annotated(v)?;
        Ok(v)
    }

    /// buffer.c `Foverlays_in` asks its overlay tree with BEG and END as
    /// given, so positions outside BUFFER find what the walk from BEG finds:
    /// nothing from past Z or up to before BEG, everything to Z from past Z,
    /// and from before BEG what BEG finds but an empty overlay there when END
    /// is at it. The positions to ask within the buffer, or None for nothing.
    pub(super) fn overlays_in_bounds(&self, buffer: Value, beg: Value, end: Value) -> Result<Option<(Value, Value)>> {
        let (s, e) = (self.scalar_position(beg)?, self.scalar_position(end)?);
        let z = CharOffset(self.annotated(buffer)?.len_chars()).position();
        if s > e || (s >= 1 && e <= z) { return Ok(Some((beg, end))); }
        if s > z || e < 1 || (e == 1 && z > 1) { return Ok(None); }
        Ok(Some((Value::integer(s.max(1))?, Value::integer(e.min(z))?)))
    }

    /// OVERLAY changed what the windows on its buffer may show (GNU's
    /// `modify_overlay`, buffer.c): that buffer's overlay revision takes a
    /// value no buffer's has had. An overlay in no buffer shows nothing.
    /// One with no property counts as GNU's does not: it still ranks the
    /// others where it overlaps them, and the ranking is not transitive
    /// (`overlay_order::compare_overlays`), so making, moving or deleting
    /// it can change which face shows.
    pub(crate) fn overlay_changed(&mut self, overlay: Value) -> Result<()> {
        let o = self.overlay(overlay)?;
        if o.buffer != Value::NIL { self.overlay_buffer_changed(o.buffer); }
        Ok(())
    }

    pub(crate) fn overlay_buffer_changed(&mut self, buffer: Value) {
        self.display_state.overlays += 1;
        let revision = self.display_state.overlays;
        // A buffer with no store yet (unibyte, never shown) shows nothing.
        if let Ok(store) = self.overlay_store_mut(buffer) { store.overlay_revision = revision; }
    }

    pub(crate) fn overlay_range(&self, v: Value) -> Result<Option<(usize, usize)>> {
        let o = self.overlay(v)?;
        let Some(id) = o.id else {
            return Ok(None);
        };
        let r = self
            .annotated(o.buffer)?
            .store()
            .overlays()
            .range(id)
            .ok_or("invalid overlay anchor")?;
        Ok(Some((r.start, r.end)))
    }

    pub(crate) fn delete_overlay_object(&mut self, v: Value) -> Result<()> {
        self.overlay_changed(v)?;
        let o = self.overlay(v)?;
        let (buffer, id) = (o.buffer, o.id);
        if buffer != Value::NIL {
            let b = self.overlay_store_mut(buffer)?;
            if let Some(id) = id {
                b.overlay_values.remove(&id);
                let _ = crate::text::apply_store_overlay(
                    b.store_mut(),
                    id,
                    romacs_store::OverlayEdit::Delete,
                );
            }
        }
        self.detach_overlay_handle(v)
    }

    fn detach_overlay_handle(&mut self, v: Value) -> Result<()> {
        let Object::Overlay(o) = self.object_mut(v)? else {
            unreachable!()
        };
        o.buffer = Value::NIL;
        o.id = None;
        Ok(())
    }

    pub(crate) fn clear_overlay_index(&mut self, buffer: Value) -> Result<()> {
        if self.overlay_store(buffer).is_none_or(|b| b.overlay_values.is_empty()) {
            return Ok(());
        }
        let target = self.overlay_store_mut(buffer)?;
        let owner = target.overlay_owner;
        let values = std::mem::take(&mut target.overlay_values);
        let _ = crate::text::apply_store_overlay(
            target.store_mut(),
            romacs_store::AnchorId { origin: OVERLAY_ORIGIN, serial: 0 },
            romacs_store::OverlayEdit::ClearOwner(owner),
        );
        self.overlay_buffer_changed(buffer);
        // The detached overlay objects keep their Lisp properties.
        for v in values.into_values() {
            self.detach_overlay_handle(v)?;
        }
        Ok(())
    }

    pub(super) fn remove_covers_index(&self, buffer: Value, start: usize, end: usize, key: Value, value: Value) -> Result<bool> {
        let target = self.annotated(buffer)?;
        if start != 0 || end != target.len_bytes() {
            return Ok(false);
        }
        for &overlay in target.overlay_values.values() {
            if self.overlay_get(overlay, key)? != value {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn move_overlay_object(
        &mut self,
        v: Value,
        a: Value,
        b: Value,
        buffer: Value,
    ) -> Result<Value> {
        let source = self.overlay(v)?;
        let same_buffer = source.buffer == buffer;
        let decorated = !source.properties.is_empty();
        self.require_live_buffer(buffer)?;
        for bound in [a, b] {
            if matches!(self.object_if(bound), Some(Object::Marker(m)) if m.buffer != buffer) {
                return Err("Marker points into wrong buffer".into());
            }
        }
        self.mirror_shown(buffer)?;
        let mut start = self.overlay_position(buffer, a, true)?;
        let mut end = self.overlay_position(buffer, b, true)?;
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        let old = if same_buffer { self.overlay_range(v)? } else { None };
        if old == Some((start, end)) {
            if decorated { self.overlay_changed(v)?; }
        } else {
            if same_buffer {
                self.relocate_overlay(v, buffer, start, end)?;
            } else {
                self.attach_overlay(v, buffer, start, end)?;
            }
            // GNU reinserts a node when its start moves.
            if old.is_none_or(|(old_start, _)| old_start != start) {
                self.note_overlay_insertion(buffer, v)?;
            }
            self.overlay_changed(v)?;
        }
        if decorated && start == end {
            let evaporate = self.intern("evaporate");
            if self.overlay_get(v, evaporate)? != Value::NIL {
                self.delete_overlay_object(v)?;
            }
        }
        Ok(v)
    }

    fn relocate_overlay(&mut self, v: Value, buffer: Value, start: usize, end: usize) -> Result<()> {
        let id = self.overlay(v)?.id.ok_or("invalid overlay anchor")?;
        let target = self.overlay_store_mut(buffer)?;
        crate::text::apply_store_overlay(
            target.store_mut(),
            id,
            romacs_store::OverlayEdit::Move { range: start..end },
        )?;
        Ok(())
    }

    pub(crate) fn attach_overlay(&mut self, v: Value, buffer: Value, start: usize, end: usize) -> Result<()> {
        let o = self.overlay(v)?;
        let bias = (o.front, o.rear);
        let mask = overlay_prop_mask(&o.properties);
        self.delete_overlay_object(v)?;
        let id = self.anchor_ids.allocate(OVERLAY_ORIGIN);
        self.overlay_store_mut(buffer)?.add_overlay(id, v, start..end, bias, mask)?;
        let Object::Overlay(o) = self.object_mut(v)? else {
            unreachable!()
        };
        o.buffer = buffer;
        o.id = Some(id);
        self.note_referrer(buffer, v.index(0)? - 1);
        Ok(())
    }

    /// Count OVERLAY as BUFFER's latest insertion into its overlay tree.
    pub(crate) fn note_overlay_insertion(&mut self, buffer: Value, overlay: Value) -> Result<()> {
        let target = self.overlay_store_mut(buffer)?;
        target.overlay_insertions += 1;
        let count = target.overlay_insertions;
        let Object::Overlay(o) = self.object_mut(overlay)? else { return Err("overlay required".into()) };
        o.inserted = count;
        Ok(())
    }

    /// Check overlays left zero-sized by a deletion on BUFFER's text (including
    /// indirect buffers sharing it) and delete those whose effective `evaporate`
    /// property (direct or via `category`) is non-nil, matching GNU buffer.c
    /// `adjust_overlays_for_delete_in_buffer`.
    pub(crate) fn evaporate_overlays(
        &mut self,
        buffer: Value,
        ids: &[romacs_store::overlays::OverlayId],
    ) -> Result<()> {
        if ids.is_empty() { return Ok(()); }
        let one = [buffer.object_index()?];
        let shared = self.text_family(one[0]);
        let family: &[usize] = if shared.is_empty() { &one } else { &shared };
        let mut candidates = Vec::with_capacity(ids.len());
        for &member in family {
            let member_val = Value::reference(member + 1, 0);
            let Some(b) = self.overlay_store(member_val) else { continue };
            for &id in ids {
                if let Some(&v) = b.overlay_values.get(&id) {
                    candidates.push(v);
                }
            }
        }
        if candidates.is_empty() { return Ok(()); }
        let evaporate = self.intern("evaporate");
        for v in candidates {
            if self.overlay_get(v, evaporate)? != Value::NIL {
                self.delete_overlay_object(v)?;
            }
        }
        Ok(())
    }

    /// buffer.c `Foverlay_get`: intervals.c `lookup_char_property` on OVERLAY's
    /// plist with TEXTPROP false. PROP's own entry, else the last `category`
    /// symbol's PROP, else the first non-nil `char-property-alias-alist`
    /// alternative; never `default-text-properties`.
    pub(crate) fn overlay_get(&self, overlay: Value, prop: Value) -> Result<Value> {
        let o = self.overlay(overlay)?;
        if o.properties.is_empty() { return Ok(Value::NIL); }
        let category = crate::properties::Key::CATEGORY.symbol();
        let mut fallback = Value::NIL;
        for &(key, value) in &o.properties {
            if key == prop { return Ok(value); }
            if key == category && (value == Value::NIL || value == Value::TRUE || value.index(7).is_ok()) {
                fallback = self.symbol_property(value, prop)?;
            }
        }
        if fallback != Value::NIL { return Ok(fallback); }
        let aliases = self.alias_tail_for_prop(prop)?;
        Ok(self.visit_alias_list(aliases, |alias| {
            let value = o.own(alias);
            (value != Value::NIL).then_some(value)
        })?.unwrap_or(Value::NIL))
    }

    pub(crate) fn overlay_property(&self, v: Value, key: Value) -> Result<Value> {
        Ok(self.overlay(v)?.own(key))
    }

    /// The display ignores an overlay whose `window` property names
    /// another window (xdisp.c `load_overlay_strings`).
    pub(crate) fn overlay_applies_to(&self, overlay: Value, window: Value) -> bool {
        let named = self.names.get("window")
            .map_or(Ok(Value::NIL), |&slot| self.overlay_get(overlay, Value::reference(slot + 1, 7)))
            .unwrap_or(Value::NIL);
        !matches!(self.object_if(named), Some(Object::Window(_))) || named == window
    }

    /// An overlay's start and end as character positions, if it is live.
    pub(crate) fn overlay_positions(&self, overlay: Value) -> Result<Option<(i64, i64)>> {
        let Some((start, end)) = self.overlay_range(overlay)? else { return Ok(None) };
        let text = self.annotated(self.overlay(overlay)?.buffer)?;
        let position = |byte| text.char_of_byte(ByteOffset(byte)).map(CharOffset::position);
        Ok(Some((position(start)?, position(end)?)))
    }
}
