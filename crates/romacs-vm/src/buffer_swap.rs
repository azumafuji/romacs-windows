//! buffer.c `Fbuffer_swap_text`: two buffers exchange their text.
//!
//! A buffer object is its text (with point, narrowing, markers, overlays,
//! properties and modification counts) and its identity (name, liveness,
//! per-buffer variables, tables and keymap). Unibyteness is the object's
//! kind, so it travels with the text, as GNU swaps
//! `enable_multibyte_characters`: the two objects trade places in the
//! arena and their identities go back.
use super::{Result, Value, Vm, bytes};
use crate::annotations::AnnotatedBuffer;
use crate::coordinates::ByteOffset;
use crate::data::Object;
use crate::forwarded::{Forwarded, Fwd, PerBuffer};
use crate::prim::Fault;
use crate::table::Table;
use crate::terminal::binding::SavedIndirect;
use crate::text::Text;
use crate::text_access::TextRef;
use std::sync::LazyLock;

/// What stays with a buffer when its text leaves.
struct Identity {
    name: Option<String>,
    name_slot: Option<usize>,
    display_id: u64,
    live: bool,
    inhibit_buffer_hooks: bool,
    kill_hints: bytes::KillHints,
    order_node: Option<u32>,
    terminal: Option<u64>,
    per_buffer: PerBuffer,
    case_tables: [Value; 4],
    local_keymap: Value,
    syntax_table: Value,
    category_table: Value,
}

fn take_identity(object: &mut Object) -> Identity {
    macro_rules! take {
        ($b:expr) => {{
            let state = &mut $b.state;
            state.defun_start = None;
            Identity {
                name: state.name.take(),
                name_slot: state.name_slot.take(),
                display_id: state.display_id,
                live: state.live,
                inhibit_buffer_hooks: state.inhibit_buffer_hooks,
                kill_hints: state.kill_hints,
                order_node: state.order_node,
                terminal: state.terminal,
                per_buffer: std::mem::take(&mut $b.per_buffer),
                case_tables: $b.case_tables,
                local_keymap: $b.local_keymap,
                syntax_table: $b.syntax_table,
                category_table: $b.category_table,
            }
        }};
    }
    match object {
        Object::Buffer(b) => take!(b),
        Object::ByteBuffer(b) => take!(b),
        _ => unreachable!("a buffer"),
    }
}

fn put_identity(object: &mut Object, id: Identity) {
    macro_rules! put {
        ($b:expr) => {{
            $b.state.name = id.name;
            $b.state.name_slot = id.name_slot;
            $b.state.display_id = id.display_id;
            $b.state.live = id.live;
            $b.state.inhibit_buffer_hooks = id.inhibit_buffer_hooks;
            $b.state.kill_hints = id.kill_hints;
            $b.state.order_node = id.order_node;
            $b.state.terminal = id.terminal;
            $b.per_buffer = id.per_buffer;
            $b.case_tables = id.case_tables;
            $b.local_keymap = id.local_keymap;
            $b.syntax_table = id.syntax_table;
            $b.category_table = id.category_table;
        }};
    }
    match object {
        Object::Buffer(b) => put!(b),
        Object::ByteBuffer(b) => put!(b),
        _ => unreachable!("a buffer"),
    }
}

/// These forwarded places depend only on the built-in variable table.
static TEXT_SLOTS: LazyLock<[u16; 6]> = LazyLock::new(|| {
    [
        "buffer-undo-list", "mark-active", "bidi-display-reordering",
        "bidi-paragraph-direction", "bidi-paragraph-separate-re", "bidi-paragraph-start-re",
    ].map(|name| {
        let Some(Fwd::Buffer(slot)) = Forwarded::lookup(name) else {
            unreachable!("{name} is a per-buffer variable");
        };
        slot
    })
});

/// The mark and the GNU text variables stay with the text. Exchange their
/// slots while both identities are out of the arena.
fn trade_texts(objects: &mut Table<Object>, a: usize, b: usize) {
    let slots = TEXT_SLOTS.as_slice();
    objects.swap(a, b);
    let mut of_b = take_identity(objects.entry_mut(a));
    let mut of_a = take_identity(objects.entry_mut(b));
    of_a.per_buffer.swap_text_slots(&mut of_b.per_buffer, slots);
    put_identity(objects.entry_mut(a), of_a);
    put_identity(objects.entry_mut(b), of_b);
}

/// The Lisp primitive may trade read-only text, but cannot split a family.
fn check_swap(text: TextRef<'_>) -> std::result::Result<(), Fault> {
    let reason = match text {
        _ if !text.state().live => "Cannot swap a dead buffer’s text",
        TextRef::Multibyte(b) if b.base != Value::NIL => "Cannot swap indirect buffers’s text",
        TextRef::Multibyte(b) if !b.indirect.is_empty() => "One of the buffers to swap has indirect buffers",
        // VM2-IFC-HELD1: insert-file-contents holds its text buffer.
        TextRef::Unibyte(b) if b.held.is_some() => "Romacs VM cannot swap text while insert-file-contents decides its coding",
        _ => return Ok(()),
    };
    Err(Fault::Error(reason.into()))
}

#[derive(Clone, Copy)]
enum SwapWindows<'a> {
    Both,
    Terminal(&'a [Value]),
}

impl Vm {
    /// Swap the current buffer's text with OTHER's (`Fbuffer_swap_text`).
    pub(crate) fn buffer_swap_text(&mut self, other: Value) -> std::result::Result<(), Fault> {
        // Resolve nil to `*scratch*` before taking the current buffer's value.
        let a = self.buffer_index().map_err(Fault::Error)?;
        let current = self.buffer_cell();
        check_swap(self.text(other).map_err(|_| Fault::Wrong("bufferp", other))?)?;
        check_swap(self.text_at(a).map_err(Fault::Error)?)?;
        let b = other.object_index().map_err(Fault::Error)?;
        if a != b {
            let members = self.swap_members(a, b, &[]);
            trade_texts(&mut self.objects, a, b);
            self.objects.treesit_swapped((a, current), (b, other), self.conses.with_regions(&self.regions));
            self.retarget_referrers(members, [current, other], &[], &mut []);
        }
        self.finish_swap([current, other], SwapWindows::Both).map_err(Fault::Error)
    }

    /// The primary terminal buffer keeps its windows and indirect buffers.
    /// Its other text lives in a private dormant buffer.
    pub(crate) fn swap_terminal_text(
        &mut self,
        primary: Value,
        dormant: Value,
        incoming: Vec<SavedIndirect>,
    ) -> Result<Vec<SavedIndirect>> {
        let (a, b) = (primary.object_index()?, dormant.object_index()?);
        if a == b {
            return Ok(incoming);
        }
        let indirect = match self.objects.get(a) {
            Some(Object::Buffer(b)) => b.indirect.clone(),
            _ => return Err("Missing terminal buffer".into()),
        };
        let members = self.swap_members(a, b, &indirect);
        let snapshots = snapshot_indirects(&mut self.objects, &indirect)?;
        trade_texts(&mut self.objects, a, b);
        if let Object::Buffer(backing) = self.objects.entry_mut(b) {
            let family = std::mem::take(&mut backing.indirect);
            if let Object::Buffer(buffer) = self.objects.entry_mut(a) {
                buffer.indirect = family;
            }
        }
        let mut outgoing = self.anchor_outgoing_indirects(dormant, snapshots)?;
        self.retarget_referrers(members, [primary, dormant], &incoming, &mut outgoing);
        let rebound = self.rebind_indirect_buffers(a, &indirect, incoming);
        // Parsers must see the restored narrowing, even on a partial rebind.
        self.objects.treesit_swapped((a, primary), (b, dormant), self.conses.with_regions(&self.regions));
        rebound?;
        self.finish_swap([primary, dormant], SwapWindows::Terminal(&indirect))?;
        Ok(outgoing)
    }

    /// A marker may appear in both chains after a move. Collect it once,
    /// before making any new anchors for the dormant terminal screen.
    fn swap_members(&mut self, a: usize, b: usize, indirect: &[Value]) -> Vec<usize> {
        let mut members = self.buffer_referrers(a);
        members.extend(self.buffer_referrers(b));
        for &buffer in indirect {
            if let Some(index) = buffer.object_index_if() {
                members.extend(self.buffer_referrers(index));
            }
        }
        members.sort_unstable();
        members.dedup();
        members
    }

    /// Markers and overlays follow the text. A terminal's indirect buffers
    /// park theirs in the dormant buffer and reclaim them on return.
    fn retarget_referrers(
        &mut self,
        members: Vec<usize>,
        [primary, other]: [Value; 2],
        incoming: &[SavedIndirect],
        outgoing: &mut [SavedIndirect],
    ) {
        let mut restored = crate::HashMap::default();
        for saved in incoming.iter().filter(|s| self.live_buffer_value(s.buffer)) {
            for annotation in saved.markers.iter().chain(&saved.overlays) {
                if let Some(i) = annotation.object_index_if() {
                    restored.insert(i, saved.buffer);
                }
            }
        }
        for i in members {
            let (owner, is_marker) = match self.objects.entry_mut(i) {
                Object::Marker(m) => (&mut m.buffer, true),
                Object::Overlay(o) => (&mut o.buffer, false),
                _ => continue,
            };
            let destination = if *owner == primary {
                other
            } else if *owner == other {
                restored.get(&i).copied().unwrap_or(primary)
            } else if let Some(saved) = outgoing.iter_mut().find(|s| s.buffer == *owner) {
                let value = Value::reference(i + 1, 0);
                if is_marker { saved.markers.push(value); } else { saved.overlays.push(value); }
                other
            } else {
                continue;
            };
            *owner = destination;
            self.note_referrer(destination, i);
        }
    }

    /// A self-swap still ticks twice. Window markers stay with the buffer,
    /// even when the new text's tick matches the last displayed snapshot.
    fn finish_swap(&mut self, buffers: [Value; 2], windows: SwapWindows<'_>) -> Result<()> {
        for buffer in buffers {
            self.buffer_state_mut(buffer)?.record_change(true);
        }
        for i in self.referrers().windows.clone() {
            let Object::Window(w) = &self.objects[i] else { continue };
            if w.dead() { continue; }
            let (buffer, point, start) = (w.buffer, w.point, w.start);
            let restored = match windows {
                SwapWindows::Both if buffers.contains(&buffer) => false,
                SwapWindows::Terminal(_) if buffer == buffers[0] => false,
                SwapWindows::Terminal(indirect) if indirect.contains(&buffer) => true,
                _ => continue,
            };
            self.display_state.forget_window(w.id);
            let begv = self.buffer_begv(buffer)?;
            // As set-window-buffer (VM2-WB1), except an indirect view
            // resumes at its restored point and narrowing.
            let (pt, top) = if restored { (self.buffer_point_position(buffer)?, begv) } else { (begv, 1) };
            self.set_marker_object(point, Value::integer(pt)?, buffer)?;
            self.set_marker_object(start, Value::integer(top)?, buffer)?;
        }
        self.display_state.version += 1;
        Ok(())
    }

    /// BUFFER's accessible start as a character position.
    fn buffer_begv(&self, buffer: Value) -> Result<i64> {
        let text = self.text(buffer)?;
        text.position(text.accessible().start)
    }

    fn anchor_outgoing_indirects(
        &mut self,
        dormant: Value,
        snapshots: Vec<IndirectSnapshot>,
    ) -> Result<Vec<SavedIndirect>> {
        let mut out = Vec::with_capacity(snapshots.len());
        for snap in snapshots {
            let point_marker = self.allocate_byte_marker(dormant, snap.point, romacs_store::Bias::Left)?;
            let begv_marker = self.allocate_byte_marker(dormant, snap.begv, romacs_store::Bias::Left)?;
            let zv_marker = self.allocate_byte_marker(dormant, snap.zv, romacs_store::Bias::Right)?;
            out.push(SavedIndirect {
                buffer: snap.buffer,
                point_marker,
                begv_marker,
                zv_marker,
                overlay_values: snap.overlay_values,
                markers: Vec::new(),
                overlays: Vec::new(),
            });
        }
        Ok(out)
    }

    fn allocate_byte_marker(&mut self, buffer: Value, byte: usize, bias: romacs_store::Bias) -> Result<Value> {
        let anchor = self.create_buffer_marker(buffer, 0, byte, bias)?;
        let marker = self.allocate_object(Object::Marker(Box::new(crate::annotations::Marker {
            buffer,
            anchor: Some(anchor),
            bias,
            last_position: 0,
        })));
        self.note_referrer(buffer, marker.index(0)? - 1);
        Ok(marker)
    }

    /// Detach any dormant-screen annotations owned by an indirect buffer killed
    /// while its terminal base is showing the alternate screen.
    pub(crate) fn detach_killed_terminal_indirect(&mut self, buffer: Value) -> Result<()> {
        let mut found = Vec::new();
        for b in &mut self.terminal_bindings.bindings {
            let Some(screen) = &mut b.dormant else { continue };
            while let Some(pos) = screen.indirects.iter().position(|ind| ind.buffer == buffer) {
                found.push((screen.buffer, screen.indirects.remove(pos)));
            }
        }
        for (dormant, saved) in found {
            let _ = self.take_byte_marker(saved.begv_marker);
            let _ = self.take_byte_marker(saved.zv_marker);
            let _ = self.take_byte_marker(saved.point_marker);
            for m in saved.markers {
                self.detach_killed_dormant_marker(m, dormant)?;
            }
            for o in saved.overlays {
                if self.overlay(o)?.buffer == dormant {
                    self.delete_overlay_object(o)?;
                }
            }
        }
        Ok(())
    }

    fn detach_killed_dormant_marker(&mut self, marker: Value, dormant: Value) -> Result<()> {
        let (buf, anchor) = {
            let m = self.marker(marker)?;
            (m.buffer, m.anchor)
        };
        if buf != dormant {
            return Ok(());
        }
        let last_pos = self.marker_position_value(marker).ok().and_then(Value::integer_value);
        if let Some(a) = anchor
            && self.live_buffer_value(dormant)
        {
            let _ = self.text_mut(dormant)?.remove_marker(a);
        }
        if let Object::Marker(m) = self.object_mut(marker)? {
            m.buffer = Value::NIL;
            m.anchor = None;
            if let Some(pos) = last_pos {
                m.last_position = pos;
            }
        }
        Ok(())
    }

    fn take_byte_marker(&mut self, marker: Value) -> Result<Option<usize>> {
        let (buf, anchor) = {
            let m = self.marker(marker)?;
            (m.buffer, m.anchor)
        };
        let pos = match anchor {
            Some(a) if self.live_buffer_value(buf) => self.text_mut(buf)?.remove_marker(a),
            _ => None,
        };
        if let Object::Marker(m) = self.object_mut(marker)? {
            m.buffer = Value::NIL;
            m.anchor = None;
        }
        Ok(pos)
    }

    fn rebind_indirect_buffers(
        &mut self,
        base_index: usize,
        indirect: &[Value],
        mut incoming: Vec<SavedIndirect>,
    ) -> Result<()> {
        let donor = match self.objects.get(base_index) {
            Some(Object::Buffer(b)) => b.text.share(),
            _ => return Ok(()),
        };
        let total = donor.len_bytes();
        for &ind in indirect {
            let idx = ind.object_index()?;
            let view = if let Some(at) = incoming.iter().position(|s| s.buffer == ind) {
                let saved = incoming.swap_remove(at);
                let begv = self.take_byte_marker(saved.begv_marker)?.unwrap_or(0);
                let zv = self.take_byte_marker(saved.zv_marker)?.unwrap_or(total);
                let point = self.take_byte_marker(saved.point_marker)?.unwrap_or(begv);
                Some(IndirectSnapshot { buffer: ind, begv, zv, point, overlay_values: saved.overlay_values })
            } else {
                None
            };
            if let Some(Object::Buffer(b)) = self.objects.get_entry_mut(idx) {
                rebind_indirect(b, &donor, view);
            }
        }
        for stale in incoming {
            let _ = self.take_byte_marker(stale.begv_marker);
            let _ = self.take_byte_marker(stale.zv_marker);
            let _ = self.take_byte_marker(stale.point_marker);
        }
        Ok(())
    }
}

struct IndirectSnapshot {
    buffer: Value,
    point: usize,
    begv: usize,
    zv: usize,
    overlay_values: crate::HashMap<romacs_store::overlays::OverlayId, Value>,
}

fn snapshot_indirects(objects: &mut Table<Object>, indirect: &[Value]) -> Result<Vec<IndirectSnapshot>> {
    let mut out = Vec::with_capacity(indirect.len());
    for &ind in indirect {
        let idx = ind.object_index()?;
        if let Some(Object::Buffer(b)) = objects.get_entry_mut(idx) {
            let r = b.accessible();
            out.push(IndirectSnapshot {
                buffer: ind,
                point: b.point.0,
                begv: r.start.0,
                zv: r.end.0,
                overlay_values: std::mem::take(&mut b.overlay_values),
            });
        }
    }
    Ok(out)
}

/// Share the newly active text, then restore the view its anchors describe.
/// A clone created on the other screen starts with the whole text visible.
fn rebind_indirect(buffer: &mut AnnotatedBuffer, donor: &Text, view: Option<IndirectSnapshot>) {
    buffer.text.body = donor.body.share();
    buffer.text.state.modification = donor.state.modification.share();
    buffer.text.ts_linecols = [crate::treesit::EMPTY_LINECOL; 3];
    if let Some(view) = view {
        let start = clamp_char_boundary(&buffer.text, view.begv);
        let end = clamp_char_boundary(&buffer.text, view.zv.max(start));
        let point = clamp_char_boundary(&buffer.text, view.point.clamp(start, end));
        buffer.set_view(ByteOffset(start)..ByteOffset(end), ByteOffset(point));
        buffer.overlay_values = view.overlay_values;
    } else {
        buffer.set_view(ByteOffset(0)..ByteOffset(donor.len_bytes()), ByteOffset(0));
        buffer.overlay_values.clear();
    }
    buffer.state.record_change(true);
}

fn clamp_char_boundary(text: &Text, mut byte: usize) -> usize {
    byte = byte.min(text.len_bytes());
    while byte > 0 && text.char_of_byte(ByteOffset(byte)).is_err() {
        byte -= 1;
    }
    byte
}

#[cfg(test)]
mod tests {
    use crate::Vm;

    /// The first form of a fresh VM finds its `*scratch*` not yet made, the
    /// current buffer nil: `buffer-swap-text` swaps with the `*scratch*` nil
    /// resolves to, and takes no index from nil.
    #[test]
    fn swapping_text_as_the_first_form_swaps_with_scratch() {
        let mut vm = Vm::new();
        let swapped = vm.eval_source_raw("(let ((b (get-buffer-create \"swap-target\" t))) (buffer-swap-text b) (insert \"here\") \
            (list (buffer-name) (buffer-string) (buffer-size b)))").unwrap();
        assert_eq!(vm.display(swapped).unwrap(), "(\"*scratch*\" \"here\" 0)");
    }
    /// A window reset reads BEGV alone: one byte-to-character conversion, not
    /// one for ZV as well.
    #[test]
    fn begv_converts_only_the_start() {
        let mut vm = Vm::new();
        let buffer = vm.eval_source_raw("(progn (insert \"aéλz\") (narrow-to-region 2 4) (current-buffer))").unwrap();
        let before = crate::text::char_conversions();
        assert_eq!(vm.buffer_begv(buffer).unwrap(), 2);
        assert_eq!(crate::text::char_conversions() - before, 1);
    }

    #[test]
    fn swapping_with_self_ticks_twice_and_resets_the_window_even_when_read_only() {
        let mut vm = Vm::new();
        let state = vm.eval_source_raw(r#"
          (progn
            (insert "aéλz")
            (narrow-to-region 2 4)
            (set-window-start nil 3)
            (setq buffer-read-only t)
            (let ((tick (buffer-modified-tick)) (m (copy-marker 3)))
              (buffer-swap-text (current-buffer))
              (list (- (buffer-modified-tick) tick) (- (buffer-chars-modified-tick) tick)
                    (marker-position m) (point) (point-min) (point-max) (window-start))))"#).unwrap();
        assert_eq!(vm.display(state).unwrap(), "(2 2 3 4 2 4 1)");
    }

    #[test]
    fn rejected_swap_checks_the_argument_first_and_leaves_both_texts_alone() {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let state = vm.eval_source_raw(r#"
          (let* ((a (current-buffer)) (b (get-buffer-create "other")))
            (insert "left")
            (with-current-buffer b (insert "right"))
            (let ((clone (make-indirect-buffer a "clone"))
                  (m (copy-marker 2)) (tick (buffer-modified-tick))
                  (other-tick (buffer-modified-tick b)))
              (list (condition-case e (buffer-swap-text clone) (error e))
                    (condition-case e (buffer-swap-text b) (error e))
                    (buffer-string) (with-current-buffer b (buffer-string))
                    (eq (marker-buffer m) a) (= tick (buffer-modified-tick))
                    (= other-tick (buffer-modified-tick b)))))"#).unwrap();
        assert_eq!(vm.display(state).unwrap(), concat!(
            "((error \"Cannot swap indirect buffers’s text\") ",
            "(error \"One of the buffers to swap has indirect buffers\") \"left\" \"right\" t t t)"));
    }
}
