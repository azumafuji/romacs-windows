//! Pure-Rust Org-mode element scanner over local byte slices (`&[u8]`).
//!
//! Used both for single-section `element_at(pos)` queries (with section bounds
//! from [`super::index::Index`]) and by [`super::fontify`] for single-pass
//! syntax highlighting without duplicating block/element parsing.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::Config;
use super::elements::{
    AffiliatedKeyword, CheckboxState, Element, ElementKind, GreaterBlockKind, IndexedBlockKind, ListItem,
    ListKind, PlanningData, find_balanced, find_balanced_bracket, find_subslice, headline_level, is_blank_line,
    is_block_close, is_clock_line, is_comment_line, is_diary_sexp_line, is_drawer_end, is_fixed_width_line,
    is_horizontal_rule, is_latex_env_close, is_planning_line, is_table_line, is_table_rule, line_bounds,
    parse_affiliated_keyword, parse_block_open, parse_drawer_open, parse_footnote_def_start, parse_headline,
    parse_keyword_line, parse_latex_env_open, parse_list_item_start, skip_indent,
    starts_with_ignore_ascii_case, trim_end_ws,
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

/// Parse all top-level Org elements in `bytes` (whose byte 0 maps to buffer offset `base`).
pub(crate) fn parse_elements(bytes: &[u8], base: usize, cfg: &Config) -> Vec<Element> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut after_headline = false;
    while pos < bytes.len() {
        let (line_end, next_pos) = line_bounds(bytes, pos);
        if is_blank_line(&bytes[pos..line_end]) {
            pos = next_pos;
            after_headline = false;
            continue;
        }
        let elem = parse_one_element(bytes, pos, base, after_headline, cfg);
        after_headline = matches!(elem.kind, ElementKind::Headline(_));
        let next = elem.end.saturating_sub(base);
        out.push(elem);
        pos = next.max(next_pos);
    }
    out
}

/// Parse a section slice into an [`ElementKind::Section`] wrapper plus its child elements.
pub(crate) fn parse_section(bytes: &[u8], base: usize, cfg: &Config) -> (Option<Element>, Vec<Element>) {
    let elements = parse_elements(bytes, base, cfg);
    let (Some(first), Some(last)) = (elements.first(), elements.last()) else {
        return (None, elements);
    };
    let section = Element {
        kind: ElementKind::Section,
        begin: first.begin,
        end: last.end,
        post_affiliated: first.begin,
        contents_begin: Some(first.begin),
        contents_end: Some(last.end),
        post_blank: 0,
        affiliated: Vec::new(),
    };
    (Some(section), elements)
}

/// Return the innermost element containing `target_byte` within `bytes` (starting at `base`).
pub(crate) fn element_at(bytes: &[u8], base: usize, target_byte: usize, cfg: &Config) -> Option<Element> {
    element_chain_at(bytes, base, target_byte, cfg).pop()
}

/// Return outermost-to-innermost elements containing `target_byte` within `bytes`.
pub(crate) fn element_chain_at(bytes: &[u8], base: usize, target_byte: usize, cfg: &Config) -> Vec<Element> {
    let mut chain = Vec::new();
    for elem in parse_elements(bytes, base, cfg) {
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
    elem: Element,
    target: usize,
    bytes: &[u8],
    base: usize,
    cfg: &Config,
    chain: &mut Vec<Element>,
) {
    match &elem.kind {
        ElementKind::PropertyDrawer { properties } => {
            let child = properties.iter().find(|p| target >= p.begin && target < p.end).cloned();
            chain.push(elem);
            if let Some(p) = child {
                chain.push(p);
            }
        }
        ElementKind::Table { rows, .. } => {
            let child = rows.iter().find(|r| target >= r.begin && target < r.end).cloned();
            chain.push(elem);
            if let Some(r) = child {
                chain.push(r);
            }
        }
        ElementKind::GreaterBlock { .. } | ElementKind::DynamicBlock { .. } | ElementKind::Drawer { .. } => {
            let inner = elem.contents_begin.zip(elem.contents_end);
            chain.push(elem);
            if let Some((cb, ce)) = inner
                && target >= cb
                && target < ce
                && cb >= base
                && ce <= base + bytes.len()
            {
                chain.extend(element_chain_at(&bytes[(cb - base)..(ce - base)], cb, target, cfg));
            }
        }
        _ => chain.push(elem),
    }
}

fn parse_one_element(bytes: &[u8], pos: usize, base: usize, after_headline: bool, cfg: &Config) -> Element {
    let (line_end, next_pos) = line_bounds(bytes, pos);
    let line = &bytes[pos..line_end];

    if headline_level(line).is_some()
        && let Some(mut hl) = parse_headline(line, base + pos, cfg)
    {
        let (end_rel, post_blank) = consume_blank_lines(bytes, next_pos);
        hl.pre_blank = post_blank;
        return plain_elem(ElementKind::Headline(hl), base + pos, base + end_rel, post_blank);
    }
    if after_headline && is_planning_line(line) {
        return parse_planning(bytes, pos, line_end, next_pos, base);
    }
    let (aff_start, post_aff, affiliated) = collect_affiliated(bytes, pos, base);
    let (eff_end, eff_next) = line_bounds(bytes, post_aff);
    let eff_line = &bytes[post_aff..eff_end];
    let ctx = LineCtx {
        bytes,
        base,
        aff_start,
        pos: post_aff,
        line_end: eff_end,
        next_pos: eff_next,
        line: eff_line,
        affiliated: &affiliated,
    };
    if let Some(elem) = try_parse_structured(&ctx) {
        return elem;
    }
    if post_aff > pos && (post_aff >= bytes.len() || is_blank_line(eff_line) || headline_level(eff_line).is_some()) {
        return parse_keyword_or_paragraph(bytes, pos, line_end, next_pos, base);
    }
    parse_paragraph(&ctx)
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

fn try_parse_structured(ctx: &LineCtx<'_>) -> Option<Element> {
    if ctx.pos >= ctx.bytes.len() || is_blank_line(ctx.line) || headline_level(ctx.line).is_some() {
        return None;
    }
    if let Some((kind, name, rest)) = parse_block_open(ctx.line)
        && let Some(elem) = parse_block(ctx, kind, name, rest)
    {
        return Some(elem);
    }
    if let Some((name, is_prop)) = parse_drawer_open(ctx.line)
        && let Some(elem) = parse_drawer(ctx, name, is_prop)
    {
        return Some(elem);
    }
    if let Some(env) = parse_latex_env_open(ctx.line)
        && let Some(elem) = parse_latex_env(ctx, env)
    {
        return Some(elem);
    }
    if is_table_line(ctx.line) {
        return Some(parse_table(ctx));
    }
    if parse_list_item_start(ctx.line).is_some() {
        return Some(parse_plain_list(ctx));
    }
    if parse_footnote_def_start(ctx.line).is_some() && ctx.affiliated.is_empty() {
        return Some(parse_footnote_def(ctx.bytes, ctx.pos, ctx.base));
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

fn parse_keyword_or_paragraph(bytes: &[u8], pos: usize, line_end: usize, next_pos: usize, base: usize) -> Element {
    let line = &bytes[pos..line_end];
    if let Some((key, value)) = parse_keyword_line(line, base + pos) {
        let (end_rel, post_blank) = consume_blank_lines(bytes, next_pos);
        return plain_elem(ElementKind::Keyword { key, value }, base + pos, base + end_rel, post_blank);
    }
    let ctx = LineCtx { bytes, base, aff_start: pos, pos, line_end, next_pos, line, affiliated: &[] };
    parse_paragraph(&ctx)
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

fn parse_block(ctx: &LineCtx<'_>, kind: IndexedBlockKind, name: &[u8], rest: &[u8]) -> Option<Element> {
    let mut cur = ctx.next_pos;
    let (mut body_end, mut after_close) = (None, ctx.next_pos);
    while cur < ctx.bytes.len() {
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let line = &ctx.bytes[cur..lend];
        if is_block_close(line, kind, name) {
            body_end = Some(cur);
            after_close = lnext;
            break;
        }
        if !kind.is_verbatim() && headline_level(line).is_some() {
            return None;
        }
        cur = lnext;
    }
    let body_end = body_end?;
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

fn trimmed_range(s: &[u8], base: usize) -> Option<Range<usize>> {
    let lead = skip_indent(s);
    let trimmed = trim_end_ws(&s[lead..]);
    (!trimmed.is_empty()).then(|| (base + lead)..(base + lead + trimmed.len()))
}

struct SrcHeader {
    language: Option<Range<usize>>,
    switches: Option<Range<usize>>,
    parameters: Option<Range<usize>>,
    preserve_indent: bool,
}

fn parse_src_header(rest: &[u8], rest_base: usize) -> SrcHeader {
    let (language, after_lang) = split_first_word(rest, rest_base);
    let Some(tail_range) = after_lang else {
        return SrcHeader { language, switches: None, parameters: None, preserve_indent: false };
    };
    let tail = &rest[(tail_range.start - rest_base)..(tail_range.end - rest_base)];
    let (mut cur, mut sw_end, mut preserve_indent) = (0usize, 0usize, false);
    while cur < tail.len() {
        let tok_start = cur + skip_indent(&tail[cur..]);
        if tok_start >= tail.len() {
            break;
        }
        let sub = &tail[tok_start..];
        let tok_len = if sub.starts_with(b"-i") && is_token_boundary(sub, 2) {
            preserve_indent = true;
            2
        } else if (sub.starts_with(b"-r") || sub.starts_with(b"-k") || sub.starts_with(b"-n") || sub.starts_with(b"+n"))
            && is_token_boundary(sub, 2)
        {
            2
        } else if sub.starts_with(b"-l") && sub.get(2) == Some(&b' ') {
            if let Some(q1) = memchr::memchr(b'"', &sub[3..])
                && let Some(q2) = memchr::memchr(b'"', &sub[3 + q1 + 1..])
            {
                3 + q1 + 1 + q2 + 1
            } else {
                break;
            }
        } else {
            break;
        };
        cur = tok_start + tok_len;
        sw_end = cur;
    }
    let switches = (sw_end > 0).then(|| tail_range.start..(tail_range.start + sw_end));
    let param_start = sw_end + skip_indent(&tail[sw_end..]);
    let parameters = (param_start < tail.len()).then(|| (tail_range.start + param_start)..tail_range.end);
    SrcHeader { language, switches, parameters, preserve_indent }
}

#[inline]
fn is_token_boundary(s: &[u8], idx: usize) -> bool {
    idx == s.len() || matches!(s[idx], b' ' | b'\t')
}

fn split_first_word(s: &[u8], base: usize) -> (Option<Range<usize>>, Option<Range<usize>>) {
    let lead = skip_indent(s);
    let trimmed = trim_end_ws(&s[lead..]);
    if trimmed.is_empty() {
        return (None, None);
    }
    let word_end = trimmed.iter().position(|&b| matches!(b, b' ' | b'\t')).unwrap_or(trimmed.len());
    let first = (base + lead)..(base + lead + word_end);
    let rest_skip = word_end + skip_indent(&trimmed[word_end..]);
    let rest = (rest_skip < trimmed.len()).then(|| (base + lead + rest_skip)..(base + lead + trimmed.len()));
    (Some(first), rest)
}

fn parse_drawer(ctx: &LineCtx<'_>, name: &[u8], is_prop: bool) -> Option<Element> {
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
            return None;
        }
        if is_prop && let Some(prop) = parse_node_property(line, ctx.base + cur, ctx.base + lnext) {
            props.push(prop);
        }
        cur = lnext;
    }
    let body_end = body_end?;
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

fn parse_latex_env(ctx: &LineCtx<'_>, env: &[u8]) -> Option<Element> {
    let name_start = ctx.base + ctx.pos + skip_indent(ctx.line) + 7;
    let mut after_close = is_latex_env_close(ctx.line, env).then_some(ctx.next_pos);
    if after_close.is_none() {
        let mut cur = ctx.next_pos;
        while cur < ctx.bytes.len() {
            let (lend, lnext) = line_bounds(ctx.bytes, cur);
            let line = &ctx.bytes[cur..lend];
            if is_latex_env_close(line, env) {
                after_close = Some(lnext);
                break;
            }
            if headline_level(line).is_some() {
                return None;
            }
            cur = lnext;
        }
    }
    let close_end = after_close?;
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

fn parse_plain_list(ctx: &LineCtx<'_>) -> Element {
    let Some((base_indent, mut kind, _)) = parse_list_item_start(ctx.line) else {
        return parse_paragraph(ctx);
    };
    let mut items = Vec::new();
    let mut cur = ctx.pos;
    while cur < ctx.bytes.len() {
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let Some((indent, _, bullet_rel)) = parse_list_item_start(&ctx.bytes[cur..lend]) else { break };
        if indent != base_indent {
            break;
        }
        let (item, next_item_pos) = parse_list_item(ctx.bytes, cur, lend, lnext, ctx.base, indent, bullet_rel);
        if item.tag.is_some() {
            kind = ListKind::Descriptive;
        }
        items.push(item);
        cur = next_item_pos;
    }
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur);
    ctx.elem(ElementKind::PlainList { kind, items }, end_rel, Some((ctx.pos, cur)), post_blank)
}

fn parse_list_item(
    bytes: &[u8],
    pos: usize,
    line_end: usize,
    next_pos: usize,
    base: usize,
    indent: usize,
    bullet_rel: Range<usize>,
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
    let (item_end, last_non_blank_end) = scan_list_item_body(bytes, next_pos, indent);
    let cb = (c < line.len() || item_end > next_pos).then_some(base + pos + c);
    let ce = cb.map(|_| base + last_non_blank_end);
    let item = ListItem {
        begin: base + pos,
        end: base + item_end,
        indent,
        bullet: (base + pos + bullet_rel.start)..(base + pos + bullet_rel.end),
        counter_set,
        checkbox,
        tag,
        contents_begin: cb,
        contents_end: ce,
    };
    (item, item_end)
}

fn scan_list_item_body(bytes: &[u8], next_pos: usize, indent: usize) -> (usize, usize) {
    let mut cur = next_pos;
    let mut blank_run = 0usize;
    let mut last_non_blank = next_pos;
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let l = &bytes[cur..lend];
        if is_blank_line(l) {
            blank_run += 1;
            if blank_run >= 2 {
                break;
            }
            cur = lnext;
            continue;
        }
        if headline_level(l).is_some() || parse_footnote_def_start(l).is_some() || skip_indent(l) <= indent {
            break;
        }
        blank_run = 0;
        last_non_blank = lnext;
        cur = lnext;
    }
    (if blank_run >= 2 { last_non_blank } else { cur }, last_non_blank)
}

fn parse_counter_set(line: &[u8], c: usize, line_base: usize) -> Option<Range<usize>> {
    let rest = &line[c..];
    if !rest.starts_with(b"[@") {
        return None;
    }
    let close = memchr::memchr(b']', &rest[2..])?;
    (close > 0).then(|| (line_base + c)..(line_base + c + 3 + close))
}

fn parse_checkbox(line: &[u8], c: usize, line_base: usize) -> Option<(Range<usize>, CheckboxState)> {
    let rest = &line[c..];
    if rest.len() < 3 || rest[0] != b'[' || rest[2] != b']' || (rest.len() > 3 && !matches!(rest[3], b' ' | b'\t')) {
        return None;
    }
    let state = match rest[1] {
        b' ' => CheckboxState::Off,
        b'X' => CheckboxState::On,
        b'-' => CheckboxState::Trans,
        _ => return None,
    };
    Some(((line_base + c)..(line_base + c + 3), state))
}

fn parse_footnote_def(bytes: &[u8], pos: usize, base: usize) -> Element {
    let (first_end, first_next) = line_bounds(bytes, pos);
    let label_rel = parse_footnote_def_start(&bytes[pos..first_end]).unwrap_or(0..0);
    let label = (base + pos + label_rel.start)..(base + pos + label_rel.end);
    let mut cur = first_next;
    let mut blank_run = 0usize;
    let mut content_end = first_next;
    while cur < bytes.len() {
        let (lend, lnext) = line_bounds(bytes, cur);
        let l = &bytes[cur..lend];
        if is_blank_line(l) {
            blank_run += 1;
            if blank_run >= 2 {
                break;
            }
            cur = lnext;
            continue;
        }
        if headline_level(l).is_some() || parse_footnote_def_start(l).is_some() {
            break;
        }
        blank_run = 0;
        content_end = lnext;
        cur = lnext;
    }
    let (end_rel, post_blank) = consume_blank_lines(bytes, content_end);
    Element {
        kind: ElementKind::FootnoteDefinition { label },
        begin: base + pos,
        end: base + end_rel,
        post_affiliated: base + pos,
        contents_begin: Some(base + pos + label_rel.end + 1),
        contents_end: Some(base + content_end),
        post_blank,
        affiliated: Vec::new(),
    }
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

fn starts_new_element(line: &[u8]) -> bool {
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
