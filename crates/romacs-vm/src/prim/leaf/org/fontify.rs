//! Single-pass / chunk-streamed native Org-mode fontification primitive
//! (`romacs-org--fontify-region`).
#![forbid(unsafe_code)]

use std::ops::Range;

use super::presentation::{MappedSpan, collect_spans};
use super::window::{FontifyChunk, plan_fontify_chunks, widen_to_lines};
use super::{OrgPrimConfig, POLL_STRIDE, R, align_byte_ceil, align_byte_floor, read_byte_slice};
use crate::buffer::bulk_runs::{ByteCharMapper, PropRunBatch};
use crate::coordinates::CharOffset;
use crate::org::objects::LinkKind;
use crate::org::{FaceKind, LinkSpan, OrgInterrupted, OrgPoll, OrgRun, RunFlags, SrcBlockSpan, fontify_runs_in_polled};
use crate::prim::{Fault, Leaf};
use crate::properties::Key;
use crate::{HashMap, Value, data};

type FaceCache = HashMap<([FaceKind; 4], u8, bool), Value>;
type LinkCache = [HashMap<Vec<u8>, LinkProps>; 2];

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
    fn_ref_str: Value,
    fn_def_str: Value,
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
            fn_ref_str: cx.make_string(b"Footnote reference".to_vec(), true),
            fn_def_str: cx.make_string(b"Footnote definition".to_vec(), true),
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

#[derive(Clone, Copy)]
struct LinkProps {
    help_echo: Value,
    htmlize_link: Value,
}

struct MappedSrcBlock {
    lang: Option<Vec<u8>>,
    c_beg: i64,
    c_end: i64,
    preserve_indent: bool,
}

impl Leaf<'_> {
    /// Fontify Org syntax over `beg..end` using `TextBody.org`, whole-line
    /// widening, 512 KiB chunked streaming, and `Vm::write_silent_prop_runs`.
    pub(crate) fn org_fontify_region(&mut self, beg: Value, end: Value, config: Value) -> R<Value> {
        let (beg_char, end_char) = self.validate_region(beg, end)?;
        let buffer = self.org_silent_buffer()?;
        let cfg = self.org_decode_config(config, true)?;
        let (store_text, acc) = match self.vm.object_if(buffer) {
            Some(data::Object::Buffer(b)) => (b.store_text().clone(), b.accessible()),
            _ => return Err(Fault::Error("romacs-org: multibyte buffer required".into())),
        };
        let (chunks, write_range) = self.org_plan_fontify(buffer, beg_char, end_char, acc)?;
        self.vm.native_poll()?;
        if write_range.is_empty() {
            let s = Value::integer(beg_char).map_err(Fault::Error)?;
            let e = Value::integer(end_char).map_err(Fault::Error)?;
            let tail = self.cons(e, Value::NIL);
            return Ok(self.cons(s, tail));
        }
        let (blocks, spans) = self.org_fontify_chunks(buffer, &store_text, &chunks, &cfg)?;
        self.org_fontify_return(&store_text, write_range, blocks, spans)
    }

    fn org_plan_fontify(
        &mut self,
        buffer: Value,
        beg_char: i64,
        end_char: i64,
        acc: Range<crate::coordinates::ByteOffset>,
    ) -> R<(Vec<FontifyChunk>, Range<usize>)> {
        let stop = self.vm.native_stop();
        let res = self.org_synced_for_fontify(buffer, |index, body| {
            let doc_len = body.len_bytes();
            let text = body.store_text();
            let beg_b = body.byte_of_char(CharOffset(usize::try_from(beg_char - 1).unwrap_or(0))).map_err(Fault::Error)?.0;
            let end_b = body.byte_of_char(CharOffset(usize::try_from(end_char - 1).unwrap_or(0))).map_err(Fault::Error)?.0;
            let line_r = widen_to_lines(text, beg_b, end_b, acc.start.0, acc.end.0, Some(&stop))?;
            let win = index.fontify_window(line_r.start, line_r.end, doc_len);
            let w_start = align_byte_floor(text, win.start.max(acc.start.0).min(acc.end.0));
            let w_end = align_byte_ceil(text, win.end.max(w_start).min(acc.end.0));
            let write_range = w_start..w_end;
            let chunks = if write_range.is_empty() {
                Vec::new()
            } else {
                plan_fontify_chunks(index, text, write_range.clone(), doc_len, Some(&stop))?
            };
            Ok(((chunks, write_range.clone()), write_range))
        });
        if res.is_err() {
            self.vm.native_poll()?;
        }
        res
    }

    fn org_fontify_chunks(
        &mut self,
        buffer: Value,
        store_text: &romacs_store::Text,
        chunks: &[FontifyChunk],
        cfg: &OrgPrimConfig,
    ) -> R<(Vec<MappedSrcBlock>, Vec<MappedSpan>)> {
        let keys = FontifyKeys::resolve(self)?;
        let clear = keys.clear_list();
        let stop = self.vm.native_stop();
        let mut face_cache = FaceCache::default();
        let mut link_cache = LinkCache::default();
        let mut mapper = ByteCharMapper::new(store_text);
        let (mut blocks, mut spans, mut last_span) = (Vec::new(), Vec::new(), None);
        for chunk in chunks {
            self.vm.native_poll()?;
            let slice = match read_byte_slice(store_text, chunk.parse_win.clone(), Some(&stop)) {
                Ok(s) => s,
                Err(e) => {
                    self.vm.native_poll()?;
                    return Err(e);
                }
            };
            let mut poll = OrgPoll::new(Some(&stop));
            let Ok(result) = fontify_runs_in_polled(
                &slice,
                chunk.parse_win.start,
                chunk.write_chunk.clone(),
                chunk.start,
                &cfg.org,
                &mut poll,
            ) else {
                return Err(self.org_handle_interrupted());
            };
            self.vm.native_poll()?;
            let lp = self.org_build_link_props(
                &slice, chunk.parse_win.start, &result.links, &cfg.link_abbrevs, &keys, &mut link_cache,
            )?;
            let batch = self.org_build_prop_batch(&result.runs, cfg, &keys, &lp, &mut face_cache)?;
            self.vm.write_silent_prop_runs(buffer, chunk.write_chunk.clone(), &clear, &batch)?;
            if let Some(data::Object::Buffer(body)) = self.vm.object_if(buffer) {
                body.org.borrow_mut().clear_pending_unfontify_range(chunk.write_chunk.clone());
            }
            collect_src_blocks(&slice, chunk.parse_win.start, &chunk.write_chunk, &result.src_blocks, &mut mapper, &mut blocks);
            collect_spans(&slice, chunk.parse_win.start, &result.presentation, &mut mapper, &mut last_span, &mut spans);
        }
        Ok((blocks, spans))
    }

    fn org_build_link_props(
        &mut self,
        slice: &[u8],
        base: usize,
        links: &[LinkSpan],
        abbrevs: &[(String, String)],
        keys: &FontifyKeys,
        cache: &mut LinkCache,
    ) -> R<Vec<LinkProps>> {
        let stop = self.vm.native_stop();
        let mut poll = OrgPoll::new(Some(&stop));
        let mut out = Vec::with_capacity(links.len());
        let mut normalized = Vec::new();
        let mut expanded = Vec::with_capacity(64);
        let mut echo_buf = Vec::with_capacity(72);
        for (idx, link) in links.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let raw = slice_bytes(slice, base, &link.raw);
            let is_bracket = link.kind == LinkKind::Bracket;
            let bucket = &mut cache[usize::from(is_bracket)];
            if let Some(&cached) = bucket.get(raw) {
                out.push(cached);
                continue;
            }
            let target = if is_bracket {
                let Ok(path) = bracket_link_target(raw, &mut normalized, &mut poll) else {
                    return Err(self.org_handle_interrupted());
                };
                expand_link_abbrev(path, abbrevs, &mut expanded)
            } else {
                raw
            };
            echo_buf.clear();
            echo_buf.extend_from_slice(b"LINK: ");
            echo_buf.extend_from_slice(target);
            let help_echo = self.make_string(echo_buf.clone(), true);
            let uri_str = self.make_string(target.to_vec(), true);
            let uri_tail = self.cons(uri_str, Value::NIL);
            let htmlize_link = self.cons(keys.uri_sym, uri_tail);
            let props = LinkProps { help_echo, htmlize_link };
            bucket.insert(raw.to_vec(), props);
            out.push(props);
        }
        Ok(out)
    }

    fn org_build_prop_batch(
        &mut self,
        runs: &[OrgRun],
        cfg: &OrgPrimConfig,
        keys: &FontifyKeys,
        link_props: &[LinkProps],
        face_cache: &mut FaceCache,
    ) -> R<PropRunBatch> {
        let mut batch = PropRunBatch::with_capacity(runs.len(), runs.len() * 2);
        let mut pairs: Vec<(Key, Value)> = Vec::with_capacity(8);
        for (idx, run) in runs.iter().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            pairs.clear();
            let face_val = self.org_resolve_face_val(run, &cfg.faces, face_cache);
            if face_val != Value::NIL {
                pairs.push((keys.face, face_val));
            }
            push_run_props(run, cfg, keys, link_props, &mut pairs);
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
        cache: &mut FaceCache,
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
        store_text: &romacs_store::Text,
        write_range: Range<usize>,
        blocks: Vec<MappedSrcBlock>,
        spans: Vec<MappedSpan>,
    ) -> R<Value> {
        let mut mapper = ByteCharMapper::new(store_text);
        let start_val = Value::integer(mapper.char_of_byte(write_range.start)).map_err(Fault::Error)?;
        let end_val = Value::integer(mapper.char_of_byte(write_range.end)).map_err(Fault::Error)?;
        let mut list = self.org_presentation_records(spans, Value::NIL)?;
        for (idx, sb) in blocks.into_iter().rev().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let lang = match sb.lang {
                Some(bytes) => self.make_string(bytes, true),
                None => Value::NIL,
            };
            let beg_v = Value::integer(sb.c_beg).map_err(Fault::Error)?;
            let end_v = Value::integer(sb.c_end).map_err(Fault::Error)?;
            let pres_v = if sb.preserve_indent { Value::TRUE } else { Value::NIL };
            let entry = self.list(&[lang, beg_v, end_v, pres_v]);
            list = self.cons(entry, list);
        }
        let tail = self.cons(end_val, list);
        Ok(self.cons(start_val, tail))
    }
}

fn push_run_props(
    run: &OrgRun,
    cfg: &OrgPrimConfig,
    keys: &FontifyKeys,
    link_props: &[LinkProps],
    pairs: &mut Vec<(Key, Value)>,
) {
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
    } else if run.flags.contains(RunFlags::MOUSE_CLICKABLE) {
        pairs.push((keys.mouse_face, keys.highlight_sym));
        if cfg.mouse_map != Value::NIL {
            pairs.push((keys.keymap, cfg.mouse_map));
        }
        if run.flags.contains(RunFlags::FOOTNOTE_REF) {
            pairs.push((keys.help_echo, keys.fn_ref_str));
        } else if run.flags.contains(RunFlags::FOOTNOTE_DEF) {
            pairs.push((keys.help_echo, keys.fn_def_str));
        }
    }
}

fn collect_src_blocks(
    slice: &[u8],
    base: usize,
    write_chunk: &Range<usize>,
    src_blocks: &[SrcBlockSpan],
    mapper: &mut ByteCharMapper<'_>,
    out: &mut Vec<MappedSrcBlock>,
) {
    for sb in src_blocks {
        let b_start = sb.body.start.max(write_chunk.start);
        let b_end = sb.body.end.min(write_chunk.end);
        if b_start < b_end {
            let lang_bytes = slice_bytes(slice, base, &sb.lang);
            let lang = (!lang_bytes.is_empty()).then(|| lang_bytes.to_vec());
            out.push(MappedSrcBlock {
                lang,
                c_beg: mapper.char_of_byte(b_start),
                c_end: mapper.char_of_byte(b_end),
                preserve_indent: sb.preserve_indent,
            });
        }
    }
}

/// Fold indentation and unescape the target as in GNU org-element-link-parser.
fn bracket_link_target<'a>(
    raw: &'a [u8],
    out: &'a mut Vec<u8>,
    poll: &mut OrgPoll<'_>,
) -> Result<&'a [u8], OrgInterrupted> {
    if memchr::memchr2(b'\n', b'\\', raw).is_none() {
        return Ok(raw);
    }
    out.clear();
    let mut i = 0;
    while let Some(&byte) = raw.get(i) {
        poll.tick()?;
        let start = i;
        i += 1;
        match byte {
            b'\n' => out.push(b' '),
            b' ' | b'\t' => {
                while matches!(raw.get(i), Some(b' ' | b'\t')) {
                    poll.tick()?;
                    i += 1;
                }
                if !raw[..start].ends_with(b"\n") && raw.get(i) != Some(&b'\n') {
                    out.extend_from_slice(&raw[start..i]);
                }
            }
            b'\\' => {
                while raw.get(i) == Some(&b'\\') {
                    poll.tick()?;
                    i += 1;
                }
                let n = i - start;
                let keep = if matches!(raw.get(i), None | Some(b'[' | b']')) { n / 2 } else { n };
                out.extend_from_slice(&raw[start..start + keep]);
            }
            _ => out.push(byte),
        }
    }
    Ok(out)
}

fn expand_link_abbrev<'a>(
    raw: &'a [u8],
    abbrevs: &[(String, String)],
    scratch: &'a mut Vec<u8>,
) -> &'a [u8] {
    if abbrevs.is_empty() {
        return raw;
    }
    let (key, tag) = match memchr::memchr(b':', raw) {
        Some(colon) => {
            let after = if raw.get(colon + 1) == Some(&b':') { colon + 2 } else { colon + 1 };
            (&raw[..colon], &raw[after..])
        }
        None => (raw, &b""[..]),
    };
    let Some((_, tmpl)) = abbrevs.iter().find(|(k, _)| k.as_bytes() == key) else {
        return raw;
    };
    let tb = tmpl.as_bytes();
    scratch.clear();
    if let Some(pos) = find_two_bytes(tb, b'%', b's') {
        scratch.extend_from_slice(&tb[..pos]);
        scratch.extend_from_slice(tag);
        scratch.extend_from_slice(&tb[pos + 2..]);
    } else if let Some(pos) = find_two_bytes(tb, b'%', b'h') {
        scratch.extend_from_slice(&tb[..pos]);
        hexify_into(tag, scratch);
        scratch.extend_from_slice(&tb[pos + 2..]);
    } else {
        scratch.extend_from_slice(tb);
        scratch.extend_from_slice(tag);
    }
    scratch.as_slice()
}

fn find_two_bytes(haystack: &[u8], b0: u8, b1: u8) -> Option<usize> {
    haystack.windows(2).position(|w| w[0] == b0 && w[1] == b1)
}

fn hexify_into(bytes: &[u8], out: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b);
        } else {
            out.push(b'%');
            out.push(HEX[usize::from(b >> 4)]);
            out.push(HEX[usize::from(b & 0x0f)]);
        }
    }
}

#[inline]
pub(super) fn slice_bytes<'a>(slice: &'a [u8], base: usize, range: &Range<usize>) -> &'a [u8] {
    if range.start < base || range.end < range.start || range.end > base + slice.len() {
        return &[];
    }
    &slice[(range.start - base)..(range.end - base)]
}
