//! The current buffer's text, for `prims/fileio.rs` (`insert-file-contents',
//! `write-region'). A child of `prim::leaf`, so it may read `Leaf`'s private
//! `vm`; nothing here can reach a collection point.
//!
//! Every accessor copies data out (owned bytes, plain integers), so no borrowed
//! heap reference crosses an allocation. Buffer TEXT is not a Lisp object: the
//! inserted characters live in the buffer's rope, which the collector does not
//! move. The only Lisp objects the file primitives keep are the strings they
//! store in per-buffer variables (`buffer-file-name`), which the buffer's own
//! `visit_values_but` traces (`forwarded/per_buffer.rs`).
use super::{Fault, Kind, Leaf, Value, data};
use crate::coordinates::{ByteOffset, text_count};
use crate::properties::Key;
use crate::prim::prims::directory::Answer;
use crate::prim::prims::temp_file::Created;
use crate::worker_jobs::{JobTickets, Pool, Stop};
mod stream;
pub(in crate::prim) use stream::{PreparedWrite, STALL_LIMIT, WriteCursor};

/// Keep the system message without the suffix Rust adds for an OS error.
pub(in crate::prim) fn io_text(error: &std::io::Error) -> String {
    let mut text = error.to_string();
    if let Some(end) = text.rfind(" (os error ") {
        text.truncate(end);
    }
    text
}

/// Extract `VisitedModtime` from OS file metadata.
pub(crate) fn metadata_modtime(meta: &std::fs::Metadata) -> crate::forwarded::VisitedModtime {
    use std::os::unix::fs::MetadataExt;
    crate::forwarded::VisitedModtime::Known {
        seconds: meta.mtime(),
        nanos: meta.mtime_nsec(),
        size: Some(meta.len()),
    }
}

/// Stat PATH and classify its current `VisitedModtime`.
pub(crate) fn stat_modtime(path: &std::path::Path) -> crate::forwarded::VisitedModtime {
    match crate::host::metadata(path) {
        Ok(meta) => metadata_modtime(&meta),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => {
            crate::forwarded::VisitedModtime::Missing
        }
        Err(_) => crate::forwarded::VisitedModtime::Unknown,
    }
}

/// Compare a buffer's recorded `VisitedModtime` against PATH on disk, matching
/// GNU `verify-visited-file-modtime` (fileio.c:6121).
pub(crate) fn visited_modtime_matches(state: crate::forwarded::VisitedModtime, path: &std::path::Path) -> bool {
    let actual = stat_modtime(path);
    match (state, actual) {
        (
            crate::forwarded::VisitedModtime::Known { seconds: s, nanos: n, size },
            crate::forwarded::VisitedModtime::Known { seconds, nanos, size: actual_size },
        ) => s == seconds && n == nanos && (size.is_none() || size == actual_size),
        _ => state == actual,
    }
}

/// What GNU's insert/write code reads about `current_buffer` before it acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BufferShape {
    /// Unibyte (`enable-multibyte-characters` nil): a `ByteBuffer`.
    pub unibyte: bool,
    /// `BEG == Z`: the whole buffer, ignoring narrowing, is empty.
    pub empty: bool,
    /// BEGV and ZV as 1-based character positions.
    pub begv: i64,
    pub zv: i64,
    /// Z, 1-based: one past the last character of the widened buffer.
    pub z: i64,
}

/// Move all byte-0 markers between empty buffers when toggling multibyte mode.
fn move_empty_markers(
    from: &mut crate::text::StoreBuf,
    to: &mut crate::text::StoreBuf,
    remove: bool,
) -> std::result::Result<(), Fault> {
    let markers: Vec<_> = from.markers().in_range(0, 0).into_iter()
        .filter_map(|id| Some((id, from.markers().bias(id)?)))
        .collect();
    for (id, bias) in markers {
        if remove {
            let _ = crate::text::apply_store_marker(from, id, None);
        }
        crate::text::apply_store_marker(to, id, Some((0, bias))).map_err(Fault::Error)?;
    }
    Ok(())
}

/// A marker taken out with its buffer's text: its id, its character offset, its bias.
type TakenMarker = (romacs_store::AnchorId, usize, romacs_store::Bias);
/// The markers of the buffer OBJECT, each at its character offset.
fn taken_markers(object: &data::Object) -> crate::Result<Vec<TakenMarker>> {
    let text = crate::text_access::TextRef::of(object)?;
    let store = match object {
        data::Object::Buffer(t) => t.store(),
        data::Object::ByteBuffer(b) => b.store(),
        _ => return Ok(Vec::new()),
    };
    store.markers().between(0, text.len_bytes()).into_iter()
        .map(|(id, at, bias)| Ok((id, text.char_of_byte(ByteOffset(at))?.0, bias)))
        .collect()
}

impl Leaf<'_> {
    /// `ENCODE_FILE`: the host bytes of the file name VALUE.
    pub fn file_name_bytes(&self, value: Value) -> std::result::Result<Vec<u8>, Fault> {
        self.vm.file_name_bytes(value).ok_or_else(|| Fault::Wrong("stringp", value))
    }

    /// A host path owns the bytes returned by `ENCODE_FILE`.
    pub(in crate::prim) fn file_name_path(&self, value: Value) -> std::result::Result<std::path::PathBuf, Fault> {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(self.file_name_bytes(value)?).into())
    }

    /// `DECODE_FILE` keeps ASCII unibyte and preserves invalid bytes as raw characters.
    pub(in crate::prim) fn file_name_value<'a>(&mut self, bytes: impl Into<std::borrow::Cow<'a, [u8]>>) -> Value {
        let bytes = bytes.into();
        if bytes.is_ascii() {
            return self.make_string(bytes.into_owned(), false);
        }
        self.make_string(crate::text::octets_as_multibyte(&bytes).0, true)
    }

    /// Whether the regexp cache already establishes a file name pattern's validity.
    #[inline]
    pub fn file_name_pattern_cached(&self, pattern: Value) -> bool {
        self.vm.file_name_pattern_cached(pattern)
    }

    /// A non-evaluating regexp search: GNU file-name handler selection must
    /// neither fold case nor overwrite the caller's match data.
    pub fn file_name_match(&mut self, pattern: Value, string: Value) -> std::result::Result<Option<usize>, Fault> {
        self.vm.file_name_match(pattern, string)
    }

    /// Case-sensitive regexp search without touching match data, on the
    /// ordinary regexp cache (for `directory-files` filters, so they do not
    /// evict `file-name-handler-alist` patterns from `FileNamePatterns`).
    pub fn string_match_case_sensitive_no_data(&mut self, pattern: Value, string: Value) -> std::result::Result<Option<usize>, Fault> {
        self.vm.string_match_no_data(pattern, string, crate::regexp::Translation::None, None)
    }

    /// BUFFER's visited modtime state and its `buffer-file-name` string.
    pub fn fileio_modtime(&mut self, buffer: Value) -> std::result::Result<(crate::forwarded::VisitedModtime, Option<Value>), Fault> {
        let current = self.current_buffer()?;
        let target = if buffer == Value::NIL { current } else { buffer };
        let state = target.object_index_if().and_then(|i| self.vm.objects.per_buffer(i))
            .ok_or_else(|| Fault::Wrong("bufferp", target))?.modtime;
        // T1 leaf: no callbacks or collection. Restore even on variable errors.
        self.vm.set_buffer_cell(target);
        let symbol = self.intern("buffer-file-name");
        let filename = self.variable_value(symbol).map(|v| v.filter(|&v| matches!(self.kind(v), Kind::String | Kind::Bytes)));
        self.vm.set_buffer_cell(current);
        Ok((state, filename?))
    }

    pub fn fileio_set_modtime(&mut self, state: crate::forwarded::VisitedModtime) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let Some(locals) = self.vm.objects.per_buffer_mut(index) else { unreachable!() };
        locals.modtime = state;
        Ok(())
    }

    pub(crate) fn file_buffer(&mut self, key: &crate::forwarded::VisitKey) -> crate::prim::Out {
        self.quittable(|cx| cx.vm.file_buffer(key))
    }

    pub(crate) fn visit_candidates(&mut self, key: &crate::forwarded::VisitKey) -> std::result::Result<Vec<Value>, Fault> {
        self.quittable(|cx| cx.vm.visit_candidates(key))
    }

    pub(crate) fn visit_name(&self, buffer: Value) -> Option<Vec<u8>> {
        self.vm.visit_name(buffer)
    }

    pub fn visit_truename(&self, buffer: Value) -> Option<Vec<u8>> {
        self.vm.visit_truename(buffer)
    }

    pub(crate) fn visit_with_truename(&mut self, truename: &std::path::Path) -> crate::prim::Out {
        use std::os::unix::ffi::OsStrExt;
        // File locking tries the current buffer before the ordered list.
        let current = self.vm.buffer_cell();
        if self.visit_truename(current).is_some_and(|s| std::path::Path::new(std::ffi::OsStr::from_bytes(&s)) == truename) {
            return Ok(current);
        }
        self.file_buffer(&crate::forwarded::VisitKey::Saved(truename.to_owned()))
    }

    pub(crate) fn indexed_truename(&mut self, field: Value, filename: Value) -> std::result::Result<Option<Value>, Fault> {
        if !self.vm.truename_indexed(self.symbol_slot(field)?) { return Ok(None); }
        if !self.quittable(|cx| cx.vm.has_truenames())? { return Ok(Some(Value::NIL)); }
        let key = self.with_text(filename, |text| crate::forwarded::VisitKey::Truename(text.bytes.to_vec(), text.chars))?;
        self.file_buffer(&key).map(Some)
    }

    pub(crate) fn file_number_buffer(&mut self, variable: Value, value: Value) -> crate::prim::Out {
        for name in ["buffer-list", "buffer-local-value", "equal"] {
            let symbol = self.intern(name);
            if Some(self.symbol_function(symbol)?) != crate::prim::subr_named(name) { return Ok(Value::TRUE); }
        }
        self.quittable(|cx| cx.vm.file_number_buffer(variable, value))
    }

    /// FILE's writes forced to disk.
    pub fn fileio_sync_output(file: &std::fs::File) -> std::io::Result<()> {
        // HOST(escape): forces a file's writes to disk: no inverse
        crate::host::blocking("sync-output", "escape", || file.sync_all())
    }

    /// FILE closed.
    pub fn fileio_close_output(file: std::fs::File) -> std::io::Result<()> {
        crate::host::blocking("close-output", "escape", || crate::host::close_file(file))
    }

    pub fn buffer_shape(&mut self) -> std::result::Result<BufferShape, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let shape = |text: crate::text_access::TextRef<'_>| -> crate::Result<BufferShape> {
            let (begv, zv) = text.bounds()?;
            Ok(BufferShape {
                unibyte: !text.multibyte(),
                empty: text.len_bytes() == 0,
                begv,
                zv,
                z: text.z()?,
            })
        };
        self.vm.text_at(index).and_then(shape).map_err(Fault::Error)
    }

    /// GNU textget: direct property, category fallback, then defaults. Values
    /// are copied out of the rope before interning can grow VM storage.
    fn fileio_text_property(&mut self, at: ByteOffset, key: Key) -> std::result::Result<Value, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let data::Object::Buffer(t) = &self.vm.objects[index] else { return Ok(Value::NIL) };
        let props_at = t.store().props_ref_at(at.0).map(|(s, _)| s);
        let direct = props_at.and_then(|s| s.get(crate::store_val::store_key(key))).map(|p| self.vm.store_pool.resolve(&p.value));
        let category = props_at
            .and_then(|s| s.get(crate::store_val::store_key(Key::CATEGORY)))
            .map_or(Value::NIL, |p| self.vm.store_pool.resolve(&p.value));
        if let Some(value) = direct { return Ok(value) }
        let symbol = key.symbol();
        if self.kind(category) == Kind::Symbol {
            let value = self.vm.symbol_property(category, symbol).map_err(Fault::Error)?;
            if value != Value::NIL { return Ok(value) }
        }
        let aliases = self.intern("char-property-alias-alist");
        let aliases = self.variable_value(aliases)?.unwrap_or(Value::NIL);
        let mut entries = aliases;
        let mut seen_entries = Vec::new();
        while self.kind(entries) == Kind::Cons {
            if seen_entries.contains(&entries) { break }
            seen_entries.push(entries);
            let (entry, tail) = self.vm.cons_pair(entries).map_err(Fault::Error)?;
            entries = tail;
            if self.kind(entry) != Kind::Cons { continue }
            let (property, mut alternatives) = self.vm.cons_pair(entry).map_err(Fault::Error)?;
            if property != symbol { continue }
            let mut seen_alternatives = Vec::new();
            while self.kind(alternatives) == Kind::Cons {
                if seen_alternatives.contains(&alternatives) { break }
                seen_alternatives.push(alternatives);
                let (alias, tail) = self.vm.cons_pair(alternatives).map_err(Fault::Error)?;
                alternatives = tail;
                let Some(alias) = Key::of(alias) else { continue };
                let index = self.vm.buffer_index().map_err(Fault::Error)?;
                if let data::Object::Buffer(t) = &self.vm.objects[index]
                    && let Some(p) = t.store().props_ref_at(at.0).and_then(|(s, _)| s.get(crate::store_val::store_key(alias)))
                {
                    let value = self.vm.store_pool.resolve(&p.value);
                    if value != Value::NIL { return Ok(value) }
                }
            }
            break;
        }
        let defaults = self.intern("default-text-properties");
        let defaults = self.variable_value(defaults)?.unwrap_or(Value::NIL);
        Ok(self.vm.plist_lookup(defaults, symbol))
    }

    pub fn fileio_property_at_point(&mut self, key: Key) -> std::result::Result<Value, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let data::Object::Buffer(t) = &self.vm.objects[index] else { return Ok(Value::NIL) };
        let at = t.point;
        self.fileio_text_property(at, key)
    }

    fn fileio_memq(&self, value: Value, list: Value) -> std::result::Result<bool, Fault> {
        Ok(self.vm.list_values(list).map_err(Fault::Error)?.contains(&value))
    }

    /// GNU `verify_interval_modification`'s insertion boundary checks, including
    /// read-only supplied by a category and selective inhibit-read-only lists.
    pub fn fileio_check_insertion(&mut self, inhibit: Value) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let data::Object::Buffer(t) = &self.vm.objects[index] else { return Ok(()) };
        let at = t.point;
        self.check_insertion_read_only(at, inhibit)
    }

    /// `verify_interval_modification` for an insertion at AT: a `read-only`
    /// character on either side whose property would stick to the new text.
    pub fn check_insertion_read_only(&mut self, at: ByteOffset, inhibit: Value) -> std::result::Result<(), Fault> {
        if inhibit != Value::NIL && self.kind(inhibit) != Kind::Cons { return Ok(()) }
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let data::Object::Buffer(t) = &self.vm.objects[index] else { return Ok(()) };
        let left = (at > t.accessible().start).then(|| ByteOffset(at.0 - 1));
        let right = (at < t.accessible().end).then_some(at);
        let ro = self.intern("read-only");
        let cat = self.intern("category");
        for (pos, front) in [(left, false), (right, true)] {
            let Some(pos) = pos else { continue };
            let value = self.fileio_text_property(pos, Key::READ_ONLY)?;
            if value == Value::NIL || self.fileio_memq(value, inhibit)? { continue }
            let sticky = self.fileio_text_property(pos, if front { Key::FRONT_STICKY } else { Key::REAR_NONSTICKY })?;
            let member = |this: &Self, key| -> std::result::Result<bool, Fault> {
                if sticky == Value::NIL { Ok(false) }
                else if this.kind(sticky) != Kind::Cons { Ok(true) }
                else { this.fileio_memq(key, sticky) }
            };
            let index = self.vm.buffer_index().map_err(Fault::Error)?;
            let data::Object::Buffer(t) = &self.vm.objects[index] else { unreachable!() };
            let direct = t
                .store()
                .props_ref_at(pos.0)
                .and_then(|(s, _)| s.get(crate::store_val::store_key(Key::READ_ONLY)))
                .map_or(Value::NIL, |p| self.vm.store_pool.resolve(&p.value));
            let applies = member(self, ro)? || (direct == Value::NIL && member(self, cat)?);
            if front == applies {
                let condition = self.intern("text-read-only");
                let data = if matches!(self.kind(value), Kind::String | Kind::Bytes) { self.cons(value, Value::NIL) } else { Value::NIL };
                return Err(Fault::Signal(condition, data));
            }
        }
        Ok(())
    }

    /// Insert decoded text at point of the current buffer and leave point
    /// BEFORE it, as `insert-file-contents` does (it inserts into the gap at
    /// PT and never moves PT). BYTES are internal multibyte text when
    /// MULTIBYTE, else octets. Returns the number of characters inserted.
    pub fn insert_before_point(&mut self, bytes: &[u8], multibyte: bool) -> std::result::Result<usize, Fault> {
        let piece = self
            .vm
            .current_text()
            .and_then(|t| t.piece_from_bytes(bytes, multibyte))
            .map_err(Fault::Error)?;
        self.insert_piece_before_point(piece)
    }

    /// Insert a pre-built store PIECE before point (never moving PT), owning
    /// family-marker tracking, display version bump and undo. Returns characters inserted.
    pub fn insert_piece_before_point(&mut self, piece: romacs_store::Piece) -> std::result::Result<usize, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let unmodified = !self.vm.buffer_state(Value::reference(index + 1, 0)).map_err(Fault::Error)?.modified();
        let marks = self.vm.family_record(index);
        let inserted = self.insert_raw_piece_before_point(index, piece);
        self.vm.family_fetch(marks);
        let (inserted, at) = inserted?;
        if inserted > 0 {
            self.vm.display_state.version += 1;
            self.vm.record_insert(index, at, text_count(inserted), unmodified).map_err(Fault::Error)?;
        }
        Ok(inserted)
    }

    fn insert_raw_piece_before_point(&mut self, index: usize, piece: romacs_store::Piece) -> std::result::Result<(usize, i64), Fault> {
        let mut target = self.vm.text_at_mut(index).map_err(Fault::Error)?;
        let at = target.read().point();
        let before = target.read().len_chars();
        target.replace_piece(at..at, piece).map_err(Fault::Error)?;
        target.set_point(at);
        let inserted = target.read().len_chars() - before;
        let pos = target.read().position(at).map_err(Fault::Error)?;
        Ok((inserted, pos))
    }

    /// Allocate a GC-managed `FileChunks` holder for streamed file reads.
    pub fn make_file_chunks(&mut self, piece: romacs_store::Piece) -> Value {
        self.vm.allocate_object(data::Object::FileChunks(Box::new(piece)))
    }

    /// Whether VALUE is a `FileChunks` holder.
    pub fn is_file_chunks(&self, value: Value) -> bool {
        matches!(self.vm.object_if(value), Some(data::Object::FileChunks(_)))
    }

    /// O(1) `(is_ascii, has_newlines)` summary of a `FileChunks` value.
    pub fn file_piece_summary(&self, value: Value) -> Option<(bool, bool)> {
        let Some(data::Object::FileChunks(piece)) = self.vm.object_if(value) else {
            return None;
        };
        Some((piece.is_ascii(), piece.has_newlines()))
    }

    /// Total byte length of a `FileChunks` or string VALUE.
    pub fn file_bytes_len(&self, value: Value) -> std::result::Result<usize, Fault> {
        if let Some(data::Object::FileChunks(piece)) = self.vm.object_if(value) {
            return Ok(piece.len());
        }
        Ok(self.string_view(value)?.bytes().len())
    }

    /// Take the owned `Piece` out of a `FileChunks` value without copying.
    pub fn take_file_chunks(&mut self, value: Value) -> Option<romacs_store::Piece> {
        let index = value.index_if(0)?.checked_sub(1)?;
        if !matches!(self.vm.objects.get(index), Some(data::Object::FileChunks(_))) {
            return None;
        }
        let data::Object::FileChunks(piece) = self.vm.objects.entry_mut(index) else {
            return None;
        };
        Some(std::mem::replace(&mut **piece, romacs_store::Piece::octets(&[])))
    }

    /// Copy the 1 KiB head and optional 15 KiB tail sample from a `FileChunks`
    /// (or unibyte string) value for `set-auto-coding-function`.
    pub fn file_chunks_sample(&self, value: Value, tail: Option<usize>) -> std::result::Result<Vec<u8>, Fault> {
        let Some(data::Object::FileChunks(piece)) = self.vm.object_if(value) else {
            let view = self.string_view(value)?;
            let bytes = view.bytes();
            return Ok(match tail {
                Some(t) => [&bytes[..bytes.len().min(1024)], &bytes[t.min(bytes.len())..bytes.len().min(t.saturating_add(15 * 1024))]].concat(),
                None => bytes.to_vec(),
            });
        };
        let total = piece.len();
        if total == 0 { return Ok(Vec::new()); }
        let Some(tail_start) = tail else {
            return Ok(piece.to_raw_vec());
        };
        let tail_end = total.min(tail_start.saturating_add(15 * 1024));
        let mut out = Vec::with_capacity(1024 + tail_end.saturating_sub(tail_start));
        piece.copy_raw_range(0..total.min(1024), &mut out);
        piece.copy_raw_range(tail_start..tail_end, &mut out);
        Ok(out)
    }

    /// Flatten a `FileChunks` value into a unibyte Lisp string for fallback decoding.
    pub fn file_chunks_into_string(&mut self, value: Value) -> Value {
        self.take_file_chunks(value).map_or(value, |piece| self.make_string(piece.to_raw_vec(), false))
    }

    /// The text properties of decoded STRING (the `charset` runs of a
    /// charset decoder, coding.c `produce_charset`) onto the text just
    /// inserted at point of the current multibyte buffer, byte for byte.
    pub fn fileio_copy_string_properties(&mut self, string: Value) -> std::result::Result<(), Fault> {
        let Some(data::Object::String(s) | data::Object::RawString(s)) = self.vm.object_if(string) else { return Ok(()) };
        if s.properties.is_empty() { return Ok(()) }
        let len = s.bytes().len();
        let (runs, uninterned) = s.properties.clone().into_runs_of_len(len);
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let data::Object::Buffer(t) = self.vm.objects.entry_mut(index) else { return Ok(()) };
        let at = t.point.0;
        t.prop_splice(at..at + len, runs, uninterned);
        Ok(())
    }

    /// GNU `bset_enable_multibyte_characters` on the current buffer while it
    /// holds no text: only the representation changes. A unibyte buffer holds
    /// no markers, so the empty multibyte buffer, whose markers and overlays
    /// all stay at BEG, is held aside until the toggle back.
    pub fn fileio_set_multibyte_flag(&mut self, multibyte: bool) -> std::result::Result<(), Fault> {
        if !multibyte { self.fileio_refuse_shared()?; }
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let replacement = match &self.vm.objects[index] {
            data::Object::Buffer(t) if !multibyte => {
                if t.len_bytes() != 0 {
                    return Err(Fault::unsupported("insert-file-contents unibyte toggle of a buffer with text"));
                }
                let (mut b, _) = t.binary();
                b.case_tables = t.case_tables;
                b.local_keymap = t.local_keymap;
                // Its markers, all at its start, live in the unibyte buffer
                // meanwhile; the held buffer keeps its overlays. Its
                // per-buffer values and Lisp locals live only in the unibyte
                // buffer, which the toggle back takes them from: a copy held
                // aside would keep alive what a local then dropped.
                let mut held = t.clone();
                b.per_buffer = std::mem::take(&mut held.per_buffer);
                move_empty_markers(held.store_mut(), b.store_mut(), true)?;
                b.held = Some(held);
                data::Object::ByteBuffer(Box::new(b))
            }
            data::Object::ByteBuffer(b) if multibyte => {
                if !b.is_empty() {
                    return Err(Fault::unsupported("insert-file-contents multibyte toggle of a buffer with text"));
                }
                let mut a: crate::annotations::AnnotatedBuffer = match &b.held {
                    Some(held) => (**held).clone(),
                    // The buffer is empty: nothing grows.
                    None => crate::text::Text::decode_binary(b).map_err(Fault::Error)?.0.into(),
                };
                let mut from = b.store().clone();
                move_empty_markers(&mut from, a.store_mut(), false)?;
                a.state = b.state.clone();
                a.per_buffer = b.per_buffer.clone();
                a.case_tables = b.case_tables;
                a.local_keymap = b.local_keymap;
                a.syntax_table = b.syntax_table;
                a.category_table = b.category_table;
                data::Object::Buffer(Box::new(a))
            }
            _ => return Ok(()),
        };
        let conses = self.vm.conses.with_regions(&self.vm.regions);
        self.vm.objects.treesit_toggle_held(index, self.vm.buffer_cell(), replacement, conses);
        Ok(())
    }

    /// `fileio_set_multibyte_flag` to unibyte for good, as visiting by a
    /// for-unibyte coding leaves the buffer: the parsers its held multibyte
    /// text kept are deleted (`treesit_retire_held`).
    pub fn fileio_commit_unibyte(&mut self) -> std::result::Result<(), Fault> {
        self.fileio_set_multibyte_flag(false)?;
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        self.vm.objects.treesit_retire_held(index, self.vm.buffer_cell());
        Ok(())
    }

    /// The coding decision's exchange (fileio.c:5044 `insert_from_gap_1`):
    /// the file's BYTES (`FileChunks`, a unibyte string, or nil for none)
    /// read at point become the current buffer's unibyte text. Text a
    /// change hook inserted since the read began stays around them as its
    /// bytes, point before them; `decide_coding_unwind` takes all back.
    pub fn fileio_fill_decision(&mut self, bytes: Value) -> std::result::Result<(), Fault> {
        let kept = if self.buffer_shape()?.empty { None } else { Some(self.fileio_take_bytes()?) };
        self.fileio_set_multibyte_flag(false)?;
        let file = match (bytes, self.take_file_chunks(bytes)) {
            (Value::NIL, _) => None,
            (_, Some(piece)) => Some(piece),
            (_, None) => Some(romacs_store::Piece::octets(self.string_view(bytes)?.bytes())),
        };
        let Some((mut text, at, markers)) = kept else {
            return file.map_or(Ok(()), |piece| self.fileio_fill_piece(piece));
        };
        text.splice(at..at, file.map(|piece| piece.to_raw_vec()).unwrap_or_default());
        self.fileio_fill_raw(&text)?;
        self.fileio_place(at, &markers)
    }

    /// Point at byte AT of the current unibyte buffer, and each of MARKERS
    /// back at its character offset, as GNU's toggle leaves a marker's
    /// charpos (clipped to the text): the decision's functions see them
    /// unmoved, and `decide_coding_unwind` takes them to BEG.
    fn fileio_place(&mut self, at: usize, markers: &[TakenMarker]) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        self.vm.text_at_mut(index).map(|mut t| t.set_point(ByteOffset(at))).map_err(Fault::Error)?;
        let data::Object::ByteBuffer(b) = self.vm.objects.entry_mut(index) else { return Ok(()) };
        let len = b.len_bytes();
        for &(id, offset, bias) in markers {
            crate::text::apply_store_marker(b.store_mut(), id, Some((offset.min(len), bias))).map_err(Fault::Error)?;
        }
        Ok(())
    }

    /// The unibyte toggle's refusal of a multibyte current buffer that
    /// shares its text, before anything changes (ledger/divergences/VM2-INDIRECT1.md).
    pub fn fileio_refuse_shared(&mut self) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        match &self.vm.objects[index] {
            data::Object::Buffer(t) if t.base != Value::NIL || !t.indirect.is_empty() =>
                Err(Fault::unsupported("insert-file-contents unibyte toggle of a buffer sharing its text")),
            _ => Ok(()),
        }
    }

    /// The current buffer's text taken out whole as its bytes, the internal
    /// ones of a multibyte buffer, with point's byte offset in them and its
    /// markers at their character offsets.
    fn fileio_take_bytes(&mut self) -> std::result::Result<(Vec<u8>, usize, Vec<TakenMarker>), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let markers = taken_markers(&self.vm.objects[index]).map_err(Fault::Error)?;
        let at = self.vm.text_at(index).map(|t| t.point().0).map_err(Fault::Error)?;
        let text = match self.fileio_take_piece()? {
            crate::text_access::TakenBufferText::Multibyte(bytes) => bytes,
            crate::text_access::TakenBufferText::Unibyte(piece) => piece.to_raw_vec(),
        };
        Ok((text, at, markers))
    }

    /// GNU `insert_from_gap_1` into the empty current unibyte buffer from a store PIECE.
    pub fn fileio_fill_piece(&mut self, piece: romacs_store::Piece) -> std::result::Result<(), Fault> {
        self.vm.current_text_mut().and_then(|mut t| t.fill_raw_piece(piece)).map_err(Fault::Error)
    }

    /// `decide_coding_unwind`'s zero-copy text extraction: returns either a
    /// unibyte `Piece` or multibyte internal bytes.
    pub fn fileio_take_piece(&mut self) -> std::result::Result<crate::text_access::TakenBufferText, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let marks = self.vm.family_record(index);
        let taken = self.vm.text_at_mut(index).and_then(|mut t| t.take_piece_or_internal());
        self.vm.family_fetch(marks);
        taken.map_err(Fault::Error)
    }

    /// GNU `insert_from_gap_1` into the empty current unibyte buffer: BYTES
    /// become its text with point at BEG, recording neither a modification
    /// nor undo (`decide_coding_unwind` takes them back).
    pub fn fileio_fill_raw(&mut self, bytes: &[u8]) -> std::result::Result<(), Fault> {
        self.vm.current_text_mut().and_then(|mut t| t.fill_raw(bytes)).map_err(Fault::Error)
    }

    /// Widen and empty the current buffer (markers and point return to BEG,
    /// properties go) without recording a modification or flattening text.
    pub fn fileio_clear(&mut self) -> std::result::Result<(), Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        let marks = self.vm.family_record(index);
        let cleared = self.vm.text_at_mut(index).and_then(|mut t| t.clear_unmodified());
        self.vm.family_fetch(marks);
        cleared.map_err(Fault::Error)
    }

    /// Convert a primitive [`Fault`] into its Lisp `(condition, data)` signal pair.
    pub fn fault_to_signal(&mut self, fault: Fault) -> (Value, Value) {
        self.vm.fault(fault)
    }

    /// GNU `bset_<field> (current_buffer, VALUE)` for a per-buffer C variable.
    pub fn bset(&mut self, name: &str, value: Value) -> std::result::Result<(), Fault> {
        self.vm.bset_current(name, value)
    }
}

impl super::job_wait::Parked for Answer {
    const SITE: &'static str = "directory";
    const WAITING: &'static str = "Reading directory";
    fn waits(vm: &mut crate::Vm) -> &mut JobTickets<Self> {
        &mut vm.directory_jobs
    }
    fn finish(self, cx: &mut Leaf<'_>, args: &[Value]) -> crate::prim::Next {
        self.resume(cx, args)
    }
}

impl super::job_wait::Parked for Created {
    const SITE: &'static str = "make-temp-file";
    const WAITING: &'static str = "Creating temporary file";
    fn commits(args: &[Value]) -> bool { args[3].integer_value() != Some(0) }
    fn waits(vm: &mut crate::Vm) -> &mut JobTickets<Self> {
        &mut vm.temp_file_jobs
    }
    fn finish(self, cx: &mut Leaf<'_>, args: &[Value]) -> crate::prim::Next {
        self.resume(cx, args)
    }
}

impl Leaf<'_> {
    pub(crate) fn can_park_file_io(&self) -> bool {
        self.vm.may_park() && self.vm.turn_blocks_at().is_none()
            && !self.vm.isolate_has_parent() && crate::host::mode() == crate::host::Mode::Off
    }

    /// Directory scans and temporary names use separate pools. Even a
    /// blocked volume on every scan thread must leave a local create free.
    pub(crate) fn directory_job(&mut self, work: impl FnOnce(Stop<'_>) -> Answer + Send + 'static,
                                args: &[Value]) -> crate::prim::Next {
        static POOL: std::sync::OnceLock<Option<Pool>> = std::sync::OnceLock::new();
        self.file_job(POOL.get_or_init(|| Pool::new("directory", 2)).as_ref(), work, Answer::failed, args)
    }

    pub(crate) fn temp_file_job(&mut self, work: impl FnOnce(Stop<'_>) -> Created + Send + 'static,
                                args: &[Value]) -> crate::prim::Next {
        static POOL: std::sync::OnceLock<Option<Pool>> = std::sync::OnceLock::new();
        self.file_job(POOL.get_or_init(|| Pool::new("temp-file", 1)).as_ref(), work, Created::failed, args)
    }

    fn file_job<T: super::job_wait::Parked>(&mut self, pool: Option<&Pool>,
                                            work: impl FnOnce(Stop<'_>) -> T + Send + 'static,
                                            failed: fn() -> T, args: &[Value]) -> crate::prim::Next {
        let pool = pool.ok_or_else(|| Fault::Error(format!("{}: worker unavailable", T::WAITING)))?;
        let ticket = pool.start(work, failed).map_err(|error| Fault::Error(format!("{}: {error}", T::WAITING)))?;
        self.job_park(ticket, args)
    }

    /// PATTERN when a directory worker can match it (`table_free_pattern`).
    pub(crate) fn directory_pattern(&self, pattern: Value) -> Option<Box<romacs_regex::CompiledPattern>> {
        self.vm.table_free_pattern(pattern)
    }
}
