//! Org-mode element data model and zero-allocation byte-level line classifiers
//! shared by the streaming structural index, element scanner, and fontifier.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::Config;

/// Kind of multi-line block/drawer tracked in the structural index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum IndexedBlockKind {
    Src,
    Example,
    Export,
    Comment,
    Verse,
    Quote,
    Center,
    Special,
    Dynamic,
    PropertyDrawer,
    Drawer,
    FootnoteDef,
    LatexEnv,
}

/// Greater block subtype (blocks whose contents are parsed as Org elements).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GreaterBlockKind {
    Verse,
    Quote,
    Center,
    Special,
}

/// Plain list bullet classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListKind {
    Unordered,
    Ordered,
    Descriptive,
}

/// Checkbox marker state inside a list item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckboxState {
    Off,
    On,
    Trans,
}

/// Affiliated keyword attached to the immediately following element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AffiliatedKeyword {
    pub(crate) line: Range<usize>,
    pub(crate) key: Range<usize>,
    pub(crate) opt_value: Option<Range<usize>>,
    pub(crate) value: Range<usize>,
    pub(crate) dual: bool,
}

/// Parsed fields of an Org headline line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeadlineData {
    pub(crate) level: u8,
    pub(crate) pre_blank: usize,
    pub(crate) stars: Range<usize>,
    pub(crate) todo: Option<(Range<usize>, bool)>,
    pub(crate) priority: Option<(Range<usize>, u8)>,
    pub(crate) commented: Option<Range<usize>>,
    pub(crate) title: Range<usize>,
    pub(crate) tags: Option<Range<usize>>,
    pub(crate) tag_ranges: Vec<Range<usize>>,
    pub(crate) line_end: usize,
}

/// Planning line timestamps (`SCHEDULED:`, `DEADLINE:`, `CLOSED:`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlanningData {
    pub(crate) scheduled: Option<(Range<usize>, Range<usize>)>,
    pub(crate) deadline: Option<(Range<usize>, Range<usize>)>,
    pub(crate) closed: Option<(Range<usize>, Range<usize>)>,
}

/// Single item inside a [`ElementKind::PlainList`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListItem {
    pub(crate) begin: usize,
    pub(crate) end: usize,
    pub(crate) indent: usize,
    pub(crate) bullet: Range<usize>,
    pub(crate) counter_set: Option<Range<usize>>,
    pub(crate) checkbox: Option<(Range<usize>, CheckboxState)>,
    pub(crate) tag: Option<Range<usize>>,
    pub(crate) contents_begin: Option<usize>,
    pub(crate) contents_end: Option<usize>,
}

/// Parsed Org element AST node (all positions are absolute buffer byte offsets).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Element {
    pub(crate) kind: ElementKind,
    pub(crate) begin: usize,
    pub(crate) end: usize,
    pub(crate) post_affiliated: usize,
    pub(crate) contents_begin: Option<usize>,
    pub(crate) contents_end: Option<usize>,
    pub(crate) post_blank: usize,
    pub(crate) affiliated: Vec<AffiliatedKeyword>,
}

/// All 23 Org 9.x element kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ElementKind {
    Headline(HeadlineData),
    Section,
    Planning(PlanningData),
    PropertyDrawer {
        properties: Vec<Element>,
    },
    NodeProperty {
        key: Range<usize>,
        value: Range<usize>,
    },
    Drawer {
        name: Range<usize>,
    },
    SrcBlock {
        language: Option<Range<usize>>,
        switches: Option<Range<usize>>,
        parameters: Option<Range<usize>>,
        preserve_indent: bool,
        value: Range<usize>,
    },
    ExampleBlock {
        switches: Option<Range<usize>>,
        value: Range<usize>,
    },
    ExportBlock {
        backend: Range<usize>,
        value: Range<usize>,
    },
    CommentBlock {
        value: Range<usize>,
    },
    GreaterBlock {
        kind: GreaterBlockKind,
        name: Range<usize>,
        parameters: Option<Range<usize>>,
    },
    DynamicBlock {
        name: Range<usize>,
        arguments: Option<Range<usize>>,
    },
    Keyword {
        key: Range<usize>,
        value: Range<usize>,
    },
    BabelCall {
        call: Range<usize>,
        inside_header: Option<Range<usize>>,
        arguments: Option<Range<usize>>,
        end_header: Option<Range<usize>>,
    },
    Comment {
        value: Range<usize>,
    },
    FixedWidth {
        value: Range<usize>,
    },
    HorizontalRule,
    Table {
        rows: Vec<Element>,
        tblfm: Vec<Range<usize>>,
    },
    TableRow {
        is_rule: bool,
    },
    PlainList {
        kind: ListKind,
        items: Vec<ListItem>,
    },
    FootnoteDefinition {
        label: Range<usize>,
    },
    LatexEnvironment {
        name: Range<usize>,
        value: Range<usize>,
    },
    Clock {
        timestamp: Option<Range<usize>>,
        duration: Option<Range<usize>>,
        running: bool,
    },
    DiarySexp {
        value: Range<usize>,
    },
    Paragraph,
}

// ---------------------------------------------------------------------------
// Fast byte-level line utilities shared across index, scanner, and fontify
// ---------------------------------------------------------------------------

/// Return `(line_end_no_eol, next_line_start)` for the line beginning at `pos`.
#[inline]
pub(crate) fn line_bounds(bytes: &[u8], pos: usize) -> (usize, usize) {
    if let Some(rel) = memchr::memchr(b'\n', &bytes[pos..]) {
        let nl = pos + rel;
        let end = if nl > pos && bytes[nl - 1] == b'\r' { nl - 1 } else { nl };
        (end, nl + 1)
    } else {
        let len = bytes.len();
        let end = if len > pos && bytes[len - 1] == b'\r' { len - 1 } else { len };
        (end, len)
    }
}

/// Skip leading ASCII spaces and tabs; returns count of leading bytes.
#[inline]
pub(crate) fn skip_indent(line: &[u8]) -> usize {
    let mut i = 0;
    while i < line.len() && matches!(line[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

/// Trim trailing ASCII spaces, tabs, and `\r`.
#[inline]
pub(crate) fn trim_end_ws(mut s: &[u8]) -> &[u8] {
    while let Some(&last) = s.last() {
        if matches!(last, b' ' | b'\t' | b'\r') {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

/// True when `line` contains only ASCII horizontal whitespace (or is empty).
#[inline]
pub(crate) fn is_blank_line(line: &[u8]) -> bool {
    line.iter().all(|&b| matches!(b, b' ' | b'\t' | b'\r'))
}

/// Case-insensitive ASCII prefix match.
#[inline]
pub(crate) fn starts_with_ignore_ascii_case(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

/// If `line` is an Org headline (`^\*+ `), return its star count clamped to `u8::MAX`.
#[inline]
pub(crate) fn headline_level(line: &[u8]) -> Option<u8> {
    if line.first().copied() != Some(b'*') {
        return None;
    }
    let mut stars = 1usize;
    while stars < line.len() && line[stars] == b'*' {
        stars += 1;
    }
    (stars < line.len() && line[stars] == b' ').then_some(u8::try_from(stars).unwrap_or(u8::MAX))
}

/// Parse an Org headline line into [`HeadlineData`].
pub(crate) fn parse_headline(line: &[u8], line_start: usize, cfg: &Config) -> Option<HeadlineData> {
    let level = headline_level(line)?;
    let star_count = usize::from(level);
    let stars = line_start..line_start + star_count;
    let mut cur = star_count;
    while cur < line.len() && line[cur] == b' ' {
        cur += 1;
    }
    let todo = parse_headline_todo(line, cur, line_start, cfg);
    if let Some((ref r, _)) = todo {
        cur = r.end - line_start;
        while cur < line.len() && line[cur] == b' ' {
            cur += 1;
        }
    }
    let priority = parse_headline_priority(line, cur, line_start);
    if let Some((ref r, _)) = priority {
        cur = r.end - line_start;
        while cur < line.len() && line[cur] == b' ' {
            cur += 1;
        }
    }
    let commented = parse_headline_comment(line, cur, line_start);
    if let Some(ref r) = commented {
        cur = r.end - line_start;
        while cur < line.len() && line[cur] == b' ' {
            cur += 1;
        }
    }
    let (title_end_rel, tags, tag_ranges) = parse_headline_tags(line, cur, line_start);
    let title_end_rel = title_end_rel.max(cur);
    let trimmed_end = trim_end_ws(&line[cur..title_end_rel]).len() + cur;
    Some(HeadlineData {
        level,
        pre_blank: 0,
        stars,
        todo,
        priority,
        commented,
        title: (line_start + cur)..(line_start + trimmed_end),
        tags,
        tag_ranges,
        line_end: line_start + line.len(),
    })
}

fn parse_headline_todo(line: &[u8], cur: usize, base: usize, cfg: &Config) -> Option<(Range<usize>, bool)> {
    let rest = &line[cur..];
    if rest.is_empty() {
        return None;
    }
    let word_end = rest.iter().position(|&b| matches!(b, b' ' | b'\t')).unwrap_or(rest.len());
    let word = &rest[..word_end];
    if cfg.todo_keywords.iter().any(|k| k.as_bytes() == word) {
        return Some(((base + cur)..(base + cur + word_end), false));
    }
    if cfg.done_keywords.iter().any(|k| k.as_bytes() == word) {
        return Some(((base + cur)..(base + cur + word_end), true));
    }
    None
}

fn parse_headline_priority(line: &[u8], cur: usize, base: usize) -> Option<(Range<usize>, u8)> {
    let rest = &line[cur..];
    if rest.len() >= 4
        && rest[0] == b'['
        && rest[1] == b'#'
        && rest[2].is_ascii_alphabetic()
        && rest[3] == b']'
        && (rest.len() == 4 || matches!(rest[4], b' ' | b'\t'))
    {
        return Some(((base + cur)..(base + cur + 4), rest[2]));
    }
    None
}

fn parse_headline_comment(line: &[u8], cur: usize, base: usize) -> Option<Range<usize>> {
    let rest = &line[cur..];
    if rest.starts_with(b"COMMENT") && (rest.len() == 7 || matches!(rest[7], b' ' | b'\t')) {
        return Some((base + cur)..(base + cur + 7));
    }
    None
}

fn parse_headline_tags(line: &[u8], title_start: usize, base: usize) -> (usize, Option<Range<usize>>, Vec<Range<usize>>) {
    let trimmed = trim_end_ws(line);
    let end = trimmed.len();
    if end < title_start + 3 || trimmed[end - 1] != b':' {
        return (end.max(title_start), None, Vec::new());
    }
    let mut i = end - 1;
    let mut colon_positions = vec![i];
    while i > title_start {
        i -= 1;
        let b = trimmed[i];
        if b == b':' {
            colon_positions.push(i);
            if i == title_start || matches!(trimmed[i - 1], b' ' | b'\t') {
                if colon_positions.len() >= 2 && valid_tag_spans(trimmed, &colon_positions) {
                    colon_positions.reverse();
                    let mut ranges = Vec::with_capacity(colon_positions.len() - 1);
                    for pair in colon_positions.windows(2) {
                        ranges.push((base + pair[0] + 1)..(base + pair[1]));
                    }
                    return (i, Some((base + i)..(base + end)), ranges);
                }
                break;
            }
        } else if !is_tag_byte(b) {
            break;
        }
    }
    (end, None, Vec::new())
}

fn valid_tag_spans(line: &[u8], rev_colons: &[usize]) -> bool {
    rev_colons.windows(2).all(|w| w[0] > w[1] + 1 && line[w[1] + 1..w[0]].iter().all(|&b| is_tag_byte(b)))
}

#[inline]
fn is_tag_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'@' | b'#' | b'%') || !b.is_ascii()
}

/// Match `^[ \t]*#+begin_<name> ...` or `^[ \t]*#+begin: ...` (case-insensitive).
/// Returns `(kind, name_slice, rest_after_name)` where `name_slice` is empty for dynamic blocks.
pub(crate) fn parse_block_open(line: &[u8]) -> Option<(IndexedBlockKind, &[u8], &[u8])> {
    let indent = skip_indent(line);
    let rest = &line[indent..];
    if !starts_with_ignore_ascii_case(rest, b"#+begin") {
        return None;
    }
    let after = &rest[7..];
    if let Some(after_colon) = after.strip_prefix(b":") {
        if after_colon.is_empty() || matches!(after_colon[0], b' ' | b'\t') {
            return Some((IndexedBlockKind::Dynamic, b"", after_colon));
        }
        return None;
    }
    let after_us = after.strip_prefix(b"_")?;
    let name_end = after_us.iter().position(|&b| matches!(b, b' ' | b'\t')).unwrap_or(after_us.len());
    if name_end == 0 {
        return None;
    }
    let name = &after_us[..name_end];
    if !name.iter().all(|&b| !b.is_ascii_whitespace()) {
        return None;
    }
    let kind = classify_block_name(name);
    Some((kind, name, &after_us[name_end..]))
}

#[inline]
pub(crate) fn classify_block_name(name: &[u8]) -> IndexedBlockKind {
    if name.eq_ignore_ascii_case(b"src") {
        IndexedBlockKind::Src
    } else if name.eq_ignore_ascii_case(b"example") {
        IndexedBlockKind::Example
    } else if name.eq_ignore_ascii_case(b"export") {
        IndexedBlockKind::Export
    } else if name.eq_ignore_ascii_case(b"comment") {
        IndexedBlockKind::Comment
    } else if name.eq_ignore_ascii_case(b"verse") {
        IndexedBlockKind::Verse
    } else if name.eq_ignore_ascii_case(b"quote") {
        IndexedBlockKind::Quote
    } else if name.eq_ignore_ascii_case(b"center") {
        IndexedBlockKind::Center
    } else {
        IndexedBlockKind::Special
    }
}

/// True when `line` closes an open `#+begin_<name>` or `#+begin:` block.
pub(crate) fn is_block_close(line: &[u8], kind: IndexedBlockKind, name: &[u8]) -> bool {
    let trimmed = trim_end_ws(&line[skip_indent(line)..]);
    if kind == IndexedBlockKind::Dynamic {
        return trimmed.eq_ignore_ascii_case(b"#+end:");
    }
    if !starts_with_ignore_ascii_case(trimmed, b"#+end_") {
        return false;
    }
    trimmed[6..].eq_ignore_ascii_case(name)
}

/// True when `bytes` is a non-empty identifier of Unicode alphanumerics, `-`, or `_`.
#[inline]
pub(crate) fn is_word_ident(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if bytes.is_ascii() {
        return bytes.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    }
    std::str::from_utf8(bytes)
        .is_ok_and(|s| s.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_'))
}

/// Match `^[ \t]*:[[:alnum:]_-]+:[ \t]*$` (excluding `:END:`).
/// Returns `(name_without_colons, is_property_drawer)`.
pub(crate) fn parse_drawer_open(line: &[u8]) -> Option<(&[u8], bool)> {
    let trimmed = trim_end_ws(&line[skip_indent(line)..]);
    if trimmed.len() < 3 || trimmed[0] != b':' || trimmed[trimmed.len() - 1] != b':' {
        return None;
    }
    let name = &trimmed[1..trimmed.len() - 1];
    if name.eq_ignore_ascii_case(b"end") || !is_word_ident(name) {
        return None;
    }
    Some((name, name.eq_ignore_ascii_case(b"properties")))
}

/// True when `line` is `^[ \t]*:END:[ \t]*$` (case-insensitive).
#[inline]
pub(crate) fn is_drawer_end(line: &[u8]) -> bool {
    trim_end_ws(&line[skip_indent(line)..]).eq_ignore_ascii_case(b":end:")
}

/// Match `^[ \t]*\begin{NAME}` and return `NAME`.
pub(crate) fn parse_latex_env_open(line: &[u8]) -> Option<&[u8]> {
    let rest = &line[skip_indent(line)..];
    let after = rest.strip_prefix(b"\\begin{")?;
    let close = memchr::memchr(b'}', after)?;
    let name = &after[..close];
    if name.is_empty() || !name.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'*') {
        return None;
    }
    Some(name)
}

/// True when `line` is solely `\end{env}` with optional surrounding horizontal whitespace.
pub(crate) fn is_latex_env_close(line: &[u8], env: &[u8]) -> bool {
    let trimmed = trim_end_ws(&line[skip_indent(line)..]);
    let Some(after) = trimmed.strip_prefix(b"\\end{") else { return false };
    after.len() == env.len() + 1 && &after[..env.len()] == env && after[env.len()] == b'}'
}

/// Match footnote definition at column 0: `^\[fn:[[:alnum:]_-]+\]`.
pub(crate) fn parse_footnote_def_start(line: &[u8]) -> Option<Range<usize>> {
    if !line.starts_with(b"[fn:") {
        return None;
    }
    let close = memchr::memchr(b']', &line[4..])?;
    let label = &line[4..4 + close];
    is_word_ident(label).then_some(4..4 + close)
}

/// Match `^[ \t]*#+KEY: VALUE` or dual `^[ \t]*#+KEY[OPT]: VALUE`.
pub(crate) fn parse_affiliated_keyword(line: &[u8], line_start: usize) -> Option<AffiliatedKeyword> {
    let indent = skip_indent(line);
    let rest = &line[indent..];
    if !rest.starts_with(b"#+") {
        return None;
    }
    let after_hash = &rest[2..];
    let key_end = after_hash
        .iter()
        .position(|&b| matches!(b, b':' | b'[' | b' ' | b'\t'))?;
    if key_end == 0 {
        return None;
    }
    let key_bytes = &after_hash[..key_end];
    let is_dual = key_bytes.eq_ignore_ascii_case(b"caption") || key_bytes.eq_ignore_ascii_case(b"results");
    let is_single = key_bytes.eq_ignore_ascii_case(b"header")
        || key_bytes.eq_ignore_ascii_case(b"name")
        || key_bytes.eq_ignore_ascii_case(b"plot")
        || starts_with_ignore_ascii_case(key_bytes, b"attr_");
    if !is_dual && !is_single {
        return None;
    }
    let key_start = line_start + indent + 2;
    let key = key_start..(key_start + key_end);
    let mut pos = key_end;
    let mut opt_value = None;
    if is_dual && after_hash.get(pos) == Some(&b'[') {
        let close = find_balanced_bracket(after_hash, pos)?;
        opt_value = Some((key_start + pos + 1)..(key_start + close));
        pos = close + 1;
    }
    if after_hash.get(pos) != Some(&b':') {
        return None;
    }
    let val_start = pos + 1 + skip_indent(&after_hash[pos + 1..]);
    let val_end = pos + 1 + trim_end_ws(&after_hash[pos + 1..]).len();
    let val_range = (key_start + val_start)..(key_start + val_end.max(val_start));
    Some(AffiliatedKeyword {
        line: line_start..(line_start + line.len()),
        key,
        opt_value,
        value: val_range,
        dual: is_dual,
    })
}

/// Match `^[ \t]*#+KEY: VALUE` (general keyword).
pub(crate) fn parse_keyword_line(line: &[u8], line_start: usize) -> Option<(Range<usize>, Range<usize>)> {
    let indent = skip_indent(line);
    let rest = &line[indent..];
    if !rest.starts_with(b"#+") {
        return None;
    }
    let after = &rest[2..];
    let colon = memchr::memchr(b':', after)?;
    if colon == 0 || after[..colon].iter().any(u8::is_ascii_whitespace) {
        return None;
    }
    let key_start = line_start + indent + 2;
    let val_rel = colon + 1 + skip_indent(&after[colon + 1..]);
    let val_end = colon + 1 + trim_end_ws(&after[colon + 1..]).len();
    Some((key_start..(key_start + colon), (key_start + val_rel)..(key_start + val_end.max(val_rel))))
}

/// Match a plain list item bullet line. Returns `(indent, kind, bullet_rel_range)`.
pub(crate) fn parse_list_item_start(line: &[u8]) -> Option<(usize, ListKind, Range<usize>)> {
    let indent = skip_indent(line);
    let rest = &line[indent..];
    if rest.is_empty() {
        return None;
    }
    match rest[0] {
        b'-' | b'+' => {
            if rest.len() == 1 || matches!(rest[1], b' ' | b'\t') {
                return Some((indent, ListKind::Unordered, indent..(indent + 1)));
            }
        }
        b'*' if indent > 0 => {
            if rest.len() == 1 || matches!(rest[1], b' ' | b'\t') {
                return Some((indent, ListKind::Unordered, indent..(indent + 1)));
            }
        }
        b'0'..=b'9' => {
            let mut end = 1;
            while end < rest.len() && rest[end].is_ascii_digit() {
                end += 1;
            }
            if end < rest.len()
                && matches!(rest[end], b'.' | b')')
                && (end + 1 == rest.len() || matches!(rest[end + 1], b' ' | b'\t'))
            {
                return Some((indent, ListKind::Ordered, indent..(indent + end + 1)));
            }
        }
        b'a'..=b'z' | b'A'..=b'Z'
            if rest.len() >= 2
                && matches!(rest[1], b'.' | b')')
                && (rest.len() == 2 || matches!(rest[2], b' ' | b'\t')) =>
        {
            return Some((indent, ListKind::Ordered, indent..(indent + 2)));
        }
        _ => {}
    }
    None
}

#[inline]
pub(crate) fn is_horizontal_rule(line: &[u8]) -> bool {
    let trimmed = trim_end_ws(&line[skip_indent(line)..]);
    trimmed.len() >= 5 && trimmed.iter().all(|&b| b == b'-')
}

#[inline]
pub(crate) fn is_table_line(line: &[u8]) -> bool {
    let rest = &line[skip_indent(line)..];
    rest.first() == Some(&b'|')
}

#[inline]
pub(crate) fn is_table_rule(line: &[u8]) -> bool {
    let rest = &line[skip_indent(line)..];
    rest.starts_with(b"|-")
}

#[inline]
pub(crate) fn is_comment_line(line: &[u8]) -> bool {
    let rest = &line[skip_indent(line)..];
    rest.first() == Some(&b'#') && (rest.len() == 1 || matches!(rest[1], b' ' | b'\t'))
}

#[inline]
pub(crate) fn is_fixed_width_line(line: &[u8]) -> bool {
    let rest = &line[skip_indent(line)..];
    rest.first() == Some(&b':') && (rest.len() == 1 || matches!(rest[1], b' ' | b'\t'))
}

#[inline]
pub(crate) fn is_clock_line(line: &[u8]) -> bool {
    line[skip_indent(line)..].starts_with(b"CLOCK:")
}

#[inline]
pub(crate) fn is_diary_sexp_line(line: &[u8]) -> bool {
    line.starts_with(b"%%(")
}

#[inline]
pub(crate) fn is_planning_line(line: &[u8]) -> bool {
    let rest = &line[skip_indent(line)..];
    rest.starts_with(b"SCHEDULED:") || rest.starts_with(b"DEADLINE:") || rest.starts_with(b"CLOSED:")
}

#[inline]
pub(crate) fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let first = needle[0];
    let mut offset = 0;
    while let Some(pos) = memchr::memchr(first, &hay[offset..]) {
        let abs = offset + pos;
        if abs + needle.len() > hay.len() {
            return None;
        }
        if &hay[abs..abs + needle.len()] == needle {
            return Some(abs);
        }
        offset = abs + 1;
    }
    None
}

/// Find the matching `close_ch` for `open_ch` at `open` in `bytes`.
pub(crate) fn find_balanced(bytes: &[u8], open: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &b) in bytes[open..].iter().enumerate() {
        if b == open_ch {
            depth += 1;
        } else if b == close_ch {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(open + i);
            }
        }
    }
    None
}

/// Parsed header of a `#+begin_src` line.
pub(crate) struct SrcHeader {
    pub(crate) language: Option<Range<usize>>,
    pub(crate) switches: Option<Range<usize>>,
    pub(crate) parameters: Option<Range<usize>>,
    pub(crate) preserve_indent: bool,
}

/// Trim leading/trailing horizontal whitespace and return non-empty absolute range.
pub(crate) fn trimmed_range(s: &[u8], base: usize) -> Option<Range<usize>> {
    let lead = skip_indent(s);
    let trimmed = trim_end_ws(&s[lead..]);
    (!trimmed.is_empty()).then(|| (base + lead)..(base + lead + trimmed.len()))
}

/// Split `s` into `(first_word_range, optional_trimmed_rest_range)`.
pub(crate) fn split_first_word(s: &[u8], base: usize) -> (Option<Range<usize>>, Option<Range<usize>>) {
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

/// Parse language, switches (`-i`, `-n`, `+n`, `-r`, `-k`, `-l "..."`), and header arguments.
pub(crate) fn parse_src_header(rest: &[u8], rest_base: usize) -> SrcHeader {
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
        let boundary = |idx: usize| idx == sub.len() || matches!(sub[idx], b' ' | b'\t');
        let tok_len = if sub.starts_with(b"-i") && boundary(2) {
            preserve_indent = true;
            2
        } else if (sub.starts_with(b"-r") || sub.starts_with(b"-k") || sub.starts_with(b"-n") || sub.starts_with(b"+n"))
            && boundary(2)
        {
            2
        } else if sub.starts_with(b"-l") && sub.get(2) == Some(&b' ') {
            if let Some(q1) = memchr::memchr(b'"', &sub[3..])
                && let Some(q2) = memchr::memchr(b'"', &sub[3 + q1 + 1..])
            {
                5 + q1 + q2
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

/// Find the matching `]` for `[` at `open` in `bytes`.
#[inline]
pub(crate) fn find_balanced_bracket(bytes: &[u8], open: usize) -> Option<usize> {
    find_balanced(bytes, open, b'[', b']')
}
