//! Live overlay ranges, index membership, precedence and property lookup.
use super::OVERLAY_ORIGIN;
use crate::{
    Result, Value, Vm, annotations,
    annotations::Overlay,
    coordinates::{ByteOffset, CharOffset},
    data::Object,
    overlay_order::SortItem,
};
use romacs_store::Bias;

impl Vm {
    /// The highest-priority overlay among OVERLAYS with a non-nil PROPERTY:
    /// (VALUE, OVERLAY), or (nil, nil) when none has it.
    pub(super) fn ordered_overlay_hit(&self, overlays: Vec<Value>, property: Value) -> Result<(Value, Value)> {
        let mut having = vec![];
        for overlay in overlays {
            let value = self.overlay_get(overlay, property)?;
            if value != Value::NIL { having.push((self.overlay_sort_item(overlay)?, value)); }
        }
        Ok(crate::overlay_order::highest_overlay(having, |h| h.0).map_or((Value::NIL, Value::NIL), |(item, value)| (value, item.overlay)))
    }

    /// buffer.c `make_sortvec_item` for a live OVERLAY: its range and its
    /// `priority` as `overlay-get` reads it.
    pub(crate) fn overlay_sort_item(&self, overlay: Value) -> Result<SortItem> {
        let (start, end) = self.overlay_range(overlay)?.ok_or("live overlay required")?;
        self.overlay_item_in(overlay, start, end)
    }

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

    /// buffer.c `sort_overlays`: OVERLAYS in increasing precedence, without
    /// those whose `window` is a window other than SORTED when SORTED is a
    /// window.
    pub(super) fn sort_overlays_for(&self, mut overlays: Vec<Value>, sorted: Value) -> Result<Vec<Value>> {
        if matches!(self.object_if(sorted), Some(Object::Window(_))) {
            overlays.retain(|&overlay| self.overlay_applies_to(overlay, sorted));
        }
        self.sort_overlays(overlays)
    }

    /// buffer.c `sort_overlays` without a window: OVERLAYS in increasing
    /// precedence.
    pub(crate) fn sort_overlays(&self, overlays: Vec<Value>) -> Result<Vec<Value>> {
        let items = overlays.into_iter().map(|o| self.overlay_sort_item(o)).collect::<Result<Vec<_>>>()?;
        Ok(crate::overlay_order::sort_overlays(items, |&i| i).into_iter().map(|i| i.overlay).collect())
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
        self.visit_overlay_bytes(buffer, position..position, true, visitor)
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
        self.visit_overlay_bytes(buffer, range, false, visitor)
    }

    pub(super) fn visit_overlay_bytes(
        &self,
        buffer: Value,
        range: std::ops::Range<ByteOffset>,
        point: bool,
        mut visitor: impl FnMut(Value, std::ops::Range<ByteOffset>),
    ) -> Result<()> {
        let b = self.annotated(buffer)?;
        if range.start > range.end {
            return Err("invalid range".into());
        }
        b.char_of_byte(range.start)?;
        b.char_of_byte(range.end)?;
        b.store().overlays().visit_in(
            b.overlay_owner,
            range.start.0,
            range.end.0,
            point,
            range.end.0 == b.len_bytes(),
            &mut |id, start, end| {
                if let Some(&value) = b.overlay_values.get(&id) {
                    visitor(value, ByteOffset(start)..ByteOffset(end));
                }
            },
        );
        Ok(())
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
        Ok(ByteOffset(
            b.store().overlays().next_change(b.overlay_owner, position.0, b.len_bytes()),
        ))
    }

    /// `next_overlay_change_byte` in OBJECT's own bytes.
    pub(super) fn next_overlay_change_own(&self, object: Value, at: ByteOffset) -> Result<ByteOffset> {
        let Some(Object::ByteBuffer(_)) = self.object_if(object) else { return self.next_overlay_change_byte(object, at) };
        let Some(text) = self.overlay_store(object) else { return Ok(ByteOffset(usize::MAX)) };
        let next = self.next_overlay_change_byte(object, text.byte_of_char(CharOffset(at.0))?)?;
        Ok(ByteOffset(text.char_of_byte(next)?.0))
    }

    /// Read one overlay property by symbol name without Lisp evaluation or interning.
    /// An absent property returns nil; the returned Value follows normal GC rooting rules.
    pub(crate) fn overlay_property_named(&self, overlay: Value, key: &str) -> Result<Value> {
        let o = self.overlay(overlay)?;
        let Some(&slot) = self.names.get(key) else {
            return Ok(Value::NIL);
        };
        let key = Value::reference(slot + 1, 7);
        Ok(o.properties
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(Value::NIL, |(_, v)| *v))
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
            let (front, rear) = {
                let o = self.overlay(v)?;
                (o.front == Bias::Right, o.rear == Bias::Right)
            };
            let id = self.anchor_ids.allocate(OVERLAY_ORIGIN);
            let target = self.overlay_store_mut(buffer)?;
            let store_at = |t: &annotations::AnnotatedBuffer, at: usize| -> Result<usize> {
                if unibyte { Ok(t.byte_of_char(CharOffset(at))?.0) } else { Ok(at) }
            };
            let (start, end) = (store_at(target, start)?, store_at(target, end)?);
            let owner = target.overlay_owner;
            crate::text::apply_store_overlay(
                target.store_mut(),
                id,
                romacs_store::OverlayEdit::Make {
                    range: start..end,
                    front_advance: front,
                    rear_advance: rear,
                    owner,
                },
            )?;
            target.overlay_values.insert(id, v);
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
        let (front, rear) = {
            let o = self.overlay(v)?;
            (o.front == Bias::Right, o.rear == Bias::Right)
        };
        self.delete_overlay_object(v)?;
        let id = self.anchor_ids.allocate(OVERLAY_ORIGIN);
        let target = self.overlay_store_mut(buffer)?;
        let owner = target.overlay_owner;
        crate::text::apply_store_overlay(
            target.store_mut(),
            id,
            romacs_store::OverlayEdit::Make {
                range: start..end,
                front_advance: front,
                rear_advance: rear,
                owner,
            },
        )?;
        target.overlay_values.insert(id, v);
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
        let properties = &self.overlay(overlay)?.properties;
        if properties.is_empty() { return Ok(Value::NIL); }
        let category = self.names.get("category").map(|&slot| Value::reference(slot + 1, 7));
        let mut fallback = Value::NIL;
        for &(key, value) in properties {
            if key == prop { return Ok(value); }
            if Some(key) == category && (value == Value::NIL || value == Value::TRUE || value.index(7).is_ok()) {
                fallback = self.symbol_property(value, prop)?;
            }
        }
        if fallback != Value::NIL { return Ok(fallback); }
        for entry in self.list_values(self.annotation_variable("char-property-alias-alist"))? {
            let Ok((key, aliases)) = self.cons_pair(entry) else { continue };
            if key != prop { continue; }
            for alias in self.list_values(aliases)? {
                if let Some(&(_, value)) = properties.iter().find(|(k, _)| *k == alias)
                    && value != Value::NIL { return Ok(value); }
            }
            break;
        }
        Ok(Value::NIL)
    }

    pub(crate) fn overlay_property(&self, v: Value, key: Value) -> Result<Value> {
        Ok(self
            .overlay(v)?
            .properties
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(Value::NIL, |(_, v)| *v))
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
