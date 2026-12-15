//! Markdown link invisibility and reference-label helpers for
//! `prim::leaf::markdown`.
use super::super::{Fault, Leaf};
use super::R;
use crate::buffer::PropertyEdit;
use crate::coordinates::ByteOffset;
use crate::data;
use crate::markdown;
use crate::properties::Key;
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

    fn char_range(self, vm: &crate::Vm, buffer: Value, bytes: &Range<usize>) -> R<Range<i64>> {
        Ok(self.char_at(vm, buffer, bytes.start)?..self.char_at(vm, buffer, bytes.end)?)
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

struct LinkInvisEdits {
    invisible: Key,
    link: Value,
    markup: Value,
    put: PropertyEdit,
    remove: Option<PropertyEdit>,
    runs: Vec<Range<i64>>,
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

    /// Sync the `invisible` property with the parser's `link_hide` ranges.
    /// Leave foreign values alone and return the earliest changed character.
    pub(super) fn markdown_put_link_invisibility(&mut self, link_hide: &[Range<usize>], write: Range<usize>, map: SliceMap, buffer: Value) -> R<Option<i64>> {
        let invisible = if link_hide.is_empty() {
            let Some(key) = self.vm.property_key("invisible") else { return Ok(None) };
            if self.markdown_body_with_invisibility(buffer, key)?.is_none() {
                return Ok(None);
            }
            key
        } else {
            self.vm.intern_property_key("invisible")
        };
        let link = self.intern("romacs-markdown-link");
        let mut edits = LinkInvisEdits {
            invisible,
            link,
            markup: self.intern("romacs-markdown-markup"),
            put: PropertyEdit::Put(invisible.symbol(), link),
            remove: None,
            runs: Vec::new(),
        };
        let mut first = None;
        let mut cursor = write.start;
        for range in link_hide {
            if cursor < range.start {
                let bytes = (map.base_byte + cursor)..(map.base_byte + range.start);
                first = min_opt(first, self.markdown_apply_link_invis(bytes, false, &mut edits, map, buffer)?);
            }
            let bytes = (map.base_byte + range.start)..(map.base_byte + range.end);
            first = min_opt(first, self.markdown_apply_link_invis(bytes, true, &mut edits, map, buffer)?);
            cursor = range.end;
        }
        if cursor < write.end {
            let bytes = (map.base_byte + cursor)..(map.base_byte + write.end);
            first = min_opt(first, self.markdown_apply_link_invis(bytes, false, &mut edits, map, buffer)?);
        }
        Ok(first)
    }

    fn markdown_body_with_invisibility(&self, buffer: Value, key: Key) -> R<Option<&crate::text::TextBody>> {
        let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) else {
            return Err(Fault::Error("romacs-markdown: not a multibyte buffer".into()));
        };
        Ok(body.store().props().has_prop_key(store_key(key)).then_some(body))
    }

    /// Collect changes before writing so adjacent property runs stay distinct.
    /// Both absent and explicit nil count as visible.
    fn markdown_apply_link_invis(
        &mut self,
        bytes: Range<usize>,
        hide: bool,
        edits: &mut LinkInvisEdits,
        map: SliceMap,
        buffer: Value,
    ) -> R<Option<i64>> {
        if bytes.is_empty() {
            return Ok(None);
        }
        let whole;
        let runs = if let Some(body) = self.markdown_body_with_invisibility(buffer, edits.invisible)? {
            edits.runs.clear();
            for_each_prop_run(body, bytes, store_key(edits.invisible), |seg, val| {
                let had = val.map_or(Value::NIL, |v| self.vm.store_pool.resolve(v));
                let needs = if hide {
                    had == Value::NIL || had == edits.markup
                } else {
                    had == edits.link
                };
                if needs {
                    edits.runs.push(map.char_range(self.vm, buffer, &seg)?);
                }
                Ok(())
            })?;
            edits.runs.as_slice()
        } else if hide {
            whole = map.char_range(self.vm, buffer, &bytes)?;
            std::slice::from_ref(&whole)
        } else {
            return Ok(None);
        };
        let Some(first) = runs.first() else { return Ok(None) };
        let edit = if hide {
            &edits.put
        } else {
            edits.remove.get_or_insert_with(|| PropertyEdit::Remove(vec![edits.invisible.symbol()]))
        };
        for run in runs {
            let start = Value::integer(run.start).map_err(Fault::Error)?;
            let end = Value::integer(run.end).map_err(Fault::Error)?;
            self.markdown_write(edit, start, end, buffer)?;
        }
        Ok(Some(first.start))
    }
}
