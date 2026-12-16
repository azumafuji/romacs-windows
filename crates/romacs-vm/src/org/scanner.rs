//! Pure-Rust Org-mode element scanner over local byte slices (`&[u8]`).
//!
//! Used both for single-section `element_at(pos)` queries (with section bounds
//! from [`super::index::Index`]) and by [`super::fontify`] for single-pass
//! syntax highlighting without duplicating block/element parsing.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::elements::{
    AffiliatedKeyword, Element, ElementKind, GreaterBlockKind, IndexedBlockKind, PlanningData,
    SrcHeader, find_subslice, headline_level, is_blank_line, is_clock_line, is_comment_line,
    is_diary_sexp_line, is_drawer_end, is_fixed_width_line, is_horizontal_rule, is_latex_env_close,
    is_planning_line, is_table_line, line_bounds, parse_affiliated_keyword, parse_block_open,
    parse_drawer_open, parse_footnote_def_start, parse_headline, parse_keyword_line,
    parse_latex_env_open, parse_list_item_start, parse_src_header, skip_indent, split_first_word,
    trim_end_ws, trimmed_range,
};
use super::scanner_cache::{NO_DRAWER_END, ScanCache, find_block_close, find_latex_close};
use super::scanner_lists::{parse_babel_call, parse_clock, parse_footnote_def, parse_plain_list, parse_table};
use super::{Config, OrgInterrupted, OrgPoll};

pub(super) struct LineCtx<'a> {
    pub(super) root_bytes: &'a [u8],
    pub(super) bytes: &'a [u8],
    pub(super) base: usize,
    pub(super) aff_start: usize,
    pub(super) pos: usize,
    pub(super) line_end: usize,
    pub(super) next_pos: usize,
    pub(super) line: &'a [u8],
    pub(super) affiliated: &'a [AffiliatedKeyword],
    /// Whether a `:PROPERTIES:` drawer may start on `line` (see [`Mode`]).
    pub(super) property_drawer_ok: bool,
}

/// Where a parse range starts, deciding whether a planning line or a
/// `:PROPERTIES:` drawer may open it (GNU `org-element--next-mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RangeStart {
    /// Inside a section or container: neither may.
    Body,
    /// The line right after a headline: planning, then a property drawer.
    Headline,
    /// The zeroth section: an optional comment, then a property drawer.
    Document,
}

/// GNU's parse mode for the next element: `planning`, `property-drawer`,
/// `top-comment`, or none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Body,
    Planning,
    PropertyDrawer,
    TopComment,
}

impl Mode {
    fn at(start: RangeStart) -> Self {
        match start {
            RangeStart::Body => Mode::Body,
            RangeStart::Headline => Mode::Planning,
            RangeStart::Document => Mode::TopComment,
        }
    }

    /// GNU checks the line above for a headline, so a blank line ends `planning`.
    fn after_blank(self) -> Self {
        if self == Mode::Planning { Mode::Body } else { self }
    }

    fn after(self, elem: &Element) -> Self {
        match elem.kind {
            ElementKind::Headline(_) if elem.post_blank == 0 => Mode::Planning,
            ElementKind::Planning(_) => Mode::PropertyDrawer,
            ElementKind::Comment { .. } if self == Mode::TopComment => Mode::PropertyDrawer,
            _ => Mode::Body,
        }
    }
}

impl LineCtx<'_> {
    pub(super) fn elem(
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

/// Parse all top-level Org elements in `bytes` (whose byte 0 maps to buffer offset `base`).
#[cfg(test)]
pub(crate) fn parse_elements(bytes: &[u8], base: usize, cfg: &Config) -> Vec<Element> {
    let mut poll = OrgPoll::new(None);
    let mut cache = ScanCache::default();
    parse_elements_in_range(bytes, base, 0..bytes.len(), RangeStart::Document, cfg, &mut cache, &mut poll)
        .expect("unstopped poll cannot interrupt")
}

/// Parse top-level Org elements in `root_bytes[range.start..range.end]` sharing
/// `cache` across nested calls and polling `poll` for `C-g`.
pub(crate) fn parse_elements_in_range(
    root_bytes: &[u8],
    root_base: usize,
    range: Range<usize>,
    start: RangeStart,
    cfg: &Config,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Vec<Element>, OrgInterrupted> {
    let bytes = &root_bytes[..range.end.min(root_bytes.len())];
    let (mut out, mut pos) = (Vec::new(), range.start.min(bytes.len()));
    let mut mode = Mode::at(start);
    while pos < bytes.len() {
        poll.tick()?;
        let (line_end, next_pos) = line_bounds(bytes, pos);
        if is_blank_line(&bytes[pos..line_end]) {
            pos = next_pos;
            mode = mode.after_blank();
            continue;
        }
        let next = parse_step(root_bytes, bytes, pos, root_base, mode, cfg, cache, poll, &mut out)?;
        if let Some(last) = out.last() {
            mode = mode.after(last);
            if matches!(last.kind, ElementKind::Headline(_)) {
                cache.reset_section();
            }
        }
        pos = next.max(next_pos);
    }
    Ok(out)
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
    let mut poll = OrgPoll::new(None);
    element_chain_at_in_polled(bytes, base, target_byte, RangeStart::Document, cfg, &mut poll)
        .expect("unstopped poll cannot interrupt")
}

/// Return outermost-to-innermost elements containing `target_byte` iteratively
/// (O(1) stack, shared O(log N) block-end cache, quittable).
pub(crate) fn element_chain_at_in_polled(
    bytes: &[u8],
    base: usize,
    target_byte: usize,
    start: RangeStart,
    cfg: &Config,
    poll: &mut OrgPoll<'_>,
) -> Result<Vec<Element>, OrgInterrupted> {
    let mut cache = ScanCache::default();
    let mut chain = Vec::new();
    let elems = parse_elements_in_range(bytes, base, 0..bytes.len(), start, cfg, &mut cache, poll)?;
    for elem in elems {
        let covers = target_byte >= elem.begin
            && (target_byte < elem.end || (target_byte == elem.end && elem.end == base + bytes.len()));
        if covers {
            descend_element(elem, target_byte, bytes, base, cfg, &mut cache, poll, &mut chain)?;
            break;
        }
    }
    Ok(chain)
}

#[expect(clippy::too_many_arguments, reason = "Iterative descent threads root slice, config, cache, poll, and output chain")]
fn descend_element(
    mut elem: Element,
    target: usize,
    root_bytes: &[u8],
    root_base: usize,
    cfg: &Config,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
    chain: &mut Vec<Element>,
) -> Result<(), OrgInterrupted> {
    loop {
        poll.tick()?;
        match &elem.kind {
            ElementKind::PropertyDrawer { properties } => {
                let child = properties.iter().find(|p| target >= p.begin && target < p.end).cloned();
                chain.push(elem);
                if let Some(p) = child { chain.push(p); }
                return Ok(());
            }
            ElementKind::Table { rows, .. } => {
                let at_eob = target == root_base + root_bytes.len() && elem.post_blank == 0;
                let child = rows
                    .iter()
                    .find(|r| target >= r.begin && (target < r.end || (at_eob && target == r.end)))
                    .cloned();
                chain.push(elem);
                if let Some(r) = child { chain.push(r); }
                return Ok(());
            }
            ElementKind::GreaterBlock { kind, .. } if *kind != GreaterBlockKind::Verse => {
                let Some(next) = descend_container(&mut elem, target, root_bytes, root_base, cfg, cache, poll, chain)? else {
                    return Ok(());
                };
                elem = next;
            }
            ElementKind::DynamicBlock { .. } | ElementKind::Drawer { .. } => {
                let Some(next) = descend_container(&mut elem, target, root_bytes, root_base, cfg, cache, poll, chain)? else {
                    return Ok(());
                };
                elem = next;
            }
            _ => {
                chain.push(elem);
                return Ok(());
            }
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "Container step threads root slice, config, cache, poll, and output chain")]
fn descend_container(
    elem: &mut Element,
    target: usize,
    root_bytes: &[u8],
    root_base: usize,
    cfg: &Config,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
    chain: &mut Vec<Element>,
) -> Result<Option<Element>, OrgInterrupted> {
    let inner = elem.contents_begin.zip(elem.contents_end);
    let owned = std::mem::replace(elem, plain_elem(ElementKind::HorizontalRule, 0, 0, 0));
    chain.push(owned);
    let Some((cb, ce)) = inner else { return Ok(None); };
    if target < cb || target >= ce || cb < root_base || ce > root_base + root_bytes.len() {
        return Ok(None);
    }
    let nested = parse_elements_in_range(
        root_bytes, root_base, (cb - root_base)..(ce - root_base), RangeStart::Body, cfg, cache, poll,
    )?;
    Ok(nested.into_iter().find(|e| target >= e.begin && (target < e.end || (target == e.end && e.end == ce))))
}

#[expect(clippy::too_many_arguments, reason = "Internal step parser threads root slice, view, config, cache, poll, and output")]
fn parse_step(
    root_bytes: &[u8],
    bytes: &[u8],
    pos: usize,
    base: usize,
    mode: Mode,
    cfg: &Config,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
    out: &mut Vec<Element>,
) -> Result<usize, OrgInterrupted> {
    let (line_end, next_pos) = line_bounds(bytes, pos);
    let line = &bytes[pos..line_end];

    if headline_level(line).is_some()
        && let Some(mut hl) = parse_headline(line, base + pos, cfg)
    {
        let (end_rel, post_blank) = consume_blank_lines(bytes, next_pos, poll)?;
        hl.pre_blank = post_blank;
        out.push(plain_elem(ElementKind::Headline(hl), base + pos, base + end_rel, post_blank));
        return Ok(end_rel);
    }
    if mode == Mode::Planning && is_planning_line(line) {
        let elem = parse_planning(bytes, pos, line_end, next_pos, base, poll)?;
        let next = elem.end.saturating_sub(base);
        out.push(elem);
        return Ok(next);
    }
    let (aff_start, post_aff, affiliated) = collect_affiliated(bytes, pos, base, poll)?;
    let (eff_end, eff_next) = line_bounds(bytes, post_aff);
    let eff_line = &bytes[post_aff..eff_end];
    if post_aff > pos && (post_aff >= bytes.len() || is_blank_line(eff_line) || headline_level(eff_line).is_some()) {
        return emit_orphan_affiliated(bytes, pos, post_aff, base, poll, out);
    }
    let ctx = LineCtx {
        root_bytes, bytes, base, aff_start, pos: post_aff,
        line_end: eff_end, next_pos: eff_next, line: eff_line, affiliated: &affiliated,
        property_drawer_ok: mode != Mode::Body && post_aff == pos,
    };
    let elem = match try_parse_structured(&ctx, cache, poll)? {
        Some(e) => e,
        None => parse_paragraph(&ctx, poll)?,
    };
    let next = elem.end.saturating_sub(base);
    out.push(elem);
    Ok(next)
}

fn emit_orphan_affiliated(
    bytes: &[u8],
    start: usize,
    end: usize,
    base: usize,
    poll: &mut OrgPoll<'_>,
    out: &mut Vec<Element>,
) -> Result<usize, OrgInterrupted> {
    let mut cur = start;
    while cur < end {
        poll.tick()?;
        let (lend, lnext) = line_bounds(bytes, cur);
        let (elem_end, post_blank) = if lnext >= end {
            consume_blank_lines(bytes, lnext, poll)?
        } else {
            (lnext, 0)
        };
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
    Ok(cur)
}

fn collect_affiliated(
    bytes: &[u8],
    start: usize,
    base: usize,
    poll: &mut OrgPoll<'_>,
) -> Result<(usize, usize, Vec<AffiliatedKeyword>), OrgInterrupted> {
    let mut pos = start;
    let mut list = Vec::new();
    while pos < bytes.len() {
        poll.tick()?;
        let (end, next) = line_bounds(bytes, pos);
        let Some(aff) = parse_affiliated_keyword(&bytes[pos..end], base + pos) else { break };
        list.push(aff);
        pos = next;
    }
    Ok((start, pos, list))
}

fn try_parse_structured(
    ctx: &LineCtx<'_>,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<Element>, OrgInterrupted> {
    if ctx.pos >= ctx.bytes.len() || is_blank_line(ctx.line) || headline_level(ctx.line).is_some() {
        return Ok(None);
    }
    if let Some((kind, name, rest)) = parse_block_open(ctx.line)
        && let Some(elem) = parse_block(ctx, kind, name, rest, cache, poll)?
    {
        return Ok(Some(elem));
    }
    if let Some((name, is_prop)) = parse_drawer_open(ctx.line)
        && let Some(elem) = parse_drawer(ctx, name, is_prop && ctx.property_drawer_ok, cache, poll)?
    {
        return Ok(Some(elem));
    }
    if let Some(env) = parse_latex_env_open(ctx.line)
        && let Some(elem) = parse_latex_env(ctx, env, cache, poll)?
    {
        return Ok(Some(elem));
    }
    if is_table_line(ctx.line) {
        return Ok(Some(parse_table(ctx, poll)?));
    }
    if parse_list_item_start(ctx.line).is_some() {
        return Ok(Some(parse_plain_list(ctx, cache, poll)?));
    }
    if parse_footnote_def_start(ctx.line).is_some() && ctx.affiliated.is_empty() {
        return Ok(Some(parse_footnote_def(ctx.root_bytes, ctx.bytes, ctx.pos, ctx.base, cache, poll)?));
    }
    try_parse_simple_element(ctx, poll)
}

fn try_parse_simple_element(ctx: &LineCtx<'_>, poll: &mut OrgPoll<'_>) -> Result<Option<Element>, OrgInterrupted> {
    if is_horizontal_rule(ctx.line) {
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos, poll)?;
        return Ok(Some(ctx.elem(ElementKind::HorizontalRule, end_rel, None, post_blank)));
    }
    if is_clock_line(ctx.line) {
        return Ok(Some(parse_clock(ctx, poll)?));
    }
    if is_diary_sexp_line(ctx.line) {
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos, poll)?;
        let value = (ctx.base + ctx.pos)..(ctx.base + ctx.line_end);
        return Ok(Some(ctx.elem(ElementKind::DiarySexp { value }, end_rel, None, post_blank)));
    }
    if is_comment_line(ctx.line) {
        let cur = scan_matching_lines(ctx.bytes, ctx.pos, is_comment_line, poll)?;
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur, poll)?;
        return Ok(Some(ctx.elem(ElementKind::Comment { value: (ctx.base + ctx.pos)..(ctx.base + cur) }, end_rel, None, post_blank)));
    }
    if is_fixed_width_line(ctx.line) {
        let cur = scan_matching_lines(ctx.bytes, ctx.pos, is_fixed_width_line, poll)?;
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur, poll)?;
        return Ok(Some(ctx.elem(ElementKind::FixedWidth { value: (ctx.base + ctx.pos)..(ctx.base + cur) }, end_rel, None, post_blank)));
    }
    if let Some((key, value)) = parse_keyword_line(ctx.line, ctx.base + ctx.pos) {
        let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos, poll)?;
        let kind = if ctx.bytes[(key.start - ctx.base)..(key.end - ctx.base)].eq_ignore_ascii_case(b"call") {
            parse_babel_call(ctx.bytes, value, ctx.base)
        } else {
            ElementKind::Keyword { key, value }
        };
        return Ok(Some(ctx.elem(kind, end_rel, None, post_blank)));
    }
    Ok(None)
}

fn parse_planning(
    bytes: &[u8],
    pos: usize,
    line_end: usize,
    next_pos: usize,
    base: usize,
    poll: &mut OrgPoll<'_>,
) -> Result<Element, OrgInterrupted> {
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
    let (end_rel, post_blank) = consume_blank_lines(bytes, next_pos, poll)?;
    Ok(plain_elem(ElementKind::Planning(data), base + pos, base + end_rel, post_blank))
}

pub(super) fn scan_planning_timestamp(line: &[u8], start: usize) -> Option<usize> {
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

fn parse_block(
    ctx: &LineCtx<'_>,
    kind: IndexedBlockKind,
    name: &[u8],
    rest: &[u8],
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<Element>, OrgInterrupted> {
    let Some((body_end, after_close)) = find_block_close(
        ctx.root_bytes, ctx.next_pos, ctx.bytes.len(), kind, name, cache, poll,
    )? else {
        return Ok(None);
    };
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, after_close, poll)?;
    let (elem_kind, contents) = build_block_kind(ctx, kind, name, rest, body_end);
    Ok(Some(ctx.elem(elem_kind, end_rel, contents, post_blank)))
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

/// Parse a drawer; `is_prop` asks for a property drawer, which GNU only admits
/// when every inner line is a node property (`org-property-drawer-re`).
fn parse_drawer(
    ctx: &LineCtx<'_>,
    name: &[u8],
    mut is_prop: bool,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<Element>, OrgInterrupted> {
    let whole_root = ctx.bytes.len() == ctx.root_bytes.len();
    if whole_root && cache.has(NO_DRAWER_END) {
        return Ok(None);
    }
    let mut cur = ctx.next_pos;
    let (mut body_end, mut after_close) = (None, ctx.next_pos);
    let mut props = Vec::new();
    while cur < ctx.bytes.len() {
        poll.tick()?;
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
        if is_prop {
            match parse_node_property(line, ctx.base + cur, ctx.base + lnext) {
                Some(prop) => props.push(prop),
                None => is_prop = false,
            }
        }
        cur = lnext;
    }
    let Some(body_end) = body_end else {
        if whole_root {
            cache.flags |= NO_DRAWER_END;
        }
        return Ok(None);
    };
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, after_close, poll)?;
    let kind = if is_prop {
        ElementKind::PropertyDrawer { properties: props }
    } else {
        let name_start = ctx.base + ctx.pos + skip_indent(ctx.line) + 1;
        ElementKind::Drawer { name: name_start..(name_start + name.len()) }
    };
    Ok(Some(ctx.elem(kind, end_rel, Some((ctx.next_pos, body_end)), post_blank)))
}

/// Parse a property drawer line as `org-property-drawer-re` admits it,
/// `[ \t]*:\S-+:\([ \t].*\)?`: the key runs to the colon ending the first word.
fn parse_node_property(line: &[u8], line_start: usize, line_next: usize) -> Option<Element> {
    let indent = skip_indent(line);
    let rest = &line[indent..];
    let word = rest.iter().position(|&b| matches!(b, b' ' | b'\t')).unwrap_or(rest.len());
    if word < 3 || rest[0] != b':' || rest[word - 1] != b':' {
        return None;
    }
    let key_start = line_start + indent + 1;
    let after = &rest[word..];
    let val_lead = skip_indent(after);
    let val_trim = trim_end_ws(&after[val_lead..]);
    let val_start = line_start + indent + word + val_lead;
    Some(plain_elem(
        ElementKind::NodeProperty { key: key_start..(key_start + word - 2), value: val_start..(val_start + val_trim.len()) },
        line_start,
        line_next,
        0,
    ))
}

fn parse_latex_env(
    ctx: &LineCtx<'_>,
    env: &[u8],
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<Element>, OrgInterrupted> {
    let name_start = ctx.base + ctx.pos + skip_indent(ctx.line) + 7;
    let close_end = if is_latex_env_close(ctx.line, env) {
        ctx.next_pos
    } else {
        let Some(end) = find_latex_close(ctx.root_bytes, ctx.next_pos, ctx.bytes.len(), env, cache, poll)? else {
            return Ok(None);
        };
        end
    };
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, close_end, poll)?;
    let kind = ElementKind::LatexEnvironment {
        name: name_start..(name_start + env.len()),
        value: (ctx.base + ctx.pos)..(ctx.base + close_end),
    };
    Ok(Some(ctx.elem(kind, end_rel, None, post_blank)))
}

fn scan_matching_lines(
    bytes: &[u8],
    mut cur: usize,
    pred: fn(&[u8]) -> bool,
    poll: &mut OrgPoll<'_>,
) -> Result<usize, OrgInterrupted> {
    while cur < bytes.len() {
        poll.tick()?;
        let (lend, lnext) = line_bounds(bytes, cur);
        if !pred(&bytes[cur..lend]) {
            break;
        }
        cur = lnext;
    }
    Ok(cur)
}

pub(super) fn parse_paragraph(ctx: &LineCtx<'_>, poll: &mut OrgPoll<'_>) -> Result<Element, OrgInterrupted> {
    let mut cur = ctx.next_pos;
    while cur < ctx.bytes.len() {
        poll.tick()?;
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let line = &ctx.bytes[cur..lend];
        if is_blank_line(line) || starts_new_element(line) {
            break;
        }
        cur = lnext;
    }
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur, poll)?;
    Ok(ctx.elem(ElementKind::Paragraph, end_rel, Some((ctx.pos, cur)), post_blank))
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

pub(super) fn consume_blank_lines(bytes: &[u8], mut pos: usize, poll: &mut OrgPoll<'_>) -> Result<(usize, usize), OrgInterrupted> {
    let mut count = 0usize;
    while pos < bytes.len() {
        poll.tick()?;
        let (lend, lnext) = line_bounds(bytes, pos);
        if !is_blank_line(&bytes[pos..lend]) {
            break;
        }
        count += 1;
        pos = lnext;
    }
    Ok((pos, count))
}

pub(super) fn plain_elem(kind: ElementKind, begin: usize, end: usize, post_blank: usize) -> Element {
    Element { kind, begin, end, post_affiliated: begin, contents_begin: None, contents_end: None, post_blank, affiliated: Vec::new() }
}
