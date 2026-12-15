//! Org inline object AST builders and `romacs-org--context-at`.
#![forbid(unsafe_code)]

use std::ops::Range;

use super::ast::{
    OrgSyms, SLOT_BEGIN, SLOT_CONTENTS_BEGIN, SLOT_CONTENTS_END, SLOT_END, SLOT_PARENT,
    SLOT_POST_BLANK, STD_LEN, SliceView,
};
use super::{OrgPrimConfig, R, read_byte_slice};
use crate::buffer::PropertyEdit;
use crate::buffer::bulk_runs::ByteCharMapper;
use crate::org::elements::{line_bounds, parse_headline};
use crate::org::objects::{EmphasisKind, LinkKind, Object, ObjectKind, parse_objects};
use crate::prim::{Fault, Leaf};
use crate::{Value, data};

enum ContainerRange {
    Objects(Range<usize>),
    NoObjects,
    Fallback,
}

impl Leaf<'_> {
    /// `(romacs-org--context-at POS &optional ELEMENT CONFIG)`: scan ONLY the
    /// enclosing container slice for inline objects with GNU's `last`-at-end rule.
    pub(crate) fn org_context_at(&mut self, pos: Value, element: Value, config: Value) -> R<Value> {
        let buffer = self.org_multibyte_buffer()?;
        let byte_pos = self.org_pos_to_byte(buffer, pos)?;
        let cfg = self.org_decode_config(config, false)?;
        let syms = OrgSyms::resolve(self);
        let elem = if element == Value::NIL {
            let e = self.org_element_at(pos, config)?;
            if e == Value::NIL || e == syms.fallback {
                return Ok(e);
            }
            e
        } else {
            element
        };
        let store_text = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => b.store_text().clone(),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        let mut mapper = ByteCharMapper::new(&store_text);
        let range = match self.org_context_container(&store_text, &mut mapper, &syms, &cfg, elem, byte_pos)? {
            ContainerRange::Objects(r) => r,
            ContainerRange::NoObjects => return Ok(elem),
            ContainerRange::Fallback => return Ok(syms.fallback),
        };
        let slice = read_byte_slice(&store_text, range.clone(), None)?;
        if memchr::memchr(b':', &slice).is_some()
            && self.org_plain_link_syntax_custom(buffer, range.clone())?
        {
            return Ok(syms.fallback);
        }
        let view = SliceView::new(&slice, range.start);
        self.org_find_object_at(view, byte_pos, &mut mapper, &syms, &cfg, elem)
    }

    fn org_plain_link_syntax_custom(&mut self, buffer: Value, range: Range<usize>) -> R<bool> {
        let buf_st = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => b.syntax_table,
            _ => return Ok(true),
        };
        let org_st_sym = self.intern("org-mode-syntax-table");
        let org_st = self.variable_value(org_st_sym)?.unwrap_or(Value::NIL);
        if buf_st != org_st {
            let own_empty = match self.vm.object_if(buf_st) {
                Some(data::Object::CharTable(ct)) => ct.all_nil(),
                _ => return Ok(true),
            };
            if !own_empty || self.char_table_parent(buf_st, None)? != org_st {
                return Ok(true);
            }
        }
        let lookup_sym = self.intern("parse-sexp-lookup-properties");
        if self.variable_value(lookup_sym)?.is_some_and(|v| v != Value::NIL)
            && let Some(st_key) = self.vm.property_key("syntax-table")
            && let Some(runs) = self.vm.object_prop_runs(buffer)
        {
            let pool = &self.vm.store_pool;
            let probe = range.start.saturating_sub(1)..range.end;
            let has_prop = runs
                .prop_unlike_by(
                    romacs_store::Dir::Forward,
                    probe,
                    crate::store_val::store_key(st_key),
                    |p| p.is_none_or(|p| pool.resolve(&p.value) == Value::NIL),
                )
                .is_some();
            if has_prop {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn org_context_container(
        &self,
        text: &romacs_store::Text,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        elem: Value,
        byte_pos: usize,
    ) -> R<ContainerRange> {
        let Some((el_type, _)) = self.pair(elem) else {
            return Ok(ContainerRange::Fallback);
        };
        if el_type == syms.paragraph {
            let Some(cb) = self.org_parray_int(elem, SLOT_CONTENTS_BEGIN) else {
                return Ok(ContainerRange::NoObjects);
            };
            let Some(ce) = self.org_parray_int(elem, SLOT_CONTENTS_END) else {
                return Ok(ContainerRange::NoObjects);
            };
            return Ok(ContainerRange::Objects(mapper.byte_of_char(cb)..mapper.byte_of_char(ce)));
        }
        if el_type == syms.headline {
            let Some(hb) = self.org_parray_int(elem, SLOT_BEGIN) else {
                return Ok(ContainerRange::Fallback);
            };
            let hb_byte = mapper.byte_of_char(hb);
            let line_lim = hb_byte.saturating_add(4096).min(text.len_bytes());
            let line_slice = read_byte_slice(text, hb_byte..line_lim, None)?;
            let (le, _) = line_bounds(&line_slice, 0);
            let Some(hl) = parse_headline(&line_slice[..le], hb_byte, &cfg.org) else {
                return Ok(ContainerRange::NoObjects);
            };
            if byte_pos < hl.title.start || byte_pos > hl.title.end {
                return Ok(ContainerRange::NoObjects);
            }
            return Ok(ContainerRange::Objects(hl.title));
        }
        if is_objectless_element(el_type, syms) {
            return Ok(ContainerRange::NoObjects);
        }
        Ok(ContainerRange::Fallback)
    }

    fn org_find_object_at(
        &mut self,
        view: SliceView<'_>,
        target: usize,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        parent: Value,
    ) -> R<Value> {
        let objs = parse_objects(view.bytes, view.base, &cfg.org);
        let mut chosen: Option<(&Object, usize)> = None;
        for obj in &objs {
            let pb = trailing_hspaces(view, obj.end);
            if target >= obj.begin && target < obj.end + pb {
                chosen = Some((obj, pb));
                break;
            }
            if target == obj.end && pb == 0 {
                chosen = Some((obj, 0));
            }
        }
        let Some((obj, post_blank)) = chosen else {
            return Ok(parent);
        };
        let Some(node) = self.org_build_object_node(view, mapper, syms, obj, post_blank, parent)? else {
            return Ok(syms.fallback);
        };
        if let Some(inner) = object_inner_range(obj) && target >= inner.start && target <= inner.end {
            let sub = SliceView::new(view.sub(&inner), inner.start);
            return self.org_find_object_at(sub, target, mapper, syms, cfg, node);
        }
        Ok(node)
    }

    /// Build a GNU Org inline object AST node, returning `Ok(None)` when the
    /// object requires the full Elisp parser (`fallback`).
    pub(super) fn org_build_object_node(
        &mut self,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        obj: &Object,
        post_blank: usize,
        parent: Value,
    ) -> R<Option<Value>> {
        let mut p = Self::org_empty_parray(syms);
        p[SLOT_BEGIN] = Value::integer(mapper.char_of_byte(obj.begin)).map_err(Fault::Error)?;
        p[SLOT_END] = Value::integer(mapper.char_of_byte(obj.end + post_blank)).map_err(Fault::Error)?;
        p[SLOT_POST_BLANK] = Value::integer(i64::try_from(post_blank).unwrap_or(0)).map_err(Fault::Error)?;
        p[SLOT_PARENT] = parent;
        let node = match &obj.kind {
            ObjectKind::Emphasis { kind, contents } => {
                self.org_build_emphasis_node(view, mapper, syms, *kind, contents, p)?
            }
            ObjectKind::Link { kind, path, description } => {
                return self.org_build_link_node(view, mapper, syms, *kind, path, description.as_ref(), p);
            }
            ObjectKind::Target { value } => {
                let v = self.make_string(view.sub(value).to_vec(), true);
                self.org_make_node(syms, syms.target, p, &[(syms.k_value, v)], Value::NIL)
            }
            ObjectKind::RadioTarget { value } => {
                p[SLOT_CONTENTS_BEGIN] = Value::integer(mapper.char_of_byte(value.start)).map_err(Fault::Error)?;
                p[SLOT_CONTENTS_END] = Value::integer(mapper.char_of_byte(value.end)).map_err(Fault::Error)?;
                let v = self.make_string(view.sub(value).to_vec(), true);
                self.org_make_node(syms, syms.radio_target, p, &[(syms.k_value, v)], Value::NIL)
            }
            ObjectKind::StatisticsCookie { .. } => {
                let v = self.make_string(view.sub(&(obj.begin..obj.end)).to_vec(), true);
                self.org_make_node(syms, syms.statistics_cookie, p, &[(syms.k_value, v)], Value::NIL)
            }
            ObjectKind::LineBreak => self.org_make_node(syms, syms.line_break, p, &[], Value::NIL),
            _ => return Ok(None),
        };
        Ok(Some(node))
    }

    fn org_build_emphasis_node(
        &mut self,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        kind: EmphasisKind,
        contents: &Range<usize>,
        mut p: [Value; STD_LEN],
    ) -> R<Value> {
        if matches!(kind, EmphasisKind::Code | EmphasisKind::Verbatim) {
            let sym = if kind == EmphasisKind::Code { syms.code } else { syms.verbatim };
            let val = self.make_string(view.sub(contents).to_vec(), true);
            return Ok(self.org_make_node(syms, sym, p, &[(syms.k_value, val)], Value::NIL));
        }
        let sym = match kind {
            EmphasisKind::Bold => syms.bold,
            EmphasisKind::Italic => syms.italic,
            EmphasisKind::Underline => syms.underline,
            EmphasisKind::StrikeThrough => syms.strike_through,
            EmphasisKind::Code | EmphasisKind::Verbatim => unreachable!(),
        };
        p[SLOT_CONTENTS_BEGIN] = Value::integer(mapper.char_of_byte(contents.start)).map_err(Fault::Error)?;
        p[SLOT_CONTENTS_END] = Value::integer(mapper.char_of_byte(contents.end)).map_err(Fault::Error)?;
        Ok(self.org_make_node(syms, sym, p, &[], Value::NIL))
    }

    #[expect(clippy::too_many_arguments, reason = "Internal link builder threads view, mapper, symbols, and parray")]
    fn org_build_link_node(
        &mut self,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        kind: LinkKind,
        path: &Range<usize>,
        description: Option<&Range<usize>>,
        mut p: [Value; STD_LEN],
    ) -> R<Option<Value>> {
        let raw_bytes = view.sub(path);
        if raw_bytes.contains(&b'\\') || raw_bytes.contains(&b'\n') {
            return Ok(None);
        }
        let Some((ltype, lpath)) = split_simple_link(raw_bytes) else {
            return Ok(None);
        };
        if let Some(desc) = description {
            p[SLOT_CONTENTS_BEGIN] = Value::integer(mapper.char_of_byte(desc.start)).map_err(Fault::Error)?;
            p[SLOT_CONTENTS_END] = Value::integer(mapper.char_of_byte(desc.end)).map_err(Fault::Error)?;
        } else {
            p[SLOT_CONTENTS_BEGIN] = Value::NIL;
            p[SLOT_CONTENTS_END] = Value::NIL;
        }
        let fmt = match kind {
            LinkKind::Bracket => syms.sym_bracket,
            LinkKind::Angle => syms.sym_angle,
            LinkKind::Plain => syms.sym_plain,
        };
        let t_v = self.make_string(ltype.to_vec(), true);
        let p_v = self.make_string(lpath.to_vec(), true);
        let r_v = self.make_string(raw_bytes.to_vec(), true);
        let extra = [(syms.k_type, t_v), (syms.k_path, p_v), (syms.k_format, fmt), (syms.k_raw_link, r_v)];
        Ok(Some(self.org_make_node(syms, syms.link, p, &extra, Value::NIL)))
    }

    /// Parse `view` into a list of Org objects and `:parent`-propertized
    /// `plain-text` strings, returning `Ok(None)` if any object needs Elisp fallback.
    pub(super) fn org_parse_objects_list(
        &mut self,
        view: SliceView<'_>,
        mapper: &mut ByteCharMapper<'_>,
        syms: &OrgSyms,
        cfg: &OrgPrimConfig,
        parent: Value,
    ) -> R<Option<Value>> {
        let objs = parse_objects(view.bytes, view.base, &cfg.org);
        let mut items: Vec<Value> = Vec::with_capacity(objs.len() * 2 + 1);
        let mut cursor = view.base;
        let end_abs = view.base + view.bytes.len();
        for obj in &objs {
            if obj.begin > cursor {
                let txt = self.org_plain_text(view.sub(&(cursor..obj.begin)), syms.k_parent, parent)?;
                items.push(txt);
            }
            let pb = trailing_hspaces(view, obj.end);
            let Some(node) = self.org_build_object_node(view, mapper, syms, obj, pb, parent)? else {
                return Ok(None);
            };
            if let Some(inner) = object_inner_range(obj) {
                let sub = SliceView::new(view.sub(&inner), inner.start);
                let Some(kids) = self.org_parse_objects_list(sub, mapper, syms, cfg, node)? else {
                    return Ok(None);
                };
                self.org_set_node_children(node, kids)?;
            }
            items.push(node);
            cursor = obj.end + pb;
        }
        if cursor < end_abs {
            let txt = self.org_plain_text(view.sub(&(cursor..end_abs)), syms.k_parent, parent)?;
            items.push(txt);
        }
        Ok(Some(items.into_iter().rev().fold(Value::NIL, |acc, v| self.cons(v, acc))))
    }

    pub(super) fn org_plain_text(&mut self, bytes: &[u8], k_parent: Value, parent: Value) -> R<Value> {
        let s = self.make_string(bytes.to_vec(), true);
        if parent != Value::NIL && !bytes.is_empty() {
            let (chars, _) = self.string_shape(s)?;
            let start = Value::integer(0).map_err(Fault::Error)?;
            let end = Value::integer(i64::try_from(chars).unwrap_or(0)).map_err(Fault::Error)?;
            self.vm.property_edit_now(&PropertyEdit::Put(k_parent, parent), start, end, s)?;
        }
        Ok(s)
    }
}

fn is_objectless_element(el_type: Value, syms: &OrgSyms) -> bool {
    el_type == syms.src_block
        || el_type == syms.example_block
        || el_type == syms.export_block
        || el_type == syms.comment_block
        || el_type == syms.comment
        || el_type == syms.fixed_width
        || el_type == syms.horizontal_rule
        || el_type == syms.property_drawer
        || el_type == syms.node_property
}

fn object_inner_range(obj: &Object) -> Option<Range<usize>> {
    match &obj.kind {
        ObjectKind::Emphasis { kind, contents } if !matches!(kind, EmphasisKind::Code | EmphasisKind::Verbatim) => {
            Some(contents.clone())
        }
        ObjectKind::Link { description: Some(desc), .. } => Some(desc.clone()),
        ObjectKind::RadioTarget { value } => Some(value.clone()),
        _ => None,
    }
}

fn trailing_hspaces(view: SliceView<'_>, abs_pos: usize) -> usize {
    if abs_pos < view.base || abs_pos >= view.base + view.bytes.len() {
        return 0;
    }
    view.bytes[(abs_pos - view.base)..].iter().take_while(|&&b| matches!(b, b' ' | b'\t')).count()
}

fn split_simple_link(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    if raw.starts_with(b"/") || raw.starts_with(b"./") || raw.starts_with(b"../") {
        return None;
    }
    if let Some(colon) = memchr::memchr(b':', raw) {
        let scheme = &raw[..colon];
        if !scheme.is_empty()
            && !scheme.eq_ignore_ascii_case(b"file")
            && scheme.iter().all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return Some((scheme, &raw[colon + 1..]));
        }
        return None;
    }
    if raw.len() > 1 && raw[0] == b'(' && raw[raw.len() - 1] == b')' {
        return Some((b"coderef", &raw[1..raw.len() - 1]));
    }
    if let Some(rest) = raw.strip_prefix(b"#") {
        return Some((b"custom-id", rest));
    }
    Some((b"fuzzy", raw))
}
