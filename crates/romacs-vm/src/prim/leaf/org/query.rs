//! O(log N) Org headline query and navigation primitives
//! (`romacs-org--headlines` and `romacs-org--heading-nav`).
#![forbid(unsafe_code)]

use std::ops::Range;

use super::ast::{AncestorHeading, HeadlineSpec, collect_ancestors};
use super::syms::OrgSyms;
use super::{OrgPrimConfig, POLL_STRIDE, R, align_byte_ceil, read_byte_slice};
use crate::buffer::bulk_runs::{ByteCharMapper, ChunkControl, ChunkVisitError, for_each_text_chunk};
use crate::org::HeadingInfo;
use crate::org::elements::parse_headline;
use crate::prim::{Fault, Leaf};
use crate::regexp::{StringMatcher, Translation};
use crate::{HashMap, Value, data};

#[derive(Clone, Copy)]
struct RawHeading {
    idx: usize,
    beg: usize,
    level: u8,
    line_end: usize,
    next_heading_beg: Option<usize>,
}

struct FilterState<'a> {
    matcher: &'a mut StringMatcher,
    limit: Option<usize>,
    scratch: Vec<u8>,
    scanned: usize,
    kept: Vec<RawHeading>,
}

struct ResolvedHeading {
    idx: usize,
    beg: usize,
    end: usize,
    level: u8,
    line_end: usize,
    next_heading_beg: usize,
    parent_idx: Option<usize>,
}

struct ResolvedBatch {
    items: Vec<ResolvedHeading>,
    seed_ancestors: Vec<AncestorHeading>,
    extra_ancestors: HashMap<usize, (AncestorHeading, Option<usize>)>,
}

impl Leaf<'_> {
    /// Query headlines in `[beg, end)` via `TextBody.org`, optionally filtering
    /// headline lines in Rust with `filter_str` and returning either positions
    /// `((BEG END LEVEL LINE-END) ...)` or Org `headline` AST nodes (with real
    /// `:parent` ancestry up to `org-data`, or `'fallback` when zeroth section
    /// has a `:PROPERTIES:` drawer).
    pub(crate) fn org_headlines(
        &mut self,
        beg: Value,
        end: Value,
        filter_str: Value,
        max_count: Value,
        mode: Value,
        config: Value,
    ) -> R<Value> {
        let buffer = self.org_multibyte_buffer()?;
        let limit = decode_max_count(max_count)?;
        let nodes_mode = mode != Value::NIL && mode == self.intern("nodes");
        let cfg = if nodes_mode { Some(self.org_decode_config(config, false)?) } else { None };
        let (beg_b, end_b, store_text, doc_len) = self.org_query_bounds(buffer, beg, end)?;
        let mut matcher = self.org_build_headline_matcher(filter_str)?;
        let filtered = matcher.is_some();
        let kept = self.org_collect_kept_headings(buffer, &store_text, beg_b..end_b, doc_len, matcher.as_mut(), limit)?;
        let resolved = self.org_resolve_kept_headings(buffer, &kept, doc_len, nodes_mode, filtered)?;
        if let Some(cfg_ref) = cfg.as_ref() {
            self.org_materialize_nodes_from(buffer, &store_text, doc_len, &resolved, filtered, cfg_ref)
        } else {
            self.org_materialize_positions_from(&store_text, &resolved.items)
        }
    }

    pub(crate) fn org_next_planning(&mut self, pos: Value, scheduled: Value, first: Value, last: Value) -> R<Value> {
        fn day(v: Value) -> R<u32> {
            let n = v.integer_value().ok_or_else(|| Fault::Wrong("integerp", v))?;
            Ok(u32::try_from(n.max(0)).unwrap_or(u32::MAX))
        }
        let buffer = self.org_multibyte_buffer()?;
        let (start, end, text, doc_len) = self.org_query_bounds(buffer, pos, Value::NIL)?;
        let (first, last) = (day(first)?, day(last)?);
        let stop = self.vm.native_stop();
        let section = self.org_synced(buffer, |index, _| {
            let hit = index.next_planning(start, scheduled != Value::NIL, first, last, &stop)
                .filter(|&line| line < end)
                .map(|line| index.section_range_at(line, doc_len));
            Ok((hit, 0..0))
        })?;
        self.vm.native_poll()?;
        let Some(section) = section else { return Ok(Value::NIL) };
        let mut mapper = ByteCharMapper::new(&text);
        let beg = Value::integer(mapper.char_of_byte(section.beg)).map_err(Fault::Error)?;
        let end = Value::integer(mapper.char_of_byte(section.end.min(end))).map_err(Fault::Error)?;
        Ok(self.cons(beg, end))
    }

    /// O(log N) Org heading navigation at `pos`.
    pub(crate) fn org_heading_nav(&mut self, op: Value, pos: Value) -> R<Value> {
        let buffer = self.org_multibyte_buffer()?;
        let byte_pos = self.org_pos_to_byte(buffer, pos)?;
        let store_text = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => b.store_text().clone(),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        if op == self.intern("at-or-before") {
            return self.org_nav_at_or_before(buffer, &store_text, byte_pos, false);
        }
        if op == self.intern("parent") {
            return self.org_nav_at_or_before(buffer, &store_text, byte_pos, true);
        }
        if op == self.intern("subtree-end") {
            let end_b = self.org_synced(buffer, |index, body| {
                let len = body.len_bytes();
                let e = index.heading_at_or_before(byte_pos).map_or(len, |h| index.subtree_end(h.idx, len));
                Ok((e, 0..0))
            })?;
            let mut mapper = ByteCharMapper::new(&store_text);
            return Value::integer(mapper.char_of_byte(end_b)).map_err(Fault::Error);
        }
        if op == self.intern("block-start") {
            let start = self.org_synced(buffer, |index, body| Ok((index.block_start(byte_pos, body.len_bytes()), 0..0)))?;
            let Some(start) = start else { return Ok(self.intern("fallback")) };
            return opt_char_val(&mut ByteCharMapper::new(&store_text), (start < byte_pos).then_some(start));
        }
        if op == self.intern("section-range") {
            return self.org_nav_section_range(buffer, &store_text, byte_pos);
        }
        let next_sym = self.intern("next");
        if op == next_sym || op == self.intern("prev") {
            return self.org_nav_step(buffer, &store_text, byte_pos, op == next_sym);
        }
        Err(Fault::Error("romacs-org--heading-nav: unknown op".into()))
    }

    fn org_nav_at_or_before(&mut self, buffer: Value, text: &romacs_store::Text, byte_pos: usize, parent: bool) -> R<Value> {
        let found = self.org_synced(buffer, |index, body| {
            let len = body.len_bytes();
            let h = index.heading_at_or_before(byte_pos);
            let target = if parent { h.and_then(|x| index.parent_heading(x.idx)) } else { h };
            Ok((target.map(|x| (x, index.subtree_end(x.idx, len))), 0..0))
        })?;
        let mut mapper = ByteCharMapper::new(text);
        self.heading_tuple_opt(&mut mapper, found)
    }

    fn org_nav_section_range(&mut self, buffer: Value, text: &romacs_store::Text, byte_pos: usize) -> R<Value> {
        let sec = self.org_synced(buffer, |index, body| {
            Ok((index.section_range_at(byte_pos, body.len_bytes()), 0..0))
        })?;
        let mut mapper = ByteCharMapper::new(text);
        let h_val = match sec.heading {
            Some(h) => Value::integer(mapper.char_of_byte(h.beg)).map_err(Fault::Error)?,
            None => Value::NIL,
        };
        let b_val = Value::integer(mapper.char_of_byte(sec.beg)).map_err(Fault::Error)?;
        let e_val = Value::integer(mapper.char_of_byte(sec.end)).map_err(Fault::Error)?;
        Ok(self.list(&[h_val, b_val, e_val]))
    }

    fn org_nav_step(&mut self, buffer: Value, text: &romacs_store::Text, byte_pos: usize, forward: bool) -> R<Value> {
        let found = self.org_synced(buffer, |index, _| {
            let hit = if forward {
                index.next_heading_after(byte_pos).map(|h| h.beg)
            } else {
                byte_pos.checked_sub(1).and_then(|p| index.heading_at_or_before(p)).map(|h| h.beg)
            };
            Ok((hit, 0..0))
        })?;
        let mut mapper = ByteCharMapper::new(text);
        opt_char_val(&mut mapper, found)
    }

    fn org_query_bounds(&self, buffer: Value, beg: Value, end: Value) -> R<(usize, usize, romacs_store::Text, usize)> {
        let (acc, store_text, doc_len) = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => (b.accessible(), b.store_text().clone(), b.len_bytes()),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        let beg_b = if beg == Value::NIL { acc.start.0 } else { self.org_pos_to_byte(buffer, beg)? };
        let end_b = if end == Value::NIL { acc.end.0 } else { self.org_pos_to_byte(buffer, end)? };
        Ok((beg_b.min(doc_len), end_b.clamp(beg_b.min(doc_len), doc_len), store_text, doc_len))
    }

    fn org_build_headline_matcher(&mut self, filter_str: Value) -> R<Option<StringMatcher>> {
        if filter_str == Value::NIL {
            return Ok(None);
        }
        if !self.is_readable_string(filter_str) {
            return Err(Fault::Wrong("stringp", filter_str));
        }
        let fold_sym = self.intern("case-fold-search");
        let case_fold = self.variable_value(fold_sym)?.is_some_and(|v| v != Value::NIL);
        let (key, trans) = if case_fold {
            (Translation::Standard, Some(romacs_regex::CaseTranslation::standard()))
        } else {
            (Translation::None, None)
        };
        Ok(Some(self.vm.plain_string_matcher(&[filter_str], key, trans)?))
    }

    fn org_collect_kept_headings(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        range: Range<usize>,
        doc_len: usize,
        matcher: Option<&mut StringMatcher>,
        limit: Option<usize>,
    ) -> R<Vec<RawHeading>> {
        if limit == Some(0) || range.start >= range.end {
            self.org_synced(buffer, |_, _| Ok(((), 0..0)))?;
            return Ok(Vec::new());
        }
        let Some(matcher) = matcher else {
            return Ok(self.org_collect_heading_chunk(buffer, range, doc_len, limit)?.0);
        };
        self.org_collect_filtered_headings(buffer, text, range, doc_len, matcher, limit)
    }

    fn org_collect_heading_chunk(
        &mut self,
        buffer: Value,
        range: Range<usize>,
        doc_len: usize,
        chunk_limit: Option<usize>,
    ) -> R<(Vec<RawHeading>, bool)> {
        let stop = self.vm.native_stop();
        let mut quit_hit = false;
        let mut truncated = false;
        let out = self.org_synced(buffer, |index, _| {
            let cap = chunk_limit.map_or(0, |l| l.min(POLL_STRIDE));
            let mut items: Vec<RawHeading> = Vec::with_capacity(cap);
            let mut seen = 0usize;
            index.headings_in_range(range.start, range.end, |h| {
                seen += 1;
                if seen.is_multiple_of(POLL_STRIDE) && stop.due() {
                    quit_hit = true;
                    return false;
                }
                if let Some(prev) = items.last_mut() {
                    prev.next_heading_beg = Some(h.beg);
                }
                items.push(RawHeading {
                    idx: h.idx,
                    beg: h.beg,
                    level: h.level,
                    line_end: h.line_end.min(doc_len),
                    next_heading_beg: None,
                });
                if chunk_limit.is_some_and(|max| items.len() >= max) {
                    truncated = true;
                    return false;
                }
                true
            });
            Ok((items, 0..0))
        })?;
        if quit_hit {
            self.vm.native_poll()?;
        }
        Ok((out, truncated))
    }

    fn org_collect_filtered_headings(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        range: Range<usize>,
        doc_len: usize,
        matcher: &mut StringMatcher,
        limit: Option<usize>,
    ) -> R<Vec<RawHeading>> {
        let mut state = FilterState {
            matcher,
            limit,
            scratch: Vec::with_capacity(128),
            scanned: 0,
            kept: Vec::with_capacity(limit.map_or(0, |l| l.min(POLL_STRIDE))),
        };
        let mut cur_b = range.start;
        let mut chunk_cap = limit.map_or(POLL_STRIDE, |l| l.clamp(1, POLL_STRIDE));
        while cur_b < range.end && limit.is_none_or(|max| state.kept.len() < max) {
            let want = limit.map_or(POLL_STRIDE, |max| chunk_cap.max(max - state.kept.len()).min(POLL_STRIDE));
            let (chunk, truncated) = self.org_collect_heading_chunk(buffer, cur_b..range.end, doc_len, Some(want))?;
            if chunk.is_empty() {
                break;
            }
            let last_line_end = chunk.last().map_or(range.end, |h| h.line_end.max(h.beg));
            let hits = self.org_filter_chunk(text, &chunk, &mut state)?;
            if !truncated {
                break;
            }
            cur_b = last_line_end.saturating_add(1);
            chunk_cap = next_chunk_cap(chunk_cap, chunk.len(), hits, limit.map(|max| max - state.kept.len()));
        }
        Ok(state.kept)
    }

    fn org_filter_chunk(
        &mut self,
        text: &romacs_store::Text,
        chunk: &[RawHeading],
        state: &mut FilterState<'_>,
    ) -> R<usize> {
        let mut hits = 0usize;
        for h in chunk {
            if state.scanned != 0 && state.scanned.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            state.scanned += 1;
            if self.org_heading_matches(text, h, state.matcher, &mut state.scratch)? {
                hits += 1;
                state.kept.push(*h);
                if state.limit.is_some_and(|max| state.kept.len() >= max) {
                    break;
                }
            }
        }
        Ok(hits)
    }

    fn org_heading_matches(
        &mut self,
        text: &romacs_store::Text,
        h: &RawHeading,
        matcher: &mut StringMatcher,
        scratch: &mut Vec<u8>,
    ) -> R<bool> {
        if let Ok(Some(slice)) = text.contiguous(h.beg..h.line_end) {
            self.vm.string_matcher_matches_bytes(matcher, slice.as_bytes())
        } else {
            scratch.clear();
            let _ = for_each_text_chunk(text, h.beg..h.line_end, None, |_, b| {
                scratch.extend_from_slice(b);
                ChunkControl::Continue
            });
            self.vm.string_matcher_matches_bytes(matcher, scratch)
        }
    }

    fn org_resolve_kept_headings(
        &mut self,
        buffer: Value,
        kept: &[RawHeading],
        doc_len: usize,
        need_ancestors: bool,
        filtered: bool,
    ) -> R<ResolvedBatch> {
        if kept.is_empty() {
            return Ok(ResolvedBatch { items: Vec::new(), seed_ancestors: Vec::new(), extra_ancestors: HashMap::default() });
        }
        let stop = self.vm.native_stop();
        let mut quit_hit = false;
        let batch = self.org_synced(buffer, |index, _| {
            let mut items = Vec::with_capacity(kept.len());
            let mut extra_ancestors: HashMap<usize, (AncestorHeading, Option<usize>)> = HashMap::default();
            let seed_ancestors = if need_ancestors && !filtered {
                collect_ancestors(index, index.parent_heading(kept[0].idx), doc_len)
            } else {
                Vec::new()
            };
            for (i, h) in kept.iter().enumerate() {
                if i != 0 && i.is_multiple_of(POLL_STRIDE) && stop.due() {
                    quit_hit = true;
                    break;
                }
                let end = index.subtree_end(h.idx, doc_len);
                let next_heading_beg = if need_ancestors {
                    h.next_heading_beg.unwrap_or_else(|| index.section_range_at(h.beg, doc_len).end)
                } else {
                    doc_len
                };
                let parent_idx = if need_ancestors && filtered {
                    record_filtered_ancestors(index, h.idx, doc_len, &mut extra_ancestors)
                } else {
                    None
                };
                items.push(ResolvedHeading {
                    idx: h.idx, beg: h.beg, end, level: h.level, line_end: h.line_end, next_heading_beg, parent_idx,
                });
            }
            Ok((ResolvedBatch { items, seed_ancestors, extra_ancestors }, 0..0))
        })?;
        if quit_hit {
            self.vm.native_poll()?;
        }
        Ok(batch)
    }

    fn org_materialize_positions_from(
        &mut self,
        text: &romacs_store::Text,
        resolved: &[ResolvedHeading],
    ) -> R<Value> {
        let mut mapper = ByteCharMapper::new(text);
        let mut entries = Vec::with_capacity(resolved.len());
        for (i, h) in resolved.iter().enumerate() {
            if i != 0 && i.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let b = Value::integer(mapper.char_of_byte(h.beg)).map_err(Fault::Error)?;
            let e = Value::integer(mapper.char_of_byte(h.end)).map_err(Fault::Error)?;
            let lvl = Value::integer(i64::from(h.level)).map_err(Fault::Error)?;
            let le = Value::integer(mapper.char_of_byte(h.line_end)).map_err(Fault::Error)?;
            entries.push(self.list(&[b, e, lvl, le]));
        }
        Ok(entries.into_iter().rev().fold(Value::NIL, |acc, v| self.cons(v, acc)))
    }

    fn org_materialize_nodes_from(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        doc_len: usize,
        batch: &ResolvedBatch,
        filtered: bool,
        cfg: &OrgPrimConfig,
    ) -> R<Value> {
        let syms = OrgSyms::resolve(self);
        let mut mapper = ByteCharMapper::new(text);
        let Some(org_data) = self.org_build_org_data_node(buffer, text, &mut mapper, &syms, cfg, 0..doc_len, Value::NIL)? else {
            return Ok(syms.fallback);
        };
        if batch.items.is_empty() {
            return Ok(Value::NIL);
        }
        if filtered {
            self.org_materialize_filtered_nodes(buffer, text, doc_len, batch, org_data, &mut mapper, &syms, cfg)
        } else {
            self.org_materialize_stacked_nodes(buffer, text, doc_len, batch, org_data, &mut mapper, &syms, cfg)
        }
    }

    #[expect(clippy::too_many_arguments, reason = "Internal stacked-ancestry materializer threads buffer, text, doc_len, batch, root, mapper, syms, cfg")]
    fn org_materialize_stacked_nodes(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        doc_len: usize,
        batch: &ResolvedBatch,
        org_data: Value,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
    ) -> R<Value> {
        let mut stack: Vec<(u8, Value)> = Vec::with_capacity(batch.seed_ancestors.len() + 8);
        let mut cur_parent = org_data;
        for a in &batch.seed_ancestors {
            let Some(node) = self.org_materialize_ancestor(buffer, text, doc_len, mapper, syms, cfg, a, cur_parent)? else {
                return Ok(syms.fallback);
            };
            stack.push((a.info.level, node));
            cur_parent = node;
        }
        let mut nodes = Vec::with_capacity(batch.items.len());
        for (i, h) in batch.items.iter().enumerate() {
            if i != 0 && i.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            while stack.last().is_some_and(|&(lvl, _)| lvl >= h.level) {
                stack.pop();
            }
            let parent = stack.last().map_or(org_data, |&(_, p)| p);
            let Some(node) = self.org_build_resolved_headline(buffer, text, doc_len, mapper, syms, cfg, h, parent)? else {
                continue;
            };
            stack.push((h.level, node));
            nodes.push(node);
        }
        Ok(nodes.into_iter().rev().fold(Value::NIL, |acc, v| self.cons(v, acc)))
    }

    #[expect(clippy::too_many_arguments, reason = "Internal filtered-ancestry materializer threads buffer, text, doc_len, batch, root, mapper, syms, cfg")]
    fn org_materialize_filtered_nodes(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        doc_len: usize,
        batch: &ResolvedBatch,
        org_data: Value,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
    ) -> R<Value> {
        let mut built: HashMap<usize, Value> = HashMap::default();
        let mut nodes = Vec::with_capacity(batch.items.len());
        for (i, h) in batch.items.iter().enumerate() {
            if i != 0 && i.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let parent = match h.parent_idx {
                None => org_data,
                Some(pidx) => {
                    let Some(p) = self.org_resolve_cached_ancestor(
                        buffer, text, doc_len, pidx, &batch.extra_ancestors, org_data, mapper, syms, cfg, &mut built,
                    )? else {
                        return Ok(syms.fallback);
                    };
                    p
                }
            };
            let Some(node) = self.org_build_resolved_headline(buffer, text, doc_len, mapper, syms, cfg, h, parent)? else {
                continue;
            };
            built.insert(h.idx, node);
            nodes.push(node);
        }
        Ok(nodes.into_iter().rev().fold(Value::NIL, |acc, v| self.cons(v, acc)))
    }

    #[expect(clippy::too_many_arguments, reason = "Iterative memoized ancestor resolver threads buffer, text, map, root, mapper, syms, cfg, cache")]
    fn org_resolve_cached_ancestor(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        doc_len: usize,
        target_idx: usize,
        extra: &HashMap<usize, (AncestorHeading, Option<usize>)>,
        org_data: Value,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        built: &mut HashMap<usize, Value>,
    ) -> R<Option<Value>> {
        if let Some(&v) = built.get(&target_idx) {
            return Ok(Some(v));
        }
        let mut chain = Vec::new();
        let mut cur = Some(target_idx);
        let mut base_parent = org_data;
        while let Some(id) = cur {
            if let Some(&v) = built.get(&id) {
                base_parent = v;
                break;
            }
            let Some((_, pidx)) = extra.get(&id) else { break };
            chain.push(id);
            cur = *pidx;
        }
        for id in chain.into_iter().rev() {
            let (anc, _) = &extra[&id];
            let Some(node) = self.org_materialize_ancestor(buffer, text, doc_len, mapper, syms, cfg, anc, base_parent)? else {
                return Ok(None);
            };
            built.insert(id, node);
            base_parent = node;
        }
        Ok(Some(base_parent))
    }

    #[expect(clippy::too_many_arguments, reason = "Internal headline node helper threads buffer, text, doc_len, mapper, syms, cfg, h, parent")]
    fn org_build_resolved_headline(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        doc_len: usize,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        h: &ResolvedHeading,
        parent: Value,
    ) -> R<Option<Value>> {
        let line = read_byte_slice(text, h.beg..h.line_end, None)?;
        let Some(hl) = parse_headline(&line, h.beg, &cfg.org) else {
            return Ok(None);
        };
        let after_line = (h.line_end + 1).min(doc_len);
        let subtree_end = h.end.min(doc_len);
        let stop = self.vm.native_stop();
        let Some(peek) = read_headline_peek(text, after_line, subtree_end, &stop)? else {
            return Err(self.org_handle_interrupted());
        };
        let spec = HeadlineSpec {
            hl: &hl, line: &line, peek: &peek, after_line,
            subtree_end: h.end, next_heading_beg: h.next_heading_beg, parent, parse_title_objects: false,
        };
        Ok(Some(self.org_build_headline_node(buffer, text, mapper, syms, cfg, &spec)?))
    }

    fn heading_tuple_opt(&mut self, mapper: &mut ByteCharMapper<'_>, item: Option<(HeadingInfo, usize)>) -> R<Value> {
        let Some((h, end_b)) = item else {
            return Ok(Value::NIL);
        };
        let b = Value::integer(mapper.char_of_byte(h.beg)).map_err(Fault::Error)?;
        let e = Value::integer(mapper.char_of_byte(end_b)).map_err(Fault::Error)?;
        let lvl = Value::integer(i64::from(h.level)).map_err(Fault::Error)?;
        let le = Value::integer(mapper.char_of_byte(h.line_end)).map_err(Fault::Error)?;
        Ok(self.list(&[b, e, lvl, le]))
    }
}

fn record_filtered_ancestors(
    index: &crate::org::Index,
    heading_idx: usize,
    doc_len: usize,
    extra: &mut HashMap<usize, (AncestorHeading, Option<usize>)>,
) -> Option<usize> {
    let first_parent = index.parent_heading(heading_idx)?;
    let first_idx = first_parent.idx;
    let mut cur = Some(first_parent);
    while let Some(info) = cur {
        if extra.contains_key(&info.idx) {
            break;
        }
        let parent = index.parent_heading(info.idx);
        let sub_end = index.subtree_end(info.idx, doc_len);
        let next_h = index.section_range_at(info.beg, doc_len).end;
        extra.insert(info.idx, (AncestorHeading { info, sub_end, next_h }, parent.map(|p| p.idx)));
        cur = parent;
    }
    Some(first_idx)
}

fn next_chunk_cap(prev_cap: usize, chunk_len: usize, hits: usize, remaining: Option<usize>) -> usize {
    let Some(rem) = remaining else {
        return POLL_STRIDE;
    };
    if hits == chunk_len {
        rem.min(POLL_STRIDE)
    } else {
        prev_cap.saturating_mul(2).clamp(16, POLL_STRIDE)
    }
}

fn decode_max_count(max_count: Value) -> R<Option<usize>> {
    if max_count == Value::NIL {
        return Ok(None);
    }
    let n = max_count.integer_value().ok_or_else(|| Fault::Wrong("integerp", max_count))?;
    Ok(Some(usize::try_from(n.max(0)).unwrap_or(0)))
}

fn opt_char_val(mapper: &mut ByteCharMapper<'_>, byte: Option<usize>) -> R<Value> {
    match byte {
        Some(b) => Value::integer(mapper.char_of_byte(b)).map_err(Fault::Error),
        None => Ok(Value::NIL),
    }
}

fn read_headline_peek(
    text: &romacs_store::Text,
    after_line: usize,
    subtree_end: usize,
    stop: &crate::quit::NativeStop,
) -> R<Option<Vec<u8>>> {
    let look_end = align_byte_ceil(text, after_line.saturating_add(256).min(subtree_end));
    let mut peek = read_byte_slice(text, after_line..look_end, None)?;
    if look_end >= subtree_end {
        return Ok(Some(peek));
    }
    let first_non_ws = peek.iter().position(|&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'));
    let first_nl = memchr::memchr(b'\n', &peek);
    if let Some(pos) = first_non_ws
        && (first_nl.is_some() || (peek.len() - pos >= 12 && peek[pos] != b':'))
    {
        return Ok(Some(peek));
    }
    let mut non_ws = first_non_ws;
    let mut saw_nl = first_nl.is_some();
    match for_each_text_chunk(text, look_end..subtree_end, Some(stop), |_, bytes| {
        if let Some((take, done)) = peek_chunk_step(&peek, bytes, &mut non_ws, &mut saw_nl) {
            peek.extend_from_slice(&bytes[..take]);
            if done {
                return ChunkControl::Stop;
            }
        }
        ChunkControl::Continue
    }) {
        Ok(_) => Ok(Some(peek)),
        Err(ChunkVisitError::Quit) => Ok(None),
        Err(ChunkVisitError::Range) => Err(Fault::Error("romacs-org: invalid byte range".into())),
    }
}

fn peek_chunk_step(
    peek: &[u8],
    bytes: &[u8],
    non_ws: &mut Option<usize>,
    saw_nl: &mut bool,
) -> Option<(usize, bool)> {
    if bytes.is_empty() {
        return None;
    }
    let base = peek.len();
    let nl = memchr::memchr(b'\n', bytes);
    if non_ws.is_none() {
        if let Some(rel) = bytes.iter().position(|&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n')) {
            *non_ws = Some(base + rel);
            if *saw_nl || nl.is_some_and(|n| n < rel) {
                return Some((rel + 1, true));
            }
        } else {
            if nl.is_some() {
                *saw_nl = true;
            }
            return Some((bytes.len(), false));
        }
    }
    let pos = (*non_ws)?;
    let first_byte = if pos < base { peek[pos] } else { bytes[pos - base] };
    if let Some(n) = nl {
        return Some((n + 1, true));
    }
    if first_byte != b':' && base + bytes.len() - pos >= 12 {
        return Some(((pos + 12).saturating_sub(base).min(bytes.len()), true));
    }
    Some((bytes.len(), false))
}
