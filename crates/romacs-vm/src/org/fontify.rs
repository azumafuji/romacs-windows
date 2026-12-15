//! Single-pass Org-mode fontifier emitting ascending, disjoint [`OrgRun`]s
//! and [`SrcBlockSpan`]s by reusing [`super::scanner`] and [`super::objects`].
#![forbid(unsafe_code)]

use std::ops::Range;

use super::Config;
use super::elements::{
    AffiliatedKeyword, Element, ElementKind, GreaterBlockKind, HeadlineData, ListItem, PlanningData,
    line_bounds, skip_indent,
};
use super::objects::{EmphasisKind, LinkKind, Object, ObjectKind, parse_objects};
use super::scanner::parse_elements;

/// Org font-lock face identifier mapped to GNU Emacs Org face symbols by Wave 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum FaceKind {
    Level(u8),
    Hide,
    Todo,
    Done,
    Priority,
    Tag,
    SpecialKeyword,
    Bold,
    Italic,
    Underline,
    Code,
    Verbatim,
    StrikeThrough,
    Link,
    BlockBeginLine,
    BlockEndLine,
    Block,
    Quote,
    Verse,
    Comment,
    Drawer,
    PropertyValue,
    MetaLine,
    DocumentInfoKeyword,
    DocumentTitle,
    DocumentInfo,
    Table,
    Checkbox,
    CheckboxStatisticsTodo,
    CheckboxStatisticsDone,
    Footnote,
    Date,
    Macro,
    Target,
    LatexAndRelated,
    Cite,
    ListDt,
}

impl FaceKind {
    /// Every distinct [`FaceKind`], in canonical index order.
    pub(crate) const ALL: [Self; 44] = [
        Self::Level(1),
        Self::Level(2),
        Self::Level(3),
        Self::Level(4),
        Self::Level(5),
        Self::Level(6),
        Self::Level(7),
        Self::Level(8),
        Self::Hide,
        Self::Todo,
        Self::Done,
        Self::Priority,
        Self::Tag,
        Self::SpecialKeyword,
        Self::Bold,
        Self::Italic,
        Self::Underline,
        Self::Code,
        Self::Verbatim,
        Self::StrikeThrough,
        Self::Link,
        Self::BlockBeginLine,
        Self::BlockEndLine,
        Self::Block,
        Self::Quote,
        Self::Verse,
        Self::Comment,
        Self::Drawer,
        Self::PropertyValue,
        Self::MetaLine,
        Self::DocumentInfoKeyword,
        Self::DocumentTitle,
        Self::DocumentInfo,
        Self::Table,
        Self::Checkbox,
        Self::CheckboxStatisticsTodo,
        Self::CheckboxStatisticsDone,
        Self::Footnote,
        Self::Date,
        Self::Macro,
        Self::Target,
        Self::LatexAndRelated,
        Self::Cite,
        Self::ListDt,
    ];

    /// Wrap headline star level to `org-level-1..8`.
    #[inline]
    pub(crate) const fn heading_level(level: u8) -> Self {
        let wrapped = if level == 0 { 1 } else { ((level - 1) % 8) + 1 };
        Self::Level(wrapped)
    }

    /// GNU Emacs Org face symbol name for this kind.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Level(1) => "org-level-1",
            Self::Level(2) => "org-level-2",
            Self::Level(3) => "org-level-3",
            Self::Level(4) => "org-level-4",
            Self::Level(5) => "org-level-5",
            Self::Level(6) => "org-level-6",
            Self::Level(7) => "org-level-7",
            Self::Level(_) => "org-level-8",
            Self::Hide => "org-hide",
            Self::Todo => "org-todo",
            Self::Done => "org-done",
            Self::Priority => "org-priority",
            Self::Tag => "org-tag",
            Self::SpecialKeyword => "org-special-keyword",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underline",
            Self::Code => "org-code",
            Self::Verbatim => "org-verbatim",
            Self::StrikeThrough => "org-strike-through",
            Self::Link => "org-link",
            Self::BlockBeginLine => "org-block-begin-line",
            Self::BlockEndLine => "org-block-end-line",
            Self::Block => "org-block",
            Self::Quote => "org-quote",
            Self::Verse => "org-verse",
            Self::Comment => "font-lock-comment-face",
            Self::Drawer => "org-drawer",
            Self::PropertyValue => "org-property-value",
            Self::MetaLine => "org-meta-line",
            Self::DocumentInfoKeyword => "org-document-info-keyword",
            Self::DocumentTitle => "org-document-title",
            Self::DocumentInfo => "org-document-info",
            Self::Table => "org-table",
            Self::Checkbox => "org-checkbox",
            Self::CheckboxStatisticsTodo => "org-checkbox-statistics-todo",
            Self::CheckboxStatisticsDone => "org-checkbox-statistics-done",
            Self::Footnote => "org-footnote",
            Self::Date => "org-date",
            Self::Macro => "org-macro",
            Self::Target => "org-target",
            Self::LatexAndRelated => "org-latex-and-related",
            Self::Cite => "org-cite",
            Self::ListDt => "org-list-dt",
        }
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
    pub(crate) flags: RunFlags,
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
}

/// Fontify `bytes` (whose byte 0 is buffer offset `base`), clipping emitted
/// runs to `clip` (`clip.start..clip.end` in buffer byte coordinates).
pub(crate) fn fontify_runs(
    bytes: &[u8],
    base: usize,
    clip: Range<usize>,
    cfg: &Config,
) -> FontifyResult {
    if clip.start >= clip.end || bytes.is_empty() {
        return FontifyResult::default();
    }
    let elements = parse_elements(bytes, base, cfg);
    let mut ctx = EmitCtx {
        bytes,
        base,
        clip,
        cfg,
        spans: Vec::with_capacity(elements.len() * 3),
        src_blocks: Vec::new(),
        has_overlap: false,
        last_end: 0,
    };
    for elem in &elements {
        ctx.emit_element(elem, 0);
    }
    ctx.finish()
}

#[derive(Clone, Copy)]
struct RawSpan {
    start: usize,
    end: usize,
    depth: u16,
    face: FaceKind,
    flags: RunFlags,
}

struct EmitCtx<'a> {
    bytes: &'a [u8],
    base: usize,
    clip: Range<usize>,
    cfg: &'a Config,
    spans: Vec<RawSpan>,
    src_blocks: Vec<SrcBlockSpan>,
    has_overlap: bool,
    last_end: usize,
}

impl EmitCtx<'_> {
    #[inline]
    fn push(&mut self, range: Range<usize>, depth: u16, face: FaceKind, flags: RunFlags) {
        let start = range.start.max(self.clip.start);
        let end = range.end.min(self.clip.end);
        if start >= end {
            return;
        }
        if start < self.last_end {
            self.has_overlap = true;
        }
        self.last_end = self.last_end.max(end);
        self.spans.push(RawSpan { start, end, depth, face, flags });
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
            ElementKind::BabelCall { .. } | ElementKind::HorizontalRule => {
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
            ElementKind::Section | ElementKind::NodeProperty { .. } | ElementKind::TableRow { .. } => {}
        }
    }

    fn emit_affiliated(&mut self, aff: &AffiliatedKeyword, depth: u16) {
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
        if let Some((ref r, is_done)) = hl.todo {
            let face = if is_done { FaceKind::Done } else { FaceKind::Todo };
            self.push(r.clone(), depth + 1, face, RunFlags::NONE);
        }
        if let Some((ref r, _)) = hl.priority {
            self.push(r.clone(), depth + 1, FaceKind::Priority, RunFlags::NONE);
        }
        if let Some(ref r) = hl.commented {
            self.push(r.clone(), depth + 1, FaceKind::SpecialKeyword, RunFlags::NONE);
        }
        if hl.title.start < hl.title.end {
            self.push(hl.title.clone(), depth, lvl_face, RunFlags::NONE);
            self.emit_inline_objects(hl.title.clone(), depth + 2);
        }
        if let Some(ref r) = hl.tags {
            self.push(r.clone(), depth + 1, FaceKind::Tag, RunFlags::NONE);
        }
    }

    fn emit_planning(&mut self, pl: &PlanningData, depth: u16) {
        for (kw, ts) in [&pl.scheduled, &pl.deadline, &pl.closed].into_iter().flatten() {
            self.push(kw.clone(), depth, FaceKind::SpecialKeyword, RunFlags::NONE);
            self.push(ts.clone(), depth, FaceKind::Date, RunFlags::NONE);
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
        let open_end = self.line_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        self.push(value.clone(), depth, FaceKind::Block, RunFlags::FONT_LOCK_MULTILINE);
        let close_end = self.line_end_abs(value.end);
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
        let open_end = self.line_end_abs(elem.post_affiliated);
        self.push(elem.post_affiliated..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        self.push(value.clone(), depth, body_face, RunFlags::FONT_LOCK_MULTILINE);
        let close_end = self.line_end_abs(value.end);
        self.push(value.end..close_end, depth, FaceKind::BlockEndLine, RunFlags::FONT_LOCK_MULTILINE);
    }

    fn emit_greater_block(&mut self, elem: &Element, kind: GreaterBlockKind, depth: u16) {
        let open_end = self.line_end_abs(elem.post_affiliated);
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
            let close_end = self.line_end_abs(ce);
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
        if key_bytes.eq_ignore_ascii_case(b"title") {
            self.push(kw_prefix, depth, FaceKind::DocumentInfoKeyword, RunFlags::NONE);
            self.push(value, depth, FaceKind::DocumentTitle, RunFlags::NONE);
        } else if key_bytes.eq_ignore_ascii_case(b"author")
            || key_bytes.eq_ignore_ascii_case(b"date")
            || key_bytes.eq_ignore_ascii_case(b"email")
            || key_bytes.eq_ignore_ascii_case(b"subtitle")
        {
            self.push(kw_prefix, depth, FaceKind::DocumentInfoKeyword, RunFlags::NONE);
            self.push(value, depth, FaceKind::DocumentInfo, RunFlags::NONE);
        } else {
            let line_end = self.line_end_abs(elem.post_affiliated);
            self.push(elem.post_affiliated..line_end, depth, FaceKind::MetaLine, RunFlags::NONE);
        }
    }

    fn emit_table(&mut self, rows: &[Element], tblfm: &[Range<usize>], depth: u16) {
        for row in rows {
            let line_end = self.line_end_abs(row.begin);
            self.push(row.begin..line_end, depth, FaceKind::Table, RunFlags::NONE);
            if matches!(row.kind, ElementKind::TableRow { is_rule: false }) {
                self.emit_inline_objects(row.begin..line_end, depth + 1);
            }
        }
        for fm in tblfm {
            self.push(fm.clone(), depth, FaceKind::MetaLine, RunFlags::NONE);
        }
    }

    fn emit_plain_list(&mut self, items: &[ListItem], depth: u16) {
        for item in items {
            if let Some((ref cb_range, _)) = item.checkbox {
                self.push(cb_range.clone(), depth + 1, FaceKind::Checkbox, RunFlags::NONE);
            }
            if let Some(ref tag) = item.tag {
                self.push(tag.clone(), depth + 1, FaceKind::ListDt, RunFlags::NONE);
            }
            if let Some((cb, ce)) = item.contents_begin.zip(item.contents_end) {
                self.emit_inline_objects(cb..ce, depth + 2);
            }
        }
    }

    fn emit_footnote_def(&mut self, elem: &Element, label: Range<usize>, depth: u16) {
        let marker = elem.post_affiliated..(label.end + 1).min(elem.end);
        self.push(marker, depth + 1, FaceKind::Footnote, RunFlags::NONE);
        if let Some((cb, ce)) = elem.contents_begin.zip(elem.contents_end) {
            self.emit_inline_objects(cb..ce, depth + 2);
        }
    }

    fn emit_clock(&mut self, elem: &Element, timestamp: Option<Range<usize>>, depth: u16) {
        let rel = elem.post_affiliated - self.base;
        let indent = skip_indent(&self.bytes[rel..]);
        let kw_start = elem.post_affiliated + indent;
        self.push(kw_start..(kw_start + 6).min(elem.end), depth, FaceKind::SpecialKeyword, RunFlags::NONE);
        if let Some(ts) = timestamp {
            self.push(ts, depth, FaceKind::Date, RunFlags::NONE);
        }
    }

    fn emit_nested_elements(&mut self, range: Range<usize>, depth: u16) {
        if range.start >= range.end || range.start < self.base || range.end > self.base + self.bytes.len() {
            return;
        }
        let sub = &self.bytes[(range.start - self.base)..(range.end - self.base)];
        let nested = parse_elements(sub, range.start, self.cfg);
        for elem in &nested {
            self.emit_element(elem, depth);
        }
    }

    fn emit_inline_objects(&mut self, range: Range<usize>, depth: u16) {
        if range.start >= range.end || range.end <= self.clip.start || range.start >= self.clip.end {
            return;
        }
        if range.start < self.base || range.end > self.base + self.bytes.len() {
            return;
        }
        let sub = &self.bytes[(range.start - self.base)..(range.end - self.base)];
        let objects = parse_objects(sub, range.start, self.cfg);
        for obj in &objects {
            self.emit_object(obj, depth);
        }
    }

    fn emit_object(&mut self, obj: &Object, depth: u16) {
        if obj.end <= self.clip.start || obj.begin >= self.clip.end {
            return;
        }
        match &obj.kind {
            ObjectKind::Emphasis { kind, contents } => self.emit_emphasis(obj, *kind, contents.clone(), depth),
            ObjectKind::Link { kind, path, description } => {
                self.emit_link(obj, *kind, path.clone(), description.clone(), depth);
            }
            ObjectKind::FootnoteReference { .. } => self.push(obj.begin..obj.end, depth, FaceKind::Footnote, RunFlags::NONE),
            ObjectKind::Timestamp { .. } => self.push(obj.begin..obj.end, depth, FaceKind::Date, RunFlags::NONE),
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
            EmphasisKind::Bold => FaceKind::Bold,
            EmphasisKind::Italic => FaceKind::Italic,
            EmphasisKind::Underline => FaceKind::Underline,
            EmphasisKind::Code => FaceKind::Code,
            EmphasisKind::Verbatim => FaceKind::Verbatim,
            EmphasisKind::StrikeThrough => FaceKind::StrikeThrough,
        };
        if self.cfg.hide_emphasis_markers() {
            let marker_flags = RunFlags::INVISIBLE_ORG_LINK.union(RunFlags::ORG_EMPHASIS);
            self.push(obj.begin..contents.start, depth, face, marker_flags);
            self.push(contents.clone(), depth, face, RunFlags::ORG_EMPHASIS);
            self.push(contents.end..obj.end, depth, face, marker_flags);
        } else {
            self.push(obj.begin..obj.end, depth, face, RunFlags::ORG_EMPHASIS);
        }
        if !matches!(kind, EmphasisKind::Code | EmphasisKind::Verbatim) {
            self.emit_inline_objects(contents, depth + 1);
        }
    }

    fn emit_link(
        &mut self,
        obj: &Object,
        kind: LinkKind,
        path: Range<usize>,
        description: Option<Range<usize>>,
        depth: u16,
    ) {
        if kind == LinkKind::Bracket && self.cfg.link_descriptive() {
            let visible = description.unwrap_or(path);
            self.push(obj.begin..visible.start, depth, FaceKind::Link, RunFlags::INVISIBLE_ORG_LINK);
            self.push(visible.clone(), depth, FaceKind::Link, RunFlags::NONE);
            self.push(visible.end..obj.end, depth, FaceKind::Link, RunFlags::INVISIBLE_ORG_LINK);
        } else {
            self.push(obj.begin..obj.end, depth, FaceKind::Link, RunFlags::NONE);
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

    fn finish(self) -> FontifyResult {
        let runs = if self.has_overlap {
            flatten_overlapping(&self.spans)
        } else {
            coalesce_ordered(&self.spans)
        };
        FontifyResult { runs, src_blocks: self.src_blocks }
    }
}

fn coalesce_ordered(spans: &[RawSpan]) -> Vec<OrgRun> {
    let mut out: Vec<OrgRun> = Vec::with_capacity(spans.len());
    for s in spans {
        if let Some(last) = out.last_mut()
            && last.end == s.start
            && last.face == s.face
            && last.flags == s.flags
        {
            last.end = s.end;
        } else {
            out.push(OrgRun { start: s.start, end: s.end, face: s.face, flags: s.flags });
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
            let (face, flags) = resolve_active(spans, &active);
            if let Some(last) = out.last_mut()
                && last.end == at
                && last.face == face
                && last.flags == flags
            {
                last.end = pos;
            } else {
                out.push(OrgRun { start: at, end: pos, face, flags });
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
fn resolve_active(spans: &[RawSpan], active: &[usize]) -> (FaceKind, RunFlags) {
    let mut best_idx = active[0];
    let mut best_depth = spans[best_idx].depth;
    let mut flags = spans[best_idx].flags;
    for &i in &active[1..] {
        let s = spans[i];
        flags = flags.union(s.flags);
        if s.depth >= best_depth {
            best_depth = s.depth;
            best_idx = i;
        }
    }
    (spans[best_idx].face, flags)
}
