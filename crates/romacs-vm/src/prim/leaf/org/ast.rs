//! Exact GNU Org AST node builders (`:standard-properties` 18-slot `parray`,
//! `headline`, `org-data`, elements) and `romacs-org--element-at`.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::window::{
    bounded_section_window, has_comma_escape, read_section_window_and_first_nb, strip_line_prefix,
};
use super::{OrgPrimConfig, R, read_byte_slice};
use crate::buffer::bulk_runs::ByteCharMapper;
use crate::org::HeadingInfo;
use crate::org::elements::{
    Element, ElementKind, GreaterBlockKind, HeadlineData, is_blank_line, is_planning_line,
    line_bounds, parse_drawer_open, parse_headline,
};
use crate::org::scanner::element_chain_at_in;
use crate::prim::{Fault, Leaf};
use crate::{Known, Value, data};

pub(super) const STD_LEN: usize = 18;
pub(super) const SLOT_BEGIN: usize = 0;
pub(super) const SLOT_POST_AFFILIATED: usize = 1;
pub(super) const SLOT_CONTENTS_BEGIN: usize = 2;
pub(super) const SLOT_CONTENTS_END: usize = 3;
pub(super) const SLOT_END: usize = 4;
pub(super) const SLOT_POST_BLANK: usize = 5;
pub(super) const SLOT_SECONDARY: usize = 6;
pub(super) const SLOT_ROBUST_BEGIN: usize = 11;
pub(super) const SLOT_ROBUST_END: usize = 12;
pub(super) const SLOT_TRUE_LEVEL: usize = 13;
pub(super) const SLOT_BUFFER: usize = 14;
pub(super) const SLOT_DEFERRED: usize = 15;
pub(super) const SLOT_PARENT: usize = 17;

/// Borrowed byte slice anchored at buffer byte offset `base`.
#[derive(Clone, Copy)]
pub(super) struct SliceView<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) base: usize,
}

impl<'a> SliceView<'a> {
    #[inline]
    pub(super) const fn new(bytes: &'a [u8], base: usize) -> Self {
        Self { bytes, base }
    }

    #[inline]
    pub(super) fn sub(self, range: &Range<usize>) -> &'a [u8] {
        sub_slice(self.bytes, self.base, range)
    }
}

/// Interned Org AST symbol table resolved once per primitive call.
#[derive(Clone, Copy)]
pub(super) struct OrgSyms {
    pub(super) standard_properties: Value,
    pub(super) ast_nil: Value,
    pub(super) org_data: Value,
    pub(super) headline: Value,
    pub(super) section: Value,
    pub(super) paragraph: Value,
    pub(super) property_drawer: Value,
    pub(super) node_property: Value,
    pub(super) drawer: Value,
    pub(super) src_block: Value,
    pub(super) example_block: Value,
    pub(super) export_block: Value,
    pub(super) comment_block: Value,
    pub(super) quote_block: Value,
    pub(super) center_block: Value,
    pub(super) verse_block: Value,
    pub(super) special_block: Value,
    pub(super) dynamic_block: Value,
    pub(super) keyword: Value,
    pub(super) comment: Value,
    pub(super) fixed_width: Value,
    pub(super) horizontal_rule: Value,
    pub(super) table: Value,
    pub(super) table_row: Value,
    pub(super) table_cell: Value,
    pub(super) bold: Value,
    pub(super) italic: Value,
    pub(super) underline: Value,
    pub(super) code: Value,
    pub(super) verbatim: Value,
    pub(super) strike_through: Value,
    pub(super) link: Value,
    pub(super) target: Value,
    pub(super) radio_target: Value,
    pub(super) statistics_cookie: Value,
    pub(super) line_break: Value,
    pub(super) k_raw_value: Value,
    pub(super) k_title: Value,
    pub(super) k_level: Value,
    pub(super) k_priority: Value,
    pub(super) k_tags: Value,
    pub(super) k_todo_keyword: Value,
    pub(super) k_todo_type: Value,
    pub(super) k_pre_blank: Value,
    pub(super) k_footnote_section_p: Value,
    pub(super) k_archivedp: Value,
    pub(super) k_commentedp: Value,
    pub(super) k_path: Value,
    pub(super) k_key: Value,
    pub(super) k_value: Value,
    pub(super) k_language: Value,
    pub(super) k_parameters: Value,
    pub(super) k_switches: Value,
    pub(super) k_preserve_indent: Value,
    pub(super) k_drawer_name: Value,
    pub(super) k_block_name: Value,
    pub(super) k_arguments: Value,
    pub(super) k_type: Value,
    pub(super) k_raw_link: Value,
    pub(super) k_format: Value,
    pub(super) k_parent: Value,
    pub(super) sym_todo: Value,
    pub(super) sym_done: Value,
    pub(super) sym_org: Value,
    pub(super) sym_standard: Value,
    pub(super) sym_rule: Value,
    pub(super) sym_bracket: Value,
    pub(super) sym_angle: Value,
    pub(super) sym_plain: Value,
    pub(super) fallback: Value,
}

impl OrgSyms {
    pub(super) fn resolve(cx: &mut Leaf<'_>) -> Self {
        Self {
            standard_properties: cx.known_symbol(Known::StandardProperties), ast_nil: cx.known_symbol(Known::OrgElementAstNil),
            org_data: cx.known_symbol(Known::OrgData), headline: cx.intern("headline"),
            section: cx.known_symbol(Known::OrgSection), paragraph: cx.intern("paragraph"),
            property_drawer: cx.intern("property-drawer"), node_property: cx.intern("node-property"),
            drawer: cx.intern("drawer"), src_block: cx.intern("src-block"),
            example_block: cx.intern("example-block"), export_block: cx.intern("export-block"),
            comment_block: cx.intern("comment-block"), quote_block: cx.intern("quote-block"),
            center_block: cx.intern("center-block"), verse_block: cx.intern("verse-block"),
            special_block: cx.intern("special-block"), dynamic_block: cx.intern("dynamic-block"),
            keyword: cx.intern("keyword"), comment: cx.intern("comment"),
            fixed_width: cx.intern("fixed-width"), horizontal_rule: cx.intern("horizontal-rule"),
            table: cx.intern("table"), table_row: cx.known_symbol(Known::OrgTableRow),
            table_cell: cx.intern("table-cell"), bold: cx.intern("bold"),
            italic: cx.intern("italic"), underline: cx.intern("underline"),
            code: cx.intern("code"), verbatim: cx.intern("verbatim"),
            strike_through: cx.intern("strike-through"), link: cx.intern("link"),
            target: cx.intern("target"), radio_target: cx.intern("radio-target"),
            statistics_cookie: cx.intern("statistics-cookie"), line_break: cx.intern("line-break"),
            k_raw_value: cx.intern(":raw-value"), k_title: cx.intern(":title"),
            k_level: cx.intern(":level"), k_priority: cx.intern(":priority"),
            k_tags: cx.intern(":tags"), k_todo_keyword: cx.intern(":todo-keyword"),
            k_todo_type: cx.intern(":todo-type"), k_pre_blank: cx.intern(":pre-blank"),
            k_footnote_section_p: cx.intern(":footnote-section-p"), k_archivedp: cx.intern(":archivedp"),
            k_commentedp: cx.intern(":commentedp"), k_path: cx.intern(":path"),
            k_key: cx.intern(":key"), k_value: cx.intern(":value"),
            k_language: cx.intern(":language"), k_parameters: cx.intern(":parameters"),
            k_switches: cx.intern(":switches"), k_preserve_indent: cx.intern(":preserve-indent"),
            k_drawer_name: cx.intern(":drawer-name"), k_block_name: cx.intern(":block-name"),
            k_arguments: cx.intern(":arguments"), k_type: cx.intern(":type"),
            k_raw_link: cx.intern(":raw-link"), k_format: cx.intern(":format"),
            k_parent: cx.intern(":parent"), sym_todo: cx.intern("todo"),
            sym_done: cx.intern("done"), sym_org: cx.intern("org"),
            sym_standard: cx.intern("standard"), sym_rule: cx.intern("rule"),
            sym_bracket: cx.intern("bracket"), sym_angle: cx.intern("angle"),
            sym_plain: cx.intern("plain"), fallback: cx.intern("fallback"),
        }
    }
}

/// Inputs required to materialize a GNU Org `headline` AST node.
pub(super) struct HeadlineSpec<'a> {
    pub(super) hl: &'a HeadlineData,
    pub(super) line: &'a [u8],
    pub(super) peek: &'a [u8],
    pub(super) after_line: usize,
    pub(super) subtree_end: usize,
    pub(super) next_heading_beg: usize,
    pub(super) parent: Value,
    pub(super) parse_title_objects: bool,
}

struct AncestorHeading {
    info: HeadingInfo,
    sub_end: usize,
    next_h: usize,
}

impl Leaf<'_> {
    /// Allocate a standard Org AST node `(TYPE (:standard-properties PARRAY . EXTRA) . CHILDREN)`.
    pub(super) fn org_make_node(
        &mut self,
        syms: &OrgSyms,
        kind: Value,
        parray_slots: [Value; STD_LEN],
        extra_plist: &[(Value, Value)],
        children: Value,
    ) -> Value {
        let parray = self.vector(&parray_slots);
        let mut plist = Value::NIL;
        for &(k, v) in extra_plist.iter().rev() {
            plist = self.cons(v, plist);
            plist = self.cons(k, plist);
        }
        plist = self.cons(parray, plist);
        plist = self.cons(syms.standard_properties, plist);
        let tail = self.cons(plist, children);
        self.cons(kind, tail)
    }

    #[inline]
    pub(super) fn org_empty_parray(syms: &OrgSyms) -> [Value; STD_LEN] {
        [syms.ast_nil; STD_LEN]
    }

    /// Materialize the buffer's `org-data` root node over `range`.
    pub(super) fn org_build_org_data_node(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        range: Range<usize>,
        children: Value,
    ) -> R<Value> {
        let peek_end = range.start.saturating_add(4096).min(range.end);
        let peek = read_byte_slice(text, range.start..peek_end, None)?;
        let (cb_byte, pre_blank) = first_non_blank_in(&peek, range.start, range.end);
        let beg_c = Value::integer(mapper.char_of_byte(range.start)).map_err(Fault::Error)?;
        let end_c = Value::integer(mapper.char_of_byte(range.end)).map_err(Fault::Error)?;
        let cb_c = Value::integer(mapper.char_of_byte(cb_byte.unwrap_or(range.end))).map_err(Fault::Error)?;
        let mut p = Self::org_empty_parray(syms);
        p[SLOT_BEGIN] = beg_c;
        p[SLOT_POST_AFFILIATED] = beg_c;
        p[SLOT_CONTENTS_BEGIN] = cb_c;
        p[SLOT_CONTENTS_END] = end_c;
        p[SLOT_END] = end_c;
        p[SLOT_POST_BLANK] = Value::integer(0).map_err(Fault::Error)?;
        p[SLOT_BUFFER] = buffer;
        p[SLOT_PARENT] = Value::NIL;
        let pre_v = Value::integer(i64::try_from(pre_blank).unwrap_or(0)).map_err(Fault::Error)?;
        let file_sym = self.intern("buffer-file-name");
        let path_val = self.variable_value(file_sym)?.unwrap_or(Value::NIL);
        Ok(self.org_make_node(syms, syms.org_data, p, &[(syms.k_pre_blank, pre_v), (syms.k_path, path_val)], children))
    }

    /// Materialize a GNU Org `headline` node matching `org-element-headline-parser`.
    pub(super) fn org_build_headline_node(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        spec: &HeadlineSpec<'_>,
    ) -> R<Value> {
        let (parray, pre_blank) = self.org_headline_parray(buffer, text, mapper, syms, cfg, spec)?;
        let extra = self.org_headline_extra(syms, cfg, spec, pre_blank)?;
        let node = self.org_make_node(syms, syms.headline, parray, &extra, Value::NIL);
        let title_bytes = sub_slice(spec.line, spec.hl.stars.start, &spec.hl.title);
        if spec.parse_title_objects && !title_bytes.is_empty() {
            let view = SliceView::new(title_bytes, spec.hl.title.start);
            let Some(title_objs) = self.org_parse_objects_list(view, mapper, syms, cfg, node)? else {
                return Ok(syms.fallback);
            };
            self.org_set_plist_prop(node, syms.k_title, title_objs)?;
        }
        Ok(node)
    }

    fn org_headline_parray(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        spec: &HeadlineSpec<'_>,
    ) -> R<([Value; STD_LEN], usize)> {
        let (cb_byte, blanks) = headline_first_content(text, spec)?;
        let (pre_blank, post_blank) = if cb_byte.is_some() { (blanks, 0) } else { (0, blanks) };
        let beg_char = mapper.char_of_byte(spec.hl.stars.start);
        let end_char = mapper.char_of_byte(spec.subtree_end);
        let (contents_beg, contents_end, robust_beg, robust_end) = match cb_byte {
            Some(cb) => {
                let cbc = mapper.char_of_byte(cb);
                let (rb, re) = if cbc + 2 < end_char {
                    (Value::integer(cbc + 2).map_err(Fault::Error)?, Value::integer(end_char).map_err(Fault::Error)?)
                } else {
                    (Value::NIL, Value::NIL)
                };
                (Value::integer(cbc).map_err(Fault::Error)?, Value::integer(end_char).map_err(Fault::Error)?, rb, re)
            }
            None => (Value::NIL, Value::NIL, Value::NIL, Value::NIL),
        };
        let needs_deferred = pre_blank == 0 && cb_byte.is_some() && peek_has_meta(spec.peek);
        let beg_v = Value::integer(beg_char).map_err(Fault::Error)?;
        let mut p = Self::org_empty_parray(syms);
        p[SLOT_BEGIN] = beg_v;
        p[SLOT_POST_AFFILIATED] = beg_v;
        p[SLOT_CONTENTS_BEGIN] = contents_beg;
        p[SLOT_CONTENTS_END] = contents_end;
        p[SLOT_END] = Value::integer(end_char).map_err(Fault::Error)?;
        p[SLOT_POST_BLANK] = Value::integer(i64::try_from(post_blank).unwrap_or(0)).map_err(Fault::Error)?;
        p[SLOT_SECONDARY] = self.cons(syms.k_title, Value::NIL);
        p[SLOT_ROBUST_BEGIN] = robust_beg;
        p[SLOT_ROBUST_END] = robust_end;
        p[SLOT_TRUE_LEVEL] = Value::integer(i64::from(spec.hl.level)).map_err(Fault::Error)?;
        p[SLOT_BUFFER] = buffer;
        p[SLOT_DEFERRED] = if needs_deferred { cfg.headline_deferred } else { Value::NIL };
        p[SLOT_PARENT] = spec.parent;
        Ok((p, pre_blank))
    }

    fn org_headline_extra(
        &mut self,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        spec: &HeadlineSpec<'_>,
        pre_blank: usize,
    ) -> R<[(Value, Value); 11]> {
        let hl = spec.hl;
        let base = hl.stars.start;
        let title_bytes = sub_slice(spec.line, base, &hl.title);
        let raw_val = self.make_string(title_bytes.to_vec(), true);
        let (todo_kw, todo_type) = match hl.todo {
            Some((ref r, is_done)) => (
                self.make_string(sub_slice(spec.line, base, r).to_vec(), true),
                if is_done { syms.sym_done } else { syms.sym_todo },
            ),
            None => (Value::NIL, Value::NIL),
        };
        let prio_val = match hl.priority {
            Some((_, ch)) => Value::integer(i64::from(ch)).map_err(Fault::Error)?,
            None => Value::NIL,
        };
        let mut archived = false;
        let mut tags_list = Value::NIL;
        for r in hl.tag_ranges.iter().rev() {
            let tb = sub_slice(spec.line, base, r);
            if tb == cfg.archive_tag.as_bytes() {
                archived = true;
            }
            let ts = self.make_string(tb.to_vec(), true);
            tags_list = self.cons(ts, tags_list);
        }
        let fn_sec = cfg.footnote_section.as_deref().is_some_and(|s| s.as_bytes() == title_bytes);
        let lvl_v = Value::integer(i64::from(hl.level)).map_err(Fault::Error)?;
        let pre_v = Value::integer(i64::try_from(pre_blank).unwrap_or(0)).map_err(Fault::Error)?;
        Ok([
            (syms.k_raw_value, raw_val),
            (syms.k_title, raw_val),
            (syms.k_level, lvl_v),
            (syms.k_priority, prio_val),
            (syms.k_tags, tags_list),
            (syms.k_todo_keyword, todo_kw),
            (syms.k_todo_type, todo_type),
            (syms.k_pre_blank, pre_v),
            (syms.k_footnote_section_p, if fn_sec { Value::TRUE } else { Value::NIL }),
            (syms.k_archivedp, if archived { Value::TRUE } else { Value::NIL }),
            (syms.k_commentedp, if hl.commented.is_some() { Value::TRUE } else { Value::NIL }),
        ])
    }

    /// Materialize an element AST node, returning `Ok(None)` when the construct
    /// needs the full Elisp parser (`fallback`).
    pub(super) fn org_build_element_node(
        &mut self,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        elem: &Element,
        parent: Value,
        children: Value,
    ) -> R<Option<Value>> {
        if !elem.affiliated.is_empty() {
            return Ok(None);
        }
        let p = elem_parray(mapper, syms, elem, parent)?;
        let node = match &elem.kind {
            ElementKind::Section => self.org_make_node(syms, syms.section, p, &[], children),
            ElementKind::Paragraph => self.org_make_node(syms, syms.paragraph, p, &[], children),
            ElementKind::HorizontalRule => self.org_make_node(syms, syms.horizontal_rule, p, &[], Value::NIL),
            ElementKind::PropertyDrawer { .. } => self.org_make_node(syms, syms.property_drawer, p, &[], children),
            ElementKind::NodeProperty { key, value } => {
                let k = self.make_string(view.sub(key).to_vec(), true);
                let v = self.make_string(view.sub(value).to_vec(), true);
                self.org_make_node(syms, syms.node_property, p, &[(syms.k_key, k), (syms.k_value, v)], Value::NIL)
            }
            ElementKind::Drawer { name } => {
                self.org_build_drawer(view, mapper, syms, elem, name, p, children)?
            }
            ElementKind::Keyword { key, value } => {
                let k_up: Vec<u8> = view.sub(key).iter().map(u8::to_ascii_uppercase).collect();
                let k = self.make_string(k_up, true);
                let v = self.make_string(view.sub(value).to_vec(), true);
                self.org_make_node(syms, syms.keyword, p, &[(syms.k_key, k), (syms.k_value, v)], Value::NIL)
            }
            ElementKind::Comment { value } => {
                let v = self.make_string(strip_line_prefix(view.sub(value), b'#'), true);
                self.org_make_node(syms, syms.comment, p, &[(syms.k_value, v)], Value::NIL)
            }
            ElementKind::FixedWidth { value } => {
                let v = self.make_string(strip_line_prefix(view.sub(value), b':'), true);
                self.org_make_node(syms, syms.fixed_width, p, &[(syms.k_value, v)], Value::NIL)
            }
            ElementKind::Table { tblfm, .. } if tblfm.is_empty() => {
                self.org_make_node(syms, syms.table, p, &[(syms.k_type, syms.sym_org)], children)
            }
            ElementKind::TableRow { is_rule } => {
                self.org_build_table_row(view, mapper, syms, elem, *is_rule, p, children)?
            }
            _ => return Ok(self.org_build_block_element(view, syms, &elem.kind, p, children)),
        };
        Ok(Some(node))
    }

    #[expect(clippy::too_many_arguments, reason = "Internal table-row builder threads view, mapper, symbols, and parray")]
    fn org_build_table_row(
        &mut self,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        elem: &Element,
        is_rule: bool,
        mut p: [Value; STD_LEN],
        children: Value,
    ) -> R<Value> {
        if !is_rule {
            let line = view.sub(&(elem.begin..elem.end));
            let (lend, _) = line_bounds(line, 0);
            let trimmed = crate::org::elements::trim_end_ws(&line[..lend]);
            if let Some(pipe) = memchr::memchr(b'|', trimmed) {
                p[SLOT_CONTENTS_BEGIN] = Value::integer(mapper.char_of_byte(elem.begin + pipe + 1)).map_err(Fault::Error)?;
                p[SLOT_CONTENTS_END] = Value::integer(mapper.char_of_byte(elem.begin + trimmed.len())).map_err(Fault::Error)?;
            }
        }
        let t = if is_rule { syms.sym_rule } else { syms.sym_standard };
        Ok(self.org_make_node(syms, syms.table_row, p, &[(syms.k_type, t)], children))
    }

    #[expect(clippy::too_many_arguments, reason = "Internal drawer builder threads view, mapper, symbols, and parray")]
    fn org_build_drawer(
        &mut self,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        elem: &Element,
        name: &Range<usize>,
        mut p: [Value; STD_LEN],
        children: Value,
    ) -> R<Value> {
        let mut pre_blank = 0usize;
        if let Some((cb, ce)) = elem.contents_begin.zip(elem.contents_end) {
            let (first_nb, blanks) = first_non_blank_in(view.sub(&(cb..ce)), cb, ce);
            pre_blank = blanks;
            if let Some(actual_cb) = first_nb {
                p[SLOT_CONTENTS_BEGIN] = Value::integer(mapper.char_of_byte(actual_cb)).map_err(Fault::Error)?;
                p[SLOT_CONTENTS_END] = Value::integer(mapper.char_of_byte(ce)).map_err(Fault::Error)?;
            } else {
                p[SLOT_CONTENTS_BEGIN] = Value::NIL;
                p[SLOT_CONTENTS_END] = Value::NIL;
            }
        }
        let n = self.make_string(view.sub(name).to_vec(), true);
        let pb = Value::integer(i64::try_from(pre_blank).unwrap_or(0)).map_err(Fault::Error)?;
        Ok(self.org_make_node(syms, syms.drawer, p, &[(syms.k_drawer_name, n), (syms.k_pre_blank, pb)], children))
    }

    fn org_build_block_element(
        &mut self,
        view: SliceView<'_>,
        syms: &OrgSyms,
        kind: &ElementKind,
        p: [Value; STD_LEN],
        children: Value,
    ) -> Option<Value> {
        match kind {
            ElementKind::SrcBlock { language, switches, parameters, preserve_indent, value } => {
                if switches.is_some() || has_comma_escape(view.sub(value)) {
                    return None;
                }
                let lang_v = opt_str(self, view, language.as_ref());
                let param_v = opt_str(self, view, parameters.as_ref());
                let val_v = self.make_string(view.sub(value).to_vec(), true);
                let pres_v = if *preserve_indent { Value::TRUE } else { Value::NIL };
                let extra = [
                    (syms.k_language, lang_v), (syms.k_switches, Value::NIL),
                    (syms.k_parameters, param_v), (syms.k_value, val_v), (syms.k_preserve_indent, pres_v),
                ];
                Some(self.org_make_node(syms, syms.src_block, p, &extra, Value::NIL))
            }
            ElementKind::ExampleBlock { switches, value } => {
                if switches.is_some() || has_comma_escape(view.sub(value)) {
                    return None;
                }
                let val_v = self.make_string(view.sub(value).to_vec(), true);
                Some(self.org_make_node(syms, syms.example_block, p, &[(syms.k_switches, Value::NIL), (syms.k_value, val_v)], Value::NIL))
            }
            ElementKind::ExportBlock { backend, value } => {
                let bk: Vec<u8> = view.sub(backend).iter().map(u8::to_ascii_uppercase).collect();
                let bk_v = self.make_string(bk, true);
                let val_v = self.make_string(view.sub(value).to_vec(), true);
                Some(self.org_make_node(syms, syms.export_block, p, &[(syms.k_type, bk_v), (syms.k_value, val_v)], Value::NIL))
            }
            ElementKind::CommentBlock { value } => {
                let val_v = self.make_string(view.sub(value).to_vec(), true);
                Some(self.org_make_node(syms, syms.comment_block, p, &[(syms.k_value, val_v)], Value::NIL))
            }
            ElementKind::GreaterBlock { kind, name, .. } => Some(match kind {
                GreaterBlockKind::Quote => self.org_make_node(syms, syms.quote_block, p, &[], children),
                GreaterBlockKind::Center => self.org_make_node(syms, syms.center_block, p, &[], children),
                GreaterBlockKind::Verse => self.org_make_node(syms, syms.verse_block, p, &[], children),
                GreaterBlockKind::Special => {
                    let t = self.make_string(view.sub(name).to_vec(), true);
                    self.org_make_node(syms, syms.special_block, p, &[(syms.k_type, t)], children)
                }
            }),
            ElementKind::DynamicBlock { name, arguments } => {
                let n = self.make_string(view.sub(name).to_vec(), true);
                let a = opt_str(self, view, arguments.as_ref());
                Some(self.org_make_node(syms, syms.dynamic_block, p, &[(syms.k_block_name, n), (syms.k_arguments, a)], children))
            }
            _ => None,
        }
    }

    /// `(romacs-org--element-at POS &optional CONFIG)`: O(log N) section lookup +
    /// local section scan + O(depth) parent chain up to `org-data`.
    pub(crate) fn org_element_at(&mut self, pos: Value, config: Value) -> R<Value> {
        let buffer = self.org_multibyte_buffer()?;
        let byte_pos = self.org_pos_to_byte(buffer, pos)?;
        let cfg = self.org_decode_config(config, false)?;
        let syms = OrgSyms::resolve(self);
        let (store_text, doc_len) = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => (b.store_text().clone(), b.len_bytes()),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        let (sec, ancestors, win) = self.org_section_and_ancestors(buffer, byte_pos)?;
        let mut mapper = ByteCharMapper::new(&store_text);
        let Some((parent, own_hl_node)) = self.org_build_ancestor_chain(buffer, &store_text, doc_len, &mut mapper, &syms, &cfg, &ancestors)? else {
            return Ok(syms.fallback);
        };
        if let Some(h) = sec.heading && byte_pos <= h.line_end.min(doc_len) {
            return Ok(own_hl_node);
        }
        let stop = self.vm.native_stop();
        let body_start = sec.heading.map_or(0, |h| (h.line_end + 1).min(doc_len));
        let (slice, first_nb) = match read_section_window_and_first_nb(&store_text, body_start, &win, Some(&stop)) {
            Ok(pair) => pair,
            Err(e) => {
                self.vm.native_poll()?;
                return Err(e);
            }
        };
        let Some(sec_begin) = first_nb else {
            return Ok(if sec.heading.is_some() { own_hl_node } else { Value::NIL });
        };
        if byte_pos < sec_begin {
            return Ok(if sec.heading.is_some() { own_hl_node } else { Value::NIL });
        }
        let view = SliceView::new(&slice, win.start);
        let after_hl = win.start == body_start && sec.heading.is_some();
        self.org_descend_section(view, sec_begin..sec.end, byte_pos, after_hl, &mut mapper, &syms, &cfg, parent)
    }

    fn org_section_and_ancestors(
        &mut self,
        buffer: Value,
        byte_pos: usize,
    ) -> R<(crate::org::index::SectionRange, Vec<AncestorHeading>, Range<usize>)> {
        let stop = self.vm.native_stop();
        let res = self.org_synced(buffer, |index, body| {
            let len = body.len_bytes();
            let sec = index.section_range_at(byte_pos, len);
            let mut chain = Vec::new();
            let mut cur = sec.heading;
            while let Some(info) = cur {
                let sub_end = index.subtree_end(info.idx, len);
                let next_h = index.section_range_at(info.beg, len).end;
                chain.push(AncestorHeading { info, sub_end, next_h });
                cur = index.parent_heading(info.idx);
            }
            chain.reverse();
            let win = if sec.heading.is_some_and(|h| byte_pos <= h.line_end.min(len)) {
                0..0
            } else {
                let body_start = sec.heading.map_or(0, |h| (h.line_end + 1).min(len));
                bounded_section_window(index, body.store_text(), body_start, sec.end, byte_pos, len, Some(&stop))?
            };
            Ok(((sec, chain, win), 0..0))
        });
        if res.is_err() {
            self.vm.native_poll()?;
        }
        res
    }

    #[expect(clippy::too_many_arguments, reason = "Internal ancestor builder threads buffer, mapper, symbols, and config")]
    fn org_build_ancestor_chain(
        &mut self,
        buffer: Value,
        text: &romacs_store::Text,
        doc_len: usize,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        ancestors: &[AncestorHeading],
    ) -> R<Option<(Value, Value)>> {
        let mut parent = self.org_build_org_data_node(buffer, text, mapper, syms, 0..doc_len, Value::NIL)?;
        let mut own_hl = Value::NIL;
        for (idx, a) in ancestors.iter().enumerate() {
            let h = a.info;
            let line = read_byte_slice(text, h.beg..h.line_end.min(doc_len), None)?;
            let Some(hl) = parse_headline(&line, h.beg, &cfg.org) else {
                return Ok(None);
            };
            let after = (h.line_end + 1).min(doc_len);
            let peek = read_byte_slice(text, after..after.saturating_add(256).min(a.sub_end).min(doc_len), None)?;
            let hl_spec = HeadlineSpec {
                hl: &hl, line: &line, peek: &peek, after_line: after,
                subtree_end: a.sub_end, next_heading_beg: a.next_h, parent, parse_title_objects: false,
            };
            parent = self.org_build_headline_node(buffer, text, mapper, syms, cfg, &hl_spec)?;
            if idx + 1 == ancestors.len() {
                own_hl = parent;
            }
        }
        Ok(Some((parent, own_hl)))
    }

    #[expect(clippy::too_many_arguments, reason = "Internal section descent threads view, mapper, symbols, config, and parent")]
    fn org_descend_section(
        &mut self,
        view: SliceView<'_>,
        sec_range: Range<usize>,
        byte_pos: usize,
        after_headline: bool,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        parent: Value,
    ) -> R<Value> {
        let sec_elem = Element {
            kind: ElementKind::Section,
            begin: sec_range.start,
            end: sec_range.end,
            post_affiliated: sec_range.start,
            contents_begin: Some(sec_range.start),
            contents_end: Some(sec_range.end),
            post_blank: 0,
            affiliated: Vec::new(),
        };
        let Some(sec_node) = self.org_build_element_node(view, mapper, syms, &sec_elem, parent, Value::NIL)? else {
            return Ok(syms.fallback);
        };
        let mut chain = element_chain_at_in(view.bytes, view.base, byte_pos, after_headline, &cfg.org);
        if chain.is_empty() {
            return Ok(syms.fallback);
        }
        if chain.len() >= 2
            && matches!(chain[chain.len() - 2].kind, ElementKind::Table { .. })
            && matches!(chain[chain.len() - 1].kind, ElementKind::TableRow { .. })
            && byte_pos == chain[chain.len() - 2].begin
        {
            chain.pop();
        }
        let mut cur_parent = sec_node;
        for elem in &chain {
            let Some(node) = self.org_build_element_node(view, mapper, syms, elem, cur_parent, Value::NIL)? else {
                return Ok(syms.fallback);
            };
            cur_parent = node;
        }
        Ok(cur_parent)
    }

    pub(super) fn org_set_node_children(&mut self, node: Value, children: Value) -> R<()> {
        if let Some((_, tail)) = self.pair(node) {
            self.setcdr(tail, children)?;
        }
        Ok(())
    }

    pub(super) fn org_set_plist_prop(&mut self, node: Value, key: Value, value: Value) -> R<()> {
        let Some((_, tail)) = self.pair(node) else { return Ok(()); };
        let Some((mut plist, _)) = self.pair(tail) else { return Ok(()); };
        while let Some((k, rest)) = self.pair(plist) {
            let Some((_, next)) = self.pair(rest) else { break };
            if k == key {
                self.setcar(rest, value)?;
                return Ok(());
            }
            plist = next;
        }
        Ok(())
    }

    pub(super) fn org_parray_int(&self, node: Value, slot: usize) -> Option<i64> {
        let (_, tail) = self.pair(node)?;
        let (plist, _) = self.pair(tail)?;
        let (_, rest) = self.pair(plist)?;
        let (parray, _) = self.pair(rest)?;
        let slots = self.vector_slots(parray)?;
        slots.get(slot).and_then(|v| v.integer_value())
    }
}

fn elem_parray(mapper: &mut ByteCharMapper<'_>, syms: &OrgSyms, elem: &Element, parent: Value) -> R<[Value; STD_LEN]> {
    let mut p = [syms.ast_nil; STD_LEN];
    p[SLOT_BEGIN] = Value::integer(mapper.char_of_byte(elem.begin)).map_err(Fault::Error)?;
    p[SLOT_POST_AFFILIATED] = Value::integer(mapper.char_of_byte(elem.post_affiliated)).map_err(Fault::Error)?;
    p[SLOT_CONTENTS_BEGIN] = match elem.contents_begin {
        Some(b) => Value::integer(mapper.char_of_byte(b)).map_err(Fault::Error)?,
        None => Value::NIL,
    };
    p[SLOT_CONTENTS_END] = match elem.contents_end {
        Some(e) => Value::integer(mapper.char_of_byte(e)).map_err(Fault::Error)?,
        None => Value::NIL,
    };
    p[SLOT_END] = Value::integer(mapper.char_of_byte(elem.end)).map_err(Fault::Error)?;
    p[SLOT_POST_BLANK] = Value::integer(i64::try_from(elem.post_blank).unwrap_or(0)).map_err(Fault::Error)?;
    p[SLOT_PARENT] = parent;
    Ok(p)
}

fn headline_first_content(text: &romacs_store::Text, spec: &HeadlineSpec<'_>) -> R<(Option<usize>, usize)> {
    let (cb, blanks) = first_non_blank_in(spec.peek, spec.after_line, spec.subtree_end);
    if cb.is_none() && spec.after_line + spec.peek.len() < spec.subtree_end {
        let full = read_byte_slice(text, spec.after_line..spec.next_heading_beg.min(spec.subtree_end), None)?;
        return Ok(first_non_blank_in(&full, spec.after_line, spec.subtree_end));
    }
    Ok((cb, blanks))
}

pub(super) fn sub_slice<'a>(slice: &'a [u8], base: usize, range: &Range<usize>) -> &'a [u8] {
    if range.start < base || range.end < range.start || range.end > base + slice.len() {
        return &[];
    }
    &slice[(range.start - base)..(range.end - base)]
}

pub(super) fn first_non_blank_in(bytes: &[u8], base: usize, limit: usize) -> (Option<usize>, usize) {
    let (mut cur, mut blanks) = (0usize, 0usize);
    let max_rel = limit.saturating_sub(base).min(bytes.len());
    while cur < max_rel {
        let (lend, lnext) = line_bounds(&bytes[..max_rel], cur);
        if is_blank_line(&bytes[cur..lend]) {
            blanks += 1;
            cur = lnext;
        } else {
            return (Some(base + cur), blanks);
        }
    }
    (None, blanks)
}

fn peek_has_meta(peek: &[u8]) -> bool {
    if peek.is_empty() {
        return false;
    }
    let (lend, _) = line_bounds(peek, 0);
    let line = &peek[..lend];
    is_planning_line(line) || parse_drawer_open(line).is_some_and(|(_, is_prop)| is_prop)
}

fn opt_str(cx: &mut Leaf<'_>, view: SliceView<'_>, r: Option<&Range<usize>>) -> Value {
    match r {
        Some(range) => cx.make_string(view.sub(range).to_vec(), true),
        None => Value::NIL,
    }
}
