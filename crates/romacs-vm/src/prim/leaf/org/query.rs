//! O(log N) Org headline query and navigation primitives
//! (`romacs-org--headlines` and `romacs-org--heading-nav`).
#![forbid(unsafe_code)]

use std::ops::Range;

use super::ast::{HeadlineSpec, OrgSyms};
use super::{OrgPrimConfig, POLL_STRIDE, R, read_byte_slice};
use crate::buffer::bulk_runs::{ByteCharMapper, ChunkControl, for_each_text_chunk};
use crate::org::HeadingInfo;
use crate::org::elements::parse_headline;
use crate::prim::{Fault, Leaf};
use crate::regexp::{StringMatcher, Translation};
use crate::{Value, data};

struct RawHeading {
    idx: usize,
    beg: usize,
    level: u8,
    line_end: usize,
}

struct ResolvedHeading {
    beg: usize,
    end: usize,
    level: u8,
    line_end: usize,
    next_heading_beg: usize,
}

impl Leaf<'_> {
    /// Query headlines in `[beg, end)` via `TextBody.org`, optionally filtering
    /// headline lines in Rust with `filter_str` and returning either positions
    /// `((BEG END LEVEL LINE-END) ...)` or Org `headline` AST nodes.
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
        let raw = self.org_collect_headings(buffer, beg_b..end_b, doc_len)?;
        let kept_idx = self.org_filter_headings(&store_text, &raw, matcher.as_mut(), limit)?;
        let resolved = self.org_resolve_kept_headings(buffer, &raw, &kept_idx, doc_len)?;
        if let Some(cfg_ref) = cfg.as_ref() {
            self.org_materialize_nodes_from(buffer, &store_text, doc_len, &resolved, cfg_ref)
        } else {
            self.org_materialize_positions_from(&store_text, &resolved)
        }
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
        let found = self.org_synced(buffer, |index, body| {
            let hit = if forward {
                let mut next = None;
                let probe = byte_pos.saturating_add(1);
                if probe < body.len_bytes() {
                    index.headings_in_range(probe, body.len_bytes(), |h| {
                        next = Some(h.beg);
                        false
                    });
                }
                next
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

    fn org_collect_headings(&mut self, buffer: Value, range: Range<usize>, doc_len: usize) -> R<Vec<RawHeading>> {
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
                items.push(RawHeading { idx: h.idx, beg: h.beg, level: h.level, line_end: h.line_end.min(doc_len) });
                true
            });
            Ok((items, 0..0))
        })?;
        if quit_hit {
            self.vm.native_poll()?;
        }
        Ok(out)
    }

    fn org_filter_headings(
        &mut self,
        text: &romacs_store::Text,
        raw: &[RawHeading],
        mut matcher: Option<&mut StringMatcher>,
        limit: Option<usize>,
    ) -> R<Vec<usize>> {
        let cap = limit.map_or(raw.len(), |l| l.min(raw.len()));
        let mut kept = Vec::with_capacity(if matcher.is_some() { cap.min(256) } else { cap });
        let mut scratch = Vec::with_capacity(128);
        for (idx, h) in raw.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            if let Some(m) = matcher.as_deref_mut() {
                let hit = if let Ok(Some(slice)) = text.contiguous(h.beg..h.line_end) {
                    self.vm.string_matcher_matches_bytes(m, slice.as_bytes())?
                } else {
                    scratch.clear();
                    let _ = for_each_text_chunk(text, h.beg..h.line_end, None, |_, b| {
                        scratch.extend_from_slice(b);
                        ChunkControl::Continue
                    });
                    self.vm.string_matcher_matches_bytes(m, &scratch)?
                };
                if !hit {
                    continue;
                }
            }
            kept.push(idx);
            if limit.is_some_and(|max| kept.len() >= max) {
                break;
            }
        }
        Ok(kept)
    }

    fn org_resolve_kept_headings(
        &mut self,
        buffer: Value,
        raw: &[RawHeading],
        kept: &[usize],
        doc_len: usize,
    ) -> R<Vec<ResolvedHeading>> {
        if kept.is_empty() {
            return Ok(Vec::new());
        }
        let stop = self.vm.native_stop();
        let mut quit_hit = false;
        let resolved = self.org_synced(buffer, |index, _| {
            let mut out = Vec::with_capacity(kept.len());
            for (i, &ri) in kept.iter().enumerate() {
                if i != 0 && i.is_multiple_of(POLL_STRIDE) && stop.due() {
                    quit_hit = true;
                    break;
                }
                let h = &raw[ri];
                let end = index.subtree_end(h.idx, doc_len);
                let next_heading_beg = raw.get(ri + 1).map_or_else(
                    || index.section_range_at(h.beg, doc_len).end,
                    |n| n.beg,
                );
                out.push(ResolvedHeading { beg: h.beg, end, level: h.level, line_end: h.line_end, next_heading_beg });
            }
            Ok((out, 0..0))
        })?;
        if quit_hit {
            self.vm.native_poll()?;
        }
        Ok(resolved)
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
        resolved: &[ResolvedHeading],
        cfg: &OrgPrimConfig,
    ) -> R<Value> {
        let syms = OrgSyms::resolve(self);
        let mut mapper = ByteCharMapper::new(text);
        let mut nodes = Vec::with_capacity(resolved.len());
        for (i, h) in resolved.iter().enumerate() {
            if i != 0 && i.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let line = read_byte_slice(text, h.beg..h.line_end, None)?;
            let Some(hl) = parse_headline(&line, h.beg, &cfg.org) else {
                continue;
            };
            let after_line = (h.line_end + 1).min(doc_len);
            let look_end = after_line.saturating_add(256).min(h.end).min(doc_len);
            let peek = read_byte_slice(text, after_line..look_end, None)?;
            let spec = HeadlineSpec {
                hl: &hl,
                line: &line,
                peek: &peek,
                after_line,
                subtree_end: h.end,
                next_heading_beg: h.next_heading_beg,
                parent: Value::NIL,
                parse_title_objects: false,
            };
            let node = self.org_build_headline_node(buffer, text, &mut mapper, &syms, cfg, &spec)?;
            nodes.push(node);
        }
        Ok(nodes.into_iter().rev().fold(Value::NIL, |acc, v| self.cons(v, acc)))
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
