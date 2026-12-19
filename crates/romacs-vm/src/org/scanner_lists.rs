//! Table, plain-list, footnote-definition, clock, and Babel-call element
//! parsers shared by [`super::scanner`].
#![forbid(unsafe_code)]

use std::ops::Range;

use super::elements::{
    CheckboxState, Element, ElementKind, ListItem, ListKind, find_balanced, find_balanced_bracket,
    find_subslice, headline_level, is_blank_line, is_table_line, is_table_rule, line_bounds,
    parse_footnote_def_start, parse_list_item_start, skip_indent, starts_with_ignore_ascii_case,
    trim_end_ws,
};
use super::scanner::{LineCtx, consume_blank_lines, parse_paragraph, plain_elem, scan_planning_timestamp};
use super::scanner_cache::{ScanCache, skip_enclosed_block};
use super::{OrgInterrupted, OrgPoll};

pub(super) fn parse_table(ctx: &LineCtx<'_>, poll: &mut OrgPoll<'_>) -> Result<Element, OrgInterrupted> {
    let mut cur = ctx.pos;
    let mut rows = Vec::new();
    while cur < ctx.bytes.len() {
        poll.tick()?;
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
        poll.tick()?;
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let line = &ctx.bytes[cur..lend];
        if !starts_with_ignore_ascii_case(&line[skip_indent(line)..], b"#+tblfm:") {
            break;
        }
        tblfm.push((ctx.base + cur)..(ctx.base + lend));
        cur = lnext;
    }
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur, poll)?;
    Ok(ctx.elem(ElementKind::Table { rows, tblfm }, end_rel, Some((ctx.pos, rows_end)), post_blank))
}

pub(super) fn parse_plain_list(
    ctx: &LineCtx<'_>,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Element, OrgInterrupted> {
    let Some((base_indent, mut kind, _)) = parse_list_item_start(ctx.line) else {
        return parse_paragraph(ctx, poll);
    };
    let (mut items, mut cur) = (Vec::new(), ctx.pos);
    while cur < ctx.bytes.len() {
        poll.tick()?;
        let (lend, lnext) = line_bounds(ctx.bytes, cur);
        let Some((indent, _, bullet_rel)) = parse_list_item_start(&ctx.bytes[cur..lend]) else { break };
        if indent != base_indent { break; }
        let (item, next_item_pos) =
            parse_list_item(ctx.root_bytes, ctx.bytes, cur, lend, lnext, ctx.base, indent, bullet_rel, cache, poll)?;
        if item.tag.is_some() { kind = ListKind::Descriptive; }
        items.push(item);
        cur = next_item_pos;
    }
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, cur, poll)?;
    Ok(ctx.elem(ElementKind::PlainList { kind, items }, end_rel, Some((ctx.pos, cur)), post_blank))
}

#[expect(clippy::too_many_arguments, reason = "Internal list-item parser threads slice bounds, indent, bullet, cache, and poll")]
fn parse_list_item(
    root_bytes: &[u8],
    bytes: &[u8],
    pos: usize,
    line_end: usize,
    next_pos: usize,
    base: usize,
    indent: usize,
    bullet_rel: Range<usize>,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<(ListItem, usize), OrgInterrupted> {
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
    let (item_end, last_non_blank_end) = scan_list_item_body(root_bytes, bytes, next_pos, indent, cache, poll)?;
    let cb = (c < line.len() || item_end > next_pos).then_some(base + pos + c);
    let item = ListItem {
        begin: base + pos, end: base + item_end, indent,
        bullet: (base + pos + bullet_rel.start)..(base + pos + bullet_rel.end),
        counter_set, checkbox, tag, contents_begin: cb, contents_end: cb.map(|_| base + last_non_blank_end),
    };
    Ok((item, item_end))
}

fn scan_list_item_body(
    root_bytes: &[u8],
    bytes: &[u8],
    next_pos: usize,
    indent: usize,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<(usize, usize), OrgInterrupted> {
    let (mut cur, mut blank_run, mut last_non_blank) = (next_pos, 0usize, next_pos);
    while cur < bytes.len() {
        poll.tick()?;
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
        let next = skip_enclosed_block(root_bytes, lnext, bytes.len(), l, cache, poll)?.unwrap_or(lnext);
        (blank_run, last_non_blank, cur) = (0, next, next);
    }
    Ok((if blank_run >= 2 { last_non_blank } else { cur }, last_non_blank))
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

pub(super) fn parse_footnote_def(
    root_bytes: &[u8],
    bytes: &[u8],
    pos: usize,
    base: usize,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Element, OrgInterrupted> {
    let (first_end, first_next) = line_bounds(bytes, pos);
    let label_rel = parse_footnote_def_start(&bytes[pos..first_end]).unwrap_or(0..0);
    let label = (base + pos + label_rel.start)..(base + pos + label_rel.end);
    let (mut cur, mut blank_run, mut content_end) = (first_next, 0usize, first_next);
    while cur < bytes.len() {
        poll.tick()?;
        let (lend, lnext) = line_bounds(bytes, cur);
        let l = &bytes[cur..lend];
        if is_blank_line(l) {
            blank_run += 1;
            if blank_run >= 2 { break; }
            cur = lnext;
            continue;
        }
        if headline_level(l).is_some() || parse_footnote_def_start(l).is_some() { break; }
        let next = skip_enclosed_block(root_bytes, lnext, bytes.len(), l, cache, poll)?.unwrap_or(lnext);
        (blank_run, content_end, cur) = (0, next, next);
    }
    let (end_rel, post_blank) = consume_blank_lines(bytes, content_end, poll)?;
    let mut elem = plain_elem(ElementKind::FootnoteDefinition { label }, base + pos, base + end_rel, post_blank);
    (elem.contents_begin, elem.contents_end) = (Some(base + pos + label_rel.end + 1), Some(base + content_end));
    Ok(elem)
}

pub(super) fn parse_clock(ctx: &LineCtx<'_>, poll: &mut OrgPoll<'_>) -> Result<Element, OrgInterrupted> {
    let indent = skip_indent(ctx.line);
    let after_kw = indent + 6 + skip_indent(&ctx.line[indent + 6..]);
    let timestamp = scan_planning_timestamp(ctx.line, after_kw)
        .map(|e| (ctx.base + ctx.pos + after_kw)..(ctx.base + ctx.pos + e));
    let duration = find_subslice(ctx.line, b"=>").map(|arrow| {
        let s = arrow + 2 + skip_indent(&ctx.line[arrow + 2..]);
        (ctx.base + ctx.pos + s)..(ctx.base + ctx.pos + s + trim_end_ws(&ctx.line[s..]).len())
    });
    let running = timestamp.is_some() && duration.is_none();
    let (end_rel, post_blank) = consume_blank_lines(ctx.bytes, ctx.next_pos, poll)?;
    Ok(ctx.elem(ElementKind::Clock { timestamp, duration, running }, end_rel, None, post_blank))
}

pub(super) fn parse_babel_call(bytes: &[u8], value: Range<usize>, base: usize) -> ElementKind {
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
