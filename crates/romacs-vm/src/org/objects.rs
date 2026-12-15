//! Single-pass pure-Rust Org-mode inline object parser over `&[u8]`.
//!
//! Uses a 256-byte trigger table so plain prose skips directly to candidate
//! markup bytes at linear speed with zero regex overhead.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::Config;
use super::elements::{find_balanced, find_balanced_bracket, find_subslice};

/// Emphasis delimiter kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmphasisKind {
    Bold,
    Italic,
    Underline,
    Code,
    Verbatim,
    StrikeThrough,
}

/// Org link syntax form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkKind {
    Bracket,
    Angle,
    Plain,
}

/// Org timestamp classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimestampKind {
    Active,
    Inactive,
    ActiveRange,
    InactiveRange,
}

/// Parsed Org inline object (positions are absolute buffer byte offsets).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Object {
    pub(crate) kind: ObjectKind,
    pub(crate) begin: usize,
    pub(crate) end: usize,
}

/// All Org 9.x inline object kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Emphasis { kind: EmphasisKind, contents: Range<usize> },
    Link { kind: LinkKind, path: Range<usize>, description: Option<Range<usize>> },
    FootnoteReference { label: Option<Range<usize>>, definition: Option<Range<usize>> },
    Timestamp { kind: TimestampKind, active: bool },
    Citation { style: Option<Range<usize>>, body: Range<usize> },
    ExportSnippet { backend: Range<usize>, value: Range<usize> },
    Macro { name: Range<usize>, args: Option<Range<usize>> },
    InlineSrcBlock { language: Range<usize>, parameters: Option<Range<usize>>, body: Range<usize> },
    InlineBabelCall {
        call: Range<usize>,
        inside_header: Option<Range<usize>>,
        arguments: Option<Range<usize>>,
        end_header: Option<Range<usize>>,
    },
    Target { value: Range<usize> },
    RadioTarget { value: Range<usize> },
    StatisticsCookie { is_percent: bool, done: bool },
    Entity { name: Range<usize> },
    Subscript { braced: bool, contents: Range<usize> },
    Superscript { braced: bool, contents: Range<usize> },
    LatexFragment,
    LineBreak,
}

const fn build_trigger_table() -> [bool; 256] {
    let mut t = [false; 256];
    let triggers = b"*/_~=+[\\<@{}$^:sc";
    let mut i = 0;
    while i < triggers.len() {
        t[triggers[i] as usize] = true;
        i += 1;
    }
    t
}

static IS_TRIGGER: [bool; 256] = build_trigger_table();

/// Parse all top-level Org inline objects in `bytes` (whose byte 0 is buffer offset `base`).
pub(crate) fn parse_objects(bytes: &[u8], base: usize, cfg: &Config) -> Vec<Object> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !IS_TRIGGER[usize::from(bytes[i])] {
            i += 1;
            continue;
        }
        if let Some((obj, next_i)) = try_parse_at(bytes, i, base, cfg)
            && out.last().is_none_or(|prev: &Object| obj.begin >= prev.end)
        {
            out.push(obj);
            i = next_i.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

/// Return the innermost object containing `target_byte` in `bytes` (starting at `base`).
pub(crate) fn object_at(bytes: &[u8], base: usize, target_byte: usize, cfg: &Config) -> Option<Object> {
    for obj in parse_objects(bytes, base, cfg) {
        if target_byte < obj.begin || target_byte >= obj.end {
            continue;
        }
        if let ObjectKind::Emphasis { kind, ref contents } = obj.kind
            && !matches!(kind, EmphasisKind::Code | EmphasisKind::Verbatim)
            && target_byte >= contents.start
            && target_byte < contents.end
        {
            let rel = (contents.start - base)..(contents.end - base);
            if let Some(inner) = object_at(&bytes[rel], contents.start, target_byte, cfg) {
                return Some(inner);
            }
        }
        return Some(obj);
    }
    None
}

fn try_parse_at(bytes: &[u8], i: usize, base: usize, cfg: &Config) -> Option<(Object, usize)> {
    match bytes[i] {
        b'*' | b'/' | b'_' | b'~' | b'=' | b'+' => try_emphasis(bytes, i, base)
            .or_else(|| (bytes[i] == b'_').then(|| try_sub_or_superscript(bytes, i, base, false)).flatten()),
        b'^' => try_sub_or_superscript(bytes, i, base, true),
        b'[' => try_bracket_object(bytes, i, base),
        b'<' => try_angle_object(bytes, i, base, cfg),
        b'\\' => try_backslash_object(bytes, i, base),
        b'@' => try_export_snippet(bytes, i, base),
        b'{' => try_macro(bytes, i, base),
        b'$' => try_dollar_latex(bytes, i, base),
        b's' if bytes[i..].starts_with(b"src_") => try_inline_src(bytes, i, base),
        b'c' if bytes[i..].starts_with(b"call_") => try_inline_babel(bytes, i, base),
        b':' => try_plain_link(bytes, i, base, cfg),
        _ => None,
    }
}

#[inline]
fn is_emphasis_pre(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'-' | b'(' | b'{' | b'\'' | b'"')
}

#[inline]
fn is_emphasis_post(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\n' | b'\r' | b'-' | b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b')' | b'}' | b'[' | b'"'
    )
}

#[inline]
fn is_emphasis_border(b: u8) -> bool {
    !matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn try_emphasis(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    let marker = bytes[i];
    if i > 0 && !is_emphasis_pre(bytes[i - 1]) {
        return None;
    }
    let first = *bytes.get(i + 1)?;
    if !is_emphasis_border(first) || first == marker {
        return None;
    }
    let kind = match marker {
        b'*' => EmphasisKind::Bold,
        b'/' => EmphasisKind::Italic,
        b'_' => EmphasisKind::Underline,
        b'~' => EmphasisKind::Code,
        b'=' => EmphasisKind::Verbatim,
        b'+' => EmphasisKind::StrikeThrough,
        _ => return None,
    };
    let (mut newlines, mut j) = (0u8, i + 1);
    while j < bytes.len() {
        let b = bytes[j];
        if b == b'\n' {
            newlines += 1;
            if newlines > 1 || bytes.get(j + 1) == Some(&b'\n') {
                return None;
            }
        } else if b == marker
            && j > i + 1
            && is_emphasis_border(bytes[j - 1])
            && (j + 1 == bytes.len() || is_emphasis_post(bytes[j + 1]))
        {
            let kind = ObjectKind::Emphasis { kind, contents: (base + i + 1)..(base + j) };
            return Some((Object { kind, begin: base + i, end: base + j + 1 }, j + 1));
        }
        j += 1;
    }
    None
}

fn try_bracket_object(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    let rest = &bytes[i..];
    if rest.starts_with(b"[[") {
        return try_bracket_link(bytes, i, base);
    }
    if rest.starts_with(b"[fn:") {
        return try_footnote_ref(bytes, i, base);
    }
    if rest.starts_with(b"[cite:") || rest.starts_with(b"[cite/") {
        return try_citation(bytes, i, base);
    }
    try_timestamp(bytes, i, base, false).or_else(|| try_statistics_cookie(bytes, i, base))
}

fn try_bracket_link(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    let (mut p, mut escaped) = (i + 2, false);
    while p < bytes.len() {
        let b = bytes[p];
        if b == b'\n' {
            return None;
        }
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b']' {
            break;
        } else if b == b'[' {
            return None;
        }
        p += 1;
    }
    if p >= bytes.len() || p == i + 2 {
        return None;
    }
    let path = (base + i + 2)..(base + p);
    if bytes.get(p + 1) == Some(&b']') {
        let kind = ObjectKind::Link { kind: LinkKind::Bracket, path, description: None };
        return Some((Object { kind, begin: base + i, end: base + p + 2 }, p + 2));
    }
    if bytes.get(p + 1) != Some(&b'[') {
        return None;
    }
    let close = find_balanced_bracket(bytes, p + 1)?;
    if bytes.get(close + 1) != Some(&b']') {
        return None;
    }
    let kind = ObjectKind::Link { kind: LinkKind::Bracket, path, description: Some((base + p + 2)..(base + close)) };
    Some((Object { kind, begin: base + i, end: base + close + 2 }, close + 2))
}

fn try_footnote_ref(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    let close = find_balanced_bracket(bytes, i)?;
    let inner = &bytes[i + 4..close];
    let (label, definition) = if let Some(colon) = memchr::memchr(b':', inner) {
        let lbl = (colon > 0).then(|| (base + i + 4)..(base + i + 4 + colon));
        (lbl, Some((base + i + 4 + colon + 1)..(base + close)))
    } else {
        if inner.is_empty() || !inner.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return None;
        }
        (Some((base + i + 4)..(base + close)), None)
    };
    Some((Object { kind: ObjectKind::FootnoteReference { label, definition }, begin: base + i, end: base + close + 1 }, close + 1))
}

fn try_citation(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    let close = find_balanced_bracket(bytes, i)?;
    let inner = &bytes[i + 5..close];
    let colon = memchr::memchr(b':', inner)?;
    let style = if colon > 1 && inner[0] == b'/' {
        Some((base + i + 6)..(base + i + 5 + colon))
    } else if colon == 0 {
        None
    } else {
        return None;
    };
    let body = (base + i + 5 + colon + 1)..(base + close);
    if !bytes[(body.start - base)..(body.end - base)].contains(&b'@') {
        return None;
    }
    Some((Object { kind: ObjectKind::Citation { style, body }, begin: base + i, end: base + close + 1 }, close + 1))
}

fn try_statistics_cookie(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    let close = memchr::memchr(b']', &bytes[i + 1..])?;
    let inner = &bytes[i + 1..i + 1 + close];
    if inner.is_empty() || inner.len() > 12 {
        return None;
    }
    let end = i + close + 2;
    if let Some(pct) = inner.strip_suffix(b"%") {
        if !pct.iter().all(u8::is_ascii_digit) {
            return None;
        }
        return Some((Object { kind: ObjectKind::StatisticsCookie { is_percent: true, done: pct == b"100" }, begin: base + i, end: base + end }, end));
    }
    let slash = memchr::memchr(b'/', inner)?;
    let (lhs, rhs) = (&inner[..slash], &inner[slash + 1..]);
    if !lhs.iter().all(u8::is_ascii_digit) || !rhs.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let done = !lhs.is_empty() && lhs == rhs && rhs != b"0";
    Some((Object { kind: ObjectKind::StatisticsCookie { is_percent: false, done }, begin: base + i, end: base + end }, end))
}

fn try_angle_object(bytes: &[u8], i: usize, base: usize, cfg: &Config) -> Option<(Object, usize)> {
    let rest = &bytes[i..];
    if rest.starts_with(b"<<<")
        && let Some(hit) = try_target(bytes, i, base, true)
    {
        return Some(hit);
    }
    if rest.starts_with(b"<<")
        && let Some(hit) = try_target(bytes, i, base, false)
    {
        return Some(hit);
    }
    try_timestamp(bytes, i, base, true).or_else(|| try_angle_link(bytes, i, base, cfg))
}

fn try_target(bytes: &[u8], i: usize, base: usize, radio: bool) -> Option<(Object, usize)> {
    let (delim_len, close_pat): (usize, &[u8]) = if radio { (3, b">>>") } else { (2, b">>") };
    let start = i + delim_len;
    let first = *bytes.get(start)?;
    if first.is_ascii_whitespace() || matches!(first, b'<' | b'>') {
        return None;
    }
    let rel = find_subslice(&bytes[start..], close_pat)?;
    let content = &bytes[start..start + rel];
    if rel == 0
        || content.contains(&b'\n')
        || content.contains(&b'<')
        || content.contains(&b'>')
        || content.last().is_some_and(u8::is_ascii_whitespace)
    {
        return None;
    }
    let val = (base + start)..(base + start + rel);
    let end = start + rel + delim_len;
    let kind = if radio { ObjectKind::RadioTarget { value: val } } else { ObjectKind::Target { value: val } };
    Some((Object { kind, begin: base + i, end: base + end }, end))
}

fn try_timestamp(bytes: &[u8], i: usize, base: usize, active: bool) -> Option<(Object, usize)> {
    let (open, close) = if active { (b'<', b'>') } else { (b'[', b']') };
    let end1 = scan_single_timestamp(bytes, i, open, close)?;
    if bytes.get(end1..end1 + 2) == Some(b"--")
        && let Some(end2) = scan_single_timestamp(bytes, end1 + 2, open, close)
    {
        let kind = if active { TimestampKind::ActiveRange } else { TimestampKind::InactiveRange };
        return Some((Object { kind: ObjectKind::Timestamp { kind, active }, begin: base + i, end: base + end2 }, end2));
    }
    let kind = if active { TimestampKind::Active } else { TimestampKind::Inactive };
    Some((Object { kind: ObjectKind::Timestamp { kind, active }, begin: base + i, end: base + end1 }, end1))
}

fn scan_single_timestamp(bytes: &[u8], i: usize, open: u8, close: u8) -> Option<usize> {
    let rest = bytes.get(i..)?;
    if rest.len() < 12 || rest[0] != open {
        return None;
    }
    let valid_date = rest[1..5].iter().all(u8::is_ascii_digit)
        && rest[5] == b'-'
        && rest[6..8].iter().all(u8::is_ascii_digit)
        && rest[8] == b'-'
        && rest[9..11].iter().all(u8::is_ascii_digit);
    if !valid_date {
        return None;
    }
    let rel = memchr::memchr(close, &rest[11..])?;
    let body = &rest[11..11 + rel];
    (!body.contains(&b'\n') && !body.contains(&open)).then_some(i + 12 + rel)
}

fn try_angle_link(bytes: &[u8], i: usize, base: usize, cfg: &Config) -> Option<(Object, usize)> {
    let close = memchr::memchr(b'>', &bytes[i + 1..])?;
    let inner = &bytes[i + 1..i + 1 + close];
    if inner.contains(&b'\n') || inner.contains(&b'<') {
        return None;
    }
    let colon = memchr::memchr(b':', inner)?;
    if !cfg.has_link_type(&inner[..colon]) {
        return None;
    }
    let end = i + close + 2;
    let kind = ObjectKind::Link { kind: LinkKind::Angle, path: (base + i + 1)..(base + i + 1 + close), description: None };
    Some((Object { kind, begin: base + i, end: base + end }, end))
}

fn try_plain_link(bytes: &[u8], colon: usize, base: usize, cfg: &Config) -> Option<(Object, usize)> {
    if colon == 0 || colon + 1 >= bytes.len() {
        return None;
    }
    let mut start = colon;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || matches!(bytes[start - 1], b'+' | b'.' | b'-')) {
        start -= 1;
    }
    if start == colon
        || !bytes[start].is_ascii_alphabetic()
        || (start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || matches!(bytes[start - 1], b'_' | b'/' | b'[' | b'<')))
        || !cfg.has_link_type(&bytes[start..colon])
    {
        return None;
    }
    let path_start = colon + 1;
    if bytes[path_start].is_ascii_whitespace() || matches!(bytes[path_start], b'(' | b')' | b'<' | b'>' | b'[' | b']') {
        return None;
    }
    let (mut end, mut paren_depth) = (path_start, 0usize);
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_whitespace() || matches!(b, b'<' | b'>' | b'[' | b']' | b'"' | b'\'') {
            break;
        }
        if b == b'(' {
            paren_depth += 1;
        } else if b == b')' {
            if paren_depth == 0 {
                break;
            }
            paren_depth -= 1;
        }
        end += 1;
    }
    while end > path_start && matches!(bytes[end - 1], b'.' | b',' | b';' | b':' | b'!' | b'?') {
        end -= 1;
    }
    (end > path_start).then(|| {
        let kind = ObjectKind::Link { kind: LinkKind::Plain, path: (base + start)..(base + end), description: None };
        (Object { kind, begin: base + start, end: base + end }, end)
    })
}

fn try_backslash_object(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    match *bytes.get(i + 1)? {
        b'\\' => {
            let mut j = i + 2;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            (j == bytes.len() || matches!(bytes[j], b'\n' | b'\r'))
                .then(|| (Object { kind: ObjectKind::LineBreak, begin: base + i, end: base + j }, j))
        }
        b'(' => find_subslice(&bytes[i + 2..], b"\\)").map(|rel| {
            let end = i + 4 + rel;
            (Object { kind: ObjectKind::LatexFragment, begin: base + i, end: base + end }, end)
        }),
        b'[' => find_subslice(&bytes[i + 2..], b"\\]").map(|rel| {
            let end = i + 4 + rel;
            (Object { kind: ObjectKind::LatexFragment, begin: base + i, end: base + end }, end)
        }),
        b'_' | b'a'..=b'z' | b'A'..=b'Z' => try_entity(bytes, i, base),
        _ => None,
    }
}

fn try_entity(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    if bytes[i + 1] == b'_' {
        let mut j = i + 2;
        while j < bytes.len() && bytes[j] == b' ' {
            j += 1;
        }
        return (j > i + 2).then(|| {
            (Object { kind: ObjectKind::Entity { name: (base + i + 1)..(base + j) }, begin: base + i, end: base + j }, j)
        });
    }
    let mut j = i + 2;
    while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
        j += 1;
    }
    let name_end = j;
    if bytes.get(j..j + 2) == Some(b"{}") {
        j += 2;
    } else if j < bytes.len() && bytes[j].is_ascii_alphabetic() {
        return None;
    }
    Some((Object { kind: ObjectKind::Entity { name: (base + i + 1)..(base + name_end) }, begin: base + i, end: base + j }, j))
}

fn try_export_snippet(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    if !bytes[i..].starts_with(b"@@") {
        return None;
    }
    let after = &bytes[i + 2..];
    let colon = memchr::memchr(b':', after)?;
    if colon == 0 || !after[..colon].iter().all(|&b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let close = find_subslice(&after[colon + 1..], b"@@")?;
    let val_start = i + 3 + colon;
    let end = val_start + close + 2;
    let kind = ObjectKind::ExportSnippet {
        backend: (base + i + 2)..(base + i + 2 + colon),
        value: (base + val_start)..(base + val_start + close),
    };
    Some((Object { kind, begin: base + i, end: base + end }, end))
}

fn try_macro(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    if !bytes[i..].starts_with(b"{{{") {
        return None;
    }
    let rel = find_subslice(&bytes[i + 3..], b"}}}")?;
    let inner = &bytes[i + 3..i + 3 + rel];
    if inner.is_empty() || !inner[0].is_ascii_alphabetic() {
        return None;
    }
    let (name, args) = if let Some(lp) = memchr::memchr(b'(', inner) {
        if inner.last() != Some(&b')') {
            return None;
        }
        ((base + i + 3)..(base + i + 3 + lp), Some((base + i + 4 + lp)..(base + i + 2 + rel)))
    } else {
        ((base + i + 3)..(base + i + 3 + rel), None)
    };
    let end = i + 6 + rel;
    Some((Object { kind: ObjectKind::Macro { name, args }, begin: base + i, end: base + end }, end))
}

fn try_dollar_latex(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    if bytes[i..].starts_with(b"$$") {
        let rel = find_subslice(&bytes[i + 2..], b"$$")?;
        return (rel > 0).then(|| {
            let end = i + 4 + rel;
            (Object { kind: ObjectKind::LatexFragment, begin: base + i, end: base + end }, end)
        });
    }
    if i > 0 && !is_emphasis_pre(bytes[i - 1]) {
        return None;
    }
    let first = *bytes.get(i + 1)?;
    if first == b'$' || first.is_ascii_whitespace() || matches!(first, b'.' | b',' | b';') {
        return None;
    }
    let mut j = i + 1;
    while j < bytes.len() {
        if bytes[j] == b'\n' && bytes.get(j + 1) == Some(&b'\n') {
            return None;
        }
        if bytes[j] == b'$'
            && j > i + 1
            && !bytes[j - 1].is_ascii_whitespace()
            && (j + 1 == bytes.len() || is_emphasis_post(bytes[j + 1]))
        {
            return Some((Object { kind: ObjectKind::LatexFragment, begin: base + i, end: base + j + 1 }, j + 1));
        }
        j += 1;
    }
    None
}

fn try_inline_src(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
        return None;
    }
    let mut cur = i + 4;
    let lang_start = cur;
    while cur < bytes.len() && !matches!(bytes[cur], b'[' | b'{' | b' ' | b'\t' | b'\n') {
        cur += 1;
    }
    if cur == lang_start {
        return None;
    }
    let language = (base + lang_start)..(base + cur);
    let mut parameters = None;
    if bytes.get(cur) == Some(&b'[') {
        let close = find_balanced_bracket(bytes, cur)?;
        parameters = Some((base + cur + 1)..(base + close));
        cur = close + 1;
    }
    if bytes.get(cur) != Some(&b'{') {
        return None;
    }
    let body_close = find_balanced(bytes, cur, b'{', b'}')?;
    let kind = ObjectKind::InlineSrcBlock { language, parameters, body: (base + cur + 1)..(base + body_close) };
    Some((Object { kind, begin: base + i, end: base + body_close + 1 }, body_close + 1))
}

fn try_inline_babel(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
        return None;
    }
    let mut cur = i + 5;
    let name_start = cur;
    while cur < bytes.len() && !matches!(bytes[cur], b'[' | b'(' | b' ' | b'\t' | b'\n') {
        cur += 1;
    }
    if cur == name_start {
        return None;
    }
    let call = (base + name_start)..(base + cur);
    let mut inside_header = None;
    if bytes.get(cur) == Some(&b'[') {
        let close = find_balanced_bracket(bytes, cur)?;
        inside_header = Some((base + cur + 1)..(base + close));
        cur = close + 1;
    }
    if bytes.get(cur) != Some(&b'(') {
        return None;
    }
    let arg_close = find_balanced(bytes, cur, b'(', b')')?;
    let arguments = Some((base + cur + 1)..(base + arg_close));
    cur = arg_close + 1;
    let mut end_header = None;
    if bytes.get(cur) == Some(&b'[')
        && let Some(close) = find_balanced_bracket(bytes, cur)
    {
        end_header = Some((base + cur + 1)..(base + close));
        cur = close + 1;
    }
    let kind = ObjectKind::InlineBabelCall { call, inside_header, arguments, end_header };
    Some((Object { kind, begin: base + i, end: base + cur }, cur))
}

fn try_sub_or_superscript(bytes: &[u8], i: usize, base: usize, is_super: bool) -> Option<(Object, usize)> {
    if i == 0 || bytes[i - 1].is_ascii_whitespace() {
        return None;
    }
    let next = *bytes.get(i + 1)?;
    let (braced, contents, end) = if next == b'{' {
        let close = find_balanced(bytes, i + 1, b'{', b'}')?;
        (true, (base + i + 2)..(base + close), close + 1)
    } else if next == b'*' {
        (false, (base + i + 1)..(base + i + 2), i + 2)
    } else if next.is_ascii_alphanumeric() || matches!(next, b'+' | b'-') {
        let mut j = i + 2;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b',' | b'.' | b'\\')) {
            j += 1;
        }
        while j > i + 2 && matches!(bytes[j - 1], b',' | b'.') {
            j -= 1;
        }
        (false, (base + i + 1)..(base + j), j)
    } else {
        return None;
    };
    let kind = if is_super {
        ObjectKind::Superscript { braced, contents }
    } else {
        ObjectKind::Subscript { braced, contents }
    };
    Some((Object { kind, begin: base + i, end: base + end }, end))
}
