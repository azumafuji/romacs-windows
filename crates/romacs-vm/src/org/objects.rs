//! Single-pass pure-Rust Org-mode inline object parser over `&[u8]`.
//!
//! Uses a 256-byte trigger table, failed-closer watermarks, and lazy O(N)
//! bracket-match tables so even adversarial unclosed markup parses in strictly
//! linear O(N) time with zero regex overhead.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::Config;
use super::elements::{find_balanced, find_subslice, is_word_ident};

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
    let mut st = ObjState::new(bytes, base, cfg);
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !IS_TRIGGER[usize::from(bytes[i])] {
            i += 1;
            continue;
        }
        if let Some((obj, next_i)) = st.try_parse_at(i)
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

// ---------------------------------------------------------------------------
// O(N) parser state with failed-closer watermarks and lazy bracket tables
// ---------------------------------------------------------------------------

const FAIL_PAREN_LATEX: usize = 0;
const FAIL_BRACK_LATEX: usize = 1;
const FAIL_EXPORT: usize = 2;
const FAIL_MACRO: usize = 3;
const FAIL_DOUBLE_DOLLAR: usize = 4;
const FAIL_RADIO: usize = 5;
const FAIL_TARGET: usize = 6;
const FAIL_RANGLE: usize = 7;
const FAIL_RBRACK: usize = 8;

struct ObjState<'a> {
    bytes: &'a [u8],
    base: usize,
    cfg: &'a Config,
    /// Per-closer failed search watermarks: once searching from `p` fails, any `>= p` fails in O(1).
    fail_marks: [usize; 9],
    /// Per emphasis kind: `(dead_from, first_nl_in_dead, dead_to)` with no valid closer.
    emph_dead: [(usize, usize, usize); 6],
    brackets: Option<Vec<u32>>,
    braces: Option<Vec<u32>>,
    parens: Option<Vec<u32>>,
}

impl<'a> ObjState<'a> {
    fn new(bytes: &'a [u8], base: usize, cfg: &'a Config) -> Self {
        Self {
            bytes,
            base,
            cfg,
            fail_marks: [usize::MAX; 9],
            emph_dead: [(usize::MAX, usize::MAX, 0); 6],
            brackets: None,
            braces: None,
            parens: None,
        }
    }

    fn find_subslice_cached(&mut self, from: usize, needle: &[u8], slot: usize) -> Option<usize> {
        if from >= self.fail_marks[slot] {
            return None;
        }
        if let Some(rel) = find_subslice(&self.bytes[from..], needle) {
            Some(rel)
        } else {
            self.fail_marks[slot] = from;
            None
        }
    }

    fn find_byte_cached(&mut self, from: usize, byte: u8, slot: usize) -> Option<usize> {
        if from >= self.fail_marks[slot] {
            return None;
        }
        if let Some(rel) = memchr::memchr(byte, &self.bytes[from..]) {
            Some(rel)
        } else {
            self.fail_marks[slot] = from;
            None
        }
    }

    fn match_bracket(&mut self, open: usize) -> Option<usize> {
        match_pair_cached(self.bytes, &mut self.brackets, open, b'[', b']')
    }

    fn match_brace(&mut self, open: usize) -> Option<usize> {
        match_pair_cached(self.bytes, &mut self.braces, open, b'{', b'}')
    }

    fn match_paren(&mut self, open: usize) -> Option<usize> {
        match_pair_cached(self.bytes, &mut self.parens, open, b'(', b')')
    }

    fn try_parse_at(&mut self, i: usize) -> Option<(Object, usize)> {
        match self.bytes[i] {
            b'*' | b'/' | b'_' | b'~' | b'=' | b'+' => self
                .try_emphasis(i)
                .or_else(|| (self.bytes[i] == b'_').then(|| self.try_sub_or_superscript(i, false)).flatten()),
            b'^' => self.try_sub_or_superscript(i, true),
            b'[' => self.try_bracket_object(i),
            b'<' => self.try_angle_object(i),
            b'\\' => self.try_backslash_object(i),
            b'@' => self.try_export_snippet(i),
            b'{' => self.try_macro(i),
            b'$' => self.try_dollar_latex(i),
            b's' if self.bytes[i..].starts_with(b"src_") => self.try_inline_src(i),
            b'c' if self.bytes[i..].starts_with(b"call_") => self.try_inline_babel(i),
            b':' => try_plain_link(self.bytes, i, self.base, self.cfg),
            _ => None,
        }
    }

    fn try_emphasis(&mut self, i: usize) -> Option<(Object, usize)> {
        let marker = self.bytes[i];
        if i > 0 && !is_emphasis_pre(self.bytes[i - 1]) {
            return None;
        }
        let first = *self.bytes.get(i + 1)?;
        if !is_emphasis_border(first) || first == marker {
            return None;
        }
        let (slot, kind) = emphasis_slot(marker)?;
        let (dead_from, dead_nl, dead_to) = self.emph_dead[slot];
        let (mut j, mut newlines, mut first_nl) = if i >= dead_from && i < dead_to {
            if dead_to == self.bytes.len() || i < dead_nl {
                return None;
            }
            (dead_to, 0u8, usize::MAX)
        } else {
            (i + 1, 0u8, usize::MAX)
        };
        while j < self.bytes.len() {
            let b = self.bytes[j];
            if b == b'\n' {
                newlines += 1;
                if first_nl == usize::MAX {
                    first_nl = j;
                }
                if newlines > 1 || self.bytes.get(j + 1) == Some(&b'\n') {
                    self.emph_dead[slot] = (i, first_nl, j);
                    return None;
                }
            } else if b == marker
                && j > i + 1
                && is_emphasis_border(self.bytes[j - 1])
                && (j + 1 == self.bytes.len() || is_emphasis_post(self.bytes[j + 1]))
            {
                let k = ObjectKind::Emphasis { kind, contents: (self.base + i + 1)..(self.base + j) };
                return Some((Object { kind: k, begin: self.base + i, end: self.base + j + 1 }, j + 1));
            }
            j += 1;
        }
        self.emph_dead[slot] = (i, first_nl, self.bytes.len());
        None
    }

    fn try_bracket_object(&mut self, i: usize) -> Option<(Object, usize)> {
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
        self.try_timestamp(i, false).or_else(|| try_statistics_cookie(self.bytes, i, self.base))
    }

    fn try_bracket_link(&mut self, i: usize) -> Option<(Object, usize)> {
        if i + 2 >= self.fail_marks[FAIL_RBRACK] {
            return None;
        }
        let (mut p, mut escaped) = (i + 2, false);
        while p < self.bytes.len() {
            let b = self.bytes[p];
            if b == b'\n' || (!escaped && b == b'[') {
                return None;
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
            return None;
        }
        if p == i + 2 {
            return None;
        }
        let path = (self.base + i + 2)..(self.base + p);
        if self.bytes.get(p + 1) == Some(&b']') {
            let kind = ObjectKind::Link { kind: LinkKind::Bracket, path, description: None };
            return Some((Object { kind, begin: self.base + i, end: self.base + p + 2 }, p + 2));
        }
        if self.bytes.get(p + 1) != Some(&b'[') {
            return None;
        }
        let close = self.match_bracket(p + 1)?;
        if self.bytes.get(close + 1) != Some(&b']') {
            return None;
        }
        let kind = ObjectKind::Link { kind: LinkKind::Bracket, path, description: Some((self.base + p + 2)..(self.base + close)) };
        Some((Object { kind, begin: self.base + i, end: self.base + close + 2 }, close + 2))
    }

    fn try_footnote_ref(&mut self, i: usize) -> Option<(Object, usize)> {
        let close = self.match_bracket(i)?;
        let inner = &self.bytes[i + 4..close];
        let (label, definition) = if let Some(colon) = memchr::memchr(b':', inner) {
            let lbl = (colon > 0).then(|| (self.base + i + 4)..(self.base + i + 4 + colon));
            (lbl, Some((self.base + i + 4 + colon + 1)..(self.base + close)))
        } else {
            if !is_word_ident(inner) {
                return None;
            }
            (Some((self.base + i + 4)..(self.base + close)), None)
        };
        Some((Object { kind: ObjectKind::FootnoteReference { label, definition }, begin: self.base + i, end: self.base + close + 1 }, close + 1))
    }

    fn try_citation(&mut self, i: usize) -> Option<(Object, usize)> {
        let close = self.match_bracket(i)?;
        let inner = &self.bytes[i + 5..close];
        let colon = memchr::memchr(b':', inner)?;
        let style = if colon > 1 && inner[0] == b'/' {
            Some((self.base + i + 6)..(self.base + i + 5 + colon))
        } else if colon == 0 {
            None
        } else {
            return None;
        };
        let body = (self.base + i + 5 + colon + 1)..(self.base + close);
        if !self.bytes[(body.start - self.base)..(body.end - self.base)].contains(&b'@') {
            return None;
        }
        Some((Object { kind: ObjectKind::Citation { style, body }, begin: self.base + i, end: self.base + close + 1 }, close + 1))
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
        let (delim_len, close_pat, slot): (usize, &[u8], usize) = if radio {
            (3, b">>>", FAIL_RADIO)
        } else {
            (2, b">>", FAIL_TARGET)
        };
        let start = i + delim_len;
        let first = *self.bytes.get(start)?;
        if first.is_ascii_whitespace() || matches!(first, b'<' | b'>') {
            return None;
        }
        let rel = self.find_subslice_cached(start, close_pat, slot)?;
        let content = &self.bytes[start..start + rel];
        if rel == 0
            || content.contains(&b'\n')
            || content.contains(&b'<')
            || content.contains(&b'>')
            || content.last().is_some_and(u8::is_ascii_whitespace)
        {
            return None;
        }
        let val = (self.base + start)..(self.base + start + rel);
        let end = start + rel + delim_len;
        let kind = if radio { ObjectKind::RadioTarget { value: val } } else { ObjectKind::Target { value: val } };
        Some((Object { kind, begin: self.base + i, end: self.base + end }, end))
    }

    fn try_timestamp(&mut self, i: usize, active: bool) -> Option<(Object, usize)> {
        let (open, close, slot) = if active { (b'<', b'>', FAIL_RANGLE) } else { (b'[', b']', FAIL_RBRACK) };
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
        let rel = self.find_byte_cached(i + 11, close, slot)?;
        let body = &self.bytes[i + 11..i + 11 + rel];
        (!body.contains(&b'\n') && !body.contains(&open)).then_some(i + 12 + rel)
    }

    fn try_angle_link(&mut self, i: usize) -> Option<(Object, usize)> {
        let close = self.find_byte_cached(i + 1, b'>', FAIL_RANGLE)?;
        let inner = &self.bytes[i + 1..i + 1 + close];
        if inner.contains(&b'\n') || inner.contains(&b'<') {
            return None;
        }
        let colon = memchr::memchr(b':', inner)?;
        if !self.cfg.has_link_type(&inner[..colon]) {
            return None;
        }
        let end = i + close + 2;
        let kind = ObjectKind::Link { kind: LinkKind::Angle, path: (self.base + i + 1)..(self.base + i + 1 + close), description: None };
        Some((Object { kind, begin: self.base + i, end: self.base + end }, end))
    }

    fn try_backslash_object(&mut self, i: usize) -> Option<(Object, usize)> {
        match *self.bytes.get(i + 1)? {
            b'\\' => {
                let mut j = i + 2;
                while j < self.bytes.len() && matches!(self.bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                (j == self.bytes.len() || matches!(self.bytes[j], b'\n' | b'\r'))
                    .then(|| (Object { kind: ObjectKind::LineBreak, begin: self.base + i, end: self.base + j }, j))
            }
            b'(' => self.find_subslice_cached(i + 2, b"\\)", FAIL_PAREN_LATEX).map(|rel| {
                let end = i + 4 + rel;
                (Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + end }, end)
            }),
            b'[' => self.find_subslice_cached(i + 2, b"\\]", FAIL_BRACK_LATEX).map(|rel| {
                let end = i + 4 + rel;
                (Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + end }, end)
            }),
            b'_' | b'a'..=b'z' | b'A'..=b'Z' => try_entity(self.bytes, i, self.base),
            _ => None,
        }
    }

    fn try_export_snippet(&mut self, i: usize) -> Option<(Object, usize)> {
        if !self.bytes[i..].starts_with(b"@@") {
            return None;
        }
        let after = &self.bytes[i + 2..];
        let colon = memchr::memchr(b':', after)?;
        if colon == 0 || !after[..colon].iter().all(|&b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
        let val_start = i + 3 + colon;
        let close = self.find_subslice_cached(val_start, b"@@", FAIL_EXPORT)?;
        let end = val_start + close + 2;
        let kind = ObjectKind::ExportSnippet {
            backend: (self.base + i + 2)..(self.base + i + 2 + colon),
            value: (self.base + val_start)..(self.base + val_start + close),
        };
        Some((Object { kind, begin: self.base + i, end: self.base + end }, end))
    }

    fn try_macro(&mut self, i: usize) -> Option<(Object, usize)> {
        if !self.bytes[i..].starts_with(b"{{{") {
            return None;
        }
        let rel = self.find_subslice_cached(i + 3, b"}}}", FAIL_MACRO)?;
        let inner = &self.bytes[i + 3..i + 3 + rel];
        if inner.is_empty() || !inner[0].is_ascii_alphabetic() {
            return None;
        }
        let (name, args) = if let Some(lp) = memchr::memchr(b'(', inner) {
            if inner.last() != Some(&b')') {
                return None;
            }
            ((self.base + i + 3)..(self.base + i + 3 + lp), Some((self.base + i + 4 + lp)..(self.base + i + 2 + rel)))
        } else {
            ((self.base + i + 3)..(self.base + i + 3 + rel), None)
        };
        let end = i + 6 + rel;
        Some((Object { kind: ObjectKind::Macro { name, args }, begin: self.base + i, end: self.base + end }, end))
    }

    fn try_dollar_latex(&mut self, i: usize) -> Option<(Object, usize)> {
        if self.bytes[i..].starts_with(b"$$") {
            let rel = self.find_subslice_cached(i + 2, b"$$", FAIL_DOUBLE_DOLLAR)?;
            return (rel > 0).then(|| {
                let end = i + 4 + rel;
                (Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + end }, end)
            });
        }
        if i > 0 && !is_emphasis_pre(self.bytes[i - 1]) {
            return None;
        }
        let first = *self.bytes.get(i + 1)?;
        if first == b'$' || first.is_ascii_whitespace() || matches!(first, b'.' | b',' | b';') {
            return None;
        }
        let mut j = i + 1;
        while j < self.bytes.len() {
            if self.bytes[j] == b'\n' && self.bytes.get(j + 1) == Some(&b'\n') {
                return None;
            }
            if self.bytes[j] == b'$' {
                if j > i + 1
                    && !self.bytes[j - 1].is_ascii_whitespace()
                    && (j + 1 == self.bytes.len() || is_emphasis_post(self.bytes[j + 1]))
                {
                    return Some((Object { kind: ObjectKind::LatexFragment, begin: self.base + i, end: self.base + j + 1 }, j + 1));
                }
                // GNU Org `$...$` body cannot contain `$`; stop immediately.
                return None;
            }
            j += 1;
        }
        None
    }

    fn try_inline_src(&mut self, i: usize) -> Option<(Object, usize)> {
        if i > 0 && self.bytes[i - 1].is_ascii_alphanumeric() {
            return None;
        }
        let mut cur = i + 4;
        let lang_start = cur;
        while cur < self.bytes.len() && !matches!(self.bytes[cur], b'[' | b'{' | b' ' | b'\t' | b'\n') {
            cur += 1;
        }
        if cur == lang_start {
            return None;
        }
        let language = (self.base + lang_start)..(self.base + cur);
        let mut parameters = None;
        if self.bytes.get(cur) == Some(&b'[') {
            let close = self.match_bracket(cur)?;
            parameters = Some((self.base + cur + 1)..(self.base + close));
            cur = close + 1;
        }
        if self.bytes.get(cur) != Some(&b'{') {
            return None;
        }
        let body_close = self.match_brace(cur)?;
        let kind = ObjectKind::InlineSrcBlock { language, parameters, body: (self.base + cur + 1)..(self.base + body_close) };
        Some((Object { kind, begin: self.base + i, end: self.base + body_close + 1 }, body_close + 1))
    }

    fn try_inline_babel(&mut self, i: usize) -> Option<(Object, usize)> {
        if i > 0 && self.bytes[i - 1].is_ascii_alphanumeric() {
            return None;
        }
        let mut cur = i + 5;
        let name_start = cur;
        while cur < self.bytes.len() && !matches!(self.bytes[cur], b'[' | b'(' | b' ' | b'\t' | b'\n') {
            cur += 1;
        }
        if cur == name_start {
            return None;
        }
        let call = (self.base + name_start)..(self.base + cur);
        let mut inside_header = None;
        if self.bytes.get(cur) == Some(&b'[') {
            let close = self.match_bracket(cur)?;
            inside_header = Some((self.base + cur + 1)..(self.base + close));
            cur = close + 1;
        }
        if self.bytes.get(cur) != Some(&b'(') {
            return None;
        }
        let arg_close = self.match_paren(cur)?;
        let arguments = Some((self.base + cur + 1)..(self.base + arg_close));
        cur = arg_close + 1;
        let mut end_header = None;
        if self.bytes.get(cur) == Some(&b'[')
            && let Some(close) = self.match_bracket(cur)
        {
            end_header = Some((self.base + cur + 1)..(self.base + close));
            cur = close + 1;
        }
        let kind = ObjectKind::InlineBabelCall { call, inside_header, arguments, end_header };
        Some((Object { kind, begin: self.base + i, end: self.base + cur }, cur))
    }

    fn try_sub_or_superscript(&mut self, i: usize, is_super: bool) -> Option<(Object, usize)> {
        if i == 0 || self.bytes[i - 1].is_ascii_whitespace() {
            return None;
        }
        let next = *self.bytes.get(i + 1)?;
        let (braced, contents, end) = if next == b'{' {
            let close = self.match_brace(i + 1)?;
            (true, (self.base + i + 2)..(self.base + close), close + 1)
        } else if next == b'*' {
            (false, (self.base + i + 1)..(self.base + i + 2), i + 2)
        } else if next.is_ascii_alphanumeric() || matches!(next, b'+' | b'-') {
            let mut j = i + 2;
            while j < self.bytes.len() && (self.bytes[j].is_ascii_alphanumeric() || matches!(self.bytes[j], b',' | b'.' | b'\\')) {
                j += 1;
            }
            while j > i + 2 && matches!(self.bytes[j - 1], b',' | b'.') {
                j -= 1;
            }
            (false, (self.base + i + 1)..(self.base + j), j)
        } else {
            return None;
        };
        let kind = if is_super {
            ObjectKind::Superscript { braced, contents }
        } else {
            ObjectKind::Subscript { braced, contents }
        };
        Some((Object { kind, begin: self.base + i, end: self.base + end }, end))
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn match_pair_cached(
    bytes: &[u8],
    cache: &mut Option<Vec<u32>>,
    open: usize,
    open_ch: u8,
    close_ch: u8,
) -> Option<usize> {
    if bytes.len() >= u32::MAX as usize {
        return find_balanced(bytes, open, open_ch, close_ch);
    }
    let table = cache.get_or_insert_with(|| build_pair_table(bytes, open_ch, close_ch));
    let hit = *table.get(open)?;
    (hit != u32::MAX).then_some(hit as usize)
}

fn build_pair_table(bytes: &[u8], open_ch: u8, close_ch: u8) -> Vec<u32> {
    let mut table = vec![u32::MAX; bytes.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == open_ch {
            stack.push(idx);
        } else if b == close_ch
            && let Some(open_idx) = stack.pop()
        {
            table[open_idx] = u32::try_from(idx).unwrap_or(u32::MAX);
        }
    }
    table
}

#[inline]
fn emphasis_slot(marker: u8) -> Option<(usize, EmphasisKind)> {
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
fn is_emphasis_pre(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'-' | b'(' | b'{' | b'\'' | b'"')
}

#[inline]
fn is_emphasis_post(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\n' | b'\r' | b'-' | b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b')' | b'}' | b'[' | b'"' | b'\\'
    )
}

#[inline]
fn is_emphasis_border(b: u8) -> bool {
    !matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn try_statistics_cookie(bytes: &[u8], i: usize, base: usize) -> Option<(Object, usize)> {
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
