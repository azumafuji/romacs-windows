//! Lisp annotation resolution. Raw per-key presence remains a storage concern.
mod defaults;
mod inherit;
mod plist;
mod yank;
#[cfg(test)]
#[path = "annotations/property_tests.rs"]
mod tests;

use defaults::{YANK_EXCLUDED, annotation_definition};
use crate::coordinates::{ByteOffset, CharOffset};
use crate::data::Object;
use crate::properties::{Key, Plist};
use crate::store_val::{StorePool, StoreVal, key_from_store, store_key};
use crate::text::Text;
use crate::{Closure, Form, NameMap, Primitive, Result, Value, Vm};
use std::ops::{Deref, DerefMut, Range};
use std::sync::atomic::{AtomicU32, Ordering};

/// Where one character's properties are: nowhere (`None`) or a store `PropSet`.
pub(super) struct Place<'a>(Option<(&'a romacs_store::PropSet<StoreVal>, &'a StorePool)>);

impl<'a> Place<'a> {
    fn plain() -> Self { Self(None) }
    fn store(set: Option<&'a romacs_store::PropSet<StoreVal>>, pool: &'a StorePool) -> Self {
        Self(set.map(|s| (s, pool)))
    }
    /// The character's properties, newest first.
    fn pairs(&self) -> Vec<(Key, Value)> {
        self.0.map_or_else(Vec::new, |(set, pool)| {
            set.props().iter().map(|p| (key_from_store(p.key), pool.resolve(&p.value))).collect()
        })
    }
}
impl Plist for Place<'_> {
    fn property(&self, key: Key) -> Option<Value> {
        let (set, pool) = self.0?;
        set.get(store_key(key)).map(|p| pool.resolve(&p.value))
    }
}

impl Vm {
    fn set_annotation_list(&mut self, slot: usize, entries: &[Value]) {
        let list = self.list_value(entries);
        self.set_var(slot, list);
    }
    // Initialize allocation-bearing defaults only when first interned. VMs that
    // never use annotations need not retain an otherwise unused Lisp graph.
    pub(super) fn initialize_annotation_slot(&mut self, name: &str, slot: usize) {
        if name == "text-property-default-nonsticky" {
            let mut entries = vec![];
            for key in ["composition", "syntax-table", "display"] {
                let key = Value::reference(self.slot(key) + 1, 7);
                let value = self.alloc_cons(key, Value::TRUE);
                entries.push(value);
            }
            self.set_annotation_list(slot, &entries);
        } else if name == "yank-excluded-properties" {
            let entries: Vec<_> = YANK_EXCLUDED
                .iter()
                .map(|key| Value::reference(self.slot(key) + 1, 7))
                .collect();
            self.set_annotation_list(slot, &entries);
        }
        if name == "yank-handled-properties" {
            let mut entries = vec![];
            for (key, function) in [
                ("font-lock-face", "yank-handle-font-lock-face-property"),
                ("category", "yank-handle-category-property"),
            ] {
                let key = Value::reference(self.slot(key) + 1, 7);
                let function = Value::reference(self.slot(function) + 1, 7);
                let entry = self.alloc_cons(key, function);
                entries.push(entry);
            }
            self.set_annotation_list(slot, &entries);
        }
        if let Some(definition) = annotation_definition(name) {
            let form = Form::from_json(definition).expect("valid built-in annotation definition");
            let items = form.list().expect("annotation definition list");
            // These definitions belong to the VM, not the user's macro world.
            // In particular, interning from the reader must never execute a
            // user macro (and thereby collect its partially constructed datum).
            let inhibited = std::mem::replace(&mut self.macros_inhibited, true);
            let compiled = self.function(
                items[0].list().unwrap(),
                &crate::node::form_nodes(&items[1..]),
                &NameMap::default(),
                &crate::LocalSpecials::default(),
            );
            self.macros_inhibited = inhibited;
            let (function, _) = compiled.expect("valid built-in annotation function");
            let value = self.alloc_closure(Closure {
                function,
                captures: vec![],
                metadata: vec![], document: Value::NIL,
            });
            self.define_function(slot, value, crate::symbols::MacroCell::No)
                .expect("built-in annotation function publication");
        }
    }
    /// The value of the plain variable NAME in the current buffer: its
    /// buffer-local binding there, else its default; nil when void.
    pub(super) fn annotation_variable(&self, name: &str) -> Value {
        self.names.get(name).map_or(Value::NIL, |&slot| self.annotation_slot_value(slot))
    }
    /// `annotation_variable` of the variable at SLOT.
    fn annotation_slot_value(&self, slot: usize) -> Value {
        // Nil current is the `*scratch*' not yet made, which has no locals.
        let local = self.buffer_cell().object_index_if()
            .and_then(|index| self.per_buffer(index))
            .and_then(|b| b.locals().get(Value::reference(slot + 1, 7)));
        let value = local.unwrap_or(self.var(slot));
        if value == Value::UNBOUND { Value::NIL } else { value }
    }
    /// `Fobject_intervals`' layout: the text of OBJECT, a string or buffer,
    /// as 0-based character runs of eq property values over all of it, as
    /// the printer shows them, each with its properties, most recently set
    /// first; None without an interval tree (text that never had
    /// properties).
    pub(crate) fn object_intervals(&self, object: Value) -> Result<Option<Vec<crate::properties::Interval>>> {
        fn runs_intervals(
            runs: &romacs_store::Runs<romacs_store::PropSet<StoreVal>>,
            pool: &StorePool,
            had: bool,
            len: usize,
            char_of: impl Fn(usize) -> Result<usize>,
        ) -> Result<Option<Vec<crate::properties::Interval>>> {
            if len == 0 || (!had && runs.props_is_empty()) {
                return Ok(None);
            }
            if runs.is_empty() {
                return Ok(Some(vec![(char_of(0)?, char_of(len)?, Vec::new())]));
            }
            runs.iter(0..len)
                .map(|(r, set)| {
                    let pairs = set.props().iter().map(|p| (key_from_store(p.key), pool.resolve(&p.value))).collect();
                    Ok((char_of(r.start)?, char_of(r.end)?, pairs))
                })
                .collect::<Result<Vec<_>>>()
                .map(Some)
        }
        match self.object(object)? {
            Object::String(s) | Object::RawString(s) => {
                let offsets: Vec<usize> = (0..=s.len()).map(|i| s.byte_offset(CharOffset(i)).unwrap()).collect();
                runs_intervals(s.properties.runs(), &self.store_pool, s.properties.has_intervals(), s.bytes().len(), |b| Ok(offsets.partition_point(|&o| o < b)))
            }
            Object::Bytes(_) => Ok(None),
            Object::Buffer(t) => runs_intervals(t.store().props(), &self.store_pool, t.had_intervals, t.len_bytes(), |b| Ok(t.char_of_byte(ByteOffset(b))?.0)),
            Object::ByteBuffer(t) => runs_intervals(t.store().props(), &self.store_pool, t.had_intervals, t.len_bytes(), Ok),
            _ => Err("buffer-or-string-p".into()),
        }
    }
    /// The symbol a text property's key names.
    pub(crate) fn property_key_symbol(&mut self, key: &str) -> Value {
        match key {
            "nil" => Value::NIL,
            "t" => Value::TRUE,
            _ => Value::reference(self.slot(key) + 1, 7),
        }
    }
    /// The properties of OBJECT's character AT (a buffer position, or a
    /// string index), validated as `Fget_text_property` validates it.
    pub(super) fn annotation_place(&self, object: Value, at: usize) -> Result<Place<'_>> {
        Self::annotation_place_in(self.object(object)?, &self.store_pool, at)
    }
    /// `annotation_place` in TEXT, the object itself.
    fn annotation_place_in<'a>(text: &'a Object, pool: &'a StorePool, at: usize) -> Result<Place<'a>> {
        Ok(match text {
            Object::String(s) | Object::RawString(s) => {
                let b = s.byte_offset(CharOffset(at)).ok_or("index out of range")?;
                Place::store(s.properties.runs().at(b).map(|(set, _)| set), pool)
            }
            Object::Bytes(bytes) => {
                if at > bytes.len() {
                    return Err("index out of range".into());
                }
                Place::plain()
            }
            Object::Buffer(t) => {
                let c = at.checked_sub(1).ok_or("index out of range")?;
                let b = t.byte_of_char(CharOffset(c))?;
                let r = t.accessible();
                if b < r.start || b > r.end {
                    return Err("index out of range".into());
                }
                Place::store(t.store().props_ref_at(b.0).map(|(s, _)| s), pool)
            }
            Object::ByteBuffer(t) => {
                let b = ByteOffset(at.checked_sub(1).ok_or("index out of range")?);
                if b < t.restriction.start || b > t.restriction.end {
                    return Err("index out of range".into());
                }
                Place::store(t.store().props_ref_at(b.0).map(|(s, _)| s), pool)
            }
            _ => return Err("buffer or string required".into()),
        })
    }
    /// `annotation_place` of the character at byte AT of TEXT, a multibyte
    /// buffer's, read in its runs with no position converted.
    pub(super) fn annotation_place_at_byte<'a>(text: &'a AnnotatedBuffer, pool: &'a StorePool, at: ByteOffset) -> Result<Place<'a>> {
        let r = text.accessible();
        if at < r.start || at > r.end {
            return Err("index out of range".into());
        }
        Ok(Place::store(text.store().props_ref_at(at.0).map(|(s, _)| s), pool))
    }
    pub(super) fn annotation_raw(&self, object: Value, at: usize) -> Result<Vec<(Key, Value)>> {
        Ok(self.annotation_place(object, at)?.pairs())
    }
    /// KEY among RAW, one character's own properties, else from its
    /// `category`.  An object that is no symbol is the key of no property.
    fn annotation_base(&self, raw: &(impl Plist + ?Sized), key: Value) -> Result<Option<Value>> {
        #[cfg(test)]
        self.test_stats.variable_read_probes.set(self.test_stats.variable_read_probes.get() + 1);
        if let Some(v) = Key::of(key).and_then(|key| raw.property(key)) {
            return Ok(Some(v));
        }
        if let Some(category) = raw.property(Key::CATEGORY) {
            let plist = self.annotation_symbol_plist(category)?;
            // GNU category nil, unlike directly stored nil, does not mask aliases/defaults.
            return Ok(self
                .annotation_plist(plist, key)?
                .filter(|v| *v != Value::NIL));
        }
        Ok(None)
    }
    /// KEY's aliases in ALIST, `char-property-alias-alist`: the rest of its
    /// `assq` entry, found without copying anything of the others.
    pub(super) fn annotation_alias_tail(&self, alist: Value, key: Value) -> Result<Value> {
        let mut tail = alist;
        for _ in 0..=self.list_limit() {
            if tail == Value::NIL {
                return Ok(Value::NIL);
            }
            let (entry, rest) = self.cons_pair(tail)?;
            let (alias_key, aliases) = self.cons_pair(entry)?;
            if alias_key == key {
                return Ok(aliases);
            }
            tail = rest;
        }
        Err("circular list".into())
    }
    fn annotation_aliases(&self, key: Value) -> Result<Vec<Value>> {
        self.list_values(self.annotation_alias_tail(self.textget_variables().0, key)?)
    }
    /// LIST's length, refused as `list_values` refuses a list that is
    /// improper or circular.
    pub(super) fn annotation_list_length(&self, list: Value) -> Result<usize> {
        let (mut tail, mut length, limit) = (list, 0, self.list_limit());
        while tail != Value::NIL {
            tail = self.cons_pair(tail)?.1;
            length += 1;
            if length > limit {
                return Err("circular list".into());
            }
        }
        Ok(length)
    }
    /// The keys of KEY's aliases, which decide
    /// [`Self::annotation_resolve`] of KEY where neither KEY nor `category`
    /// gives it.
    pub(super) fn annotation_alias_keys(&self, key: Value) -> Result<Vec<Key>> {
        Ok(self.annotation_aliases(key)?.into_iter().filter_map(Key::of).collect())
    }
    pub(super) fn annotation_resolve(&self, raw: &(impl Plist + ?Sized), key: Value) -> Result<Value> {
        if let Some(v) = self.annotation_base(raw, key)? {
            return Ok(v);
        }
        let (alist, defaults) = self.textget_variables();
        // Most buffers have neither variable: skip their walks, each of
        // which would first size the heap for its circularity bound.
        if alist == Value::NIL && defaults == Value::NIL {
            return Ok(Value::NIL);
        }
        let mut aliases = self.annotation_alias_tail(alist, key)?;
        // The aliases are read from their list, checked whole first: a
        // read copies none of them.
        for _ in 0..self.annotation_list_length(aliases)? {
            let (alias, rest) = self.cons_pair(aliases)?;
            if let Some(v) = self.annotation_base(raw, alias)?.filter(|v| *v != Value::NIL) {
                return Ok(v);
            }
            aliases = rest;
        }
        Ok(self.annotation_plist(defaults, key)?.unwrap_or(Value::NIL))
    }
    /// `char-property-alias-alist' and `default-text-properties' in the
    /// current buffer, read by their slots: no name is looked up.
    pub(crate) fn textget_variables(&self) -> (Value, Value) {
        let aliases = self.known_captured(crate::known::Known::CharPropertyAliasAlist);
        let defaults = self.known_captured(crate::known::Known::DefaultTextProperties);
        (self.annotation_slot_value(aliases), self.annotation_slot_value(defaults))
    }

    pub(super) fn text_annotation_primitive(&mut self, op: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive as Op;
        match op {
            Op::KillNew => self.kill_new(start, n),
            Op::CurrentKill => self.current_kill(start, n),
            Op::YankPart => self.yank_part(start, n),
            Op::YankFinalize => self.yank_finalize(start, n),
            Op::YankPropertyRun => self.yank_property_run(start, n),
            Op::YankFontLockFace | Op::YankCategory => self.yank_properties(op, start, n),
            Op::InsertInherit => self.annotation_insert_inherit(start, n, false),
            Op::BufferSubstring => self.annotation_substring(start, n),
            Op::Get | Op::Put => {
                if n != if op == Op::Get { 2 } else { 3 } {
                    return Err("wrong primitive arity".into());
                }
                let symbol = self.mutator.stack[start];
                let key = self.mutator.stack[start + 1];
                if op == Op::Get {
                    self.get_property_text(symbol, key)
                } else {
                    self.put_symbol_property(symbol, key, self.mutator.stack[start + 2])
                }
            }
            _ => self.annotation_query(start, n, op == Op::RawPropertiesAt),
        }
    }

    fn annotation_substring(&mut self, start: usize, n: usize) -> Result<Value> {
        if n != 2 { return Err("wrong primitive arity".into()); }
        let from = self.scalar_position(self.mutator.stack[start])?;
        let to = self.scalar_position(self.mutator.stack[start + 1])?;
        let index = self.buffer_index()?;
        let text = self.text_at(index)?;
        let byte = |at| text.byte_of_char(CharOffset::from_position(at).ok_or("index out of range")?);
        let (from, to) = (byte(from)?, byte(to)?);
        let range = from.min(to)..from.max(to);
        let accessible = text.accessible();
        if range.start < accessible.start || range.end > accessible.end {
            return Err("index out of range".into());
        }
        let object = self.text_substring_object(index, range, true)?;
        Ok(self.allocate_object(object))
    }

    fn annotation_query(&mut self, start: usize, n: usize, raw_query: bool) -> Result<Value> {
        let required = if raw_query { 1 } else { 2 };
        if !(required..=required + 1).contains(&n) {
            return Err("wrong primitive arity".into());
        }
        let object = if n > required { self.mutator.stack[start + required] } else { Value::NIL };
        // The current buffer is looked up once, by `buffer_index`.
        let current = if object == Value::NIL { Some(self.buffer_index()?) } else { None };
        // validate_interval_range: CHECK_FIXNUM_COERCE_MARKER.
        let at =
            usize::try_from(self.scalar_position(self.mutator.stack[start])?).map_err(|_| "index out of range")?;
        let place = match current {
            Some(index) => Self::annotation_place_in(&self.objects[index], &self.store_pool, at)?,
            None => self.annotation_place(object, at)?,
        };
        if raw_query {
            let mut values = vec![];
            for (key, value) in place.pairs() {
                values.extend([key.symbol(), value]);
            }
            Ok(self.list_value(&values))
        } else {
            self.annotation_resolve(&place, self.mutator.stack[start + 1])
        }
    }
}

static NEXT_OVERLAY_OWNER: AtomicU32 = AtomicU32::new(1);

/// Allocate a non-zero per-buffer overlay owner ID for `store.overlays`.
pub(crate) fn next_overlay_owner() -> u32 {
    loop {
        let id = NEXT_OVERLAY_OWNER.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

#[repr(C)]
#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: buffer accessors
pub(crate) struct AnnotatedBuffer {
    pub(crate) text: Text,
    /// Stable per-buffer owner ID in `text.store().overlays()`. Distinct
    /// across a base buffer and its indirect buffers, and stable across GC
    /// compaction and `buffer-swap-text`.
    pub(crate) overlay_owner: u32,
    /// Live overlay Lisp values owned by this buffer, keyed by store `OverlayId`.
    pub(crate) overlay_values: crate::HashMap<romacs_store::overlays::OverlayId, Value>,
    pub local_keymap: Value,
    pub(crate) case_tables: [Value; 4],
    /// GNU's per-buffer variable slots (`struct buffer`, forwarded.rs).
    pub per_buffer: crate::forwarded::PerBuffer,
    /// The base buffer of an indirect buffer, else nil (`base_buffer`).
    pub(crate) base: Value,
    /// A base buffer's live indirect buffers (GNU counts them in
    /// `indirections` and finds them in the buffer list).
    pub(crate) indirect: Vec<Value>,
    /// Overlays inserted into this buffer's tree so far (`Overlay::inserted`).
    pub overlay_insertions: u64,
    /// What names the state of this buffer's overlays to the windows
    /// showing it: the display's overlay count at their last change
    /// (`Vm::overlay_changed`), 0 while none has shown anything. A value is
    /// given once, so it is another's neither after `buffer-swap-text` nor
    /// in the store `set-buffer-multibyte` makes.
    pub overlay_revision: u64,
}
impl From<Text> for AnnotatedBuffer {
    fn from(text: Text) -> Self {
        Self {
            text,
            overlay_owner: next_overlay_owner(),
            overlay_values: crate::HashMap::default(),
            local_keymap: Value::NIL,
            case_tables: [Value::NIL; 4],
            per_buffer: crate::forwarded::PerBuffer::default(),
            base: Value::NIL,
            indirect: Vec::new(),
            overlay_insertions: 0,
            overlay_revision: 0,
        }
    }
}
impl Deref for AnnotatedBuffer {
    type Target = Text;
    #[inline]
    fn deref(&self) -> &Text {
        &self.text
    }
}
impl AnnotatedBuffer {
    #[inline]
    pub(crate) fn step_chars_mut(&mut self, from: ByteOffset, n: i64) -> Option<ByteOffset> {
        self.text.step_chars_mut(from, n)
    }
}
impl DerefMut for AnnotatedBuffer {
    #[inline]
    fn deref_mut(&mut self) -> &mut Text {
        &mut self.text
    }
}
impl AnnotatedBuffer {
    /// `Fkill_buffer`'s remains: the text and all that is on it dropped
    /// (`Text::clear`), the state killed, `PER_BUFFER` the locals it keeps.
    /// A killed indirect buffer still names its base, as GNU's keeps
    /// `base_buffer`, and leaves the text and markers it shared to it.
    pub(crate) fn kill(&mut self, per_buffer: crate::forwarded::PerBuffer) {
        self.text.clear();
        // HOST(pure): the buffer's own state, not a process
        self.text.state.kill();
        self.overlay_values.clear();
        self.overlay_values.shrink_to_fit();
        self.local_keymap = Value::NIL;
        self.case_tables = [Value::NIL; 4];
        self.per_buffer = per_buffer;
        self.indirect = Vec::new();
        self.overlay_insertions = 0;
        self.overlay_revision = 0;
    }
    /// A new buffer sharing this one's text, markers and modification
    /// counts (`Fmake_indirect_buffer`), at its point and narrowing; all else
    /// is a new buffer's.
    pub(crate) fn share_text(&self) -> Self {
        Self::from(self.text.share())
    }
    pub fn replace(&mut self, range: Range<ByteOffset>, bytes: &[u8]) -> Result<()> {
        self.replace_with_bias(range, bytes, false)
    }
    /// Replace RANGE with BYTES, returning overlays left zero-sized by any deletion.
    pub(crate) fn replace_emptied(
        &mut self,
        range: Range<ByteOffset>,
        bytes: &[u8],
    ) -> Result<Vec<romacs_store::overlays::OverlayId>> {
        self.replace_with_bias_emptied(range, bytes, false)
    }
    /// `Text::rewrite_unanchored` with the store's markers and overlays:
    /// those at its start stay and those after it follow the new text.
    pub(crate) fn rewrite_character(&mut self, range: Range<ByteOffset>, replacement: &[u8]) -> Result<()> {
        self.text.rewrite_unanchored(range, replacement)
    }
    pub fn replace_with_bias(
        &mut self,
        range: Range<ByteOffset>,
        bytes: &[u8],
        before: bool,
    ) -> Result<()> {
        self.text.replace_with_bias(range, bytes, before)
    }
    /// Replace RANGE with BYTES and explicit bias, returning overlays left zero-sized by any deletion.
    pub(crate) fn replace_with_bias_emptied(
        &mut self,
        range: Range<ByteOffset>,
        bytes: &[u8],
        before: bool,
    ) -> Result<Vec<romacs_store::overlays::OverlayId>> {
        self.text.replace_with_bias_emptied(range, bytes, before)
    }
    /// Replace RANGE with a pre-built multibyte store PIECE.
    pub(crate) fn replace_piece_with_bias(
        &mut self,
        range: Range<ByteOffset>,
        piece: romacs_store::Piece,
        before: bool,
    ) -> Result<()> {
        self.text.replace_piece_with_bias(range, piece, before)
    }
    /// The quiet insertion of S at point (`threaded::quiet_insert`): an
    /// append at the end, else the general kernel's replacement of the
    /// empty range at point, markers following by their insertion types.
    /// False only for a dead buffer or a failed replacement: the protocol's
    /// twins have run by then, and must not run again.
    pub fn quiet_insert_utf8(&mut self, s: &str, before: bool) -> bool {
        #[cfg(test)]
        if self.state.live && self.text.point.0 != self.text.len_bytes() {
            QUIET_INTERIOR.with(|n| n.set(n.get() + 1));
        }
        self.insert_utf8_at_point(s, before)
    }
    /// `quiet_insert_utf8`'s storage, for the general call's plain text
    /// (`Vm::insert_plain`), which the quiet path's count leaves out.
    /// BEFORE moves every marker at point past the text, as
    /// `insert-before-markers` does.
    pub fn insert_utf8_at_point(&mut self, s: &str, before: bool) -> bool {
        if !self.state.live { return false; }
        // An append too long for the tail's fast path takes the kernel's.
        if self.text.point.0 == self.text.len_bytes() && self.append_utf8_biased(s, before) {
            return true;
        }
        let at = self.text.point;
        self.replace_with_bias(at..at, s.as_bytes(), before).is_ok()
    }
    #[cfg(test)]
    pub fn append_utf8(&mut self, s: &str) -> bool {
        self.append_utf8_biased(s, false)
    }
    fn append_utf8_biased(&mut self, s: &str, before: bool) -> bool {
        self.state.live && self.text.append_utf8_with_bias(s, before)
    }
    /// Every Value the buffer holds (properties live in `StorePool`; uninterned keys are visited via `text`).
    pub(crate) fn visit_values(&mut self, f: &mut impl FnMut(&mut Value)) {
        self.visit_values_but(None, f);
    }
    /// A live buffer's undo list is weak, unless it is its base's and so not in
    /// its slot; a dead buffer's is held like the rest of it (`mark_buffer`).
    pub(crate) fn owns_undo_list(&self) -> bool {
        self.state.live && self.base == Value::NIL
    }
    /// `visit_values`, passing over per-buffer slot SKIP (`Vm::undo_round`).
    pub(crate) fn visit_values_but(&mut self, skip: Option<u16>, f: &mut impl FnMut(&mut Value)) {
        f(&mut self.local_keymap);
        for root in &mut self.case_tables { f(root); }
        self.per_buffer.visit_values_but(skip, f);
        self.text.visit_view_values(f);
        // An indirect buffer holds its base alive; the shared text is the base's to visit once.
        f(&mut self.base);
        for buffer in &mut self.indirect { f(buffer); }
        if self.base == Value::NIL { self.text.visit_values(f); }
        for v in self.overlay_values.values_mut() {
            f(v);
        }
    }
    pub fn storage_bytes(&self, capacity: bool) -> usize {
        // The shared text is charged to its base buffer alone.
        let shared = if self.base == Value::NIL { self.text.storage_bytes(capacity) } else { 0 };
        shared
            + self.text.state.storage_bytes(capacity)
            + self.per_buffer.locals_storage_bytes(capacity)
            + self.indirect.capacity() * size_of::<Value>()
            + (if capacity {
                self.overlay_values.capacity()
            } else {
                self.overlay_values.len()
            }) * (size_of::<(romacs_store::overlays::OverlayId, Value)>() + 1)
    }
}
#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: marker accessors
pub(crate) struct Marker {
    pub buffer: Value,
    pub anchor: Option<romacs_store::AnchorId>,
    pub bias: romacs_store::Bias,
    /// GNU's charpos where a marker left its buffer: what
    /// `marker-last-position` answers; 0 for one never placed.
    pub last_position: i64,
}
#[derive(Clone, romacs_snapshot::Snapshot)]
// GC_PUBLIC: overlay accessors
pub(crate) struct Overlay {
    pub buffer: Value,
    pub id: Option<romacs_store::overlays::OverlayId>,
    pub front: romacs_store::Bias,
    pub rear: romacs_store::Bias,
    pub properties: Vec<(Value, Value)>,
    /// When it last entered its buffer's overlay tree, by that buffer's
    /// count: GNU's itree puts a node before those with an equal start.
    pub inserted: u64,
}
const _: () = assert!(std::mem::offset_of!(AnnotatedBuffer, text) == 0);
impl Marker {
    pub fn visit_values(&mut self, f: &mut impl FnMut(&mut Value)) {
        f(&mut self.buffer);
    }
}
impl Overlay {
    pub fn visit_values(&mut self, f: &mut impl FnMut(&mut Value)) {
        f(&mut self.buffer);
        for (k, v) in &mut self.properties {
            f(k);
            f(v);
        }
    }
}

/// Why a Lisp `put` failed, in GNU's condition vocabulary.
#[derive(Debug)]
pub(super) enum PlistFault {
    /// `(wrong-type-argument symbolp OBJ)`.
    Symbol(Value),
    /// `(wrong-type-argument plistp PLIST)`, fns.c:2726.
    Plistp(Value),
    /// `(circular-list TAIL)`, `FOR_EACH_TAIL`.
    Circular(Value),
}

/// GNU's `FOR_EACH_TAIL` cycle detector (lisp.h:5871-5904), step for step: the
/// tortoise starts at the head and only jumps to TAIL at iteration counts that
/// are powers of two and multiples of `FOR_EACH_TAIL_THRESHOLD`. Values are
/// compared, never retained across an allocation.
pub(super) struct TailWalk {
    tortoise: Value,
    l: usize,
}
impl TailWalk {
    const THRESHOLD: usize = 4096;
    pub(super) fn new(head: Value) -> Self {
        Self { tortoise: head, l: 0 }
    }
    /// After TAIL has advanced one pair: true when it is back at the tortoise.
    pub(super) fn cycle(&mut self, tail: Value) -> bool {
        if tail == self.tortoise {
            return true;
        }
        self.l += 1;
        if self.l & (Self::THRESHOLD - 1) == 0 && self.l.is_power_of_two() {
            self.tortoise = tail;
        }
        false
    }
}

#[cfg(test)]
thread_local! {
    /// The insertions inside a buffer that took the quiet path.
    pub(crate) static QUIET_INTERIOR: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
