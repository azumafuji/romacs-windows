//! Single-pass iterative Org-mode fontifier emitting ascending, disjoint
//! [`OrgRun`]s and [`SrcBlockSpan`]s with O(1) Rust stack depth and `C-g`
//! responsiveness by reusing [`super::scanner`] and [`super::objects`].
#![forbid(unsafe_code)]

use std::ops::Range;

use super::elements::{
    AffiliatedKeyword, Element, ElementKind, GreaterBlockKind, HeadlineData, ListItem, PlanningData,
    is_blank_line, line_bounds, skip_indent,
};
use super::fontify_runs::{
    FaceKind, FontifyResult, LinkSpan, NO_LINK, RawSpan, RunFlags, SrcBlockSpan, coalesce_ordered,
    flatten_overlapping,
};
use super::objects::{EmphasisKind, LinkKind, Object, ObjectKind, parse_objects_polled};
use super::presentation::{PresentationSpan, block_span, properties_span};
use super::scanner::{RangeStart, parse_elements_in_range, starts_new_element};
use super::scanner_cache::ScanCache;
use super::{Config, OrgInterrupted, OrgPoll};

/// Fontify `bytes` (whose byte 0 is buffer offset `base`), clipping emitted
/// runs to `clip` (`clip.start..clip.end` in buffer byte coordinates).
#[cfg(test)]
pub(crate) fn fontify_runs(
    bytes: &[u8],
    base: usize,
    clip: Range<usize>,
    cfg: &Config,
) -> FontifyResult {
    let mut poll = OrgPoll::new(None);
    fontify_runs_in_polled(bytes, base, clip, RangeStart::Document, cfg, &mut poll)
        .expect("unstopped poll cannot interrupt")
}

/// Fontify `bytes` whose first line has parse state `start`, polling
/// `poll` for `C-g` across elements, objects, and run flattening.
pub(crate) fn fontify_runs_in_polled(
    bytes: &[u8],
    base: usize,
    clip: Range<usize>,
    start: RangeStart,
    cfg: &Config,
    poll: &mut OrgPoll<'_>,
) -> Result<FontifyResult, OrgInterrupted> {
    if clip.start >= clip.end || bytes.is_empty() {
        return Ok(FontifyResult::default());
    }
    let mut ctx = EmitCtx {
        bytes,
        base,
        clip,
        cfg,
        cache: ScanCache::default(),
        poll,
        work: Vec::with_capacity(64),
        spans: Vec::with_capacity(64),
        src_blocks: Vec::new(),
        links: Vec::new(),
        presentation: Vec::new(),
        leading: start == RangeStart::Document,
        outer_block_end: 0,
        has_overlap: false,
        last_end: 0,
    };
    ctx.work.push(FontifyWork::Range { range: base..(base + bytes.len()), depth: 0, start });
    ctx.run_worklist()?;
    ctx.finish()
}

enum FontifyWork {
    Range { range: Range<usize>, depth: u16, start: RangeStart },
    Elem { elem: Element, depth: u16 },
    ListItem { item: ListItem, depth: u16 },
    ItemBody { range: Range<usize>, depth: u16 },
    Span { range: Range<usize>, depth: u16, face: FaceKind, flags: RunFlags },
}

struct EmitCtx<'a, 'p, 's> {
    bytes: &'a [u8],
    base: usize,
    clip: Range<usize>,
    cfg: &'a Config,
    cache: ScanCache,
    poll: &'p mut OrgPoll<'s>,
    work: Vec<FontifyWork>,
    spans: Vec<RawSpan>,
    src_blocks: Vec<SrcBlockSpan>,
    links: Vec<LinkSpan>,
    presentation: Vec<PresentationSpan>,
    /// No headline seen yet in a parse from the zeroth section.
    leading: bool,
    /// End of the last block seen; GNU's block search skips what it encloses.
    outer_block_end: usize,
    has_overlap: bool,
    last_end: usize,
}

impl EmitCtx<'_, '_, '_> {
    fn run_worklist(&mut self) -> Result<(), OrgInterrupted> {
        while let Some(item) = self.work.pop() {
            self.poll.tick()?;
            match item {
                FontifyWork::Range { range, depth, start } => {
                    self.expand_range(range, depth, start)?;
                }
                FontifyWork::Elem { elem, depth } => self.emit_element(elem, depth)?,
                FontifyWork::ListItem { item, depth } => self.emit_list_item(item, depth),
                FontifyWork::ItemBody { range, depth } => self.emit_item_body(range, depth)?,
                FontifyWork::Span { range, depth, face, flags } => self.push(range, depth, face, flags),
            }
        }
        Ok(())
    }

    fn expand_range(&mut self, range: Range<usize>, depth: u16, start: RangeStart) -> Result<(), OrgInterrupted> {
        if range.start >= range.end
            || range.start < self.base
            || range.end > self.base + self.bytes.len()
            || range.end <= self.clip.start
            || range.start >= self.clip.end
        {
            return Ok(());
        }
        let rel = (range.start - self.base)..(range.end - self.base);
        let elems = parse_elements_in_range(
            self.bytes, self.base, rel, start, self.cfg, &mut self.cache, self.poll,
        )?;
        self.work.reserve(elems.len());
        for elem in elems.into_iter().rev() {
            self.work.push(FontifyWork::Elem { elem, depth });
        }
        Ok(())
    }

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

    fn emit_element(&mut self, elem: Element, depth: u16) -> Result<(), OrgInterrupted> {
        if matches!(elem.kind, ElementKind::Headline(_)) {
            self.leading = false;
        }
        if elem.end <= self.clip.start || elem.begin >= self.clip.end {
            return Ok(());
        }
        for aff in &elem.affiliated {
            self.emit_affiliated(aff, depth);
        }
        let post_aff = elem.post_affiliated;
        let end = elem.end;
        let contents = elem.contents_begin.zip(elem.contents_end);
        match elem.kind {
            ElementKind::Headline(hl) => self.emit_headline(&hl, depth)?,
            ElementKind::Planning(pl) => self.emit_planning(&pl, depth),
            ElementKind::PropertyDrawer { properties } => self.emit_property_drawer(post_aff, contents, &properties, depth)?,
            ElementKind::Drawer { .. } => self.emit_drawer(post_aff, contents, depth),
            ElementKind::SrcBlock { language, preserve_indent, value, .. } => {
                self.emit_src_block(post_aff, language, preserve_indent, value, depth);
            }
            ElementKind::ExampleBlock { value, .. } | ElementKind::ExportBlock { value, .. } => {
                self.emit_verbatim_block(post_aff, value, FaceKind::Block, depth);
            }
            ElementKind::CommentBlock { value } => self.emit_verbatim_block(post_aff, value, FaceKind::Comment, depth),
            ElementKind::GreaterBlock { kind, .. } => self.emit_greater_block(post_aff, contents, kind, depth),
            ElementKind::DynamicBlock { .. } => self.emit_dynamic_block(post_aff, contents, depth),
            ElementKind::Keyword { key, value } => self.emit_keyword(post_aff, end, key, value, depth),
            ElementKind::BabelCall { .. } => self.push(post_aff..self.line_end_abs(post_aff), depth, FaceKind::MetaLine, RunFlags::NONE),
            ElementKind::Comment { value } => self.push(value, depth, FaceKind::Comment, RunFlags::NONE),
            ElementKind::FixedWidth { value } => self.push(value, depth, FaceKind::Code, RunFlags::NONE),
            ElementKind::Table { rows, tblfm } => self.emit_table(&rows, &tblfm, depth)?,
            ElementKind::PlainList { items, .. } => self.enqueue_list_items(items, depth),
            ElementKind::FootnoteDefinition { label } => self.emit_footnote_def(post_aff, end, contents, label, depth),
            ElementKind::LatexEnvironment { value, .. } => self.emit_latex_env(value, depth)?,
            ElementKind::Clock { timestamp, .. } => self.emit_clock(post_aff, end, timestamp, depth),
            ElementKind::DiarySexp { value } => self.push(value, depth, FaceKind::Date, RunFlags::NONE),
            ElementKind::Paragraph => if let Some((cb, ce)) = contents { self.emit_inline_objects(cb..ce, depth.saturating_add(1))?; },
            ElementKind::HorizontalRule | ElementKind::Section | ElementKind::NodeProperty { .. } | ElementKind::TableRow { .. } => {}
        }
        Ok(())
    }

    fn enqueue_list_items(&mut self, items: Vec<ListItem>, depth: u16) {
        self.work.reserve(items.len());
        for item in items.into_iter().rev() {
            self.work.push(FontifyWork::ListItem { item, depth });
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

    fn emit_headline(&mut self, hl: &HeadlineData, depth: u16) -> Result<(), OrgInterrupted> {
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
            self.push(r.clone(), depth.saturating_add(2), face, RunFlags::NONE);
            if is_done && self.cfg.fontify_done_headline() && r.end < body_end {
                self.push(r.end..body_end, depth.saturating_add(1), FaceKind::HeadlineDone, RunFlags::NONE);
            } else if !is_done && self.cfg.fontify_todo_headline() && r.end < body_end {
                self.push(r.end..body_end, depth.saturating_add(1), FaceKind::HeadlineTodo, RunFlags::NONE);
            }
        }
        if let Some((ref r, _)) = hl.priority {
            self.push(r.clone(), depth.saturating_add(2), FaceKind::Priority, RunFlags::NONE);
        }
        if let Some(ref r) = hl.commented {
            self.push(r.clone(), depth.saturating_add(2), FaceKind::SpecialKeyword, RunFlags::NONE);
        }
        if hl.title.start < hl.title.end {
            self.emit_inline_objects(hl.title.clone(), depth.saturating_add(3))?;
        }
        if let Some(ref r) = hl.tags {
            self.push(r.clone(), depth.saturating_add(2), FaceKind::Tag, RunFlags::MOUSE_CLICKABLE);
        }
        Ok(())
    }

    fn emit_planning(&mut self, pl: &PlanningData, depth: u16) {
        for (kw, ts) in [&pl.scheduled, &pl.deadline, &pl.closed].into_iter().flatten() {
            self.push(kw.clone(), depth, FaceKind::SpecialKeyword, RunFlags::NONE);
            self.push(ts.clone(), depth, FaceKind::Date, RunFlags::MOUSE_CLICKABLE);
        }
    }

    fn emit_property_drawer(
        &mut self,
        post_aff: usize,
        contents: Option<(usize, usize)>,
        properties: &[Element],
        depth: u16,
    ) -> Result<(), OrgInterrupted> {
        let open_end = self.line_end_abs(post_aff);
        self.push(post_aff..open_end, depth, FaceKind::Drawer, RunFlags::NONE);
        if self.leading
            && self.meets_clip(post_aff..self.line_end_with_nl_abs(post_aff))
            && let Some(span) = properties_span(self.bytes, self.base, post_aff)
        {
            self.presentation.push(span);
        }
        for prop in properties {
            self.poll.tick()?;
            if let ElementKind::NodeProperty { key, value } = &prop.kind {
                let key_full = key.start.saturating_sub(1)..(key.end + 1).min(prop.end);
                self.push(key_full, depth.saturating_add(1), FaceKind::SpecialKeyword, RunFlags::NONE);
                self.push(value.clone(), depth.saturating_add(1), FaceKind::PropertyValue, RunFlags::NONE);
            }
        }
        if let Some((_, ce)) = contents {
            let close_end = self.line_end_abs(ce);
            self.push(ce..close_end, depth, FaceKind::Drawer, RunFlags::NONE);
        }
        Ok(())
    }

    fn emit_drawer(&mut self, post_aff: usize, contents: Option<(usize, usize)>, depth: u16) {
        let open_end = self.line_end_abs(post_aff);
        self.push(post_aff..open_end, depth, FaceKind::Drawer, RunFlags::NONE);
        if let Some((cb, ce)) = contents {
            let close_end = self.line_end_abs(ce);
            self.work.push(FontifyWork::Span { range: ce..close_end, depth, face: FaceKind::Drawer, flags: RunFlags::NONE });
            self.work.push(FontifyWork::Range { range: cb..ce, depth: depth.saturating_add(1), start: RangeStart::Body });
        }
    }

    fn emit_src_block(
        &mut self,
        post_aff: usize,
        language: Option<Range<usize>>,
        preserve_indent: bool,
        value: Range<usize>,
        depth: u16,
    ) {
        let open_end = self.block_delim_end_abs(post_aff);
        self.push(post_aff..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        self.push(value.clone(), depth, FaceKind::Block, RunFlags::FONT_LOCK_MULTILINE);
        let close_end = self.block_delim_end_abs(value.end);
        self.push(value.end..close_end, depth, FaceKind::BlockEndLine, RunFlags::FONT_LOCK_MULTILINE);
        self.note_block(post_aff, value.end, close_end);
        if value.end > self.clip.start && value.start < self.clip.end {
            self.src_blocks.push(SrcBlockSpan {
                lang: language.unwrap_or(post_aff..post_aff),
                body: value,
                preserve_indent,
            });
        }
    }

    fn emit_verbatim_block(&mut self, post_aff: usize, value: Range<usize>, body_face: FaceKind, depth: u16) {
        let open_end = self.block_delim_end_abs(post_aff);
        self.push(post_aff..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        self.push(value.clone(), depth, body_face, RunFlags::FONT_LOCK_MULTILINE);
        let close_end = self.block_delim_end_abs(value.end);
        self.push(value.end..close_end, depth, FaceKind::BlockEndLine, RunFlags::FONT_LOCK_MULTILINE);
        self.note_block(post_aff, value.end, close_end);
    }

    fn emit_greater_block(
        &mut self,
        post_aff: usize,
        contents: Option<(usize, usize)>,
        kind: GreaterBlockKind,
        depth: u16,
    ) {
        let open_end = self.block_delim_end_abs(post_aff);
        self.push(post_aff..open_end, depth, FaceKind::BlockBeginLine, RunFlags::FONT_LOCK_MULTILINE);
        if let Some((cb, ce)) = contents {
            if self.cfg.fontify_quote_and_verse_blocks() {
                match kind {
                    GreaterBlockKind::Quote => self.push(cb..ce, depth, FaceKind::Quote, RunFlags::FONT_LOCK_MULTILINE),
                    GreaterBlockKind::Verse => self.push(cb..ce, depth, FaceKind::Verse, RunFlags::FONT_LOCK_MULTILINE),
                    GreaterBlockKind::Center | GreaterBlockKind::Special => {}
                }
            }
            let close_end = self.block_delim_end_abs(ce);
            self.note_block(post_aff, ce, close_end);
            self.work.push(FontifyWork::Span {
                range: ce..close_end, depth, face: FaceKind::BlockEndLine, flags: RunFlags::FONT_LOCK_MULTILINE,
            });
            self.work.push(FontifyWork::Range { range: cb..ce, depth: depth.saturating_add(1), start: RangeStart::Body });
        }
    }

    fn emit_dynamic_block(&mut self, post_aff: usize, contents: Option<(usize, usize)>, depth: u16) {
        let open_end = self.line_end_abs(post_aff);
        self.push(post_aff..open_end, depth, FaceKind::MetaLine, RunFlags::NONE);
        if let Some((cb, ce)) = contents {
            let close_end = self.line_end_abs(ce);
            self.work.push(FontifyWork::Span { range: ce..close_end, depth, face: FaceKind::MetaLine, flags: RunFlags::NONE });
            self.work.push(FontifyWork::Range { range: cb..ce, depth: depth.saturating_add(1), start: RangeStart::Body });
        }
    }

    fn emit_latex_env(&mut self, value: Range<usize>, depth: u16) -> Result<(), OrgInterrupted> {
        // Native fontify only runs when `org-highlight-latex-and-related' is nil;
        // GNU leaves `\begin{...}` / `\end{...}` unstyled and fontifies inner text normally.
        if value.start < self.base || value.end > self.base + self.bytes.len() || value.start >= value.end {
            return Ok(());
        }
        let rel_start = value.start - self.base;
        let rel_end = value.end - self.base;
        let (_, first_next) = line_bounds(&self.bytes[..rel_end], rel_start);
        if first_next >= rel_end {
            return self.emit_inline_objects(value, depth);
        }
        let trim_end = if self.bytes[rel_end - 1] == b'\n' { rel_end - 1 } else { rel_end };
        let close_line_start = memchr::memrchr(b'\n', &self.bytes[first_next..trim_end])
            .map_or(first_next, |rel| first_next + rel + 1);
        if first_next < close_line_start {
            self.work.push(FontifyWork::Range {
                range: (self.base + first_next)..(self.base + close_line_start),
                depth,
                start: RangeStart::Body,
            });
        }
        Ok(())
    }

    fn emit_keyword(&mut self, post_aff: usize, elem_end: usize, key: Range<usize>, value: Range<usize>, depth: u16) {
        let key_bytes = &self.bytes[(key.start - self.base)..(key.end - self.base)];
        let kw_prefix = post_aff..(key.end + 1).min(elem_end);
        let val_end = if value.end >= self.base && self.bytes.get(value.end - self.base) == Some(&b'\n') {
            value.end + 1
        } else {
            value.end
        };
        if key_bytes.eq_ignore_ascii_case(b"title") {
            self.push(kw_prefix, depth, FaceKind::DocumentInfoKeyword, RunFlags::NONE);
            self.push(value.start..val_end, depth, FaceKind::DocumentTitle, RunFlags::NONE);
            self.note_info(key, value.start, post_aff..val_end);
        } else if key_bytes.eq_ignore_ascii_case(b"author")
            || key_bytes.eq_ignore_ascii_case(b"date")
            || key_bytes.eq_ignore_ascii_case(b"email")
            || key_bytes.eq_ignore_ascii_case(b"subtitle")
        {
            self.push(kw_prefix, depth, FaceKind::DocumentInfoKeyword, RunFlags::NONE);
            self.push(value.start..val_end, depth, FaceKind::DocumentInfo, RunFlags::NONE);
            self.note_info(key, value.start, post_aff..val_end);
        } else {
            let line_end = self.line_end_abs(post_aff);
            self.push(post_aff..line_end, depth, FaceKind::MetaLine, RunFlags::NONE);
        }
    }

    fn emit_table(&mut self, rows: &[Element], tblfm: &[Range<usize>], depth: u16) -> Result<(), OrgInterrupted> {
        for row in rows {
            self.poll.tick()?;
            let line_end = self.line_end_abs(row.begin);
            let row_end = self.line_end_with_nl_abs(row.begin);
            self.push(row.begin..row_end, depth, FaceKind::Table, RunFlags::NONE);
            if matches!(row.kind, ElementKind::TableRow { is_rule: false }) {
                self.emit_table_row_cells(row.begin, line_end, depth.saturating_add(1))?;
            }
        }
        for fm in tblfm {
            self.push(fm.clone(), depth, FaceKind::MetaLine, RunFlags::NONE);
        }
        Ok(())
    }

    fn emit_table_row_cells(&mut self, row_start: usize, row_end: usize, depth: u16) -> Result<(), OrgInterrupted> {
        if row_start < self.base || row_end > self.base + self.bytes.len() {
            return Ok(());
        }
        let mut cur = row_start;
        while cur < row_end {
            self.poll.tick()?;
            let rel_slice = &self.bytes[(cur - self.base)..(row_end - self.base)];
            let next_pipe = memchr::memchr(b'|', rel_slice).map_or(row_end, |r| cur + r);
            if next_pipe > cur {
                self.emit_inline_objects(cur..next_pipe, depth)?;
            }
            cur = next_pipe.saturating_add(1);
        }
        Ok(())
    }

    fn emit_list_item(&mut self, item: ListItem, depth: u16) {
        if let Some((cb_range, _)) = item.checkbox {
            self.push(cb_range, depth.saturating_add(1), FaceKind::Checkbox, RunFlags::NONE);
        }
        if let Some(tag) = item.tag {
            let mut tag_end = tag.end;
            if tag_end >= self.base && tag_end <= self.base + self.bytes.len() {
                let after = &self.bytes[(tag_end - self.base)..];
                let sp = skip_indent(after);
                if after.get(sp..sp + 2) == Some(b"::") {
                    tag_end += sp + 2;
                }
            }
            self.push(tag.start..tag_end, depth.saturating_add(1), FaceKind::ListDt, RunFlags::NONE);
        }
        if let Some((cb, ce)) = item.contents_begin.zip(item.contents_end) {
            self.work.push(FontifyWork::ItemBody { range: cb..ce, depth: depth.saturating_add(2) });
        }
    }

    fn emit_footnote_def(
        &mut self,
        post_aff: usize,
        elem_end: usize,
        contents: Option<(usize, usize)>,
        label: Range<usize>,
        depth: u16,
    ) {
        let marker = post_aff..(label.end + 1).min(elem_end);
        let flags = RunFlags::MOUSE_CLICKABLE.union(RunFlags::FONT_LOCK_MULTILINE).union(RunFlags::FOOTNOTE_DEF);
        self.push(marker, depth.saturating_add(1), FaceKind::Footnote, flags);
        if let Some((cb, ce)) = contents {
            self.work.push(FontifyWork::ItemBody { range: cb..ce, depth: depth.saturating_add(2) });
        }
    }

    fn emit_item_body(&mut self, range: Range<usize>, depth: u16) -> Result<(), OrgInterrupted> {
        if range.start >= range.end
            || range.start < self.base
            || range.end > self.base + self.bytes.len()
            || range.end <= self.clip.start
            || range.start >= self.clip.end
        {
            return Ok(());
        }
        let rel_start = range.start - self.base;
        let rel_end = range.end - self.base;
        if rel_start == 0 || self.bytes[rel_start - 1] == b'\n' {
            self.work.push(FontifyWork::Range { range, depth, start: RangeStart::Body });
            return Ok(());
        }
        let (_, first_next) = line_bounds(&self.bytes[..rel_end], rel_start);
        if first_next >= rel_end {
            return self.emit_inline_objects(range, depth);
        }
        let mut cur = first_next;
        while cur < rel_end {
            self.poll.tick()?;
            let (lend, lnext) = line_bounds(&self.bytes[..rel_end], cur);
            let line = &self.bytes[cur..lend];
            if is_blank_line(line) || starts_new_element(line) { break; }
            cur = lnext;
        }
        let first_para_end = self.base + cur;
        self.emit_inline_objects(range.start..first_para_end, depth)?;
        if first_para_end < range.end {
            self.work.push(FontifyWork::Range { range: first_para_end..range.end, depth, start: RangeStart::Body });
        }
        Ok(())
    }

    fn emit_clock(&mut self, post_aff: usize, elem_end: usize, timestamp: Option<Range<usize>>, depth: u16) {
        let kw_start = post_aff + skip_indent(&self.bytes[post_aff - self.base..]);
        self.push(kw_start..(kw_start + 6).min(elem_end), depth, FaceKind::SpecialKeyword, RunFlags::NONE);
        if let Some(ts) = timestamp { self.push(ts, depth, FaceKind::Date, RunFlags::MOUSE_CLICKABLE); }
    }

    fn emit_inline_objects(&mut self, range: Range<usize>, depth: u16) -> Result<(), OrgInterrupted> {
        if range.start >= range.end
            || range.end <= self.clip.start
            || range.start >= self.clip.end
            || range.start < self.base
            || range.end > self.base + self.bytes.len()
        {
            return Ok(());
        }
        let mut stack: Vec<(Range<usize>, u16)> = vec![(range, depth)];
        while let Some((r, d)) = stack.pop() {
            self.poll.tick()?;
            let sub = &self.bytes[(r.start - self.base)..(r.end - self.base)];
            let objs = parse_objects_polled(sub, r.start, self.cfg, self.poll)?;
            for obj in objs {
                self.poll.tick()?;
                if let Some(inner) = self.emit_object(&obj, d)
                    && d < 32
                {
                    stack.push((inner, d.saturating_add(1)));
                }
            }
        }
        Ok(())
    }

    fn emit_object(&mut self, obj: &Object, depth: u16) -> Option<Range<usize>> {
        if obj.end <= self.clip.start || obj.begin >= self.clip.end {
            return None;
        }
        match &obj.kind {
            ObjectKind::Emphasis { kind, contents } => return self.emit_emphasis(obj, *kind, contents.clone(), depth),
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
            ObjectKind::InlineSrcBlock { .. } | ObjectKind::InlineBabelCall { .. } => {
                self.push(obj.begin..obj.end, depth, FaceKind::Code, RunFlags::NONE);
            }
            ObjectKind::ExportSnippet { .. } => self.push(obj.begin..obj.end, depth, FaceKind::MetaLine, RunFlags::NONE),
            ObjectKind::LatexFragment
            | ObjectKind::Entity { .. }
            | ObjectKind::Subscript { .. }
            | ObjectKind::Superscript { .. }
            | ObjectKind::LineBreak => {}
        }
        None
    }

    fn emit_emphasis(&mut self, obj: &Object, kind: EmphasisKind, contents: Range<usize>, depth: u16) -> Option<Range<usize>> {
        let face = match kind {
            EmphasisKind::Bold => FaceKind::Bold, EmphasisKind::Italic => FaceKind::Italic,
            EmphasisKind::Underline => FaceKind::Underline, EmphasisKind::Code => FaceKind::Code,
            EmphasisKind::Verbatim => FaceKind::Verbatim, EmphasisKind::StrikeThrough => FaceKind::StrikeThrough,
        };
        let mut base_flags = RunFlags::ORG_EMPHASIS;
        if obj.begin >= self.base
            && obj.end <= self.base + self.bytes.len()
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
        (!matches!(kind, EmphasisKind::Code | EmphasisKind::Verbatim) && contents.start < contents.end).then_some(contents)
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

    /// Report the block from `begin` to `end` whose `#+end_` line starts at
    /// `close`, unless it lies inside another block.
    fn note_block(&mut self, begin: usize, close: usize, end: usize) {
        if begin < self.outer_block_end {
            return;
        }
        self.outer_block_end = end;
        if self.meets_clip(begin..end)
            && let Some(span) = block_span(self.bytes, self.base, begin, close, end)
        {
            self.presentation.push(span);
        }
    }

    /// Report the info keyword whose line spans `line`.
    fn note_info(&mut self, key: Range<usize>, value: usize, line: Range<usize>) {
        if line.start >= self.outer_block_end && self.meets_clip(line) {
            self.presentation.push(PresentationSpan::Info { hash: key.start.saturating_sub(2), key, value });
        }
    }

    /// True when presentation spans are asked for and `range` meets the clip;
    /// elements also own their trailing blank lines, which must not count.
    fn meets_clip(&self, range: Range<usize>) -> bool {
        self.cfg.presentation() && range.end > self.clip.start && range.start < self.clip.end
    }

    fn finish(self) -> Result<FontifyResult, OrgInterrupted> {
        let runs = if self.has_overlap {
            flatten_overlapping(&self.spans, self.poll)?
        } else {
            coalesce_ordered(&self.spans, self.poll)?
        };
        Ok(FontifyResult { runs, src_blocks: self.src_blocks, links: self.links, presentation: self.presentation })
    }
}
