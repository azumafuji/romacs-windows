//! Pure helper scanners for [`super::objects`]: cached pair matching,
//! emphasis delimiters, statistics cookies, plain links, and entities.
#![forbid(unsafe_code)]

use super::elements::find_balanced;
use super::objects::{EmphasisKind, LinkKind, Object, ObjectKind};
use super::{Config, OrgInterrupted, OrgPoll};

pub(super) fn match_pair_cached(
    bytes: &[u8],
    cache: &mut Option<Vec<u32>>,
    open: usize,
    open_ch: u8,
    close_ch: u8,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<usize>, OrgInterrupted> {
    if bytes.len() >= u32::MAX as usize {
        poll.tick()?;
        return Ok(find_balanced(bytes, open, open_ch, close_ch));
    }
    let table = match cache {
        Some(t) => t,
        None => cache.insert(build_pair_table(bytes, open_ch, close_ch, poll)?),
    };
    let Some(&hit) = table.get(open) else {
        return Ok(None);
    };
    Ok((hit != u32::MAX).then_some(hit as usize))
}

fn build_pair_table(
    bytes: &[u8],
    open_ch: u8,
    close_ch: u8,
    poll: &mut OrgPoll<'_>,
) -> Result<Vec<u32>, OrgInterrupted> {
    let mut table = vec![u32::MAX; bytes.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (idx, &b) in bytes.iter().enumerate() {
        poll.tick()?;
        if b == open_ch {
            stack.push(idx);
        } else if b == close_ch
            && let Some(open_idx) = stack.pop()
        {
            table[open_idx] = u32::try_from(idx).unwrap_or(u32::MAX);
        }
    }
    Ok(table)
}

#[inline]
pub(super) fn emphasis_slot(marker: u8) -> Option<(usize, EmphasisKind)> {
    match marker {
        b'*' => Some((0, EmphasisKind::Bold)),
        b'/' => Some((1, EmphasisKind::Italic)),
        b'_' => Some((2, EmphasisKind::Underline)),
        b'~' => Some((3, EmphasisKind::Code)),
        b'=' => Some((4, EmphasisKind::Verbatim)),
        b'+' => Some((5, EmphasisKind::StrikeThrough)),
        _ => None,
    }
}

#[inline]
pub(super) fn is_emphasis_pre(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'-' | b'(' | b'{' | b'\'' | b'"')
}

#[inline]
pub(super) fn is_emphasis_post(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\n' | b'\r' | b'-' | b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b')' | b'}' | b'[' | b'"' | b'\\'
    )
}

#[inline]
pub(super) fn is_emphasis_border(b: u8) -> bool {
    !matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

pub(super) fn try_statistics_cookie(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
    let limit = (i + 15).min(bytes.len());
    let close = memchr::memchr(b']', &bytes[i + 1..limit])?;
    let inner = &bytes[i + 1..i + 1 + close];
    if inner.is_empty() || inner.len() > 12 {
        return None;
    }
    let end = i + close + 2;
    if let Some(pct) = inner.strip_suffix(b"%") {
        if !pct.iter().all(u8::is_ascii_digit) {
            return None;
        }
        return Some((
            Object {
                kind: ObjectKind::StatisticsCookie { is_percent: true, done: pct == b"100" },
                begin: base + i,
                end: base + end,
            },
            end,
        ));
    }
    let slash = memchr::memchr(b'/', inner)?;
    let (lhs, rhs) = (&inner[..slash], &inner[slash + 1..]);
    if !lhs.iter().all(u8::is_ascii_digit) || !rhs.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let done = !lhs.is_empty() && lhs == rhs && rhs != b"0";
    Some((
        Object {
            kind: ObjectKind::StatisticsCookie { is_percent: false, done },
            begin: base + i,
            end: base + end,
        },
        end,
    ))
}

pub(super) fn try_plain_link(
    bytes: &[u8],
    colon: usize,
    base: usize,
    cfg: &Config,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<(Object, usize)>, OrgInterrupted> {
    if colon == 0 || colon + 1 >= bytes.len() {
        return Ok(None);
    }
    let Some(start) = find_plain_link_start(bytes, colon, cfg) else {
        return Ok(None);
    };
    let path_start = colon + 1;
    if bytes[path_start].is_ascii_whitespace() || matches!(bytes[path_start], b'(' | b')' | b'<' | b'>' | b'[' | b']') {
        return Ok(None);
    }
    let (mut end, mut paren_depth) = (path_start, 0usize);
    while end < bytes.len() {
        poll.tick()?;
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
    Ok((end > path_start).then(|| {
        let kind = ObjectKind::Link { kind: LinkKind::Plain, path: (base + start)..(base + end), description: None };
        (Object { kind, begin: base + start, end: base + end }, end)
    }))
}

fn find_plain_link_start(bytes: &[u8], colon: usize, cfg: &Config) -> Option<usize> {
    let prefix = &bytes[..colon];
    let mut best: Option<usize> = None;
    for lt in &cfg.link_types {
        let ltb = lt.as_bytes();
        if ltb.is_empty() || !prefix.ends_with(ltb) {
            continue;
        }
        let start = colon - ltb.len();
        let blocked = start > 0 && bytes[start - 1].is_ascii_alphanumeric();
        if !blocked && best.is_none_or(|prev| start < prev) {
            best = Some(start);
        }
    }
    best
}

pub(super) fn try_entity(
    bytes: &[u8],
    i: usize,
    base: usize,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<(Object, usize)>, OrgInterrupted> {
    if bytes[i + 1] == b'_' {
        let mut j = i + 2;
        while j < bytes.len() && bytes[j] == b' ' {
            poll.tick()?;
            j += 1;
        }
        return Ok((j > i + 2).then(|| {
            (Object { kind: ObjectKind::Entity { name: (base + i + 1)..(base + j) }, begin: base + i, end: base + j }, j)
        }));
    }
    let mut j = i + 2;
    while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
        poll.tick()?;
        j += 1;
    }
    let name_end = j;
    if bytes.get(j..j + 2) == Some(b"{}") {
        j += 2;
    } else if j < bytes.len() && bytes[j].is_ascii_alphabetic() {
        return Ok(None);
    }
    Ok(Some((Object { kind: ObjectKind::Entity { name: (base + i + 1)..(base + name_end) }, begin: base + i, end: base + j }, j)))
}
