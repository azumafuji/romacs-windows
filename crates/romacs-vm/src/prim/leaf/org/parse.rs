//! Pure-Rust iterative full/region Org AST builder (`romacs-org--parse-region`).
#![forbid(unsafe_code)]

use std::ops::Range;

use super::ast::HeadlineSpec;
use super::syms::{
    OrgSyms, SLOT_BEGIN, SLOT_CONTENTS_BEGIN, SLOT_CONTENTS_END, SLOT_END, SLOT_PARENT,
    SLOT_POST_BLANK, SliceView, first_non_blank_in,
};
use super::{OrgPrimConfig, POLL_STRIDE, R, align_byte_ceil, read_byte_slice};
use crate::buffer::bulk_runs::ByteCharMapper;
use crate::org::OrgPoll;
use crate::org::elements::{
    Element, ElementKind, GreaterBlockKind, line_bounds, parse_headline, skip_indent, trim_end_ws,
};
use crate::org::scanner::{RangeStart, parse_elements_in_range};
use crate::org::scanner_cache::ScanCache;
use crate::prim::{Fault, Leaf};
use crate::{Value, data};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Granularity {
    Headline,
    GreaterElement,
    Element,
    Object,
}

enum SectionResult {
    Fallback,
    Empty,
    Built(Value),
}

struct ParseCtx<'a> {
    buffer: Value,
    text: &'a romacs_store::Text,
    syms: OrgSyms,
    cfg: &'a OrgPrimConfig,
    gran: Granularity,
    nodes_built: usize,
}

struct HeadingSpan {
    beg: usize,
    end: usize,
    level: u8,
    line_end: usize,
}

impl Leaf<'_> {
    /// `(romacs-org--parse-region BEG END GRANULARITY CONFIG)`: build an
    /// `org-data` tree directly in Rust over `[beg, end)`.
    pub(crate) fn org_parse_region(
        &mut self,
        beg: Value,
        end: Value,
        granularity: Value,
        config: Value,
    ) -> R<Value> {
        let buffer = self.org_multibyte_buffer()?;
        let (beg_c, end_c) = self.validate_region(beg, end)?;
        let gran = self.decode_granularity(granularity)?;
        let cfg = self.org_decode_config(config, false)?;
        let syms = OrgSyms::resolve(self);
        let (store_text, doc_len, beg_b, end_b) = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => {
                let text = b.store_text().clone();
                let (sb, eb) = {
                    let mut m = ByteCharMapper::new(&text);
                    (m.byte_of_char(beg_c), m.byte_of_char(end_c))
                };
                (text, b.len_bytes(), sb, eb)
            }
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        let headings = self.org_collect_parse_headings(buffer, beg_b..end_b, doc_len)?;
        let mut mapper = ByteCharMapper::new(&store_text);
        let Some(root) = self.org_build_org_data_node(buffer, &store_text, &mut mapper, &syms, &cfg, beg_b..end_b, Value::NIL)? else {
            return Ok(syms.fallback);
        };
        let mut pctx = ParseCtx { buffer, text: &store_text, syms, cfg: &cfg, gran, nodes_built: 0 };
        self.org_assemble_tree(&mut pctx, &mut mapper, beg_b..end_b, &headings, root)
    }

    fn org_assemble_tree(
        &mut self,
        pctx: &mut ParseCtx<'_>,
        mapper: &mut ByteCharMapper<'_>,
        region: Range<usize>,
        headings: &[HeadingSpan],
        root: Value,
    ) -> R<Value> {
        let mut root_kids: Vec<Value> = Vec::new();
        let first_h = headings.first().map_or(region.end, |h| h.beg);
        if pctx.gran != Granularity::Headline && region.start < first_h {
            match self.org_parse_section(pctx, mapper, region.start..first_h, RangeStart::Document, root)? {
                SectionResult::Fallback => return Ok(pctx.syms.fallback),
                SectionResult::Empty => {}
                SectionResult::Built(sec) => root_kids.push(sec),
            }
        }
        let mut stack: Vec<(u8, Value, Vec<Value>)> = Vec::new();
        for (idx, h) in headings.iter().enumerate() {
            self.org_parse_poll(&mut pctx.nodes_built)?;
            self.org_pop_stack_to(&mut stack, &mut root_kids, h.level)?;
            let parent = stack.last().map_or(root, |&(_, p, _)| p);
            let next_h = headings.get(idx + 1).map_or(region.end, |n| n.beg).min(h.end);
            let Some((hl_node, kids)) = self.org_parse_heading_entry(pctx, mapper, h, region.end, next_h, parent)? else {
                return Ok(pctx.syms.fallback);
            };
            stack.push((h.level, hl_node, kids));
        }
        self.org_pop_stack_to(&mut stack, &mut root_kids, 0)?;
        let root_list = root_kids.into_iter().rev().fold(Value::NIL, |a, v| self.cons(v, a));
        self.org_set_node_children(root, root_list)?;
        Ok(root)
    }

    fn org_pop_stack_to(
        &mut self,
        stack: &mut Vec<(u8, Value, Vec<Value>)>,
        root_kids: &mut Vec<Value>,
        min_level: u8,
    ) -> R<()> {
        while stack.last().is_some_and(|&(top, _, _)| top >= min_level) {
            if let Some((_, node, kids)) = stack.pop() {
                let list = kids.into_iter().rev().fold(Value::NIL, |a, v| self.cons(v, a));
                self.org_set_node_children(node, list)?;
                match stack.last_mut() {
                    Some((_, _, parent_kids)) => parent_kids.push(node),
                    None => root_kids.push(node),
                }
            }
        }
        Ok(())
    }

    fn org_parse_heading_entry(
        &mut self,
        pctx: &mut ParseCtx<'_>,
        mapper: &mut ByteCharMapper<'_>,
        h: &HeadingSpan,
        region_end: usize,
        next_h: usize,
        parent: Value,
    ) -> R<Option<(Value, Vec<Value>)>> {
        let clamped_end = h.end.min(region_end);
        let line = read_byte_slice(pctx.text, h.beg..h.line_end.min(region_end), None)?;
        let Some(hl) = parse_headline(&line, h.beg, &pctx.cfg.org) else {
            return Ok(None);
        };
        let after = (h.line_end + 1).min(clamped_end);
        let peek_end = align_byte_ceil(pctx.text, after.saturating_add(256).min(clamped_end));
        let peek = read_byte_slice(pctx.text, after..peek_end, None)?;
        let hl_spec = HeadlineSpec {
            hl: &hl, line: &line, peek: &peek, after_line: after,
            subtree_end: clamped_end, next_heading_beg: next_h, parent,
            parse_title_objects: pctx.gran == Granularity::Object,
        };
        let hl_node = self.org_build_headline_node(pctx.buffer, pctx.text, mapper, &pctx.syms, pctx.cfg, &hl_spec)?;
        if hl_node == pctx.syms.fallback {
            return Ok(None);
        }
        let mut kids = Vec::new();
        if pctx.gran != Granularity::Headline && after < next_h {
            match self.org_parse_section(pctx, mapper, after..next_h, RangeStart::Headline, hl_node)? {
                SectionResult::Fallback => return Ok(None),
                SectionResult::Empty => {}
                SectionResult::Built(sec) => kids.push(sec),
            }
        }
        Ok(Some((hl_node, kids)))
    }

    fn org_parse_poll(&mut self, count: &mut usize) -> R<()> {
        *count += 1;
        if (*count).is_multiple_of(POLL_STRIDE) {
            self.vm.native_poll()?;
        }
        Ok(())
    }

    fn org_collect_parse_headings(&mut self, buffer: Value, range: Range<usize>, doc_len: usize) -> R<Vec<HeadingSpan>> {
        let stop = self.vm.native_stop();
        let mut quit_hit = false;
        let out = self.org_synced(buffer, |index, _| {
            let mut items = Vec::new();
            let mut seen = 0usize;
            index.headings_in_range(range.start, range.end, |h| {
                seen += 1;
                if seen.is_multiple_of(POLL_STRIDE) && stop.due() {
                    quit_hit = true;
                    return false;
                }
                let sub_end = index.subtree_end(h.idx, doc_len);
                items.push(HeadingSpan { beg: h.beg, end: sub_end, level: h.level, line_end: h.line_end.min(doc_len) });
                true
            });
            Ok((items, 0..0))
        })?;
        if quit_hit {
            self.vm.native_poll()?;
        }
        Ok(out)
    }

    fn org_parse_section(
        &mut self,
        pctx: &mut ParseCtx<'_>,
        mapper: &mut ByteCharMapper<'_>,
        range: Range<usize>,
        start: RangeStart,
        parent: Value,
    ) -> R<SectionResult> {
        let stop = self.vm.native_stop();
        let slice = match read_byte_slice(pctx.text, range.clone(), Some(&stop)) {
            Ok(s) => s,
            Err(e) => {
                self.vm.native_poll()?;
                return Err(e);
            }
        };
        let (first_nb, _) = first_non_blank_in(&slice, range.start, range.end);
        let Some(sec_beg) = first_nb else {
            return Ok(SectionResult::Empty);
        };
        let sec_elem = Element {
            kind: ElementKind::Section,
            begin: sec_beg,
            end: range.end,
            post_affiliated: sec_beg,
            contents_begin: Some(sec_beg),
            contents_end: Some(range.end),
            post_blank: 0,
            affiliated: Vec::new(),
        };
        let view = SliceView::new(&slice, range.start);
        let Some(sec_node) = self.org_build_element_node(view, mapper, &pctx.syms, &sec_elem, parent, Value::NIL)? else {
            return Ok(SectionResult::Fallback);
        };
        let mut cache = ScanCache::default();
        let mut poll = OrgPoll::new(Some(&stop));
        let Ok(elems) = parse_elements_in_range(
            &slice, range.start, 0..slice.len(), start, &pctx.cfg.org, &mut cache, &mut poll,
        ) else {
            return Err(self.org_handle_interrupted());
        };
        if !self.org_populate_iterative(pctx, view, mapper, &mut cache, elems, sec_node)? {
            return Ok(SectionResult::Fallback);
        }
        Ok(SectionResult::Built(sec_node))
    }

    /// Populate all nested container children iteratively with an explicit heap
    /// worklist (O(1) Rust stack) and a single shared [`ScanCache`] (O(N log N)).
    fn org_populate_iterative(
        &mut self,
        pctx: &mut ParseCtx<'_>,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        cache: &mut ScanCache,
        root_elems: Vec<Element>,
        sec_node: Value,
    ) -> R<bool> {
        let stop = self.vm.native_stop();
        let mut poll = OrgPoll::new(Some(&stop));
        let mut work: Vec<(Value, Vec<Element>)> = vec![(sec_node, root_elems)];
        while let Some((parent_node, elems)) = work.pop() {
            let mut child_nodes = Vec::with_capacity(elems.len());
            for elem in elems {
                self.org_parse_poll(&mut pctx.nodes_built)?;
                let Some(node) = self.org_build_element_node(view, mapper, &pctx.syms, &elem, parent_node, Value::NIL)? else {
                    return Ok(false);
                };
                if !self.org_enqueue_children(pctx, view, mapper, cache, &mut poll, elem, node, &mut work)? {
                    return Ok(false);
                }
                child_nodes.push(node);
            }
            let list = child_nodes.into_iter().rev().fold(Value::NIL, |a, v| self.cons(v, a));
            self.org_set_node_children(parent_node, list)?;
        }
        Ok(true)
    }

    #[expect(clippy::too_many_arguments, reason = "Iterative child-enqueuer threads context, view, mapper, cache, poll, elem, node, and worklist")]
    fn org_enqueue_children(
        &mut self,
        pctx: &mut ParseCtx<'_>,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        cache: &mut ScanCache,
        poll: &mut OrgPoll<'_>,
        elem: Element,
        node: Value,
        work: &mut Vec<(Value, Vec<Element>)>,
    ) -> R<bool> {
        if pctx.gran == Granularity::GreaterElement {
            return Ok(true);
        }
        let contents = elem.contents_begin.zip(elem.contents_end);
        match elem.kind {
            ElementKind::PropertyDrawer { properties } => work.push((node, properties)),
            ElementKind::Table { rows, .. } => work.push((node, rows)),
            ElementKind::TableRow { is_rule: false } if pctx.gran == Granularity::Object => {
                let Some(kids) = self.org_parse_table_cells(pctx, view, mapper, &elem, node)? else {
                    return Ok(false);
                };
                self.org_set_node_children(node, kids)?;
            }
            ElementKind::GreaterBlock { kind: GreaterBlockKind::Verse, .. } | ElementKind::Paragraph => {
                if pctx.gran == Granularity::Object
                    && let Some((cb, ce)) = contents
                    && cb < ce
                {
                    return self.org_attach_object_children(pctx, view, mapper, cb..ce, node);
                }
            }
            ElementKind::Drawer { .. } | ElementKind::GreaterBlock { .. } | ElementKind::DynamicBlock { .. } => {
                if let Some((cb, ce)) = contents
                    && cb >= view.base
                    && ce <= view.base + view.bytes.len()
                    && cb < ce
                {
                    let rel = (cb - view.base)..(ce - view.base);
                    let Ok(nested) = parse_elements_in_range(
                        view.bytes, view.base, rel, RangeStart::Body, &pctx.cfg.org, cache, poll,
                    ) else {
                        return Err(self.org_handle_interrupted());
                    };
                    work.push((node, nested));
                }
            }
            _ => {}
        }
        Ok(true)
    }

    fn org_attach_object_children(
        &mut self,
        pctx: &ParseCtx<'_>,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        range: Range<usize>,
        node: Value,
    ) -> R<bool> {
        let sub = SliceView::new(view.sub(&range), range.start);
        let Some(kids) = self.org_parse_objects_list(pctx.buffer, pctx.text, sub, mapper, &pctx.syms, pctx.cfg, node)? else {
            return Ok(false);
        };
        self.org_set_node_children(node, kids)?;
        Ok(true)
    }

    fn org_parse_table_cells(
        &mut self,
        pctx: &mut ParseCtx<'_>,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        row: &Element,
        row_node: Value,
    ) -> R<Option<Value>> {
        let raw = view.sub(&(row.begin..row.end));
        let (line_end, _) = line_bounds(raw, 0);
        let trimmed = trim_end_ws(&raw[..line_end]);
        let Some(first_pipe) = memchr::memchr(b'|', trimmed) else {
            return Ok(Some(Value::NIL));
        };
        let mut cells = Vec::new();
        let mut cur = first_pipe + 1;
        while cur < trimmed.len() {
            self.org_parse_poll(&mut pctx.nodes_built)?;
            let rel_end = memchr::memchr(b'|', &trimmed[cur..]).map_or(trimmed.len(), |r| cur + r + 1);
            let inner_end = if trimmed.get(rel_end.saturating_sub(1)) == Some(&b'|') {
                rel_end - 1
            } else {
                rel_end
            };
            let cell_raw = &trimmed[cur..inner_end];
            let lead = skip_indent(cell_raw);
            let content = trim_end_ws(&cell_raw[lead..]);
            let mut p = Self::org_empty_parray(&pctx.syms);
            p[SLOT_BEGIN] = Value::integer(mapper.char_of_byte(row.begin + cur)).map_err(Fault::Error)?;
            p[SLOT_END] = Value::integer(mapper.char_of_byte(row.begin + rel_end)).map_err(Fault::Error)?;
            p[SLOT_POST_BLANK] = Value::integer(0).map_err(Fault::Error)?;
            p[SLOT_PARENT] = row_node;
            if content.is_empty() {
                p[SLOT_CONTENTS_BEGIN] = Value::NIL;
                p[SLOT_CONTENTS_END] = Value::NIL;
                cells.push(self.org_make_node(&pctx.syms, pctx.syms.table_cell, p, &[], Value::NIL));
            } else {
                let cb = row.begin + cur + lead;
                let ce = cb + content.len();
                p[SLOT_CONTENTS_BEGIN] = Value::integer(mapper.char_of_byte(cb)).map_err(Fault::Error)?;
                p[SLOT_CONTENTS_END] = Value::integer(mapper.char_of_byte(ce)).map_err(Fault::Error)?;
                let cell_node = self.org_make_node(&pctx.syms, pctx.syms.table_cell, p, &[], Value::NIL);
                let sub = SliceView::new(content, cb);
                let Some(kids) = self.org_parse_objects_list(pctx.buffer, pctx.text, sub, mapper, &pctx.syms, pctx.cfg, cell_node)? else {
                    return Ok(None);
                };
                self.org_set_node_children(cell_node, kids)?;
                cells.push(cell_node);
            }
            cur = rel_end;
        }
        Ok(Some(cells.into_iter().rev().fold(Value::NIL, |a, v| self.cons(v, a))))
    }

    fn decode_granularity(&mut self, gran: Value) -> R<Granularity> {
        if gran == Value::NIL || gran == self.intern("object") {
            return Ok(Granularity::Object);
        }
        if gran == self.intern("headline") {
            return Ok(Granularity::Headline);
        }
        if gran == self.intern("greater-element") {
            return Ok(Granularity::GreaterElement);
        }
        if gran == self.intern("element") {
            return Ok(Granularity::Element);
        }
        Err(Fault::Error("romacs-org--parse-region: unsupported granularity".into()))
    }
}
