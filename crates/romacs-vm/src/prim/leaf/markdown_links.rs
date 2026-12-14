//! Markdown link invisibility and reference-label helpers for
//! `prim::leaf::markdown`.
use super::super::{Fault, Leaf};
use super::R;
use crate::buffer::PropertyEdit;
use crate::coordinates::ByteOffset;
use crate::data;
use crate::markdown;
use crate::store_val::{StoreVal, store_key};
use crate::Value;
use std::collections::HashSet;
use std::ops::Range;

/// Maps byte offsets in a read text slice to buffer byte and character positions.
#[derive(Clone, Copy)]
pub(super) struct SliceMap {
    pub(super) base: i64,
    pub(super) base_byte: usize,
    pub(super) is_ascii: bool,
}

impl SliceMap {
    pub(super) fn char_at(self, vm: &crate::Vm, buffer: Value, byte: usize) -> R<i64> {
        if self.is_ascii {
            let off = i64::try_from(byte - self.base_byte).map_err(|_| Fault::Error("position out of range".into()))?;
            Ok(self.base + off)
        } else {
            vm.char_position(buffer, ByteOffset(byte))
        }
    }
}

/// Visit each maximal run of store key SK within BYTES: one `props_ref_at`
/// lookup when a single store run covers the remainder, else indexed
/// `single_prop_change` skipping over unrelated properties.
pub(super) fn for_each_prop_run(
    body: &crate::text::TextBody,
    bytes: Range<usize>,
    sk: romacs_store::Key,
    mut f: impl FnMut(Range<usize>, Option<&StoreVal>) -> R<()>,
) -> R<()> {
    let props = body.store().props();
    let mut at = bytes.start;
    while at < bytes.end {
        let Some((set, run)) = body.store().props_ref_at(at) else { break };
        let next = if run.end >= bytes.end {
            bytes.end
        } else {
            props.single_prop_change(romacs_store::Dir::Forward, at, bytes.end, sk).0
        };
        f(at..next, set.get(sk).map(|p| &p.value))?;
        at = next;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct LinkInvisSyms {
    link: Value,
    markup: Value,
}

struct LinkInvisEdits {
    invisible: Value,
    put: PropertyEdit,
    remove: Option<PropertyEdit>,
    syms: LinkInvisSyms,
}

pub(super) fn clipped_ranges(ranges: &[Range<usize>], write: &Range<usize>) -> Vec<Range<usize>> {
    ranges
        .iter()
        .filter(|r| r.end > write.start && r.start < write.end)
        .map(|r| r.start.max(write.start)..r.end.min(write.end))
        .collect()
}

pub(super) fn min_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

impl Leaf<'_> {
    /// The link reference definition labels defined in BEG..END of the
    /// current buffer, as normalized strings.
    pub(crate) fn markdown_labels(&mut self, beg: Value, end: Value) -> R<Value> {
        let (beg, end) = self.validate_region(beg, end)?;
        let text = self.markdown_text(beg, end)?;
        let parsed = markdown::spans(&text);
        let mut seen = HashSet::new();
        let mut list = Value::NIL;
        for (_, label) in parsed.labels.into_iter().rev() {
            if seen.insert(label.clone()) {
                let s = self.make_string(label.into_bytes(), true);
                list = self.cons(s, list);
            }
        }
        Ok(list)
    }

    /// Decode a Lisp list of normalized label strings into a lookup set.
    pub(super) fn markdown_label_set(&self, labels: Value) -> R<HashSet<String>> {
        let mut set = HashSet::new();
        let mut tail = labels;
        while let Some((head, rest)) = self.pair(tail) {
            let view = self.string_view(head).map_err(|_| Fault::Wrong("stringp", head))?;
            let text: String = view.chars().filter_map(char::from_u32).collect();
            set.insert(markdown::label_key(&text));
            tail = rest;
        }
        if tail != Value::NIL {
            return Err(Fault::Wrong("listp", labels));
        }
        Ok(set)
    }

    /// Sync `invisible' property `romacs-markdown-link' over WRITE from the
    /// parser-owned LINK_HIDE ranges, writing only what differs and leaving
    /// foreign invisibility values alone. Returns the earliest changed char.
    pub(super) fn markdown_put_link_invisibility(&mut self, link_hide: &[Range<usize>], write: Range<usize>, map: SliceMap, buffer: Value) -> R<Option<i64>> {
        let mut key = self.vm.property_key("invisible");
        if link_hide.is_empty() {
            let Some(k) = key else { return Ok(None) };
            let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) else {
                return Err(Fault::Error("romacs-markdown: not a multibyte buffer".into()));
            };
            if !body.store().props().has_prop_key(store_key(k)) {
                return Ok(None);
            }
        }
        let invisible = self.intern("invisible");
        let link = self.intern("romacs-markdown-link");
        let markup = self.intern("romacs-markdown-markup");
        let mut edits = LinkInvisEdits {
            invisible,
            put: PropertyEdit::Put(invisible, link),
            remove: None,
            syms: LinkInvisSyms { link, markup },
        };
        let mut first: Option<i64> = None;
        let mut cursor = write.start;
        for range in link_hide {
            if cursor < range.start {
                let bytes = (map.base_byte + cursor)..(map.base_byte + range.start);
                first = min_opt(first, self.markdown_apply_link_invis(bytes, false, key, &mut edits, map, buffer)?);
            }
            let bytes = (map.base_byte + range.start)..(map.base_byte + range.end);
            first = min_opt(first, self.markdown_apply_link_invis(bytes, true, key, &mut edits, map, buffer)?);
            if key.is_none() {
                key = self.vm.property_key("invisible");
            }
            cursor = range.end;
        }
        if cursor < write.end {
            let bytes = (map.base_byte + cursor)..(map.base_byte + write.end);
            first = min_opt(first, self.markdown_apply_link_invis(bytes, false, key, &mut edits, map, buffer)?);
        }
        Ok(first)
    }

    /// Apply `romacs-markdown-link' invisibility (HIDE = true) or clear stale
    /// `romacs-markdown-link' (HIDE = false) across BYTES in BUFFER, skipping
    /// matching runs and foreign invisibility values.
    fn markdown_apply_link_invis(
        &mut self,
        bytes: Range<usize>,
        hide: bool,
        key: Option<crate::properties::Key>,
        edits: &mut LinkInvisEdits,
        map: SliceMap,
        buffer: Value,
    ) -> R<Option<i64>> {
        if bytes.start >= bytes.end {
            return Ok(None);
        }
        let runs = match key {
            None if !hide => return Ok(None),
            None => vec![map.char_at(self.vm, buffer, bytes.start)?..map.char_at(self.vm, buffer, bytes.end)?],
            Some(key) => self.markdown_collect_link_invis_edits(bytes, hide, key, edits.syms, map, buffer)?,
        };
        let mut first = None;
        if !runs.is_empty() {
            let edit = if hide {
                &edits.put
            } else {
                edits.remove.get_or_insert_with(|| PropertyEdit::Remove(vec![edits.invisible]))
            };
            for run in runs {
                first = first.or(Some(run.start));
                let (s, e) = (Value::integer(run.start).map_err(Fault::Error)?, Value::integer(run.end).map_err(Fault::Error)?);
                self.markdown_write(edit, s, e, buffer)?;
            }
        }
        Ok(first)
    }

    /// Collect character runs in BYTES of BUFFER whose `invisible' property
    /// needs changing for HIDE. Both absent and explicit nil count as visible.
    fn markdown_collect_link_invis_edits(
        &self,
        bytes: Range<usize>,
        hide: bool,
        key: crate::properties::Key,
        syms: LinkInvisSyms,
        map: SliceMap,
        buffer: Value,
    ) -> R<Vec<Range<i64>>> {
        let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) else {
            return Err(Fault::Error("romacs-markdown: not a multibyte buffer".into()));
        };
        let sk = store_key(key);
        if !body.store().props().has_prop_key(sk) {
            return if hide {
                Ok(vec![map.char_at(self.vm, buffer, bytes.start)?..map.char_at(self.vm, buffer, bytes.end)?])
            } else {
                Ok(Vec::new())
            };
        }
        let mut runs: Vec<Range<i64>> = Vec::new();
        for_each_prop_run(body, bytes, sk, |seg, val| {
            let had = val.map(|v| self.vm.store_pool.resolve(v));
            let needs = if hide {
                had.is_none() || had == Some(Value::NIL) || had == Some(syms.markup)
            } else {
                had == Some(syms.link)
            };
            if needs {
                let from = map.char_at(self.vm, buffer, seg.start)?;
                let to = map.char_at(self.vm, buffer, seg.end)?;
                runs.push(from..to);
            }
            Ok(())
        })?;
        Ok(runs)
    }
}
