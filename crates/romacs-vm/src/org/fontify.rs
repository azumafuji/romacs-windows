//! Single-pass Org-mode fontifier emitting ascending, disjoint [`OrgRun`]s
//! and [`SrcBlockSpan`]s by reusing [`super::scanner`] and [`super::objects`].
#![forbid(unsafe_code)]

use std::ops::Range;

use super::Config;
use super::elements::{
    AffiliatedKeyword, Element, ElementKind, GreaterBlockKind, HeadlineData, ListItem, PlanningData,
    is_blank_line, line_bounds, skip_indent,
};
use super::objects::{EmphasisKind, LinkKind, Object, ObjectKind, parse_objects};
use super::scanner::{parse_elements, parse_elements_in, starts_new_element};

/// Org font-lock face identifier mapped to GNU Emacs Org face symbols by Wave 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum FaceKind {
    Level(u8), Hide, Todo, Done, Priority, Tag, SpecialKeyword,
    Bold, Italic, Underline, Code, Verbatim, StrikeThrough, Link,
    BlockBeginLine, BlockEndLine, Block, Quote, Verse, Comment, Drawer,
    PropertyValue, MetaLine, DocumentInfoKeyword, DocumentTitle, DocumentInfo,
    Table, Checkbox, CheckboxStatisticsTodo, CheckboxStatisticsDone,
    Footnote, Date, Macro, Target, LatexAndRelated, Cite, ListDt,
    HeadlineDone, HeadlineTodo,
}

const FACE_NAMES: [&str; 46] = [
    "org-level-1", "org-level-2", "org-level-3", "org-level-4",
    "org-level-5", "org-level-6", "org-level-7", "org-level-8",
    "org-hide", "org-todo", "org-done", "org-priority", "org-tag", "org-special-keyword",
    "bold", "italic", "underline", "org-code", "org-verbatim", "org-strike-through", "org-link",
    "org-block-begin-line", "org-block-end-line", "org-block", "org-quote", "org-verse",
    "font-lock-comment-face", "org-drawer", "org-property-value", "org-meta-line",
    "org-document-info-keyword", "org-document-title", "org-document-info", "org-table",
    "org-checkbox", "org-checkbox-statistics-todo", "org-checkbox-statistics-done",
    "org-footnote", "org-date", "org-macro", "org-target", "org-latex-and-related",
    "org-cite", "org-list-dt", "org-headline-done", "org-headline-todo",
];

impl FaceKind {
    /// Every distinct [`FaceKind`], in canonical index order.
    pub(crate) const ALL: [Self; 46] = [
        Self::Level(1), Self::Level(2), Self::Level(3), Self::Level(4),
        Self::Level(5), Self::Level(6), Self::Level(7), Self::Level(8),
        Self::Hide, Self::Todo, Self::Done, Self::Priority, Self::Tag, Self::SpecialKeyword,
        Self::Bold, Self::Italic, Self::Underline, Self::Code, Self::Verbatim, Self::StrikeThrough, Self::Link,
        Self::BlockBeginLine, Self::BlockEndLine, Self::Block, Self::Quote, Self::Verse,
        Self::Comment, Self::Drawer, Self::PropertyValue, Self::MetaLine,
        Self::DocumentInfoKeyword, Self::DocumentTitle, Self::DocumentInfo, Self::Table,
        Self::Checkbox, Self::CheckboxStatisticsTodo, Self::CheckboxStatisticsDone,
        Self::Footnote, Self::Date, Self::Macro, Self::Target, Self::LatexAndRelated,
        Self::Cite, Self::ListDt, Self::HeadlineDone, Self::HeadlineTodo,
    ];

    /// Canonical table index matching [`Self::ALL`].
    #[inline]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Level(1) => 0, Self::Level(2) => 1, Self::Level(3) => 2, Self::Level(4) => 3,
            Self::Level(5) => 4, Self::Level(6) => 5, Self::Level(7) => 6, Self::Level(_) => 7,
            Self::Hide => 8, Self::Todo => 9, Self::Done => 10, Self::Priority => 11,
            Self::Tag => 12, Self::SpecialKeyword => 13, Self::Bold => 14, Self::Italic => 15,
            Self::Underline => 16, Self::Code => 17, Self::Verbatim => 18, Self::StrikeThrough => 19,
            Self::Link => 20, Self::BlockBeginLine => 21, Self::BlockEndLine => 22, Self::Block => 23,
            Self::Quote => 24, Self::Verse => 25, Self::Comment => 26, Self::Drawer => 27,
            Self::PropertyValue => 28, Self::MetaLine => 29, Self::DocumentInfoKeyword => 30,
            Self::DocumentTitle => 31, Self::DocumentInfo => 32, Self::Table => 33,
            Self::Checkbox => 34, Self::CheckboxStatisticsTodo => 35, Self::CheckboxStatisticsDone => 36,
            Self::Footnote => 37, Self::Date => 38, Self::Macro => 39, Self::Target => 40,
            Self::LatexAndRelated => 41, Self::Cite => 42, Self::ListDt => 43,
            Self::HeadlineDone => 44, Self::HeadlineTodo => 45,
        }
    }

    /// Wrap headline star level to `org-level-1..8`.
    #[inline]
    pub(crate) const fn heading_level(level: u8) -> Self {
        let wrapped = if level == 0 { 1 } else { ((level - 1) % 8) + 1 };
        Self::Level(wrapped)
    }

    /// GNU Emacs Org face symbol name for this kind.
    #[inline]
    pub(crate) const fn name(self) -> &'static str {
        FACE_NAMES[self.index()]
    }
}

/// Text-property flags attached to an [`OrgRun`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RunFlags(u8);

impl RunFlags {
    pub(crate) const NONE: Self = Self(0);
    pub(crate) const INVISIBLE_ORG_LINK: Self = Self(1 << 0);
    pub(crate) const ORG_EMPHASIS: Self = Self(1 << 1);
    pub(crate) const FONT_LOCK_MULTILINE: Self = Self(1 << 2);
    pub(crate) const INVISIBLE_EMPHASIS: Self = Self(1 << 3);
    pub(crate) const MOUSE_CLICKABLE: Self = Self(1 << 4);
    pub(crate) const FOOTNOTE_REF: Self = Self(1 << 5);
    pub(crate) const FOOTNOTE_DEF: Self = Self(1 << 6);

    #[inline]
    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub(crate) const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }
}

/// A single disjoint fontified byte range in an Org buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OrgRun {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) face: FaceKind,
    pub(crate) faces: [FaceKind; 4],
    pub(crate) face_len: u8,
    pub(crate) flags: RunFlags,
    pub(crate) link_idx: u32,
}

impl OrgRun {
    #[inline]
    pub(crate) fn face_slice(&self) -> &[FaceKind] {
        &self.faces[..usize::from(self.face_len)]
    }
}

/// Metadata for a fontified link span (indexed by [`OrgRun::link_idx`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkSpan {
    pub(crate) raw: Range<usize>,
    pub(crate) kind: LinkKind,
}

/// Source code block span emitted for `romacs-treesit-code` native fontification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SrcBlockSpan {
    pub(crate) lang: Range<usize>,
    pub(crate) body: Range<usize>,
    pub(crate) preserve_indent: bool,
}

/// Complete fontification result for a window of Org text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FontifyResult {
    pub(crate) runs: Vec<OrgRun>,
    pub(crate) src_blocks: Vec<SrcBlockSpan>,
    pub(crate) links: Vec<LinkSpan>,
}

/// Fontify `bytes` (whose byte 0 is buffer offset `base`), clipping emitted
/// runs to `clip` (`clip.start..clip.end` in buffer byte coordinates).
#[cfg(test)]
pub(crate) fn fontify_runs(
    bytes: &[u8],
    base: usize,
    clip: Range<usize>,
    cfg: &Config,
) -> FontifyResult {
    fontify_runs_in(bytes, base, clip, false, cfg)
}

/// Fontify `bytes` starting with explicit `after_headline` state (so chunks
/// beginning on a planning line right after a headline fontify identically).
pub(crate) fn fontify_runs_in(
    bytes: &[u8],
    base: usize,
    clip: Range<usize>,
    after_headline: bool,
    cfg: &Config,
) -> FontifyResult {
    if clip.start >= clip.end || bytes.is_empty() {
        return FontifyResult::default();
    }
    let elements = parse_elements_in(bytes, base, after_headline, cfg);
    let mut ctx = EmitCtx {
        bytes,
        base,
        clip,
        cfg,
        spans: Vec::with_capacity(elements.len() * 3),
        src_blocks: Vec::new(),
        links: Vec::new(),
        has_overlap: false,
        last_end: 0,
    };
    for elem in &elements {
        ctx.emit_element(elem, 0);
    }
    ctx.finish()
}

const NO_LINK: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct RawSpan {
    start: usize,
    end: usize,
    depth: u16,
    face: FaceKind,
    flags: RunFlags,
    link_idx: u32,
}

struct EmitCtx<'a> {
    bytes: &'a [u8],
    base: usize,
    clip: Range<usize>,
    cfg: &'a Config,
    spans: Vec<RawSpan>,
    src_blocks: Vec<SrcBlockSpan>,
    links: Vec<LinkSpan>,
    has_overlap: bool,
    last_end: usize,
}

impl EmitCtx<'_> {
    #[inline]
    fn push(&mut self, range: Range<usize>, depth: u16, face: FaceKind, flags: RunFlags) {
        self.push_linked(range, depth, face, flags, NO_LINK);
    }

    #[inline]
    fn push_linked(&mut self, range: Range<usize>, depth: u16, face: FaceKind, flags: RunFlags, link_idx: u32) {
        let start = range.start.max(self.clip.start);
        let end = range.end.min(self.clip.end);
        if start >= end {
            return;
        }
        if start < self.last_end {
            self.has_overlap = true;
        }
        self.last_end = self.last_end.max(end);
        self.spans.push(RawSpan { start, end, depth, face, flags, link_idx });
    }

    fn emit_element(&mut self, elem: &Element, depth: u16) {
        if elem.end <= self.clip.start || elem.begin >= self.clip.end {
            return;
        }
        for aff in &elem.affiliated {
            self.emit_affiliated(aff, depth);
        }
        match &elem.kind {
            ElementKind::Headline(hl) => self.emit_headline(hl, depth),
            ElementKind::Planning(pl) => self.emit_planning(pl, depth),
            ElementKind::PropertyDrawer { properties } => self.emit_property_drawer(elem, properties, depth),
            ElementKind::Drawer { .. } => self.emit_drawer(elem, depth),
            ElementKind::SrcBlock { language, preserve_indent, value, .. } => {
                self.emit_src_block(elem, language.clone(), *preserve_indent, value.clone(), depth);
            }
            ElementKind::ExampleBlock { value, .. } | ElementKind::ExportBlock { value, .. } => {
                self.emit_verbatim_block(elem, value.clone(), FaceKind::Block, depth);
            }
            ElementKind::CommentBlock { value } => {
                self.emit_verbatim_block(elem, value.clone(), FaceKind::Comment, depth);
            }
            ElementKind::GreaterBlock { kind, .. } => self.emit_greater_block(elem, *kind, depth),
            ElementKind::DynamicBlock { .. } => self.emit_dynamic_block(elem, depth),
            ElementKind::Keyword { key, value } => self.emit_keyword(elem, key.clone(), value.clone(), depth),
            ElementKind::BabelCall { .. } => {
                let line_end = self.line_end_abs(elem.post_affiliated);
                self.push(elem.post_affiliated..line_end, depth, FaceKind::MetaLine, RunFlags::NONE);
            }
            ElementKind::Comment { value } => self.push(value.clone(), depth, FaceKind::Comment, RunFlags::NONE),
            ElementKind::FixedWidth { value } => self.push(value.clone(), depth, FaceKind::Code, RunFlags::NONE),
            ElementKind::Table { rows, tblfm } => self.emit_table(rows, tblfm, depth),
            ElementKind::PlainList { items, .. } => self.emit_plain_list(items, depth),
            ElementKind::FootnoteDefinition { label } => self.emit_footnote_def(elem, label.clone(), depth),
            ElementKind::LatexEnvironment { value, .. } => {
                self.push(value.clone(), depth, FaceKind::LatexAndRelated, RunFlags::FONT_LOCK_MULTILINE);
            }
            ElementKind::Clock { timestamp, .. } => self.emit_clock(elem, timestamp.clone(), depth),
            ElementKind::DiarySexp { value } => self.push(value.clone(), depth, FaceKind::Date, RunFlags::NONE),
            ElementKind::Paragraph => {
                if let Some((cb, ce)) = elem.contents_begin.zip(elem.contents_end) {
                    self.emit_inline_objects(cb..ce, depth + 1);
                }
            }
            ElementKind::HorizontalRule
            | ElementKind::Section
            | ElementKind::NodeProperty { .. }
            | ElementKind::TableRow { .. } => {}
        }
    }

    fn emit_affiliated(&mut self, aff: &AffiliatedKeyword, depth: u16) {
        let key_bytes = &self.bytes[(aff.key.start - self.base)..(aff.key.end - self.base)];
        if key_bytes.eq_ignore_ascii_case(b"caption") {
            let colon_after = aff.opt_value.as_ref().map_or(aff.key.end + 1, |o| o.end + 2).min(aff.line.end);
            self.push(aff.line.start..colon_after, depth, FaceKind::MetaLine, RunFlags::NONE);
            if aff.value.start < aff.line.end {
                self.push(aff.value.start..aff.line.end, depth, FaceKind::Block, RunFlags::NONE);
            }
            return;
        }
        self.push(aff.line.clone(), depth, FaceKind::MetaLine, RunFlags::NONE);
    }

    fn emit_headline(&mut self, hl: &HeadlineData, depth: u16) {
        let lvl_face = FaceKind::heading_level(hl.level);
        if self.cfg.hide_leading_stars() && hl.level > 1 {
            let hide_end = hl.stars.start + usize::from(hl.level - 1);
            self.push(hl.stars.start..hide_end, depth, FaceKind::Hide, RunFlags::NONE);
            self.push(hide_end..hl.stars.end, depth, lvl_face, RunFlags::NONE);
        } else {
            self.push(hl.stars.clone(), depth, lvl_face, RunFlags::NONE);
        }
        let body_end = if self.cfg.fontify_whole_heading_line() && hl.line_end < self.base + self.bytes.len() {
            hl.line_end + 1
        } else {
            hl.line_end
        };
        if hl.stars.end < body_end {
            self.push(hl.stars.end..body_end, depth, lvl_face, RunFlags::NONE);
        }
        if let Some((ref r, is_done)) = hl.todo {
            let face = if is_done { FaceKind::Done } else { FaceKind::Todo };
            self.push(r.clone(), depth + 2, face, RunFlags::NONE);
            if is_done && self.cfg.fontify_done_headline() && r.end < body_end {
                self.push(r.end..body_end, depth + 1, FaceKind::HeadlineDone, RunFlags::NONE);
            } else if !is_done && self.cfg.fontify_todo_headline() && r.end < body_end {
                self.push(r.end..body_end, depth + 1, FaceKind::HeadlineTodo, RunFlags::NONE);
            }
        }
        if let Some((ref r, _)) = hl.priority {
            self.push(r.clone(), depth + 2, FaceKind::Priority, RunFlags::NONE);
        }
        if let Some(ref r) = hl.commented {
            self.push(r.clone(), depth + 2, FaceKind::SpecialKeyword, RunFlags::NONE);
        }
        if hl.title.start < hl.title.end {
            self.emit_inline_objects(hl.title.clone(), depth + 3);
        }
        if let Some(ref r) = hl.tags {
            self.push(r.clone(), depth + 2, FaceKind::Tag, RunFlags::MOUSE_CLICKABLE);
        }
    }

    fn emit_planning(&mut self, pl: &PlanningData, depth: u16) {
        for (kw, ts) in [&pl.scheduled, &pl.deadline, &pl.closed].into_iter().flatten() {
            self.push(kw.clone(), depth, FaceKind::SpecialKeyword, RunFlags::NONE);
            self.push(ts.clone(), depth, FaceKind::Date, RunFlags::MOUSE_CLICKABLE);
        }
    }

    fn emit_property_drawer(&mut self, elem: &Element, properties: &[Element], depth: u16) {
        let open_end = self.line_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::Drawer, RunFlags::NONE);
        for prop in properties {
            if let ElementKind::NodeProperty { key, value } = &prop.kind {
                let key_full = key.start.saturating_sub(1)..(key.end + 1).min(prop.end);
                self.push(key_full, depth + 1, FaceKind::SpecialKeyword, RunFlags::NONE);
                self.push(value.clone(), depth + 1, FaceKind::PropertyValue, RunFlags::NONE);
            }
        }
        if let Some(ce) = elem.contents_end {
            let close_end = self.line_end_abs(ce);
            self.push(ce..close_end, depth, FaceKind::Drawer, RunFlags::NONE);
        }
    }

    fn emit_drawer(&mut self, elem: &Element, depth: u16) {
        let open_end = self.line_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::Drawer, RunFlags::NONE);
        if let Some((cb, ce)) = elem.contents_begin.zip(elem.contents_end) {
            self.emit_nested_elements(cb..ce, depth + 1);
            let close_end = self.line_end_abs(ce);
            self.push(ce..close_end, depth, FaceKind::Drawer, RunFlags::NONE);
        }
    }

    fn emit_src_block(
        &mut self,
        elem: &Element,
        language: Option<Range<usize>>,
        preserve_indent: bool,
        value: Range<usize>,
        depth: u16,
    ) {
        let open_end = self.block_delim_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        self.push(value.clone(), depth, FaceKind::Block, RunFlags::FONT_LOCK_MULTILINE);
        let close_end = self.block_delim_end_abs(value.end);
        self.push(value.end..close_end, depth, FaceKind::BlockEndLine, RunFlags::FONT_LOCK_MULTILINE);
        if value.end > self.clip.start && value.start < self.clip.end {
            self.src_blocks.push(SrcBlockSpan {
                lang: language.unwrap_or(elem.post_affiliated..elem.post_affiliated),
                body: value,
                preserve_indent,
            });
        }
    }

    fn emit_verbatim_block(&mut self, elem: &Element, value: Range<usize>, body_face: FaceKind, depth: u16) {
        let open_end = self.block_delim_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        self.push(value.clone(), depth, body_face, RunFlags::FONT_LOCK_MULTILINE);
        let close_end = self.block_delim_end_abs(value.end);
        self.push(value.end..close_end, depth, FaceKind::BlockEndLine, RunFlags::FONT_LOCK_MULTILINE);
    }

    fn emit_greater_block(&mut self, elem: &Element, kind: GreaterBlockKind, depth: u16) {
        let open_end = self.block_delim_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        if let Some((cb, ce)) = elem.contents_begin.zip(elem.contents_end) {
            if self.cfg.fontify_quote_and_verse_blocks() {
                match kind {
                    GreaterBlockKind::Quote => self.push(cb..ce, depth, FaceKind::Quote, RunFlags::FONT_LOCK_MULTILINE),
                    GreaterBlockKind::Verse => self.push(cb..ce, depth, FaceKind::Verse, RunFlags::FONT_LOCK_MULTILINE),
                    GreaterBlockKind::Center | GreaterBlockKind::Special => {}
                }
            }
            self.emit_nested_elements(cb..ce, depth + 1);
            let close_end = self.block_delim_end_abs(ce);
            self.push(ce..close_end, depth, FaceKind::BlockEndLine, RunFlags::FONT_LOCK_MULTILINE);
        }
    }

    fn emit_dynamic_block(&mut self, elem: &Element, depth: u16) {
        let open_end = self.line_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::MetaLine, RunFlags::NONE);
        if let Some((cb, ce)) = elem.contents_begin.zip(elem.contents_end) {
            self.emit_nested_elements(cb..ce, depth + 1);
            let close_end = self.line_end_abs(ce);
            self.push(ce..close_end, depth, FaceKind::MetaLine, RunFlags::NONE);
        }
    }

    fn emit_keyword(&mut self, elem: &Element, key: Range<usize>, value: Range<usize>, depth: u16) {
        let key_bytes = &self.bytes[(key.start - self.base)..(key.end - self.base)];
        let kw_prefix = elem.post_affiliated..(key.end + 1).min(elem.end);
        let val_end = if value.end >= self.base && self.bytes.get(value.end - self.base) == Some(&b'\n') {
            value.end + 1
        } else {
            value.end
        };
        if key_bytes.eq_ignore_ascii_case(b"title") {
            self.push(kw_prefix, depth, FaceKind::DocumentInfoKeyword, RunFlags::NONE);
            self.push(value.start..val_end, depth, FaceKind::DocumentTitle, RunFlags::NONE);
        } else if key_bytes.eq_ignore_ascii_case(b"author")
            || key_bytes.eq_ignore_ascii_case(b"date")
            || key_bytes.eq_ignore_ascii_case(b"email")
            || key_bytes.eq_ignore_ascii_case(b"subtitle")
        {
            self.push(kw_prefix, depth, FaceKind::DocumentInfoKeyword, RunFlags::NONE);
            self.push(value.start..val_end, depth, FaceKind::DocumentInfo, RunFlags::NONE);
        } else {
            let line_end = self.line_end_abs(elem.post_affiliated);
            self.push(elem.post_affiliated..line_end, depth, FaceKind::MetaLine, RunFlags::NONE);
        }
    }

    fn emit_table(&mut self, rows: &[Element], tblfm: &[Range<usize>], depth: u16) {
        for row in rows {
            let line_end = self.line_end_abs(row.begin);
            let row_end = self.line_end_with_nl_abs(row.begin);
            self.push(row.begin..row_end, depth, FaceKind::Table, RunFlags::NONE);
            if matches!(row.kind, ElementKind::TableRow { is_rule: false }) {
                self.emit_table_row_cells(row.begin, line_end, depth + 1);
            }
        }
        for fm in tblfm {
            self.push(fm.clone(), depth, FaceKind::MetaLine, RunFlags::NONE);
        }
    }

    fn emit_table_row_cells(&mut self, row_start: usize, row_end: usize, depth: u16) {
        if row_start < self.base || row_end > self.base + self.bytes.len() {
            return;
        }
        let mut cur = row_start;
        while cur < row_end {
            let rel_slice = &self.bytes[(cur - self.base)..(row_end - self.base)];
            let next_pipe = memchr::memchr(b'|', rel_slice).map_or(row_end, |r| cur + r);
            if next_pipe > cur {
                self.emit_inline_objects(cur..next_pipe, depth);
            }
            cur = next_pipe.saturating_add(1);
        }
    }

    fn emit_plain_list(&mut self, items: &[ListItem], depth: u16) {
        for item in items {
            if let Some((ref cb_range, _)) = item.checkbox {
                self.push(cb_range.clone(), depth + 1, FaceKind::Checkbox, RunFlags::NONE);
            }
            if let Some(ref tag) = item.tag {
                let mut tag_end = tag.end;
                if tag_end >= self.base && tag_end <= self.base + self.bytes.len() {
                    let after = &self.bytes[(tag_end - self.base)..];
                    let sp = skip_indent(after);
                    if after.get(sp..sp + 2) == Some(b"::") {
                        tag_end += sp + 2;
                    }
                }
                self.push(tag.start..tag_end, depth + 1, FaceKind::ListDt, RunFlags::NONE);
            }
            if let Some((cb, ce)) = item.contents_begin.zip(item.contents_end) {
                self.emit_item_body(cb..ce, depth + 2);
            }
        }
    }

    fn emit_footnote_def(&mut self, elem: &Element, label: Range<usize>, depth: u16) {
        let marker = elem.post_affiliated..(label.end + 1).min(elem.end);
        let flags = RunFlags::MOUSE_CLICKABLE.union(RunFlags::FONT_LOCK_MULTILINE).union(RunFlags::FOOTNOTE_DEF);
        self.push(marker, depth + 1, FaceKind::Footnote, flags);
        if let Some((cb, ce)) = elem.contents_begin.zip(elem.contents_end) {
            self.emit_item_body(cb..ce, depth + 2);
        }
    }

    fn emit_item_body(&mut self, range: Range<usize>, depth: u16) {
        if range.start >= range.end
            || range.start < self.base
            || range.end > self.base + self.bytes.len()
            || range.end <= self.clip.start
            || range.start >= self.clip.end
        {
            return;
        }
        if depth >= 32 {
            self.emit_inline_objects(range, depth);
            return;
        }
        let rel_start = range.start - self.base;
        let rel_end = range.end - self.base;
        if rel_start == 0 || self.bytes[rel_start - 1] == b'\n' {
            self.emit_nested_elements(range, depth);
            return;
        }
        let (_, first_next) = line_bounds(&self.bytes[..rel_end], rel_start);
        if first_next >= rel_end {
            self.emit_inline_objects(range, depth);
            return;
        }
        let mut cur = first_next;
        while cur < rel_end {
            let (lend, lnext) = line_bounds(&self.bytes[..rel_end], cur);
            let line = &self.bytes[cur..lend];
            if is_blank_line(line) || starts_new_element(line) { break; }
            cur = lnext;
        }
        let first_para_end = self.base + cur;
        self.emit_inline_objects(range.start..first_para_end, depth);
        if first_para_end < range.end {
            self.emit_nested_elements(first_para_end..range.end, depth);
        }
    }

    fn emit_clock(&mut self, elem: &Element, timestamp: Option<Range<usize>>, depth: u16) {
        let kw_start = elem.post_affiliated + skip_indent(&self.bytes[elem.post_affiliated - self.base..]);
        self.push(kw_start..(kw_start + 6).min(elem.end), depth, FaceKind::SpecialKeyword, RunFlags::NONE);
        if let Some(ts) = timestamp { self.push(ts, depth, FaceKind::Date, RunFlags::MOUSE_CLICKABLE); }
    }

    fn emit_nested_elements(&mut self, range: Range<usize>, depth: u16) {
        if range.start >= range.end || range.start < self.base || range.end > self.base + self.bytes.len() {
            return;
        }
        let sub = &self.bytes[(range.start - self.base)..(range.end - self.base)];
        for elem in &parse_elements(sub, range.start, self.cfg) {
            self.emit_element(elem, depth);
        }
    }

    fn emit_inline_objects(&mut self, range: Range<usize>, depth: u16) {
        if range.start >= range.end || range.end <= self.clip.start || range.start >= self.clip.end
            || range.start < self.base || range.end > self.base + self.bytes.len()
        {
            return;
        }
        let sub = &self.bytes[(range.start - self.base)..(range.end - self.base)];
        for obj in &parse_objects(sub, range.start, self.cfg) {
            self.emit_object(obj, depth);
        }
    }

    fn emit_object(&mut self, obj: &Object, depth: u16) {
        if obj.end <= self.clip.start || obj.begin >= self.clip.end { return; }
        match &obj.kind {
            ObjectKind::Emphasis { kind, contents } => self.emit_emphasis(obj, *kind, contents.clone(), depth),
            ObjectKind::Link { kind, path, description } => {
                self.emit_link(obj, *kind, path.clone(), description.clone(), depth);
            }
            ObjectKind::FootnoteReference { .. } => {
                let flags = RunFlags::MOUSE_CLICKABLE.union(RunFlags::FONT_LOCK_MULTILINE).union(RunFlags::FOOTNOTE_REF);
                self.push(obj.begin..obj.end, depth, FaceKind::Footnote, flags);
            }
            ObjectKind::Timestamp { .. } => self.push(obj.begin..obj.end, depth, FaceKind::Date, RunFlags::MOUSE_CLICKABLE),
            ObjectKind::Citation { .. } => self.push(obj.begin..obj.end, depth, FaceKind::Cite, RunFlags::NONE),
            ObjectKind::Macro { .. } => self.push(obj.begin..obj.end, depth, FaceKind::Macro, RunFlags::NONE),
            ObjectKind::Target { .. } | ObjectKind::RadioTarget { .. } => {
                self.push(obj.begin..obj.end, depth, FaceKind::Target, RunFlags::NONE);
            }
            ObjectKind::StatisticsCookie { done, .. } => {
                let face = if *done { FaceKind::CheckboxStatisticsDone } else { FaceKind::CheckboxStatisticsTodo };
                self.push(obj.begin..obj.end, depth, face, RunFlags::NONE);
            }
            ObjectKind::LatexFragment => self.push(obj.begin..obj.end, depth, FaceKind::LatexAndRelated, RunFlags::NONE),
            ObjectKind::InlineSrcBlock { .. } | ObjectKind::InlineBabelCall { .. } => {
                self.push(obj.begin..obj.end, depth, FaceKind::Code, RunFlags::NONE);
            }
            ObjectKind::ExportSnippet { .. } => self.push(obj.begin..obj.end, depth, FaceKind::MetaLine, RunFlags::NONE),
            ObjectKind::Entity { .. } | ObjectKind::Subscript { .. } | ObjectKind::Superscript { .. } | ObjectKind::LineBreak => {}
        }
    }

    fn emit_emphasis(&mut self, obj: &Object, kind: EmphasisKind, contents: Range<usize>, depth: u16) {
        let face = match kind {
            EmphasisKind::Bold => FaceKind::Bold, EmphasisKind::Italic => FaceKind::Italic,
            EmphasisKind::Underline => FaceKind::Underline, EmphasisKind::Code => FaceKind::Code,
            EmphasisKind::Verbatim => FaceKind::Verbatim, EmphasisKind::StrikeThrough => FaceKind::StrikeThrough,
        };
        let mut base_flags = RunFlags::ORG_EMPHASIS;
        if obj.begin >= self.base && obj.end <= self.base + self.bytes.len()
            && memchr::memchr(b'\n', &self.bytes[(obj.begin - self.base)..(obj.end - self.base)]).is_some()
        {
            base_flags = base_flags.union(RunFlags::FONT_LOCK_MULTILINE);
        }
        if self.cfg.hide_emphasis_markers() {
            let mf = base_flags.union(RunFlags::INVISIBLE_EMPHASIS);
            self.push(obj.begin..contents.start, depth, face, mf);
            self.push(contents.clone(), depth, face, base_flags);
            self.push(contents.end..obj.end, depth, face, mf);
        } else {
            self.push(obj.begin..obj.end, depth, face, base_flags);
        }
        if !matches!(kind, EmphasisKind::Code | EmphasisKind::Verbatim) {
            self.emit_inline_objects(contents, depth + 1);
        }
    }

    fn emit_link(&mut self, obj: &Object, kind: LinkKind, path: Range<usize>, description: Option<Range<usize>>, depth: u16) {
        let link_idx = u32::try_from(self.links.len()).unwrap_or(NO_LINK);
        if link_idx != NO_LINK { self.links.push(LinkSpan { raw: path.clone(), kind }); }
        let base_flags = RunFlags::FONT_LOCK_MULTILINE;
        if kind == LinkKind::Bracket && self.cfg.link_descriptive() {
            let visible = description.unwrap_or(path);
            let hidden_flags = base_flags.union(RunFlags::INVISIBLE_ORG_LINK);
            self.push_linked(obj.begin..visible.start, depth, FaceKind::Link, hidden_flags, link_idx);
            self.push_linked(visible.clone(), depth, FaceKind::Link, base_flags, link_idx);
            self.push_linked(visible.end..obj.end, depth, FaceKind::Link, hidden_flags, link_idx);
        } else {
            self.push_linked(obj.begin..obj.end, depth, FaceKind::Link, base_flags, link_idx);
        }
    }

    #[inline]
    fn line_end_abs(&self, abs_pos: usize) -> usize {
        if abs_pos < self.base || abs_pos >= self.base + self.bytes.len() {
            return abs_pos;
        }
        let (end_rel, _) = line_bounds(self.bytes, abs_pos - self.base);
        self.base + end_rel
    }

    #[inline]
    fn line_end_with_nl_abs(&self, abs_pos: usize) -> usize {
        if abs_pos < self.base || abs_pos >= self.base + self.bytes.len() {
            return abs_pos;
        }
        let (_, next_rel) = line_bounds(self.bytes, abs_pos - self.base);
        self.base + next_rel
    }

    #[inline]
    fn block_delim_end_abs(&self, abs_pos: usize) -> usize {
        if self.cfg.fontify_whole_block_delimiter() {
            self.line_end_with_nl_abs(abs_pos)
        } else {
            self.line_end_abs(abs_pos)
        }
    }

    fn finish(self) -> FontifyResult {
        let runs = if self.has_overlap {
            flatten_overlapping(&self.spans)
        } else {
            coalesce_ordered(&self.spans)
        };
        FontifyResult { runs, src_blocks: self.src_blocks, links: self.links }
    }
}

fn single_face_run(s: &RawSpan) -> OrgRun {
    OrgRun {
        start: s.start,
        end: s.end,
        face: s.face,
        faces: [s.face; 4],
        face_len: 1,
        flags: s.flags,
        link_idx: s.link_idx,
    }
}

fn coalesce_ordered(spans: &[RawSpan]) -> Vec<OrgRun> {
    let mut out: Vec<OrgRun> = Vec::with_capacity(spans.len());
    for s in spans {
        if let Some(last) = out.last_mut()
            && last.end == s.start
            && last.face_len == 1
            && last.face == s.face
            && last.flags == s.flags
            && last.link_idx == s.link_idx
        {
            last.end = s.end;
        } else {
            out.push(single_face_run(s));
        }
    }
    out
}

fn flatten_overlapping(spans: &[RawSpan]) -> Vec<OrgRun> {
    let mut edges: Vec<(usize, bool, usize)> = Vec::with_capacity(spans.len() * 2);
    for (i, s) in spans.iter().enumerate() {
        edges.push((s.start, true, i));
        edges.push((s.end, false, i));
    }
    // Closes (false) before opens (true) at the same byte offset.
    edges.sort_unstable_by_key(|&(pos, opens, i)| (pos, opens, i));
    let mut active: Vec<usize> = Vec::new();
    let mut out: Vec<OrgRun> = Vec::with_capacity(spans.len());
    let mut at = 0usize;
    for &(pos, opens, idx) in &edges {
        if pos > at && !active.is_empty() {
            let run = resolve_active(spans, &active, at, pos);
            if let Some(last) = out.last_mut()
                && last.end == at
                && last.face_len == run.face_len
                && last.faces[..usize::from(last.face_len)] == run.faces[..usize::from(run.face_len)]
                && last.flags == run.flags
                && last.link_idx == run.link_idx
            {
                last.end = pos;
            } else {
                out.push(run);
            }
        }
        at = pos;
        if opens {
            active.push(idx);
        } else if let Some(k) = active.iter().position(|&a| a == idx) {
            active.swap_remove(k);
        }
    }
    out
}

#[inline]
fn resolve_active(spans: &[RawSpan], active: &[usize], start: usize, end: usize) -> OrgRun {
    let mut ordered = [(0u16, 0usize, FaceKind::Hide); 4];
    let mut len = 0usize;
    let mut flags = RunFlags::NONE;
    let mut link_idx = NO_LINK;
    for &i in active {
        let s = spans[i];
        flags = flags.union(s.flags);
        if s.link_idx != NO_LINK {
            link_idx = s.link_idx;
        }
        let key = (s.depth, i);
        let mut pos = len.min(3);
        if len < 4 {
            len += 1;
        } else if key < (ordered[3].0, ordered[3].1) {
            continue;
        }
        while pos > 0 && key > (ordered[pos - 1].0, ordered[pos - 1].1) {
            ordered[pos] = ordered[pos - 1];
            pos -= 1;
        }
        ordered[pos] = (s.depth, i, s.face);
    }
    let mut faces = [ordered[0].2; 4];
    let mut face_len = 0u8;
    for &(_, _, f) in &ordered[..len] {
        if !faces[..usize::from(face_len)].contains(&f) {
            faces[usize::from(face_len)] = f;
            face_len += 1;
        }
    }
    OrgRun { start, end, face: faces[0], faces, face_len, flags, link_idx }
}
