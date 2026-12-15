//! Single-pass pure-Rust Org-mode inline object parser over `&[u8]`.
//!
//! Uses a 256-byte trigger table, failed-closer watermarks, and lazy O(N)
//! bracket-match tables so even adversarial unclosed markup parses in strictly
//! linear O(N) time with zero regex overhead and responsive `C-g` polling.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::elements::{find_subslice, is_word_ident};
use super::objects_scan::{
    emphasis_slot, is_emphasis_border, is_emphasis_post, is_emphasis_pre, match_pair_cached,
    try_entity, try_plain_link, try_statistics_cookie,
};
use super::{Config, OrgInterrupted, OrgPoll};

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
#[cfg(test)]
pub(crate) fn parse_objects(bytes: &[u8], base: usize, cfg: &Config) -> Vec<Object> {
    let mut poll = OrgPoll::new(None);
    parse_objects_polled(bytes, base, cfg, &mut poll).expect("unstopped poll cannot interrupt")
}

/// Parse all top-level Org inline objects in `bytes` with periodic `C-g` polling.
pub(crate) fn parse_objects_polled(
    bytes: &[u8],
    base: usize,
    cfg: &Config,
    poll: &mut OrgPoll<'_>,
) -> Result<Vec<Object>, OrgInterrupted> {
    parse_objects_in_polled(bytes, base, cfg, false, poll)
}

/// Parse Org inline objects in `bytes`; when `in_link` is true, exclude links,
/// radio targets, and line breaks per GNU `org-element-object-restrictions`.
pub(crate) fn parse_objects_in_polled(
    bytes: &[u8],
    base: usize,
    cfg: &Config,
    in_link: bool,
    poll: &mut OrgPoll<'_>,
) -> Result<Vec<Object>, OrgInterrupted> {
    let mut st = ObjState::new(bytes, base, cfg, in_link, poll);
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        st.poll.tick()?;
        if !IS_TRIGGER[usize::from(bytes[i])] {
            i += 1;
            continue;
        }
        if let Some((obj, next_i)) = st.try_parse_at(i)?
            && out.last().is_none_or(|prev: &Object| obj.begin >= prev.end)
        {
            out.push(obj);
            i = next_i.max(i + 1);
        } else {
            i += 1;
        }
    }
    Ok(out)
}

/// Return the innermost object containing `target_byte` in `bytes` (starting at `base`).
#[cfg(test)]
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

// ---------------------------------------------------------------------------
// O(N) parser state with failed-closer watermarks and lazy bracket tables
// ---------------------------------------------------------------------------

const FAIL_PAREN_LATEX: usize = 0;
const FAIL_BRACK_LATEX: usize = 1;
const FAIL_EXPORT: usize = 2;
const FAIL_MACRO: usize = 3;
const FAIL_DOUBLE_DOLLAR: usize = 4;
const FAIL_RBRACK: usize = 5;
const FAIL_DOUBLE_RBRACK: usize = 6;

struct ObjState<'a, 'p, 's> {
    bytes: &'a [u8],
    base: usize,
    cfg: &'a Config,
    in_link: bool,
    poll: &'p mut OrgPoll<'s>,
    /// Per-closer failed search watermarks: once searching from `p` fails, any `>= p` fails in O(1).
    fail_marks: [usize; 7],
    /// Per emphasis kind: `(dead_from, first_nl_in_dead, dead_to)` with no valid closer.
    emph_dead: [(usize, usize, usize); 6],
    /// Per timestamp delimiter (`0` inactive `]`, `1` active `>`): end of line known to lack closer.
    ts_dead: [usize; 2],
    /// Positions before which no `src_` or `call_` opener can reach `[`/`{` or `[`/`(`.
    src_no_delim_before: usize,
    call_no_delim_before: usize,
    brackets: Option<Vec<u32>>,
    braces: Option<Vec<u32>>,
    parens: Option<Vec<u32>>,
}

impl<'a, 'p, 's> ObjState<'a, 'p, 's> {
    fn new(bytes: &'a [u8], base: usize, cfg: &'a Config, in_link: bool, poll: &'p mut OrgPoll<'s>) -> Self {
        Self {
            bytes,
            base,
            cfg,
            in_link,
            poll,
            fail_marks: [usize::MAX; 7],
            emph_dead: [(usize::MAX, usize::MAX, 0); 6],
            ts_dead: [0; 2],
            src_no_delim_before: 0,
            call_no_delim_before: 0,
            brackets: None,
            braces: None,
            parens: None,
        }
    }

    fn find_subslice_cached(
        &mut self,
        from: usize,
        needle: &[u8],
        slot: usize,
    ) -> Result<Option<usize>, OrgInterrupted> {
        const CHUNK: usize = 4096;
        if from >= self.fail_marks[slot] {
            return Ok(None);
        }
        let hay = &self.bytes[from..];
        let overlap = needle.len().saturating_sub(1);
        let mut off = 0usize;
        while off < hay.len() {
            self.poll.check()?;
            let end = (off + CHUNK + overlap).min(hay.len());
            if let Some(rel) = find_subslice(&hay[off..end], needle) {
                return Ok(Some(off + rel));
            }
            if end == hay.len() {
                break;
            }
            off += CHUNK;
        }
        self.fail_marks[slot] = from;
        Ok(None)
    }

    fn match_bracket(&mut self, open: usize) -> Result<Option<usize>, OrgInterrupted> {
        match_pair_cached(self.bytes, &mut self.brackets, open, b'[', b']', self.poll)
    }

    fn match_brace(&mut self, open: usize) -> Result<Option<usize>, OrgInterrupted> {
        match_pair_cached(self.bytes, &mut self.braces, open, b'{', b'}', self.poll)
    }

    fn match_paren(&mut self, open: usize) -> Result<Option<usize>, OrgInterrupted> {
        match_pair_cached(self.bytes, &mut self.parens, open, b'(', b')', self.poll)
    }

    fn try_parse_at(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        match self.bytes[i] {
            b'*' | b'/' | b'_' | b'~' | b'=' | b'+' => {
                if let Some(hit) = self.try_emphasis(i)? {
                    return Ok(Some(hit));
                }
                if self.bytes[i] == b'_' {
                    return self.try_sub_or_superscript(i, false);
                }
                Ok(None)
            }
            b'^' => self.try_sub_or_superscript(i, true),
            b'[' => self.try_bracket_object(i),
            b'<' if !self.in_link => Ok(self.try_angle_object(i)),
            b'\\' => self.try_backslash_object(i),
            b'@' => self.try_export_snippet(i),
            b'{' => self.try_macro(i),
            b'$' => self.try_dollar_latex(i),
            b's' if self.bytes[i..].starts_with(b"src_") => self.try_inline_src(i),
            b'c' if self.bytes[i..].starts_with(b"call_") => self.try_inline_babel(i),
            b':' if !self.in_link => try_plain_link(self.bytes, i, self.base, self.cfg, self.poll),
            _ => Ok(None),
        }
    }

    fn try_emphasis(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        let marker = self.bytes[i];
        if i > 0 && !is_emphasis_pre(self.bytes[i - 1]) {
            return Ok(None);
        }
        let Some(&first) = self.bytes.get(i + 1) else {
            return Ok(None);
        };
        if !is_emphasis_border(first) || first == marker {
            return Ok(None);
        }
        let Some((slot, kind)) = emphasis_slot(marker) else {
            return Ok(None);
        };
        let (dead_from, dead_nl, dead_to) = self.emph_dead[slot];
        let (mut j, mut newlines, mut first_nl) = if i >= dead_from && i < dead_to {
            if dead_to == self.bytes.len() || i < dead_nl {
                return Ok(None);
            }
            (dead_to, 0u8, usize::MAX)
        } else {
            (i + 1, 0u8, usize::MAX)
        };
        while j < self.bytes.len() {
            self.poll.tick()?;
            let b = self.bytes[j];
            if b == b'\n' {
                newlines += 1;
                if first_nl == usize::MAX {
                    first_nl = j;
                }
                if newlines > 1 || self.bytes.get(j + 1) == Some(&b'\n') {
                    self.emph_dead[slot] = (i, first_nl, j);
                    return Ok(None);
                }
            } else if b == marker
                && j > i + 1
                && is_emphasis_border(self.bytes[j - 1])
                && (j + 1 == self.bytes.len() || is_emphasis_post(self.bytes[j + 1]))
            {
                let k = ObjectKind::Emphasis { kind, contents: (self.base + i + 1)..(self.base + j) };
                return Ok(Some((Object { kind: k, begin: self.base + i, end: self.base + j + 1 }, j + 1)));
            }
            j += 1;
        }
        self.emph_dead[slot] = (i, first_nl, self.bytes.len());
        Ok(None)
    }

    fn try_bracket_object(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if self.in_link {
            return Ok(try_statistics_cookie(self.bytes, i, self.base));
        }
        let rest = &self.bytes[i..];
        if rest.starts_with(b"[[") {
            return self.try_bracket_link(i);
        }
        if rest.starts_with(b"[fn:") {
            return self.try_footnote_ref(i);
        }
        if rest.starts_with(b"[cite:") || rest.starts_with(b"[cite/") {
            return self.try_citation(i);
        }
        Ok(self.try_timestamp(i, false).or_else(|| try_statistics_cookie(self.bytes, i, self.base)))
    }

    fn try_bracket_link(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if i + 2 >= self.fail_marks[FAIL_RBRACK] {
            return Ok(None);
        }
        let (mut p, mut escaped) = (i + 2, false);
        while p < self.bytes.len() {
            self.poll.tick()?;
            let b = self.bytes[p];
            if b == b'\n' || (!escaped && b == b'[') {
                return Ok(None);
            }
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b']' {
                break;
            }
            p += 1;
        }
        if p >= self.bytes.len() {
            self.fail_marks[FAIL_RBRACK] = i + 2;
            return Ok(None);
        }
        if p == i + 2 {
            return Ok(None);
        }
        let path = (self.base + i + 2)..(self.base + p);
        if self.bytes.get(p + 1) == Some(&b']') {
            let kind = ObjectKind::Link { kind: LinkKind::Bracket, path, description: None };
            return Ok(Some((Object { kind, begin: self.base + i, end: self.base + p + 2 }, p + 2)));
        }
        if self.bytes.get(p + 1) != Some(&b'[') || p + 3 >= self.bytes.len() {
            return Ok(None);
        }
        let Some(rel) = self.find_subslice_cached(p + 3, b"]]", FAIL_DOUBLE_RBRACK)? else {
            return Ok(None);
        };
        let close = p + 3 + rel;
        let kind = ObjectKind::Link {
            kind: LinkKind::Bracket,
            path,
            description: Some((self.base + p + 2)..(self.base + close)),
        };
        Ok(Some((Object { kind, begin: self.base + i, end: self.base + close + 2 }, close + 2)))
    }

    fn try_footnote_ref(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        let Some(close) = self.match_bracket(i)? else {
            return Ok(None);
        };
        let inner = &self.bytes[i + 4..close];
        let (label, definition) = if let Some(colon) = memchr::memchr(b':', inner) {
            let lbl = (colon > 0).then(|| (self.base + i + 4)..(self.base + i + 4 + colon));
            (lbl, Some((self.base + i + 4 + colon + 1)..(self.base + close)))
        } else {
            if !is_word_ident(inner) {
                return Ok(None);
            }
            (Some((self.base + i + 4)..(self.base + close)), None)
        };
        Ok(Some((
            Object {
                kind: ObjectKind::FootnoteReference { label, definition },
                begin: self.base + i,
                end: self.base + close + 1,
            },
            close + 1,
        )))
    }

    fn try_citation(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        let Some(close) = self.match_bracket(i)? else {
            return Ok(None);
        };
        let inner = &self.bytes[i + 5..close];
        let Some(colon) = memchr::memchr(b':', inner) else {
            return Ok(None);
        };
        let style = if colon > 1 && inner[0] == b'/' {
            Some((self.base + i + 6)..(self.base + i + 5 + colon))
        } else if colon == 0 {
            None
        } else {
            return Ok(None);
        };
        let body = (self.base + i + 5 + colon + 1)..(self.base + close);
        if !self.bytes[(body.start - self.base)..(body.end - self.base)].contains(&b'@') {
            return Ok(None);
        }
        Ok(Some((
            Object { kind: ObjectKind::Citation { style, body }, begin: self.base + i, end: self.base + close + 1 },
            close + 1,
        )))
    }

    fn try_angle_object(&mut self, i: usize) -> Option<(Object, usize)> {
        let rest = &self.bytes[i..];
        if rest.starts_with(b"<<<")
            && let Some(hit) = self.try_target(i, true)
        {
            return Some(hit);
        }
        if rest.starts_with(b"<<")
            && let Some(hit) = self.try_target(i, false)
        {
            return Some(hit);
        }
        self.try_timestamp(i, true).or_else(|| self.try_angle_link(i))
    }

    fn try_target(&mut self, i: usize, radio: bool) -> Option<(Object, usize)> {
        let (delim_len, close_pat): (usize, &[u8]) = if radio { (3, b">>>") } else { (2, b">>") };
        let start = i + delim_len;
        let first = *self.bytes.get(start)?;
        if first.is_ascii_whitespace() || matches!(first, b'<' | b'>') {
            return None;
        }
        let rel = memchr::memchr3(b'>', b'<', b'\n', &self.bytes[start..])?;
        if self.bytes[start + rel] != b'>' || !self.bytes[start + rel..].starts_with(close_pat) {
            return None;
        }
        let content = &self.bytes[start..start + rel];
        if rel == 0 || content.last().is_some_and(u8::is_ascii_whitespace) {
            return None;
        }
        let val = (self.base + start)..(self.base + start + rel);
        let end = start + rel + delim_len;
        let kind = if radio { ObjectKind::RadioTarget { value: val } } else { ObjectKind::Target { value: val } };
        Some((Object { kind, begin: self.base + i, end: self.base + end }, end))
    }

    fn try_timestamp(&mut self, i: usize, active: bool) -> Option<(Object, usize)> {
        let (open, close) = if active { (b'<', b'>') } else { (b'[', b']') };
        let slot = usize::from(active);
        let end1 = self.scan_single_timestamp(i, open, close, slot)?;
        if self.bytes.get(end1..end1 + 2) == Some(b"--")
            && let Some(end2) = self.scan_single_timestamp(end1 + 2, open, close, slot)
        {
            let kind = if active { TimestampKind::ActiveRange } else { TimestampKind::InactiveRange };
            return Some((Object { kind: ObjectKind::Timestamp { kind, active }, begin: self.base + i, end: self.base + end2 }, end2));
        }
        let kind = if active { TimestampKind::Active } else { TimestampKind::Inactive };
        Some((Object { kind: ObjectKind::Timestamp { kind, active }, begin: self.base + i, end: self.base + end1 }, end1))
    }

    fn scan_single_timestamp(&mut self, i: usize, open: u8, close: u8, slot: usize) -> Option<usize> {
        let rest = self.bytes.get(i..)?;
        if rest.len() < 12 || rest[0] != open || i < self.ts_dead[slot] {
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
        match memchr::memchr2(close, b'\n', &self.bytes[i + 11..]) {
            Some(rel) if self.bytes[i + 11 + rel] == close => Some(i + 12 + rel),
            Some(rel) => {
                self.ts_dead[slot] = i + 11 + rel;
                None
            }
            None => {
                self.ts_dead[slot] = self.bytes.len();
                None
            }
        }
    }

    fn try_angle_link(&self, i: usize) -> Option<(Object, usize)> {
        let close = memchr::memchr3(b'>', b'<', b'\n', &self.bytes[i + 1..])?;
        if self.bytes[i + 1 + close] != b'>' {
            return None;
        }
        let inner = &self.bytes[i + 1..i + 1 + close];
        let colon = memchr::memchr(b':', inner)?;
        if !self.cfg.has_link_type(&inner[..colon]) {
            return None;
        }
        let end = i + close + 2;
        let kind = ObjectKind::Link {
            kind: LinkKind::Angle,
            path: (self.base + i + 1)..(self.base + i + 1 + close),
            description: None,
        };
        Some((Object { kind, begin: self.base + i, end: self.base + end }, end))
    }

    fn try_backslash_object(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        let Some(&next) = self.bytes.get(i + 1) else {
            return Ok(None);
        };
        match next {
            b'\\' if !self.in_link => {
                let mut j = i + 2;
                while j < self.bytes.len() && matches!(self.bytes[j], b' ' | b'\t') {
                    self.poll.tick()?;
                    j += 1;
                }
                Ok((j == self.bytes.len() || matches!(self.bytes[j], b'\n' | b'\r'))
                    .then(|| (Object { kind: ObjectKind::LineBreak, begin: self.base + i, end: self.base + j }, j)))
            }
            b'(' => Ok(self.find_subslice_cached(i + 2, b"\\)", FAIL_PAREN_LATEX)?.map(|rel| {
                let end = i + 4 + rel;
                (Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + end }, end)
            })),
            b'[' => Ok(self.find_subslice_cached(i + 2, b"\\]", FAIL_BRACK_LATEX)?.map(|rel| {
                let end = i + 4 + rel;
                (Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + end }, end)
            })),
            b'_' | b'a'..=b'z' | b'A'..=b'Z' => try_entity(self.bytes, i, self.base, self.poll),
            _ => Ok(None),
        }
    }

    fn try_export_snippet(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if !self.bytes[i..].starts_with(b"@@") {
            return Ok(None);
        }
        let after = &self.bytes[i + 2..];
        let mut colon = 0usize;
        while colon < after.len() && (after[colon].is_ascii_alphanumeric() || after[colon] == b'-') {
            self.poll.tick()?;
            colon += 1;
        }
        if colon == 0 || after.get(colon) != Some(&b':') {
            return Ok(None);
        }
        let val_start = i + 3 + colon;
        let Some(close) = self.find_subslice_cached(val_start, b"@@", FAIL_EXPORT)? else {
            return Ok(None);
        };
        let end = val_start + close + 2;
        let kind = ObjectKind::ExportSnippet {
            backend: (self.base + i + 2)..(self.base + i + 2 + colon),
            value: (self.base + val_start)..(self.base + val_start + close),
        };
        Ok(Some((Object { kind, begin: self.base + i, end: self.base + end }, end)))
    }

    fn try_macro(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if !self.bytes[i..].starts_with(b"{{{") {
            return Ok(None);
        }
        let Some(rel) = self.find_subslice_cached(i + 3, b"}}}", FAIL_MACRO)? else {
            return Ok(None);
        };
        let inner = &self.bytes[i + 3..i + 3 + rel];
        if inner.is_empty() || !inner[0].is_ascii_alphabetic() {
            return Ok(None);
        }
        let (name, args) = if let Some(lp) = memchr::memchr(b'(', inner) {
            if inner.last() != Some(&b')') {
                return Ok(None);
            }
            ((self.base + i + 3)..(self.base + i + 3 + lp), Some((self.base + i + 4 + lp)..(self.base + i + 2 + rel)))
        } else {
            ((self.base + i + 3)..(self.base + i + 3 + rel), None)
        };
        let end = i + 6 + rel;
        Ok(Some((Object { kind: ObjectKind::Macro { name, args }, begin: self.base + i, end: self.base + end }, end)))
    }

    fn try_dollar_latex(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if self.bytes[i..].starts_with(b"$$") {
            let Some(rel) = self.find_subslice_cached(i + 2, b"$$", FAIL_DOUBLE_DOLLAR)? else {
                return Ok(None);
            };
            return Ok((rel > 0).then(|| {
                let end = i + 4 + rel;
                (Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + end }, end)
            }));
        }
        if i > 0 && !is_emphasis_pre(self.bytes[i - 1]) {
            return Ok(None);
        }
        let Some(&first) = self.bytes.get(i + 1) else {
            return Ok(None);
        };
        if first == b'$' || first.is_ascii_whitespace() || matches!(first, b'.' | b',' | b';') {
            return Ok(None);
        }
        let mut j = i + 1;
        while j < self.bytes.len() {
            self.poll.tick()?;
            if self.bytes[j] == b'\n' && self.bytes.get(j + 1) == Some(&b'\n') {
                return Ok(None);
            }
            if self.bytes[j] == b'$' {
                if j > i + 1
                    && !self.bytes[j - 1].is_ascii_whitespace()
                    && (j + 1 == self.bytes.len() || is_emphasis_post(self.bytes[j + 1]))
                {
                    return Ok(Some((Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + j + 1 }, j + 1)));
                }
                return Ok(None);
            }
            j += 1;
        }
        Ok(None)
    }

    fn try_inline_src(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if i < self.src_no_delim_before || (i > 0 && self.bytes[i - 1].is_ascii_alphanumeric()) {
            return Ok(None);
        }
        let mut cur = i + 4;
        let lang_start = cur;
        while cur < self.bytes.len() && !matches!(self.bytes[cur], b'[' | b'{' | b' ' | b'\t' | b'\n') {
            self.poll.tick()?;
            cur += 1;
        }
        if !matches!(self.bytes.get(cur), Some(b'[' | b'{')) {
            self.src_no_delim_before = cur;
            return Ok(None);
        }
        let delim = cur;
        if cur == lang_start {
            return Ok(None);
        }
        let language = (self.base + lang_start)..(self.base + cur);
        let mut parameters = None;
        if self.bytes.get(cur) == Some(&b'[') {
            let Some(close) = self.match_bracket(cur)? else {
                self.src_no_delim_before = delim;
                return Ok(None);
            };
            parameters = Some((self.base + cur + 1)..(self.base + close));
            cur = close + 1;
        }
        if self.bytes.get(cur) != Some(&b'{') {
            self.src_no_delim_before = delim;
            return Ok(None);
        }
        let Some(body_close) = self.match_brace(cur)? else {
            self.src_no_delim_before = delim;
            return Ok(None);
        };
        let kind = ObjectKind::InlineSrcBlock { language, parameters, body: (self.base + cur + 1)..(self.base + body_close) };
        Ok(Some((Object { kind, begin: self.base + i, end: self.base + body_close + 1 }, body_close + 1)))
    }

    fn try_inline_babel(&mut self, i: usize) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if i < self.call_no_delim_before || (i > 0 && self.bytes[i - 1].is_ascii_alphanumeric()) {
            return Ok(None);
        }
        let mut cur = i + 5;
        let name_start = cur;
        while cur < self.bytes.len() && !matches!(self.bytes[cur], b'[' | b'(' | b' ' | b'\t' | b'\n') {
            self.poll.tick()?;
            cur += 1;
        }
        if !matches!(self.bytes.get(cur), Some(b'[' | b'(')) {
            self.call_no_delim_before = cur;
            return Ok(None);
        }
        let delim = cur;
        if cur == name_start {
            return Ok(None);
        }
        let call = (self.base + name_start)..(self.base + cur);
        let mut inside_header = None;
        if self.bytes.get(cur) == Some(&b'[') {
            let Some(close) = self.match_bracket(cur)? else {
                self.call_no_delim_before = delim;
                return Ok(None);
            };
            inside_header = Some((self.base + cur + 1)..(self.base + close));
            cur = close + 1;
        }
        if self.bytes.get(cur) != Some(&b'(') {
            self.call_no_delim_before = delim;
            return Ok(None);
        }
        let Some(arg_close) = self.match_paren(cur)? else {
            self.call_no_delim_before = delim;
            return Ok(None);
        };
        let arguments = Some((self.base + cur + 1)..(self.base + arg_close));
        cur = arg_close + 1;
        let mut end_header = None;
        if self.bytes.get(cur) == Some(&b'[')
            && let Some(close) = self.match_bracket(cur)?
        {
            end_header = Some((self.base + cur + 1)..(self.base + close));
            cur = close + 1;
        }
        let kind = ObjectKind::InlineBabelCall { call, inside_header, arguments, end_header };
        Ok(Some((Object { kind, begin: self.base + i, end: self.base + cur }, cur)))
    }

    fn try_sub_or_superscript(&mut self, i: usize, is_super: bool) -> Result<Option<(Object, usize)>, OrgInterrupted> {
        if i == 0 || self.bytes[i - 1].is_ascii_whitespace() {
            return Ok(None);
        }
        let Some(&next) = self.bytes.get(i + 1) else {
            return Ok(None);
        };
        let (braced, contents, end) = if next == b'{' {
            let Some(close) = self.match_brace(i + 1)? else { return Ok(None); };
            (true, (self.base + i + 2)..(self.base + close), close + 1)
        } else if next == b'*' {
            (false, (self.base + i + 1)..(self.base + i + 2), i + 2)
        } else if next.is_ascii_alphanumeric() || matches!(next, b'+' | b'-') {
            let mut j = i + 2;
            while j < self.bytes.len() && (self.bytes[j].is_ascii_alphanumeric() || matches!(self.bytes[j], b',' | b'.' | b'\\')) {
                self.poll.tick()?;
                j += 1;
            }
            while j > i + 2 && matches!(self.bytes[j - 1], b',' | b'.') {
                j -= 1;
            }
            (false, (self.base + i + 1)..(self.base + j), j)
        } else {
            return Ok(None);
        };
        let kind = if is_super {
            ObjectKind::Superscript { braced, contents }
        } else {
            ObjectKind::Subscript { braced, contents }
        };
        Ok(Some((Object { kind, begin: self.base + i, end: self.base + end }, end)))
    }
}
