//! Single-pass native Org-mode fontification primitive (`romacs-org--fontify-region`).
#![forbid(unsafe_code)]

use std::ops::Range;

use super::{OrgPrimConfig, POLL_STRIDE, R, read_byte_slice};
use crate::buffer::bulk_runs::{ByteCharMapper, PropRunBatch};
use crate::coordinates::CharOffset;
use crate::org::{FaceKind, LinkSpan, OrgRun, RunFlags, fontify_runs};
use crate::prim::{Fault, Leaf};
use crate::properties::Key;
use crate::{HashMap, Value, data};

struct FontifyKeys {
    face: Key,
    invisible: Key,
    org_emphasis: Key,
    multiline: Key,
    mouse_face: Key,
    keymap: Key,
    help_echo: Key,
    htmlize_link: Key,
    org_link_sym: Value,
    highlight_sym: Value,
    uri_sym: Value,
}

impl FontifyKeys {
    fn resolve(cx: &mut Leaf<'_>) -> R<Self> {
        let key = |cx: &mut Leaf<'_>, name: &str| -> R<Key> {
            let sym = cx.intern(name);
            Key::of(sym).ok_or_else(|| Fault::Error(format!("romacs-org: invalid key {name}")))
        };
        Ok(Self {
            face: Key::FACE,
            invisible: key(cx, "invisible")?,
            org_emphasis: key(cx, "org-emphasis")?,
            multiline: key(cx, "font-lock-multiline")?,
            mouse_face: key(cx, "mouse-face")?,
            keymap: key(cx, "keymap")?,
            help_echo: key(cx, "help-echo")?,
            htmlize_link: key(cx, "htmlize-link")?,
            org_link_sym: cx.intern("org-link"),
            highlight_sym: cx.intern("highlight"),
            uri_sym: cx.intern(":uri"),
        })
    }

    fn clear_list(&self) -> [Key; 8] {
        [
            self.face,
            self.invisible,
            self.org_emphasis,
            self.multiline,
            self.mouse_face,
            self.keymap,
            self.help_echo,
            self.htmlize_link,
        ]
    }
}

struct LinkProps {
    help_echo: Value,
    htmlize_link: Value,
}

impl Leaf<'_> {
    /// Fontify Org syntax over `beg..end` using `TextBody.org` + `org::fontify_runs`
    /// and a single `Vm::write_silent_prop_runs` bulk splice.
    pub(crate) fn org_fontify_region(&mut self, beg: Value, end: Value, config: Value) -> R<Value> {
        let (beg_char, end_char) = self.validate_region(beg, end)?;
        let buffer = self.org_silent_buffer()?;
        let cfg = self.org_decode_config(config, true)?;
        let acc = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => b.accessible(),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        let stop = self.vm.native_stop();
        let (win, write_range, slice) = self.org_synced(buffer, |index, body| {
            let doc_len = body.len_bytes();
            let beg_b = body.byte_of_char(CharOffset(usize::try_from(beg_char - 1).unwrap_or(0))).map_err(Fault::Error)?.0;
            let end_b = body.byte_of_char(CharOffset(usize::try_from(end_char - 1).unwrap_or(0))).map_err(Fault::Error)?.0;
            let win = index.fontify_window(beg_b, end_b, doc_len);
            let w_start = win.start.max(acc.start.0).min(acc.end.0);
            let w_end = win.end.max(w_start).min(acc.end.0);
            let slice = read_byte_slice(body.store_text(), win.clone(), Some(&stop))?;
            Ok(((win, w_start..w_end, slice), w_start..w_end))
        })?;
        self.vm.native_poll()?;
        if write_range.is_empty() {
            let s = Value::integer(beg_char).map_err(Fault::Error)?;
            let e = Value::integer(end_char).map_err(Fault::Error)?;
            let tail = self.cons(e, Value::NIL);
            return Ok(self.cons(s, tail));
        }
        let result = fontify_runs(&slice, win.start, write_range.clone(), &cfg.org);
        self.vm.native_poll()?;
        let keys = FontifyKeys::resolve(self)?;
        let link_props = self.org_build_link_props(&slice, win.start, &result.links, &keys)?;
        let batch = self.org_build_prop_batch(&result.runs, &cfg, &keys, &link_props)?;
        let clear = keys.clear_list();
        self.vm.write_silent_prop_runs(buffer, write_range.clone(), &clear, &batch)?;
        self.org_fontify_return(buffer, &slice, win.start, write_range, &result.src_blocks)
    }

    fn org_build_link_props(
        &mut self,
        slice: &[u8],
        base: usize,
        links: &[LinkSpan],
        keys: &FontifyKeys,
    ) -> R<Vec<LinkProps>> {
        let mut out = Vec::with_capacity(links.len());
        let mut buf = Vec::with_capacity(64);
        for (idx, link) in links.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let raw = slice_bytes(slice, base, &link.raw);
            buf.clear();
            buf.extend_from_slice(b"LINK: ");
            buf.extend_from_slice(raw);
            let help_echo = self.make_string(buf.clone(), true);
            let uri_str = self.make_string(raw.to_vec(), true);
            let uri_tail = self.cons(uri_str, Value::NIL);
            let htmlize_link = self.cons(keys.uri_sym, uri_tail);
            out.push(LinkProps { help_echo, htmlize_link });
        }
        Ok(out)
    }

    fn org_build_prop_batch(
        &mut self,
        runs: &[OrgRun],
        cfg: &OrgPrimConfig,
        keys: &FontifyKeys,
        link_props: &[LinkProps],
    ) -> R<PropRunBatch> {
        let mut batch = PropRunBatch::with_capacity(runs.len(), runs.len() * 2);
        let mut face_cache: HashMap<([FaceKind; 4], u8, bool), Value> = HashMap::default();
        let mut pairs: Vec<(Key, Value)> = Vec::with_capacity(8);
        for (idx, run) in runs.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            pairs.clear();
            let face_val = self.org_resolve_face_val(run, &cfg.faces, &mut face_cache);
            if face_val != Value::NIL {
                pairs.push((keys.face, face_val));
            }
            if run.flags.contains(RunFlags::ORG_EMPHASIS) {
                pairs.push((keys.org_emphasis, Value::TRUE));
            }
            if run.flags.contains(RunFlags::FONT_LOCK_MULTILINE) {
                pairs.push((keys.multiline, Value::TRUE));
            }
            if run.flags.contains(RunFlags::INVISIBLE_EMPHASIS) {
                pairs.push((keys.invisible, Value::TRUE));
            } else if run.flags.contains(RunFlags::INVISIBLE_ORG_LINK) {
                pairs.push((keys.invisible, keys.org_link_sym));
            }
            if let Some(lp) = link_props.get(run.link_idx as usize) {
                pairs.push((keys.mouse_face, keys.highlight_sym));
                if cfg.mouse_map != Value::NIL {
                    pairs.push((keys.keymap, cfg.mouse_map));
                }
                pairs.push((keys.help_echo, lp.help_echo));
                pairs.push((keys.htmlize_link, lp.htmlize_link));
            }
            if let &[(k, v)] = pairs.as_slice() {
                batch.push_single(run.start..run.end, k, v);
            } else if !pairs.is_empty() {
                batch.push_run(run.start..run.end, &pairs);
            }
        }
        Ok(batch)
    }

    fn org_resolve_face_val(
        &mut self,
        run: &OrgRun,
        table: &[Value; FaceKind::ALL.len()],
        cache: &mut HashMap<([FaceKind; 4], u8, bool), Value>,
    ) -> Value {
        let wrap_single = run.flags.contains(RunFlags::ORG_EMPHASIS);
        if run.face_len == 1 && !wrap_single {
            return table[run.face.index()];
        }
        let key = (run.faces, run.face_len, wrap_single);
        if let Some(&cached) = cache.get(&key) {
            return cached;
        }
        let mut list = Value::NIL;
        for &fk in run.face_slice().iter().rev() {
            let f = table[fk.index()];
            if f != Value::NIL {
                list = self.cons(f, list);
            }
        }
        cache.insert(key, list);
        list
    }

    fn org_fontify_return(
        &mut self,
        buffer: Value,
        slice: &[u8],
        base: usize,
        write_range: Range<usize>,
        src_blocks: &[crate::org::fontify::SrcBlockSpan],
    ) -> R<Value> {
        let store_text = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => b.store_text().clone(),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        let mut mapper = ByteCharMapper::new(&store_text);
        let start_val = Value::integer(mapper.char_of_byte(write_range.start)).map_err(Fault::Error)?;
        let end_val = Value::integer(mapper.char_of_byte(write_range.end)).map_err(Fault::Error)?;
        let mut blocks_mapped = Vec::with_capacity(src_blocks.len());
        for (idx, sb) in src_blocks.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let b_start = sb.body.start.max(write_range.start);
            let b_end = sb.body.end.min(write_range.end);
            if b_start < b_end {
                let c_beg = mapper.char_of_byte(b_start);
                let c_end = mapper.char_of_byte(b_end);
                blocks_mapped.push((sb.lang.clone(), c_beg, c_end, sb.preserve_indent));
            }
        }
        let mut list = Value::NIL;
        for (lang_r, c_beg, c_end, preserve) in blocks_mapped.into_iter().rev() {
            let lang = if lang_r.is_empty() {
                Value::NIL
            } else {
                self.make_string(slice_bytes(slice, base, &lang_r).to_vec(), true)
            };
            let beg_v = Value::integer(c_beg).map_err(Fault::Error)?;
            let end_v = Value::integer(c_end).map_err(Fault::Error)?;
            let pres_v = if preserve { Value::TRUE } else { Value::NIL };
            let entry = self.list(&[lang, beg_v, end_v, pres_v]);
            list = self.cons(entry, list);
        }
        let tail = self.cons(end_val, list);
        Ok(self.cons(start_val, tail))
    }
}

#[inline]
fn slice_bytes<'a>(slice: &'a [u8], base: usize, range: &Range<usize>) -> &'a [u8] {
    if range.start < base || range.end < range.start || range.end > base + slice.len() {
        return &[];
    }
    &slice[(range.start - base)..(range.end - base)]
}
