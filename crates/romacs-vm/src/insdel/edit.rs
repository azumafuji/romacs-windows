//! Storage edits and undo records once preparation and before hooks finish.
use super::Faulty;
use crate::coordinates::{ByteOffset, CharOffset, text_count};
use crate::data::Object;
use crate::known::Known;
use crate::prim::Fault;
use crate::{Primitive, Result, Value, Vm};

/// Modification counts include only the removed characters of a nonempty range.
fn removed_chars(from: i64, to: i64) -> Faulty<usize> {
    usize::try_from((to - from).max(0)).map_err(|_| Fault::Error("region length out of range".into()))
}

impl Vm {
    /// Run a storage kernel on ARGS outside the engine's registers, which
    /// point into its own stack: the kernel gets the reused kernel stack, and
    /// the engine's stay traced beneath it, whatever the kernel comes to do.
    /// The bracket made its read-only checks, which GNU does not repeat.
    fn edit_kernel(&mut self, args: &[Value], run: impl FnOnce(&mut Self, usize) -> Result<Value>) -> Faulty<Value> {
        self.with_kernel_stack(args, |vm, n| {
            vm.mutator.change_prepared = true;
            let result = run(vm, n);
            vm.mutator.change_prepared = false;
            result
        })
        .map_err(Fault::Error)
    }

    /// `insert_from_string_1` / `insert_1_both` for one `insert` argument (a
    /// non-empty string or a character) at point of the current buffer,
    /// with INHERIT (sticky properties) and `BEFORE_MARKERS`, after its hooks:
    /// the text, then `record_insert`. Returns the characters inserted.
    pub(crate) fn insert_change(&mut self, arg: Value, inherit: bool, before_markers: bool) -> Faulty<i64> {
        let buffer = self.current_buffer_value()?;
        let index = buffer.index(0).map_err(Fault::Error)? - 1;
        let unmodified = !self.buffer_state(buffer).map_err(Fault::Error)?.modified();
        let point = self.point_char()?;
        match (inherit, before_markers) {
            (false, false) => self.edit_kernel(&[arg], |vm, n| vm.buffer_primitive(Primitive::Insert, 0, n))?,
            (false, true) => self.edit_kernel(&[arg], |vm, n| vm.outside_quit_scope(|vm| vm.primitive(Primitive::InsertBeforeMarkers, 0, n)))?,
            (true, before) => self.edit_kernel(&[arg], |vm, n| vm.annotation_insert_inherit(0, n, before))?,
        };
        let after = self.point_char()?;
        self.record_insert(index, point, after - point, unmodified).map_err(Fault::Error)?;
        Ok(after - point)
    }

    /// `insert_change` of ARG, after its hooks, by the quiet kernel
    /// (`quiet_insert_utf8`), as a quiet insertion stores: only for a
    /// character or a property-free multibyte string into a buffer with no
    /// overlays that is its own and lives; BEFORE-MARKERS moving the markers
    /// at point past it. Text with properties takes the general kernel's
    /// storage (`Text::replace`, which gives the new text none) when the
    /// insertion neither INHERITs nor moves markers; its read-only checks
    /// were the prepare's. True once the text and its undo record are in;
    /// false, nothing done, for `insert_change`.
    pub(crate) fn insert_plain(&mut self, arg: Value, inherit: bool, before_markers: bool) -> Faulty<bool> {
        // The text, copied out of its string: short on the stack.
        let (mut short, long): ([u8; 64], String);
        let text: &str = match self.object_if(arg) {
            Some(Object::String(s)) if s.is_utf8() && s.properties.is_empty() && s.as_str().len() <= 64 => {
                let n = s.as_str().len();
                short = [0; 64];
                short[..n].copy_from_slice(s.as_str().as_bytes());
                std::str::from_utf8(&short[..n]).map_err(|e| Fault::Error(e.to_string()))?
            }
            Some(Object::String(s)) if s.is_utf8() && s.properties.is_empty() => { long = s.as_str().to_owned(); &long }
            Some(_) => return Ok(false),
            None => match arg.integer_value().and_then(|c| u32::try_from(c).ok()).and_then(char::from_u32) {
                Some(c) => { short = [0; 64]; c.encode_utf8(&mut short) }
                None => return Ok(false),
            },
        };
        let index = self.buffer_index().map_err(Fault::Error)?;
        let Object::Buffer(b) = &self.objects[index] else { return Ok(false) };
        let propertied = b.has_intervals();
        if (propertied && (inherit || before_markers)) || !b.overlay_values.is_empty() || b.base != Value::NIL || !b.indirect.is_empty() || !b.state.live {
            return Ok(false);
        }
        let unmodified = !b.state.modified();
        let point = self.point_char()?;
        let mut target = self.text_at_mut(index).map_err(Fault::Error)?;
        let at = target.read().point();
        let stored = if propertied { target.replace(at..at, text.as_bytes()).is_ok() } else { target.insert_utf8_at_point(text, before_markers) };
        if !stored { return Ok(false); }
        #[cfg(test)]
        super::PLAIN_INSERTS.with(|n| n.set(n.get() + 1));
        self.display_state.version += 1;
        if self.undo_list_of(index) != Value::TRUE {
            self.record_insert(index, point, text_count(text.chars().count()), unmodified).map_err(Fault::Error)?;
        }
        Ok(true)
    }

    /// Whether an insertion in the current buffer may bring its properties as
    /// runs (`insert_prepared'): a multibyte buffer sharing its text with no
    /// other, whose `deactivate-mark' no watcher hears.
    pub(crate) fn takes_prepared(&mut self) -> Faulty<bool> {
        let index = self.buffer_index().map_err(Fault::Error)?;
        let deactivate = self.known_slot(Known::DeactivateMark);
        Ok(matches!(self.objects[index], Object::Buffer(_))
            && self.text_family(index).is_empty()
            && !self.variable_trapped(self.indirect_variable(deactivate)))
    }

    /// `insert_change` of TEXT, in GNU's internal form, with RUNS its
    /// properties (`Properties::graft`), made by the caller of values it
    /// interned, UNINTERNED when a key of theirs is a collectible symbol, in
    /// a buffer that `takes_prepared`, after its hooks, BEFORE the markers
    /// there or after. Returns the characters inserted.
    pub(crate) fn insert_prepared(&mut self, text: &[u8], runs: Vec<(usize, romacs_store::PropSet<crate::store_val::StoreVal>)>, uninterned: bool, before: bool) -> Faulty<i64> {
        let buffer = self.current_buffer_value()?;
        let index = buffer.index(0).map_err(Fault::Error)? - 1;
        let unmodified = !self.buffer_state(buffer).map_err(Fault::Error)?.modified();
        let point = self.point_char()?;
        self.edit_kernel(&[], |vm, _| {
            let mut target = vm.text_at_mut(index)?;
            let at = target.read().point();
            target.replace_with_bias(at..at, text, before)?;
            if runs.iter().any(|(_, set)| !set.is_empty()) {
                let store_runs = romacs_store::Runs::from_runs(runs);
                if let Object::Buffer(t) = vm.objects.entry_mut(index) {
                    t.prop_splice(at.0..at.0 + text.len(), store_runs, uninterned);
                }
            }
            vm.display_state.version += 1;
            Ok(Value::NIL)
        })?;
        let after = self.point_char()?;
        self.record_insert(index, point, after - point, unmodified).map_err(Fault::Error)?;
        Ok(after - point)
    }

    /// `del_range_2` for FROM..TO of the current buffer after its hooks:
    /// `record_delete` with marker adjustments, then the deletion. Returns the
    /// deleted text (with properties) when EXTRACT or undo needed it, else nil.
    /// FROM outside the accessible region (the hooks narrowed it) is refused
    /// before anything is recorded, as `make_buffer_string_both`'s
    /// next-property-change refuses it in GNU (VM2-EDIT-HOOKS1).
    pub(crate) fn delete_change(&mut self, from: i64, to: i64, extract: bool) -> Faulty<Value> {
        let buffer = self.current_buffer_value()?;
        let index = buffer.index(0).map_err(Fault::Error)? - 1;
        let (_, begv, zv) = self.point_extent()?;
        if from < begv || from > to || to > zv {
            let position = Value::integer(from).map_err(Fault::Error)?;
            return Err(self.text_property_signal("args-out-of-range", &[position, position]));
        }
        let recording = self.undo_list_of(index) != Value::TRUE;
        let text = if extract || recording { self.buffer_text(buffer, from, to)? } else { Value::NIL };
        if recording {
            self.record_delete(index, from, text, true).map_err(Fault::Error)?;
        }
        let (from_v, to_v) = (Value::integer(from).map_err(Fault::Error)?, Value::integer(to).map_err(Fault::Error)?);
        self.edit_kernel(&[from_v, to_v], |vm, n| vm.buffer_primitive(Primitive::DeleteRegion, 0, n))?;
        Ok(text)
    }

    /// `replace_range` (insdel.c:1463) of FROM..TO of the current buffer by
    /// TEXT after its hooks, inheriting no properties. The old text's
    /// markers go to FROM and those at TO follow the new text, as
    /// `adjust_markers_for_replace` moves them (an empty FROM..TO is an
    /// insertion); point moves as such a marker would after FROM, and at TO
    /// as for an insertion. Undo gets `record_insert` and `record_delete`
    /// without marker adjustments, MODIFF one increment for the whole
    /// change. Returns FROM, TO and the characters inserted as the change
    /// used them, or None when nothing changed.
    pub(crate) fn replace_change(&mut self, from: i64, to: i64, text: Value) -> Faulty<Option<(i64, i64, i64)>> {
        let buffer = self.current_buffer_value()?;
        let index = buffer.index(0).map_err(Fault::Error)? - 1;
        let (point, begv, zv) = self.point_extent()?;
        let from = from.max(begv);
        let to = to.min(zv).max(from);
        let inserted = self.str_view(text).ok_or_else(|| Fault::Wrong("stringp", text))?.len();
        if from == to && inserted == 0 {
            return Ok(None);
        }
        let changed = removed_chars(from, to)? + inserted;
        let inserted = text_count(inserted);
        // A unibyte buffer takes the text as bytes (`unibyte_text'),
        // converted before undo records anything.
        let bytes = match self.objects[index] {
            Object::ByteBuffer(_) => Some(self.unibyte_text(text).map_err(Fault::Error)?),
            _ => None,
        };
        // Text a multibyte buffer cannot hold is refused, named at the
        // position it would have from FROM, before undo records anything
        // or point moves.
        if bytes.is_none() && let Some(view) = self.str_view(text).filter(crate::lstring::StrView::is_multibyte) {
            let at = usize::try_from(from).map_err(|_| Fault::Error("position out of range".into()))?;
            crate::text::check_held(view.bytes(), at).map_err(Fault::Error)?;
        }
        if self.undo_list_of(index) != Value::TRUE {
            let unmodified = !self.buffer_state(buffer).map_err(Fault::Error)?.modified();
            let deletion = self.buffer_text(buffer, from, to)?;
            self.record_insert(index, to, inserted, unmodified).map_err(Fault::Error)?;
            self.record_delete(index, from, deletion, false).map_err(Fault::Error)?;
        }
        let modification = *self.buffer_state(buffer).map_err(Fault::Error)?.modification;
        if let Some(bytes) = bytes {
            // ByteBuffer::replace moves the saved positions as
            // adjust_markers_for_replace does.
            let (a, z) = (self.change_byte(buffer, from)?, self.change_byte(buffer, to)?);
            let emptied = self
                .text_at_mut(index)
                .map_err(Fault::Error)?
                .replace_emptied(a..z, &bytes)
                .map_err(Fault::Error)?;
            self.evaporate_overlays(buffer, &emptied).map_err(Fault::Error)?;
            self.display_state.version += 1;
        } else {
            self.replace_text(buffer, from, to, text, inserted)?;
        }
        let state = self.buffer_state_mut(buffer).map_err(Fault::Error)?;
        *state.modification = modification;
        state.modification.changed(changed, true);
        let point = if from < point || point == to { point + from + inserted - point.min(to) } else { point };
        self.set_change_point(buffer, point)?;
        Ok(Some((from, to, inserted)))
    }

    /// Inserting TEXT at TO before its markers, then deleting FROM..TO,
    /// moves markers and overlay ends as `adjust_markers_for_replace` does.
    fn replace_text(&mut self, buffer: Value, from: i64, to: i64, text: Value, inserted: i64) -> Faulty<()> {
        self.set_change_point(buffer, to)?;
        if inserted > 0 {
            if from < to {
                self.edit_kernel(&[text], |vm, n| vm.outside_quit_scope(|vm| vm.primitive(Primitive::InsertBeforeMarkers, 0, n)))?;
            } else {
                self.edit_kernel(&[text], |vm, n| vm.buffer_primitive(Primitive::Insert, 0, n))?;
            }
        }
        if from < to {
            let (from_v, to_v) = (Value::integer(from).map_err(Fault::Error)?, Value::integer(to).map_err(Fault::Error)?);
            self.edit_kernel(&[from_v, to_v], |vm, n| vm.buffer_primitive(Primitive::DeleteRegion, 0, n))?;
        }
        Ok(())
    }

    fn set_change_point(&mut self, buffer: Value, position: i64) -> Faulty<()> {
        let at = self.change_byte(buffer, position)?;
        let index = buffer.index(0).map_err(Fault::Error)? - 1;
        self.text_at_mut(index).map_err(Fault::Error)?.set_point(at);
        Ok(())
    }

    /// insdel.c `modify_text`'s bookkeeping once its before hooks ran: the
    /// first change's undo entry when the buffer was unmodified, then the
    /// modification counts advanced for FROM..TO, even when no text changes.
    pub(crate) fn modify_text(&mut self, from: i64, to: i64) -> Faulty<()> {
        let buffer = self.current_buffer_value()?;
        if !self.buffer_state(buffer).map_err(Fault::Error)?.modified() { self.record_first_change().map_err(Fault::Error)?; }
        self.buffer_state_mut(buffer).map_err(Fault::Error)?.modification.changed(removed_chars(from, to)?, true);
        Ok(())
    }

    /// `make_buffer_string_both` with properties: FROM..TO of BUFFER.
    pub(crate) fn buffer_text(&mut self, buffer: Value, from: i64, to: i64) -> Faulty<Value> {
        self.buffer_string(buffer, from, to, true)
    }
    /// FROM..TO of BUFFER as a string without its text properties.
    pub(crate) fn buffer_plain_text(&mut self, buffer: Value, from: i64, to: i64) -> Faulty<Value> {
        self.buffer_string(buffer, from, to, false)
    }
    fn buffer_string(&mut self, buffer: Value, from: i64, to: i64, properties: bool) -> Faulty<Value> {
        let (a, b) = (self.change_byte(buffer, from)?, self.change_byte(buffer, to)?);
        let index = buffer
            .index_if(0)
            .and_then(|i| i.checked_sub(1))
            .ok_or_else(|| Fault::Error("buffer required".into()))?;
        let object = self
            .text_substring_object(index, a..b, properties)
            .map_err(Fault::Error)?;
        Ok(self.allocate_object(object))
    }

    /// `record_marker_adjustments` for the deletion of characters FROM..TO of
    /// buffer INDEX's text: each marker of the buffers sharing it that the
    /// deletion moves, with the adjustment reinserting the text would undo,
    /// the last attached first as GNU's marker chain lists them. A marker at
    /// FROM that stays, or at TO that advances, moves by nothing and is not
    /// listed, so only what is listed is gathered.
    pub(crate) fn marker_adjustments(&mut self, index: usize, from: i64, to: i64) -> Result<Vec<(Value, i64)>> {
        let Object::Buffer(b) = &self.objects[index] else { return Ok(Vec::new()) };
        let byte = |at| b.byte_of_char(CharOffset::from_position(at).ok_or("position out of range")?);
        let (a, z) = (byte(from)?.0, byte(to)?.0);
        let mut inside = b.store().markers().between(a, z);
        if inside.is_empty() { return Ok(Vec::new()); }
        inside.sort_unstable_by_key(|&(anchor, ..)| anchor);
        let (one, shared) = ([index], self.text_family(index));
        let family: &[usize] = if shared.is_empty() { &one } else { &shared };
        self.referrers();
        let Object::Buffer(b) = &self.objects[index] else { unreachable!("buffer above") };
        let markers = b.store().markers();
        // (birth, marker, byte, advances). A marker that moved between the
        // family's buffers is in each chain, so each chain gives only its
        // own buffer's; a chain may still list one twice.
        let mut moved = Vec::new();
        for &owner in family {
            let buffer = Value::reference(owner + 1, 0);
            for &i in self.referrer_chain(owner) {
                let Some(Object::Marker(m)) = self.objects.get(i) else { continue };
                if m.buffer != buffer { continue; }
                let Some((anchor, at)) = m.anchor.and_then(|anchor| inside.binary_search_by_key(&anchor, |&(id, ..)| id).ok().map(|k| (anchor, inside[k].1))) else { continue };
                let advances = m.bias == romacs_store::Bias::Right;
                if at == if advances { z } else { a } { continue; }
                moved.push((markers.birth(anchor).unwrap_or(0), Value::reference(i + 1, 0), at, advances));
            }
        }
        // An edit's holds are GNU's temporary markers (`change_hold'), in
        // the chain while its hooks run and freed after: each the deletion
        // moves is recorded as a marker in no buffer.
        let mut held = Vec::new();
        for anchor in self.held_anchors(family) {
            if let Some(at) = markers.resolve(anchor) && at > a && at <= z {
                held.push((markers.birth(anchor).unwrap_or(0), at));
            }
        }
        for (birth, at) in held {
            let marker = self.allocate_object(Object::Marker(Box::new(crate::annotations::Marker {
                buffer: Value::NIL, anchor: None, bias: romacs_store::Bias::Left, last_position: 0,
            })));
            moved.push((birth, marker, at, false));
        }
        if moved.is_empty() {
            return Ok(Vec::new());
        }
        moved.sort_unstable_by_key(|&(birth, marker, ..)| (std::cmp::Reverse(birth), marker.0));
        moved.dedup_by_key(|&mut (_, marker, ..)| marker);
        let Object::Buffer(b) = &self.objects[index] else { unreachable!("buffer above") };
        moved.into_iter().map(|(_, marker, at, advances)| {
            let position = b.char_of_byte(ByteOffset(at))?.position();
            Ok((marker, if advances { to } else { from } - position))
        }).collect()
    }
}

#[cfg(test)]
mod kernel_tests {
    use crate::{Value, Vm};

    /// A kernel runs outside the engine's registers, which stay traced beneath
    /// it: what only they hold outlives a collection there.
    #[test]
    fn an_engines_registers_are_traced_under_a_kernel() {
        let mut vm = Vm::new();
        vm.set_gc_stress(0);
        let held = vm.alloc_cons(Value::NIL, Value::NIL);
        vm.mutator.stack.test_vec().push(held);
        assert!(vm.edit_kernel(&[], |vm, _| { vm.collect(&mut []); Ok(Value::NIL) }).is_ok());
        assert_eq!(vm.mutator.stack.test_vec().pop(), Some(held));
        assert!(!vm.conses.is_free(held.index(3).unwrap()), "the engine's register lost what it held");
    }
}
