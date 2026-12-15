//! Pure-Rust Org-mode element scanner over local byte slices (`&[u8]`).
//!
//! Used both for single-section `element_at(pos)` queries (with section bounds
//! from [`super::index::Index`]) and by [`super::fontify`] for single-pass
//! syntax highlighting without duplicating block/element parsing.
#![forbid(unsafe_code)]

use std::ops::Range;

use rustc_hash::FxHashSet;

use super::Config;
use super::elements::{
    AffiliatedKeyword, CheckboxState, Element, ElementKind, GreaterBlockKind, IndexedBlockKind, ListItem,
    ListKind, PlanningData, SrcHeader, find_balanced, find_balanced_bracket, find_subslice, headline_level,
    is_blank_line, is_block_close, is_clock_line, is_comment_line, is_diary_sexp_line, is_drawer_end,
    is_fixed_width_line, is_horizontal_rule, is_latex_env_close, is_planning_line, is_table_line,
    is_table_rule, line_bounds, parse_affiliated_keyword, parse_block_open, parse_drawer_open,
    parse_footnote_def_start, parse_headline, parse_keyword_line, parse_latex_env_open,
    parse_list_item_start, parse_src_header, skip_indent, split_first_word, starts_with_ignore_ascii_case,
    trim_end_ws, trimmed_range,
};

struct LineCtx<'a> {
    bytes: &'a [u8],
    base: usize,
    aff_start: usize,
    pos: usize,
    line_end: usize,
    next_pos: usize,
    line: &'a [u8],
    affiliated: &'a [AffiliatedKeyword],
}

impl LineCtx<'_> {
    fn elem(
        &self,
        kind: ElementKind,
        end_rel: usize,
        contents: Option<(usize, usize)>,
        post_blank: usize,
    ) -> Element {
        Element {
            kind,
            begin: self.base + self.aff_start,
            end: self.base + end_rel,
            post_affiliated: self.base + self.pos,
            contents_begin: contents.map(|(b, _)| self.base + b),
            contents_end: contents.map(|(_, e)| self.base + e),
            post_blank,
            affiliated: self.affiliated.to_vec(),
        }
    }
}

const NO_DRAWER_END: u8 = 1 << 0;
const NO_DYNAMIC_END: u8 = 1 << 1;
const NO_ANY_BLOCK_END: u8 = 1 << 2;
const NO_ANY_LATEX_END: u8 = 1 << 3;

#[derive(Default)]
struct ScanCache {
    flags: u8,
    missing_blocks: FxHashSet<Vec<u8>>,
    missing_latex: FxHashSet<Vec<u8>>,
}

impl ScanCache {
    fn reset(&mut self) {
        self.flags = 0;
        self.missing_blocks.clear();
        self.missing_latex.clear();
    }

    #[inline]
    fn has(&self, flag: u8) -> bool {
        (self.flags & flag) != 0
    }

    fn block_unclosed(&self, kind: IndexedBlockKind, name: &[u8]) -> bool {
        if kind == IndexedBlockKind::Dynamic {
            return self.has(NO_DYNAMIC_END);
        }
        self.has(NO_ANY_BLOCK_END)
            || (!self.missing_blocks.is_empty() && self.missing_blocks.contains(&name.to_ascii_lowercase()))
    }

    fn mark_block_unclosed(&mut self, kind: IndexedBlockKind, name: &[u8], saw_any: bool) {
        if kind == IndexedBlockKind::Dynamic {
            self.flags |= NO_DYNAMIC_END;
        } else if saw_any {
            self.missing_blocks.insert(name.to_ascii_lowercase());
        } else {
            self.flags |= NO_ANY_BLOCK_END;
        }
    }

    fn latex_unclosed(&self, env: &[u8]) -> bool {
        self.has(NO_ANY_LATEX_END) || (!self.missing_latex.is_empty() && self.missing_latex.contains(env))
    }

    fn mark_latex_unclosed(&mut self, env: &[u8], saw_any: bool) {
        if saw_any { self.missing_latex.insert(env.to_vec()); } else { self.flags |= NO_ANY_LATEX_END; }
    }
}

/// Parse all top-level Org elements in `bytes` (whose byte 0 maps to buffer offset `base`).
pub(crate) fn parse_elements(bytes: &[u8], base: usize, cfg: &Config) -> Vec<Element> {
    parse_elements_in(bytes, base, false, cfg)
}

/// Parse top-level Org elements in `bytes`, starting with `after_headline` state.
pub(crate) fn parse_elements_in(bytes: &[u8], base: usize, mut after_headline: bool, cfg: &Config) -> Vec<Element> {
    let (mut out, mut cache, mut pos) = (Vec::new(), ScanCache::default(), 0usize);
    while pos < bytes.len() {
        let (line_end, next_pos) = line_bounds(bytes, pos);
        if is_blank_line(&bytes[pos..line_end]) {
            pos = next_pos;
            after_headline = false;
            continue;
        }
        let next = parse_step(bytes, pos, base, after_headline, cfg, &mut cache, &mut out);
        after_headline = out.last().is_some_and(|e| matches!(e.kind, ElementKind::Headline(_)));
        if after_headline { cache.reset(); }
        pos = next.max(next_pos);
    }
    out
}

/// Parse a section slice into an [`ElementKind::Section`] wrapper plus its child elements.
#[cfg(test)]
pub(crate) fn parse_section(bytes: &[u8], base: usize, cfg: &Config) -> (Option<Element>, Vec<Element>) {
    let elements = parse_elements(bytes, base, cfg);
    let (Some(first), Some(last)) = (elements.first(), elements.last()) else { return (None, elements); };
    let section = Element {
        kind: ElementKind::Section, begin: first.begin, end: last.end, post_affiliated: first.begin,
        contents_begin: Some(first.begin), contents_end: Some(last.end), post_blank: 0, affiliated: Vec::new(),
    };
    (Some(section), elements)
}

/// Return the innermost element containing `target_byte` within `bytes` (starting at `base`).
#[cfg(test)]
pub(crate) fn element_at(bytes: &[u8], base: usize, target_byte: usize, cfg: &Config) -> Option<Element> {
    element_chain_at(bytes, base, target_byte, cfg).pop()
}

/// Return outermost-to-innermost elements containing `target_byte` within `bytes`.
#[cfg(test)]
pub(crate) fn element_chain_at(bytes: &[u8], base: usize, target_byte: usize, cfg: &Config) -> Vec<Element> {
    element_chain_at_in(bytes, base, target_byte, false, cfg)
}

/// Return outermost-to-innermost elements containing `target_byte` with initial `after_headline`.
pub(crate) fn element_chain_at_in(
    bytes: &[u8], base: usize, target_byte: usize, after_headline: bool, cfg: &Config,
) -> Vec<Element> {
    let mut chain = Vec::new();
    for elem in parse_elements_in(bytes, base, after_headline, cfg) {
        let covers = target_byte >= elem.begin
            && (target_byte < elem.end || (target_byte == elem.end && elem.end == base + bytes.len()));
        if covers {
            descend_element(elem, target_byte, bytes, base, cfg, &mut chain);
            break;
        }
    }
    chain
}

fn descend_element(
    elem: Element, target: usize, bytes: &[u8], base: usize, cfg: &Config, chain: &mut Vec<Element>,
) {
    match &elem.kind {
        ElementKind::PropertyDrawer { properties } => {
            let child = properties.iter().find(|p| target >= p.begin && target < p.end).cloned();
            chain.push(elem);
            if let Some(p) = child { chain.push(p); }
        }
        ElementKind::Table { rows, .. } => {
            let at_eob = target == base + bytes.len() && elem.post_blank == 0;
            let child = rows
                .iter()
                .find(|r| target >= r.begin && (target < r.end || (at_eob && target == r.end)))
                .cloned();
            chain.push(elem);
            if let Some(r) = child { chain.push(r); }
        }
        ElementKind::GreaterBlock { .. } | ElementKind::DynamicBlock { .. } | ElementKind::Drawer { .. } => {
            let inner = elem.contents_begin.zip(elem.contents_end);
            chain.push(elem);
            if let Some((cb, ce)) = inner
                && target >= cb && target < ce && cb >= base && ce <= base + bytes.len()
            {
                chain.extend(element_chain_at_in(&bytes[(cb - base)..(ce - base)], cb, target, false, cfg));
            }
        }
        _ => chain.push(elem),
    }
}

fn parse_step(
    bytes: &[u8],
    pos: usize,
    base: usize,
    after_headline: bool,
    cfg: &Config,
    cache: &mut ScanCache,
    out: &mut Vec<Element>,
) -> usize {
    let (line_end, next_pos) = line_bounds(bytes, pos);
    let line = &bytes[pos..line_end];

    if headline_level(line).is_some()
        && let Some(mut hl) = parse_headline(line, base + pos, cfg)
    {
        let (end_rel, post_blank) = consume_blank_lines(bytes, next_pos);
        hl.pre_blank = post_blank;
        out.push(plain_elem(ElementKind::Headline(hl), base + pos, base + end_rel, post_blank));
        return end_rel;
    }
    if after_headline && is_planning_line(line) {
        let elem = parse_planning(bytes, pos, line_end, next_pos, base);
        let next = elem.end.saturating_sub(base);
        out.push(elem);
        return next;
    }
    let (aff_start, post_aff, affiliated) = collect_affiliated(bytes, pos, base);
    let (eff_end, eff_next) = line_bounds(bytes, post_aff);
    let eff_line = &bytes[post_aff..eff_end];
    if post_aff > pos && (post_aff >= bytes.len() || is_blank_line(eff_line) || headline_level(eff_line).is_some()) {
        return emit_orphan_affiliated(bytes, pos, post_aff, base, out);
    }
    let ctx = LineCtx { bytes, base, aff_start, pos: post_aff, line_end: eff_end, next_pos: eff_next, line: eff_line, affiliated: &affiliated };
    let elem = try_parse_structured(&ctx, cache).unwrap_or_else(|| parse_paragraph(&ctx));
    let next = elem.end.saturating_sub(base);
    out.push(elem);
    next
}

fn emit_orphan_affiliated(bytes: &[u8], start: usize, end: usize, base: usize, out: &mut Vec<Element>) -> usize {
    let mut cur = start;
    while cur < end {
        let (lend, lnext) = line_bounds(bytes, cur);
        let (elem_end, post_blank) = if lnext >= end { consume_blank_lines(bytes, lnext) } else { (lnext, 0) };
        let elem = if let Some((key, value)) = parse_keyword_line(&bytes[cur..lend], base + cur) {
            plain_elem(ElementKind::Keyword { key, value }, base + cur, base + elem_end, post_blank)
        } else {
            let mut p = plain_elem(ElementKind::Paragraph, base + cur, base + elem_end, post_blank);
            (p.contents_begin, p.contents_end) = (Some(base + cur), Some(base + lnext));
            p
        };
        out.push(elem);
        cur = elem_end;
    }
    cur
}

fn collect_affiliated(bytes: &[u8], start: usize, base: usize) -> (usize, usize, Vec<AffiliatedKeyword>) {
    let mut pos = start;
    let mut list = Vec::new();
    while pos < bytes.len() {
        let (end, next) = line_bounds(bytes, pos);
        let Some(aff) = parse_affiliated_keyword(&bytes[pos..end], base + pos) else { break };
        list.push(aff);
        pos = next;
    }
    (start, pos, list)
}

fn try_parse_structured(ctx: &LineCtx<'_>, cache: &mut ScanCache) -> Option<Element> {
    if ctx.pos >= ctx.bytes.len() || is_blank_line(ctx.line) || headline_level(ctx.line).is_some() {
        return None;
    }
    if let Some((kind, name, rest)) = parse_block_open(ctx.line)
        && let Some(elem) = parse_block(ctx, kind, name, rest, cache)
    {
        return Some(elem);
    }
    if let Some((name, is_prop)) = parse_drawer_open(ctx.line)
        && let Some(elem) = parse_drawer(ctx, name, is_prop, cache)
    {
        return Some(elem);
    }
    if let Some(env) = parse_latex_env_open(ctx.line)
        && let Some(elem) = parse_latex_env(ctx, env, cache)
    {
        return Some(elem);
    }
    if is_table_line(ctx.line) {
        return Some(parse_table(ctx));
    }
    if parse_list_item_start(ctx.line).is_some() {
        return Some(parse_plain_list(ctx, cache));
    }
    if parse_footnote_def_start(ctx.line).is_some() && ctx.affiliated.is_empty() {
        return Some(parse_footnote_def(ctx.bytes, ctx.pos, ctx.base, cache));
    }
    try_parse_simple_element(ctx)
}

fn try_parse_simple_element(ctx: &LineCtx<'_>) -> Option<Element> {
    if is_horizontal_rule(ctx.line) {
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos);
        return Some(ctx.elem(ElementKind::HorizontalRule, end_rel, None, post_blank));
    }
    if is_clock_line(ctx.line) {
        return Some(parse_clock(ctx));
    }
    if is_diary_sexp_line(ctx.line) {
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos);
        let value = (ctx.base + ctx.pos)..(ctx.base + ctx.line_end);
        return Some(ctx.elem(ElementKind::DiarySexp { value }, end_rel, None, post_blank));
    }
    if is_comment_line(ctx.line) {
        let cur = scan_matching_lines(ctx.bytes, ctx.pos, is_comment_line);
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur);
        return Some(ctx.elem(ElementKind::Comment { value: (ctx.base + ctx.pos)..(ctx.base + cur) }, end_rel, None, post_blank));
    }
    if is_fixed_width_line(ctx.line) {
        let cur = scan_matching_lines(ctx.bytes, ctx.pos, is_fixed_width_line);
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur);
        return Some(ctx.elem(ElementKind::FixedWidth { value: (ctx.base + ctx.pos)..(ctx.base + cur) }, end_rel, None, post_blank));
    }
    if let Some((key, value)) = parse_keyword_line(ctx.line, ctx.base + ctx.pos) {
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos);
        let kind = if ctx.bytes[(key.start - ctx.base)..(key.end - ctx.base)].eq_ignore_ascii_case(b"call") {
            parse_babel_call(ctx.bytes, value, ctx.base)
        } else {
            ElementKind::Keyword { key, value }
        };
        return Some(ctx.elem(kind, end_rel, None, post_blank));
    }
    None
}

fn parse_planning(bytes: &[u8], pos: usize, line_end: usize, next_pos: usize, base: usize) -> Element {
    let line = &bytes[pos..line_end];
    let mut data = PlanningData::default();
    for (kw, slot) in [
        (&b"SCHEDULED:"[..], &mut data.scheduled),
        (&b"DEADLINE:"[..], &mut data.deadline),
        (&b"CLOSED:"[..], &mut data.closed),
    ] {
        if let Some(rel) = find_subslice(line, kw) {
            let kw_range = (base + pos + rel)..(base + pos + rel + kw.len());
            let after = rel + kw.len() + skip_indent(&line[rel + kw.len()..]);
            if let Some(ts_end) = scan_planning_timestamp(line, after) {
                *slot = Some((kw_range, (base + pos + after)..(base + pos + ts_end)));
            }
        }
    }
    let (end_rel, post_blank) = consume_blank_lines(bytes, next_pos);
    plain_elem(ElementKind::Planning(data), base + pos, base + end_rel, post_blank)
}

fn scan_planning_timestamp(line: &[u8], start: usize) -> Option<usize> {
    let open = *line.get(start)?;
    let close = match open { b'<' => b'>', b'[' => b']', _ => return None };
    let end1 = start + 1 + memchr::memchr(close, &line[start + 1..])? + 1;
    if line.get(end1..end1 + 2) == Some(b"--")
        && line.get(end1 + 2) == Some(&open)
        && let Some(rel2) = memchr::memchr(close, &line[end1 + 3..])
    {
        return Some(end1 + 3 + rel2 + 1);
    }
    Some(end1)
}

fn find_block_close(
    bytes: &[u8], start: usize, kind: IndexedBlockKind, name: &[u8], cache: &mut ScanCache,
) -> Option<(usize, usize)> {
    if cache.block_unclosed(kind, name) { return None; }
    let (mut cur, mut saw_any_end) = (start, false);
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let line = &bytes[cur..lend];
        if headline_level(line).is_some() { break; }
        if is_block_close(line, kind, name) { return Some((cur, lnext)); }
        if !saw_any_end && starts_with_ignore_ascii_case(&line[skip_indent(line)..], b"#+end_") {
            saw_any_end = true;
        }
        cur = lnext;
    }
    cache.mark_block_unclosed(kind, name, saw_any_end);
    None
}

fn find_drawer_close(bytes: &[u8], start: usize, cache: &mut ScanCache) -> Option<usize> {
    if cache.has(NO_DRAWER_END) { return None; }
    let mut cur = start;
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let line = &bytes[cur..lend];
        if is_drawer_end(line) { return Some(lnext); }
        if headline_level(line).is_some() { break; }
        cur = lnext;
    }
    cache.flags |= NO_DRAWER_END;
    None
}

fn find_latex_close(bytes: &[u8], start: usize, env: &[u8], cache: &mut ScanCache) -> Option<usize> {
    if cache.latex_unclosed(env) { return None; }
    let (mut cur, mut saw_any_end) = (start, false);
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let line = &bytes[cur..lend];
        if is_latex_env_close(line, env) { return Some(lnext); }
        if headline_level(line).is_some() { break; }
        if !saw_any_end && line[skip_indent(line)..].starts_with(b"\\end{") { saw_any_end = true; }
        cur = lnext;
    }
    cache.mark_latex_unclosed(env, saw_any_end);
    None
}

fn skip_enclosed_block(bytes: &[u8], lnext: usize, line: &[u8], cache: &mut ScanCache) -> Option<usize> {
    if let Some((kind, name, _)) = parse_block_open(line) {
        return find_block_close(bytes, lnext, kind, name, cache).map(|(_, after)| after);
    }
    if parse_drawer_open(line).is_some() {
        return find_drawer_close(bytes, lnext, cache);
    }
    if let Some(env) = parse_latex_env_open(line) {
        return if is_latex_env_close(line, env) { Some(lnext) } else { find_latex_close(bytes, lnext, env, cache) };
    }
    None
}

fn parse_block(
    ctx: &LineCtx<'_>,
    kind: IndexedBlockKind,
    name: &[u8],
    rest: &[u8],
    cache: &mut ScanCache,
) -> Option<Element> {
    let (body_end, after_close) = find_block_close(ctx.bytes, ctx.next_pos, kind, name, cache)?;
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, after_close);
    let (elem_kind, contents) = build_block_kind(ctx, kind, name, rest, body_end);
    Some(ctx.elem(elem_kind, end_rel, contents, post_blank))
}

fn build_block_kind(
    ctx: &LineCtx<'_>,
    kind: IndexedBlockKind,
    name: &[u8],
    rest: &[u8],
    body_end: usize,
) -> (ElementKind, Option<(usize, usize)>) {
    let val = (ctx.base + ctx.next_pos)..(ctx.base + body_end);
    let rest_base = ctx.base + (ctx.line_end - rest.len());
    match kind {
        IndexedBlockKind::Src => {
            let SrcHeader { language, switches, parameters, preserve_indent } = parse_src_header(rest, rest_base);
            (ElementKind::SrcBlock { language, switches, parameters, preserve_indent, value: val }, None)
        }
        IndexedBlockKind::Example => {
            let switches = trimmed_range(rest, rest_base);
            (ElementKind::ExampleBlock { switches, value: val }, None)
        }
        IndexedBlockKind::Export => {
            let backend = trimmed_range(rest, rest_base).unwrap_or(rest_base..rest_base);
            (ElementKind::ExportBlock { backend, value: val }, None)
        }
        IndexedBlockKind::Dynamic => {
            let (dname, arguments) = split_first_word(rest, rest_base);
            let name_r = dname.unwrap_or(rest_base..rest_base);
            (ElementKind::DynamicBlock { name: name_r, arguments }, Some((ctx.next_pos, body_end)))
        }
        IndexedBlockKind::Verse | IndexedBlockKind::Quote | IndexedBlockKind::Center | IndexedBlockKind::Special => {
            let gkind = match kind {
                IndexedBlockKind::Verse => GreaterBlockKind::Verse,
                IndexedBlockKind::Quote => GreaterBlockKind::Quote,
                IndexedBlockKind::Center => GreaterBlockKind::Center,
                _ => GreaterBlockKind::Special,
            };
            let name_start = ctx.base + ctx.pos + skip_indent(ctx.line) + 8;
            let params = trimmed_range(rest, rest_base);
            (ElementKind::GreaterBlock { kind: gkind, name: name_start..(name_start + name.len()), parameters: params }, Some((ctx.next_pos, body_end)))
        }
        _ => (ElementKind::CommentBlock { value: val }, None),
    }
}

fn parse_drawer(ctx: &LineCtx<'_>, name: &[u8], is_prop: bool, cache: &mut ScanCache) -> Option<Element> {
    if cache.has(NO_DRAWER_END) {
        return None;
    }
    let mut cur = ctx.next_pos;
    let (mut body_end, mut after_close) = (None, ctx.next_pos);
    let mut props = Vec::new();
    while cur < ctx.bytes.len() {
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let line = &ctx.bytes[cur..lend];
        if is_drawer_end(line) {
            body_end = Some(cur);
            after_close = lnext;
            break;
        }
        if headline_level(line).is_some() {
            break;
        }
        if is_prop && let Some(prop) = parse_node_property(line, ctx.base + cur, ctx.base + lnext) {
            props.push(prop);
        }
        cur = lnext;
    }
    let Some(body_end) = body_end else {
        cache.flags |= NO_DRAWER_END;
        return None;
    };
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, after_close);
    let kind = if is_prop {
        ElementKind::PropertyDrawer { properties: props }
    } else {
        let name_start = ctx.base + ctx.pos + skip_indent(ctx.line) + 1;
        ElementKind::Drawer { name: name_start..(name_start + name.len()) }
    };
    Some(ctx.elem(kind, end_rel, Some((ctx.next_pos, body_end)), post_blank))
}

fn parse_node_property(line: &[u8], line_start: usize, line_next: usize) -> Option<Element> {
    let indent = skip_indent(line);
    let rest = &line[indent..];
    if rest.first() != Some(&b':') {
        return None;
    }
    let colon2 = memchr::memchr(b':', &rest[1..])?;
    if colon2 == 0 {
        return None;
    }
    let key_start = line_start + indent + 1;
    let after = &rest[colon2 + 2..];
    let val_lead = skip_indent(after);
    let val_trim = trim_end_ws(&after[val_lead..]);
    let val_start = line_start + indent + colon2 + 2 + val_lead;
    Some(plain_elem(
        ElementKind::NodeProperty { key: key_start..(key_start + colon2), value: val_start..(val_start + val_trim.len()) },
        line_start,
        line_next,
        0,
    ))
}

fn parse_latex_env(ctx: &LineCtx<'_>, env: &[u8], cache: &mut ScanCache) -> Option<Element> {
    let name_start = ctx.base + ctx.pos + skip_indent(ctx.line) + 7;
    let close_end = if is_latex_env_close(ctx.line, env) {
        ctx.next_pos
    } else {
        find_latex_close(ctx.bytes, ctx.next_pos, env, cache)?
    };
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, close_end);
    let kind = ElementKind::LatexEnvironment {
        name: name_start..(name_start + env.len()),
        value: (ctx.base + ctx.pos)..(ctx.base + close_end),
    };
    Some(ctx.elem(kind, end_rel, None, post_blank))
}

fn parse_table(ctx: &LineCtx<'_>) -> Element {
    let mut cur = ctx.pos;
    let mut rows = Vec::new();
    while cur < ctx.bytes.len() {
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let line = &ctx.bytes[cur..lend];
        if !is_table_line(line) {
            break;
        }
        rows.push(plain_elem(ElementKind::TableRow { is_rule: is_table_rule(line) }, ctx.base + cur, ctx.base + lnext, 0));
        cur = lnext;
    }
    let rows_end = cur;
    let mut tblfm = Vec::new();
    while cur < ctx.bytes.len() {
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let line = &ctx.bytes[cur..lend];
        if !starts_with_ignore_ascii_case(&line[skip_indent(line)..], b"#+tblfm:") {
            break;
        }
        tblfm.push((ctx.base + cur)..(ctx.base + lend));
        cur = lnext;
    }
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur);
    ctx.elem(ElementKind::Table { rows, tblfm }, end_rel, Some((ctx.pos, rows_end)), post_blank)
}

fn parse_plain_list(ctx: &LineCtx<'_>, cache: &mut ScanCache) -> Element {
    let Some((base_indent, mut kind, _)) = parse_list_item_start(ctx.line) else {
        return parse_paragraph(ctx);
    };
    let (mut items, mut cur) = (Vec::new(), ctx.pos);
    while cur < ctx.bytes.len() {
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let Some((indent, _, bullet_rel)) = parse_list_item_start(&ctx.bytes[cur..lend]) else { break };
        if indent != base_indent { break; }
        let (item, next_item_pos) = parse_list_item(ctx.bytes, cur, lend, lnext, ctx.base, indent, bullet_rel, cache);
        if item.tag.is_some() { kind = ListKind::Descriptive; }
        items.push(item);
        cur = next_item_pos;
    }
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur);
    ctx.elem(ElementKind::PlainList { kind, items }, end_rel, Some((ctx.pos, cur)), post_blank)
}

#[expect(clippy::too_many_arguments, reason = "Internal list-item parser threads slice bounds, indent, bullet, and ScanCache")]
fn parse_list_item(
    bytes: &[u8], pos: usize, line_end: usize, next_pos: usize,
    base: usize, indent: usize, bullet_rel: Range<usize>, cache: &mut ScanCache,
) -> (ListItem, usize) {
    let line = &bytes[pos..line_end];
    let mut c = bullet_rel.end + skip_indent(&line[bullet_rel.end..]);
    let counter_set = parse_counter_set(line, c, base + pos);
    if let Some(ref r) = counter_set {
        let rel = r.end - (base + pos);
        c = rel + skip_indent(&line[rel..]);
    }
    let checkbox = parse_checkbox(line, c, base + pos);
    if let Some((ref r, _)) = checkbox {
        let rel = r.end - (base + pos);
        c = rel + skip_indent(&line[rel..]);
    }
    let tag = find_subslice(&line[c..], b" :: ").map(|rel| (base + pos + c)..(base + pos + c + rel));
    let (item_end, last_non_blank_end) = scan_list_item_body(bytes, next_pos, indent, cache);
    let cb = (c < line.len() || item_end > next_pos).then_some(base + pos + c);
    let item = ListItem {
        begin: base + pos, end: base + item_end, indent,
        bullet: (base + pos + bullet_rel.start)..(base + pos + bullet_rel.end),
        counter_set, checkbox, tag, contents_begin: cb, contents_end: cb.map(|_| base + last_non_blank_end),
    };
    (item, item_end)
}

fn scan_list_item_body(bytes: &[u8], next_pos: usize, indent: usize, cache: &mut ScanCache) -> (usize, usize) {
    let (mut cur, mut blank_run, mut last_non_blank) = (next_pos, 0usize, next_pos);
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let l = &bytes[cur..lend];
        if is_blank_line(l) {
            blank_run += 1;
            if blank_run >= 2 { break; }
            cur = lnext;
            continue;
        }
        if headline_level(l).is_some() || parse_footnote_def_start(l).is_some() || skip_indent(l) <= indent {
            break;
        }
        let next = skip_enclosed_block(bytes, lnext, l, cache).unwrap_or(lnext);
        (blank_run, last_non_blank, cur) = (0, next, next);
    }
    (if blank_run >= 2 { last_non_blank } else { cur }, last_non_blank)
}

fn parse_counter_set(line: &[u8], c: usize, line_base: usize) -> Option<Range<usize>> {
    let rest = &line[c..];
    if !rest.starts_with(b"[@") { return None; }
    let close = memchr::memchr(b']', &rest[2..])?;
    (close > 0).then(|| (line_base + c)..(line_base + c + 3 + close))
}

fn parse_checkbox(line: &[u8], c: usize, line_base: usize) -> Option<(Range<usize>, CheckboxState)> {
    let rest = &line[c..];
    if rest.len() < 3 || rest[0] != b'[' || rest[2] != b']' || (rest.len() > 3 && !matches!(rest[3], b' ' | b'\t')) {
        return None;
    }
    let state = match rest[1] {
        b' ' => CheckboxState::Off, b'X' => CheckboxState::On, b'-' => CheckboxState::Trans, _ => return None,
    };
    Some(((line_base + c)..(line_base + c + 3), state))
}

fn parse_footnote_def(bytes: &[u8], pos: usize, base: usize, cache: &mut ScanCache) -> Element {
    let (first_end, first_next) = line_bounds(bytes, pos);
    let label_rel = parse_footnote_def_start(&bytes[pos..first_end]).unwrap_or(0..0);
    let label = (base + pos + label_rel.start)..(base + pos + label_rel.end);
    let (mut cur, mut blank_run, mut content_end) = (first_next, 0usize, first_next);
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let l = &bytes[cur..lend];
        if is_blank_line(l) {
            blank_run += 1;
            if blank_run >= 2 { break; }
            cur = lnext;
            continue;
        }
        if headline_level(l).is_some() || parse_footnote_def_start(l).is_some() { break; }
        let next = skip_enclosed_block(bytes, lnext, l, cache).unwrap_or(lnext);
        (blank_run, content_end, cur) = (0, next, next);
    }
    let (end_rel, post_blank) = consume_blank_lines(bytes, content_end);
    let mut elem = plain_elem(ElementKind::FootnoteDefinition { label }, base + pos, base + end_rel, post_blank);
    (elem.contents_begin, elem.contents_end) = (Some(base + pos + label_rel.end + 1), Some(base + content_end));
    elem
}

fn parse_clock(ctx: &LineCtx<'_>) -> Element {
    let indent = skip_indent(ctx.line);
    let after_kw = indent + 6 + skip_indent(&ctx.line[indent + 6..]);
    let timestamp = scan_planning_timestamp(ctx.line, after_kw)
        .map(|e| (ctx.base + ctx.pos + after_kw)..(ctx.base + ctx.pos + e));
    let duration = find_subslice(ctx.line, b"=>").map(|arrow| {
        let s = arrow + 2 + skip_indent(&ctx.line[arrow + 2..]);
        (ctx.base + ctx.pos + s)..(ctx.base + ctx.pos + s + trim_end_ws(&ctx.line[s..]).len())
    });
    let running = timestamp.is_some() && duration.is_none();
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos);
    ctx.elem(ElementKind::Clock { timestamp, duration, running }, end_rel, None, post_blank)
}

fn parse_babel_call(bytes: &[u8], value: Range<usize>, base: usize) -> ElementKind {
    let s = &bytes[(value.start - base)..(value.end - base)];
    let name_end = s.iter().position(|&b| matches!(b, b'[' | b'(')).unwrap_or(s.len());
    let mut cur = name_end;
    let inside_header = (s.get(cur) == Some(&b'[')).then(|| find_balanced_bracket(s, cur)).flatten().map(|c| {
        let r = (value.start + cur + 1)..(value.start + c);
        cur = c + 1;
        r
    });
    let arguments = (s.get(cur) == Some(&b'(')).then(|| find_balanced(s, cur, b'(', b')')).flatten().map(|c| {
        let r = (value.start + cur + 1)..(value.start + c);
        cur = c + 1;
        r
    });
    let end_header = (s.get(cur) == Some(&b'[')).then(|| find_balanced_bracket(s, cur)).flatten().map(|c| {
        (value.start + cur + 1)..(value.start + c)
    });
    ElementKind::BabelCall { call: value.start..(value.start + name_end), inside_header, arguments, end_header }
}

fn scan_matching_lines(bytes: &[u8], mut cur: usize, pred: fn(&[u8]) -> bool) -> usize {
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        if !pred(&bytes[cur..lend]) {
            break;
        }
        cur = lnext;
    }
    cur
}

fn parse_paragraph(ctx: &LineCtx<'_>) -> Element {
    let mut cur = ctx.next_pos;
    while cur < ctx.bytes.len() {
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let line = &ctx.bytes[cur..lend];
        if is_blank_line(line) || starts_new_element(line) {
            break;
        }
        cur = lnext;
    }
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur);
    ctx.elem(ElementKind::Paragraph, end_rel, Some((ctx.pos, cur)), post_blank)
}

pub(crate) fn starts_new_element(line: &[u8]) -> bool {
    headline_level(line).is_some()
        || is_comment_line(line)
        || is_fixed_width_line(line)
        || is_table_line(line)
        || is_horizontal_rule(line)
        || is_clock_line(line)
        || is_diary_sexp_line(line)
        || parse_list_item_start(line).is_some()
        || parse_block_open(line).is_some()
        || parse_drawer_open(line).is_some()
        || parse_footnote_def_start(line).is_some()
        || parse_latex_env_open(line).is_some()
        || parse_keyword_line(line, 0).is_some()
}

fn consume_blank_lines(bytes: &[u8], mut pos: usize) -> (usize, usize) {
    let mut count = 0usize;
    while pos < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, pos);
        if !is_blank_line(&bytes[pos..lend]) {
            break;
        }
        count += 1;
        pos = lnext;
    }
    (pos, count)
}

fn plain_elem(kind: ElementKind, begin: usize, end: usize, post_blank: usize) -> Element {
    Element { kind, begin, end, post_affiliated: begin, contents_begin: None, contents_end: None, post_blank, affiliated: Vec::new() }
}
