//! Native Org-mode VM primitives bridging `crate::org` and `TextBody.org`
//! to Emacs Lisp with zero `unsafe`, zero full-buffer copies on indexing,
//! and strict `native_poll` quit responsiveness.
#![forbid(unsafe_code)]

mod ast;
mod fontify;
mod objects;
mod parse;
mod presentation;
mod query;
mod syms;
mod window;

#[cfg(test)]
mod org_prim_tests;

use std::ops::Range;

use super::{Fault, Leaf};
use crate::Value;
use crate::buffer::bulk_runs::{ChunkControl, ChunkVisitError, for_each_text_chunk};
use crate::coordinates::CharOffset;
use crate::data;
use crate::org::{self, FaceKind, FontifyOptions};
use crate::store_val::store_key;

pub(super) type R<T> = std::result::Result<T, Fault>;
type SyncSplit<T> = (T, Option<Range<usize>>, Option<Range<usize>>);

/// Stride between `native_poll()` checks in node/run allocation loops.
pub(super) const POLL_STRIDE: usize = 256;

/// Decoded buffer-local Org configuration passed from Lisp via `CONFIG`.
pub(super) struct OrgPrimConfig {
    pub(super) org: org::Config,
    pub(super) faces: [Value; FaceKind::ALL.len()],
    pub(super) mouse_map: Value,
    pub(super) archive_tag: String,
    pub(super) footnote_section: Option<String>,
    pub(super) headline_deferred: Value,
    pub(super) data_deferred: Value,
    pub(super) link_abbrevs: Vec<(String, String)>,
}

/// Floor `pos` down to the nearest character boundary in `text` (O(1) for ASCII).
#[inline]
pub(super) fn align_byte_floor(text: &romacs_store::Text, pos: usize) -> usize {
    let mut p = pos.min(text.len_bytes());
    if text.is_ascii() {
        return p;
    }
    while p > 0 && !text.is_boundary(p) {
        p -= 1;
    }
    p
}

/// Ceil `pos` up to the nearest character boundary in `text` (O(1) for ASCII).
#[inline]
pub(super) fn align_byte_ceil(text: &romacs_store::Text, pos: usize) -> usize {
    let len = text.len_bytes();
    let mut p = pos.min(len);
    if text.is_ascii() {
        return p;
    }
    while p < len && !text.is_boundary(p) {
        p += 1;
    }
    p
}

impl Leaf<'_> {
    /// Sync `TextBody.org` on multibyte `buffer` using zero-copy chunk streaming,
    /// run `f(&index, body)`, and drain all pending unfontify damage.
    pub(super) fn org_synced<T>(
        &mut self,
        buffer: Value,
        f: impl FnOnce(&org::Index, &crate::text::TextBody) -> R<(T, Range<usize>)>,
    ) -> R<T> {
        let (res, left, right) = self.org_sync_inner(buffer, false, f)?;
        if let Some(r) = left {
            self.org_unfontify(buffer, r)?;
        }
        if let Some(r) = right {
            self.org_unfontify(buffer, r)?;
        }
        Ok(res)
    }

    /// Sync `TextBody.org` for fontification planning: unfontify damage outside
    /// the planned write range immediately, and keep damage inside `write_range`
    /// pending on `Index` until each chunk's `write_silent_prop_runs` commits.
    pub(super) fn org_synced_for_fontify<T>(
        &mut self,
        buffer: Value,
        f: impl FnOnce(&org::Index, &crate::text::TextBody) -> R<(T, Range<usize>)>,
    ) -> R<T> {
        let (res, left, right) = self.org_sync_inner(buffer, true, f)?;
        if let Some(r) = left {
            self.org_unfontify(buffer, r)?;
        }
        if let Some(r) = right {
            self.org_unfontify(buffer, r)?;
        }
        Ok(res)
    }

    fn org_sync_inner<T>(
        &mut self,
        buffer: Value,
        retain_written: bool,
        f: impl FnOnce(&org::Index, &crate::text::TextBody) -> R<(T, Range<usize>)>,
    ) -> R<SyncSplit<T>> {
        let stop = self.vm.native_stop();
        let (result, left, right) = {
            let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) else {
                return Err(Fault::Error("romacs-org: multibyte buffer required".into()));
            };
            let mut index = body.org.borrow_mut();
            let was_built = index.built();
            let len_bytes = body.len_bytes();
            let text = body.store_text();
            let mut quit_hit = false;
            let changed = index.sync(len_bytes, &mut |range, visit| {
                if quit_hit || range.start >= range.end {
                    return;
                }
                let aligned = align_byte_floor(text, range.start)..align_byte_ceil(text, range.end);
                let res = for_each_text_chunk(text, aligned, Some(&stop), |chunk_start, bytes| {
                    let s = range.start.saturating_sub(chunk_start).min(bytes.len());
                    let e = range.end.saturating_sub(chunk_start).min(bytes.len());
                    if s < e && !visit(&bytes[s..e]) {
                        ChunkControl::Stop
                    } else {
                        ChunkControl::Continue
                    }
                });
                if res == Err(ChunkVisitError::Quit) {
                    quit_hit = true;
                }
            });
            if quit_hit {
                index.mark_sync_interrupted(was_built, len_bytes);
                drop(index);
                self.vm.native_poll()?;
                return Err(Fault::Error("romacs-org: interrupted during index sync".into()));
            }
            if was_built && let Some(d) = changed {
                index.note_pending_unfontify(d);
            }
            let (res, written) = f(&index, body)?;
            let (l, r) = if retain_written {
                index.split_pending_unfontify_outside(written)
            } else {
                (index.take_pending_unfontify(), None)
            };
            (res, l, r)
        };
        Ok((result, left, right))
    }

    /// Drop JIT Lock's `'fontified` mark over a byte range outside the window
    /// currently being fontified (cache invalidation: no edit hooks, no undo).
    fn org_unfontify(&mut self, buffer: Value, range: Range<usize>) -> R<()> {
        if range.is_empty() {
            return Ok(());
        }
        let Some(key) = self.vm.property_key("fontified") else {
            return Ok(());
        };
        let data::Object::Buffer(body) = self.object_mut(buffer)? else {
            return Ok(());
        };
        let len = body.len_bytes();
        let clamped = range.start.min(len)..range.end.min(len);
        if clamped.start < clamped.end && body.prop_remove(clamped, &[store_key(key)]) {
            body.state.record_change(false);
            body.state.modification.keep_unmodified();
            self.vm.display_state.version += 1;
        }
        Ok(())
    }

    /// Require a live multibyte current buffer with modification hooks inhibited
    /// and undo disabled (as established by `with-silent-modifications`).
    pub(super) fn org_silent_buffer(&mut self) -> R<Value> {
        let buffer = self.current_buffer()?;
        match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) if b.state.live => {}
            Some(data::Object::Buffer(_)) => return Err(Fault::Error("Selecting deleted buffer".into())),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        }
        let inhibit = self.intern("inhibit-modification-hooks");
        if self.variable_value(inhibit)?.is_none_or(|v| v == Value::NIL) || self.vm.keeps_undo(buffer)? {
            return Err(Fault::Error(
                "romacs-org--fontify-region requires `with-silent-modifications'".into(),
            ));
        }
        Ok(buffer)
    }

    /// Require a live multibyte current buffer.
    pub(super) fn org_multibyte_buffer(&mut self) -> R<Value> {
        let buffer = self.current_buffer()?;
        match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) if b.state.live => Ok(buffer),
            Some(data::Object::Buffer(_)) => Err(Fault::Error("Selecting deleted buffer".into())),
            _ => Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        }
    }

    /// Convert a 1-based Lisp integer or marker position in `buffer` to a byte offset.
    pub(super) fn org_pos_to_byte(&self, buffer: Value, pos: Value) -> R<usize> {
        let char_pos = if let Some(n) = pos.integer_value() {
            n
        } else if let Some(n) = self.marker_position(pos) {
            n
        } else {
            return Err(Fault::Wrong("integer-or-marker-p", pos));
        };
        let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) else {
            return Err(Fault::Error("romacs-org: multibyte buffer required".into()));
        };
        let off = usize::try_from((char_pos - 1).max(0)).unwrap_or(0).min(body.len_chars());
        body.byte_of_char(CharOffset(off)).map(|b| b.0).map_err(Fault::Error)
    }

    /// Poll `native_poll()` when a pure scanner reports [`org::OrgInterrupted`].
    pub(super) fn org_handle_interrupted(&mut self) -> Fault {
        if let Err(f) = self.vm.native_poll() {
            return f;
        }
        Fault::Error("romacs-org: interrupted".into())
    }

    /// Decode `CONFIG` vector or `nil` into [`OrgPrimConfig`].
    pub(super) fn org_decode_config(&mut self, config: Value, need_faces: bool) -> R<OrgPrimConfig> {
        let faces = if need_faces {
            let mut f = FaceKind::ALL.map(|k| self.intern(k.name()));
            let kw = self.intern(":strike-through");
            f[FaceKind::StrikeThrough.index()] = self.list(&[kw, Value::TRUE]);
            f
        } else {
            [Value::NIL; FaceKind::ALL.len()]
        };
        let mut out = OrgPrimConfig {
            org: org::Config::default(),
            faces,
            mouse_map: Value::NIL,
            archive_tag: "ARCHIVE".to_owned(),
            footnote_section: Some("Footnotes".to_owned()),
            headline_deferred: Value::NIL,
            data_deferred: Value::NIL,
            link_abbrevs: Vec::new(),
        };
        if config == Value::NIL {
            return Ok(out);
        }
        let slots = self.vector_values(config)?;
        self.org_apply_config_slots(&mut out, &slots, need_faces)?;
        Ok(out)
    }

    fn org_apply_config_slots(
        &mut self,
        out: &mut OrgPrimConfig,
        slots: &[Value],
        need_faces: bool,
    ) -> R<()> {
        if let Some(&v) = slots.first() && v != Value::NIL { out.org.todo_keywords = self.org_string_list(v)?; }
        if let Some(&v) = slots.get(1) && v != Value::NIL { out.org.done_keywords = self.org_string_list(v)?; }
        if let Some(&v) = slots.get(2) && v != Value::NIL { out.org.link_types = self.org_string_list(v)?; }
        if let Some(&v) = slots.get(3) && let Some(bits) = v.integer_value() { out.org.options = decode_fontify_options(bits); }
        if need_faces && let Some(&v) = slots.get(4) && v != Value::NIL {
            for (dst, &src) in out.faces.iter_mut().zip(self.vector_values(v)?.iter()) {
                if src != Value::NIL { *dst = src; }
            }
        }
        if let Some(&v) = slots.get(5) { out.mouse_map = v; }
        if let Some(&v) = slots.get(6) && v != Value::NIL { out.archive_tag = self.string_text(v)?; }
        if let Some(&v) = slots.get(7) {
            out.footnote_section = if v == Value::NIL { None } else { Some(self.string_text(v)?) };
        }
        if let Some(&v) = slots.get(8) { out.headline_deferred = v; }
        if let Some(&v) = slots.get(9) && v != Value::NIL { out.link_abbrevs = self.org_string_alist(v)?; }
        if let Some(&v) = slots.get(10) { out.data_deferred = v; }
        Ok(())
    }

    fn org_string_alist(&mut self, list: Value) -> R<Vec<(String, String)>> {
        let items = self.list_elements(list)?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Some((k, v)) = self.pair(item)
                && let (Ok(ks), Ok(vs)) = (self.string_text(k), self.string_text(v))
            {
                out.push((ks, vs));
            }
        }
        Ok(out)
    }

    fn org_string_list(&mut self, list: Value) -> R<Vec<String>> {
        let items = self.list_elements(list)?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Ok(s) = self.string_text(item) {
                out.push(s);
            }
        }
        Ok(out)
    }
}

/// Copy ONLY `range` bytes from `text` via zero-copy chunk streaming into a `Vec<u8>`.
pub(super) fn read_byte_slice(
    text: &romacs_store::Text,
    range: Range<usize>,
    stop: Option<&crate::quit::NativeStop>,
) -> R<Vec<u8>> {
    if range.start >= range.end {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(range.end - range.start);
    match for_each_text_chunk(text, range, stop, |_, bytes| {
        out.extend_from_slice(bytes);
        ChunkControl::Continue
    }) {
        Ok(_) => Ok(out),
        Err(ChunkVisitError::Quit) => Err(Fault::Error("romacs-org: interrupted while reading slice".into())),
        Err(ChunkVisitError::Range) => Err(Fault::Error("romacs-org: invalid byte range".into())),
    }
}

fn decode_fontify_options(bits: i64) -> FontifyOptions {
    let mut opts = FontifyOptions::NONE;
    if (bits & (1 << 0)) != 0 { opts = opts.union(FontifyOptions::HIDE_LEADING_STARS); }
    if (bits & (1 << 1)) != 0 { opts = opts.union(FontifyOptions::HIDE_EMPHASIS_MARKERS); }
    if (bits & (1 << 2)) != 0 { opts = opts.union(FontifyOptions::LINK_DESCRIPTIVE); }
    if (bits & (1 << 3)) != 0 { opts = opts.union(FontifyOptions::FONTIFY_QUOTE_AND_VERSE); }
    if (bits & (1 << 4)) != 0 { opts = opts.union(FontifyOptions::FONTIFY_DONE_HEADLINE); }
    if (bits & (1 << 5)) != 0 { opts = opts.union(FontifyOptions::FONTIFY_TODO_HEADLINE); }
    if (bits & (1 << 6)) != 0 { opts = opts.union(FontifyOptions::FONTIFY_WHOLE_HEADING_LINE); }
    if (bits & (1 << 7)) != 0 { opts = opts.union(FontifyOptions::FONTIFY_WHOLE_BLOCK_DELIMITER); }
    if (bits & (1 << 8)) != 0 { opts = opts.union(FontifyOptions::PRESENTATION); }
    opts
}
