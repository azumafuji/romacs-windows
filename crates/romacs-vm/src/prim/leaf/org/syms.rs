//! Interned Org AST symbol table, `:standard-properties` parray slot indices,
//! `SliceView`, and zeroth-section global property drawer detection.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::window::find_line_end_after_nl;
use super::{POLL_STRIDE, R, align_byte_ceil, read_byte_slice};
use crate::org::elements::{is_blank_line, is_comment_line, line_bounds, parse_drawer_open};
use crate::prim::{Fault, Leaf};
use crate::quit::NativeStop;
use crate::{Known, Value};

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
    pub(super) k_type_explicit_p: Value,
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
            k_type_explicit_p: cx.intern(":type-explicit-p"),
            k_raw_link: cx.intern(":raw-link"), k_format: cx.intern(":format"),
            k_parent: cx.intern(":parent"), sym_todo: cx.intern("todo"),
            sym_done: cx.intern("done"), sym_org: cx.intern("org"),
            sym_standard: cx.intern("standard"), sym_rule: cx.intern("rule"),
            sym_bracket: cx.intern("bracket"), sym_angle: cx.intern("angle"),
            sym_plain: cx.intern("plain"), fallback: cx.intern("fallback"),
        }
    }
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

/// True when the buffer's zeroth section starts (after optional blank and `#`
/// comment lines) with a `:PROPERTIES:` drawer, matching GNU `org-element-org-data-parser`.
pub(super) fn zeroth_section_has_property_drawer(
    text: &romacs_store::Text,
    stop: Option<&NativeStop>,
) -> R<bool> {
    let len = text.len_bytes();
    let mut cur = 0usize;
    let mut steps = 0usize;
    while cur < len {
        if stop.is_some_and(NativeStop::due) {
            return Err(Fault::Error("romacs-org: interrupted".into()));
        }
        let hi = align_byte_ceil(text, cur.saturating_add(4096).min(len));
        let chunk_end = find_line_end_after_nl(text, hi, len, stop)?;
        let slice = read_byte_slice(text, cur..chunk_end, stop)?;
        let mut off = 0usize;
        while off < slice.len() {
            steps += 1;
            if steps.is_multiple_of(POLL_STRIDE) && stop.is_some_and(NativeStop::due) {
                return Err(Fault::Error("romacs-org: interrupted".into()));
            }
            let (lend, lnext) = line_bounds(&slice, off);
            let line = &slice[off..lend];
            if is_blank_line(line) || is_comment_line(line) {
                off = lnext;
                continue;
            }
            return Ok(parse_drawer_open(line).is_some_and(|(_, is_prop)| is_prop));
        }
        cur = chunk_end;
    }
    Ok(false)
}
