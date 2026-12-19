//! Org fontification output types (`FaceKind`, `RunFlags`, `OrgRun`,
//! `LinkSpan`, `SrcBlockSpan`, `FontifyResult`) and run-flattening sweep line.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::objects::LinkKind;
use super::presentation::PresentationSpan;
use super::{OrgInterrupted, OrgPoll};

pub(super) const NO_LINK: u32 = u32::MAX;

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
    /// Display spans, reported only under [`super::FontifyOptions::PRESENTATION`].
    pub(crate) presentation: Vec<PresentationSpan>,
}

#[derive(Clone, Copy)]
pub(super) struct RawSpan {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) depth: u16,
    pub(super) face: FaceKind,
    pub(super) flags: RunFlags,
    pub(super) link_idx: u32,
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

pub(super) fn coalesce_ordered(spans: &[RawSpan], poll: &mut OrgPoll<'_>) -> Result<Vec<OrgRun>, OrgInterrupted> {
    let mut out: Vec<OrgRun> = Vec::with_capacity(spans.len());
    for s in spans {
        poll.tick()?;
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
    Ok(out)
}

pub(super) fn flatten_overlapping(spans: &[RawSpan], poll: &mut OrgPoll<'_>) -> Result<Vec<OrgRun>, OrgInterrupted> {
    let mut edges: Vec<(usize, bool, usize)> = Vec::with_capacity(spans.len() * 2);
    for (i, s) in spans.iter().enumerate() {
        poll.tick()?;
        edges.push((s.start, true, i));
        edges.push((s.end, false, i));
    }
    edges.sort_unstable_by_key(|&(pos, opens, i)| (pos, opens, i));
    let mut active: Vec<usize> = Vec::new();
    let mut out: Vec<OrgRun> = Vec::with_capacity(spans.len());
    let mut at = 0usize;
    for &(pos, opens, idx) in &edges {
        poll.tick()?;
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
    Ok(out)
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
