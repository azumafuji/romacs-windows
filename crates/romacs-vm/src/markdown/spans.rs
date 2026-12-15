//! pulldown-cmark's events as spans by [`Kind`].
use super::{FrontMatter, Kind};
use pulldown_cmark::{BrokenLink, CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, Options, Parser, Tag};
use std::ops::Range;

/// KIND over START..END, DEPTH its element's nesting: where spans
/// overlap, the deeper one's face comes first. Markup is deepest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
    pub depth: u32,
}

/// A document's spans; the line starts of its top-level blocks (ascending),
/// from which [`super::restart`] picks; its code blocks; and its link
/// reference definitions, each where it starts and the label it defines
/// ([`label_key`]).
#[derive(Debug, Default)]
pub(crate) struct Parsed {
    pub spans: Vec<Span>,
    pub tops: Vec<usize>,
    /// Byte offset of the Markdown body, unknown while a leading YAML fence is open.
    pub body_start: Option<usize>,
    pub codes: Vec<Code>,
    pub labels: Vec<(usize, String)>,
    /// Each link's range and destination (empty when its definition is
    /// outside the text).
    pub links: Vec<(Range<usize>, String)>,
    /// Ascending, disjoint byte ranges of labelled link syntax (opening `[`
    /// and closing `](dest)` / `][ref]` / `]`) that descriptive link display
    /// hides.
    pub link_hide: Vec<Range<usize>>,
}

/// A code block's text, and the language its fence names (its info
/// string's first word), if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Code {
    pub language: Option<String>,
    pub body: Range<usize>,
    /// Whether a fence opens it: neither indented nor front matter.
    pub fenced: bool,
}

/// Markup's depth: above every element's.
const MARKUP: u32 = u32::MAX;

/// The dialect: `CommonMark`, with GFM's tables, strikethrough, task lists
/// and quote alerts.
pub(crate) fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_GFM
}

/// What remains to do when an element closes. Only delimited elements
/// need the first and last byte offsets of their children.
enum Frame {
    Around { range: Range<usize>, children: Option<(usize, usize)>, suffix: Suffix },
    Fenced { range: Range<usize>, children: Option<(usize, usize)> },
    Indented(Range<usize>),
    Table { range: Range<usize>, cells: Vec<Range<usize>>, delimiter: Range<usize> },
    Quote,
    Plain,
}

/// The text after the last child of a heading or inline element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Suffix {
    Markup,
    /// A destination whose syntax stays visible (image or autolink).
    Url,
    /// A destination that descriptive link display may hide.
    BracketedLink,
}

/// TEXT's spans and top-level block starts.
pub(crate) fn spans(text: &str) -> Parsed {
    spans_with(text, true, &|_| false)
}

/// TEXT's spans, a reference to a label KNOWN says is defined (elsewhere
/// in the document TEXT is part of) taken as a link.
pub(crate) fn spans_with(text: &str, document_start: bool, known: &dyn Fn(&str) -> bool) -> Parsed {
    let front = if document_start { FrontMatter::read(text) } else { FrontMatter::Absent };
    let offset = front.end();
    let mut out = Parsed { body_start: Some(offset), ..Parsed::default() };
    match front {
        FrontMatter::Yaml { body, end } => {
            out.tops.push(0);
            markup(&mut out.spans, 0, body.start);
            markup(&mut out.spans, body.end, end);
            out.codes.push(Code { language: Some("yaml".into()), body, fenced: false });
        }
        FrontMatter::Unclosed => out.body_start = None,
        FrontMatter::Absent => {}
    }
    let mut open = Vec::new();
    let resolve = |link: BrokenLink<'_>| known(&label_key(&link.reference)).then_some((CowStr::Borrowed(""), CowStr::Borrowed("")));
    let mut parser = Parser::new_with_broken_link_callback(&text[offset..], options(), Some(resolve)).into_offset_iter();
    for (event, range) in parser.by_ref() {
        let range = offset + range.start..offset + range.end;
        record_event(text, event, range, &mut open, &mut out);
    }
    for (label, definition) in parser.reference_definitions().iter() {
        let span = offset + definition.span.start..offset + definition.span.end;
        out.spans.push(Span { start: span.start, end: span.end, kind: Kind::Url, depth: 0 });
        out.labels.push((span.start, label_key(label)));
    }
    out.tops.dedup();
    out.labels.sort();
    normalize_ranges(&mut out.link_hide);
    out
}

fn record_event(text: &str, event: Event<'_>, range: Range<usize>, open: &mut Vec<Frame>, out: &mut Parsed) {
    if let Event::End(_) = event {
        if let Some(frame) = open.pop() {
            close(text, frame, out);
        }
        return;
    }
    let depth = u32::try_from(open.len()).unwrap_or(u32::MAX - 1);
    if depth == 0 && matches!(event, Event::Start(_) | Event::Rule) {
        out.tops.push(line_start(text, range.start));
    }
    if !matches!(event, Event::Rule) {
        note_child(open, &range);
    }
    let Event::Start(tag) = event else {
        return record_leaf(text, &event, &range, depth, &mut out.spans);
    };
    let (span, frame) = opening(text, &tag, &range, depth);
    out.spans.extend(span);
    match tag {
        Tag::Link { dest_url, .. } => out.links.push((range, dest_url.into_string())),
        Tag::BlockQuote(_) => {
            let nesting = 1 + open.iter().filter(|f| matches!(f, Frame::Quote)).count();
            quote_markers(text, &range, nesting, &mut out.spans);
        }
        Tag::TableHead | Tag::TableRow | Tag::TableCell => note_table_part(open, &tag, range),
        _ => {}
    }
    open.push(frame);
}

fn record_leaf(text: &str, event: &Event<'_>, range: &Range<usize>, depth: u32, spans: &mut Vec<Span>) {
    let element = |kind| Span { start: range.start, end: range.end, kind, depth };
    match event {
        Event::Code(_) => {
            spans.push(element(Kind::Code));
            let ticks = text[range.clone()].bytes().take_while(|&b| b == b'`').count();
            if range.len() >= 2 * ticks {
                markup(spans, range.start, range.start + ticks);
                markup(spans, range.end - ticks, range.end);
            }
        }
        Event::InlineHtml(_) => spans.push(element(Kind::Html)),
        Event::TaskListMarker(_) => spans.push(element(Kind::Task)),
        Event::Rule => spans.push(element(Kind::Rule)),
        _ => {}
    }
}

/// An opening tag's face span and the work deferred to its closing tag.
fn opening(text: &str, tag: &Tag<'_>, range: &Range<usize>, depth: u32) -> (Option<Span>, Frame) {
    let span = |kind| Some(Span { start: range.start, end: range.end, kind, depth });
    let around = |kind, suffix| (span(kind), Frame::Around { range: range.clone(), children: None, suffix });
    match tag {
        Tag::Heading { level, .. } => around(Kind::Heading(heading_level(*level)), Suffix::Markup),
        Tag::Emphasis => around(Kind::Emphasis, Suffix::Markup),
        Tag::Strong => around(Kind::Strong, Suffix::Markup),
        Tag::Strikethrough => around(Kind::Strike, Suffix::Markup),
        Tag::Image { .. } => around(Kind::Image, Suffix::Url),
        Tag::Link { link_type: LinkType::Autolink | LinkType::Email, .. } => around(Kind::Link, Suffix::Url),
        Tag::Link { .. } => around(Kind::Link, Suffix::BracketedLink),
        Tag::CodeBlock(CodeBlockKind::Fenced(_)) => {
            (Some(fenced_span(text, range, depth)), Frame::Fenced { range: range.clone(), children: None })
        }
        Tag::CodeBlock(CodeBlockKind::Indented) => (span(Kind::CodeBlock), Frame::Indented(range.clone())),
        Tag::BlockQuote(_) => (span(Kind::Quote), Frame::Quote),
        Tag::Item => {
            let marker = list_marker(&text[range.clone()]);
            let span = (marker > 0).then_some(Span { start: range.start, end: range.start + marker, kind: Kind::ListMarker, depth });
            (span, Frame::Plain)
        }
        Tag::Table(_) => {
            let delimiter = range.end..range.end;
            (span(Kind::Table), Frame::Table { range: range.clone(), cells: Vec::new(), delimiter })
        }
        Tag::TableHead => (span(Kind::TableHeader), Frame::Plain),
        Tag::HtmlBlock => (span(Kind::Html), Frame::Plain),
        _ => (None, Frame::Plain),
    }
}

/// Extend a fenced block through its closing line break so its band
/// reaches the window's edge (`:extend`) on that line too.
fn fenced_span(text: &str, range: &Range<usize>, depth: u32) -> Span {
    let rest = &text[range.end..];
    let line_break = if text[range.clone()].ends_with('\n') {
        0
    } else if rest.starts_with("\r\n") {
        2
    } else {
        usize::from(rest.starts_with('\n'))
    };
    Span { start: range.start, end: range.end + line_break, kind: Kind::CodeBlock, depth }
}

/// The delimiter runs from the header's end to the first body row,
/// or the end of the table when there are no body rows.
fn note_table_part(open: &mut [Frame], tag: &Tag<'_>, range: Range<usize>) {
    for frame in open.iter_mut().rev() {
        let Frame::Table { cells, delimiter, .. } = frame else { continue };
        match tag {
            Tag::TableHead => delimiter.start = range.end,
            Tag::TableRow => delimiter.end = delimiter.end.min(range.start),
            Tag::TableCell => cells.push(range),
            _ => {}
        }
        break;
    }
}

/// The markup an element adds as it closes, and a code block's record.
fn close(text: &str, frame: Frame, out: &mut Parsed) {
    match frame {
        Frame::Around { range, children, suffix } => close_around(text, range, children, suffix, out),
        Frame::Fenced { range, children } => close_fence(text, range, children, out),
        Frame::Indented(body) => out.codes.push(Code { language: None, body, fenced: false }),
        Frame::Table { range, mut cells, delimiter } => {
            table_pipe_markup(text, range, &mut cells, &mut out.spans);
            markup(&mut out.spans, delimiter.start, delimiter.end);
        }
        Frame::Quote | Frame::Plain => {}
    }
}

fn close_fence(text: &str, range: Range<usize>, children: Option<(usize, usize)>, out: &mut Parsed) {
    let Range { start, end } = range;
    let first_line = line_end(text, start).min(end);
    let (body_start, body_end) = children.unwrap_or((first_line, first_line));
    let body = body_start..body_end.max(body_start);
    let fence_end = body.start.max(first_line);
    let line = &text[start..first_line];
    let spans = &mut out.spans;
    let language = if let Some(info) = fence_info(line) {
        markup(spans, start, start + info.start);
        spans.push(Span { start: start + info.start, end: start + info.end, kind: Kind::Language, depth: MARKUP });
        markup(spans, start + info.end, fence_end);
        line[info].split_whitespace().next().map(str::to_owned)
    } else {
        markup(spans, start, fence_end);
        None
    };
    markup(spans, body.end, end);
    out.codes.push(Code { language, body, fenced: true });
}

/// Mark every pipe byte in RANGE of TEXT that lies outside all CELLS as markup.
fn table_pipe_markup(text: &str, range: Range<usize>, cells: &mut [Range<usize>], spans: &mut Vec<Span>) {
    if !cells.is_sorted_by_key(|c| c.start) {
        cells.sort_unstable_by_key(|c| c.start);
    }
    let mut cell = 0;
    for rel in memchr::memchr_iter(b'|', text[range.clone()].as_bytes()) {
        let at = range.start + rel;
        while cell < cells.len() && cells[cell].end <= at {
            cell += 1;
        }
        if cells.get(cell).is_none_or(|c| c.start > at) {
            markup(spans, at, at + 1);
        }
    }
}

/// A child element or text at RANGE: its parent's markup ends there.
fn note_child(open: &mut [Frame], range: &Range<usize>) {
    if let Some(Frame::Around { children, .. } | Frame::Fenced { children, .. }) = open.last_mut() {
        let (first, last) = children.unwrap_or((range.start, range.end));
        *children = Some((first.min(range.start), last.max(range.end)));
    }
}

fn markup(spans: &mut Vec<Span>, start: usize, end: usize) {
    if start < end {
        spans.push(Span { start, end, kind: Kind::Markup, depth: MARKUP });
    }
}

/// Markup at either end of a heading or inline element.
fn close_around(text: &str, range: Range<usize>, children: Option<(usize, usize)>, suffix: Suffix, out: &mut Parsed) {
    let Range { start, end } = range;
    let destination = suffix != Suffix::Markup;
    match children {
        Some((first, last)) => {
            markup(&mut out.spans, start, first);
            if destination && end - last > 1 {
                out.spans.push(Span { start: last, end, kind: Kind::Url, depth: MARKUP });
            } else {
                markup(&mut out.spans, last, end);
            }
            if suffix == Suffix::BracketedLink {
                record_link_hide(text, start, first, last, end, &mut out.link_hide);
            }
        }
        None if destination => out.spans.push(Span { start, end, kind: Kind::Url, depth: MARKUP }),
        None => markup(&mut out.spans, start, end),
    }
}

/// Record a labelled bracketed link's hideable opening `[` byte and closing
/// suffix (`](dest)`, `][ref]`, or `]`) when the suffix stays on one line.
fn record_link_hide(text: &str, start: usize, first: usize, last: usize, end: usize, out: &mut Vec<Range<usize>>) {
    if first < last
        && text.get(start..).is_some_and(|rest| rest.starts_with('['))
        && text.get(last..end).is_some_and(|suffix| suffix.starts_with(']') && !suffix.contains('\n'))
    {
        out.push(start..(start + 1));
        out.push(last..end);
    }
}

/// Sort RANGES ascending and merge touching or overlapping entries.
fn normalize_ranges(ranges: &mut Vec<Range<usize>>) {
    ranges.retain(|r| r.start < r.end);
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    *ranges = merged;
}

/// The `>` markers of a block quote at RANGE, NESTING quotes deep (itself
/// counted): its own on its first line, which RANGE starts at, then on
/// each later line the NESTING markers that lead it, its own and its outer
/// quotes'. A `>` past those is the quote's text.
fn quote_markers(text: &str, range: &Range<usize>, nesting: usize, spans: &mut Vec<Span>) {
    let bytes = text.as_bytes();
    let mut line = range.start;
    let mut limit = 1;
    while line < range.end {
        let mut at = line;
        for _ in 0..limit {
            while at < range.end && matches!(bytes[at], b' ' | b'\t') {
                at += 1;
            }
            if at >= range.end || bytes[at] != b'>' {
                break;
            }
            markup(spans, at, at + 1);
            at += 1;
        }
        line = line_end(text, line);
        limit = nesting;
    }
}

/// The length of the list marker ITEM starts with: a bullet, or digits
/// with `.` or `)`.
fn list_marker(item: &str) -> usize {
    let bytes = item.as_bytes();
    match bytes.first() {
        Some(b'-' | b'*' | b'+') => 1,
        Some(b'0'..=b'9') => {
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if matches!(bytes.get(digits), Some(b'.' | b')')) { digits + 1 } else { 0 }
        }
        _ => 0,
    }
}

/// The info string of an opening fence LINE, as a range in it.
fn fence_info(line: &str) -> Option<Range<usize>> {
    let info = line.trim_start().trim_start_matches(['`', '~']).trim_start();
    let start = line.len() - info.len();
    let end = start + info.trim_end().len();
    (start < end).then_some(start..end)
}

/// A link label as references match it: case folded, its runs of white
/// space one space.
pub(crate) fn label_key(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

pub(crate) fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// The start of the line holding AT.
pub(crate) fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// The start of the line after the one holding AT, or TEXT's end.
pub(crate) fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
}
