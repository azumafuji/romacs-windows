//! The pane header renderer: renders a header's compiled segments
//! (`spec.rs`) into one marked band, built-in segments from plain Rust
//! state with no Lisp evaluated, its faces cached per `(face_revision,
//! table_id)` and its icons from `romacs-icons.el`. A segment whose text
//! is a mode-line construct (`mode-name` as a list, `global-mode-string`,
//! `minor-mode-alist`) is expanded once and kept until what it reads moves.
use super::super::{TableRef, faces::append_face};
use super::indicators::{BufferStatus, Indicators};
use super::click::{ClickPiece, ClickRecord};
use super::cut::{ellipsis_cut, embedded_name_budget, end_cut, middle_cut, segment_cut, text_columns};
use super::spec::{BarItem, Builtin, BUILTINS, HeaderLook};
use super::mode_line::{Band, Target};
use crate::{data::Object, width_rule::WidthRule, Form, Known, Result, Value, Vm};
use romacs_layout_input::{BandMarks, Face, FaceHandle, FaceRun, HeaderShape, Pill, Segment, TextSlice};
use std::borrow::Cow;

const PILL_RADIUS: u32 = 6;
const ICON_NARROW: usize = 0; const ICON_MODIFIED: usize = 1; const ICON_READ_ONLY: usize = 2;
const ICON_REGION: usize = 3; const ICON_RECORD: usize = 4; const ICON_OVERWRITE: usize = 5; const ICON_BRANCH: usize = 6;

pub(super) struct BarFaces {
    key: (u64, u64), base_name: &'static str, palette: Vec<Face>,
    by_name: Vec<(String, Option<FaceHandle>)>, colors: Vec<(String, Option<ColorPair>)>,
    dimmed: Vec<(FaceHandle, FaceHandle)>,
}
impl BarFaces {
    /// The face a band of LOOK stands on: a `pill' header on its pane's own
    /// canvas (`romacs-pane-header', else `default'), a `strip' header on a
    /// tinted strip (`romacs-pane-header-strip', else the mode line's), each
    /// in its inactive variant off the active pane; a floating one on its
    /// pill's (`romacs-pane-header-float`, else the inactive tab's); a mode
    /// line's text (no LOOK) on `mode-line-active'.
    fn base_name(vm: &Vm, ft: &super::super::FaceTable, look: Option<HeaderLook>) -> &'static str {
        let names: &[&'static str] = match look.map(|l| (l.shape, l.active)) {
            None => &["mode-line-active"],
            Some((HeaderShape::Float, _)) => &[super::float::FLOAT_FACE, "romacs-pane-header-tab-inactive", "romacs-pane-header-inactive", "default"],
            Some((HeaderShape::Strip, true)) => &["romacs-pane-header-strip", "mode-line-active"],
            Some((HeaderShape::Strip, false)) => &["romacs-pane-header-strip-inactive", "mode-line-inactive"],
            Some((HeaderShape::Pill, true)) => &["romacs-pane-header", "default"],
            Some((HeaderShape::Pill, false)) => &["romacs-pane-header-inactive", "default"],
        };
        names.iter().copied().find(|name| vm.named(ft, name).is_some()).unwrap_or("mode-line")
    }
    fn for_table(vm: &Vm, ft: &super::super::FaceTable, key: (u64, u64), look: Option<HeaderLook>) -> Result<Self> {
        let base_name = Self::base_name(vm, ft, look);
        let base = vm.named(ft, base_name).ok_or("mode-line face required")?;
        Ok(Self { key, base_name, palette: vec![ft.face(base)], by_name: Vec::with_capacity(8), colors: Vec::with_capacity(8), dimmed: vec![] })
    }
    fn resolve(&mut self, vm: &Vm, ft: &super::super::FaceTable, name: &str) -> Option<FaceHandle> {
        if let Some((_, h)) = self.by_name.iter().find(|(n, _)| n == name) { return *h; }
        let h = vm.band_face(ft, name, self.base_name).and_then(|f| append_face(&mut self.palette, ft.face(f)));
        self.by_name.push((name.to_owned(), h));
        h
    }
    pub(super) fn name_of(&self, handle: FaceHandle) -> Option<&String> {
        self.by_name.iter().find_map(|(n, h)| (*h == Some(handle)).then_some(n))
    }
    pub(super) fn color(&mut self, vm: &Vm, ft: &super::super::FaceTable, name: &str) -> Option<([u8; 3], [u8; 3])> {
        if let Some((_, c)) = self.colors.iter().find(|(n, _)| n == name) { return *c; }
        let c = vm.band_face(ft, name, self.base_name).map(|h| { let f = ft.face(h); (f.foreground, f.background) });
        self.colors.push((name.to_owned(), c));
        c
    }
    /// HANDLE's face with its foreground `DIM_PERCENT` of the way to the
    /// band's background: a header line's own colours, kept recognisable,
    /// receding off the active pane.
    pub(super) fn dimmed(&mut self, handle: FaceHandle) -> FaceHandle {
        if let Some(&(_, d)) = self.dimmed.iter().find(|(h, _)| *h == handle) { return d; }
        let background = self.palette[0].background;
        let Some(face) = self.palette.get(handle.0 as usize) else { return handle };
        let face = Face { foreground: blend(face.foreground, background, DIM_PERCENT), ..face.clone() };
        let Some(d) = append_face(&mut self.palette, face) else { return handle };
        self.dimmed.push((handle, d));
        d
    }
    /// A pill on BG's background, its text in FG's foreground where given;
    /// with none, each of its runs keeps its own face's.
    pub(super) fn pill(&mut self, vm: &Vm, ft: &super::super::FaceTable, bg: &str, fg: Option<&str>) -> Option<Pill> {
        let (_, background) = self.color(vm, ft, bg)?;
        let foreground = fg.and_then(|n| self.color(vm, ft, n)).map(|(f, _)| f);
        Some(Pill { background, radius: PILL_RADIUS, foreground, border: None })
    }
}

/// How far `BarFaces::dimmed` moves a foreground toward the background.
const DIM_PERCENT: u16 = 45;

/// FROM moved PERCENT of the way to TO, per channel.
fn blend(from: [u8; 3], to: [u8; 3], percent: u16) -> [u8; 3] {
    std::array::from_fn(|i| {
        let (a, b) = (i32::from(from[i]), i32::from(to[i]));
        u8::try_from(a + ((b - a) * i32::from(percent) + if b >= a { 50 } else { -50 }) / 100).unwrap_or(u8::MAX)
    })
}

type ProcKey = (u64, u64, (u64, u64));
type SlowKey = (u64, u64, u64, u64, usize);
type MajorKey = (u64, u64, u64, u64, u64, u64);
type ProcessKey = (u64, u64, u64, ProcKey, u64, u64);
/// Foreground and background, as RGB.
type ColorPair = ([u8; 3], [u8; 3]);

#[derive(Default)]
pub(super) struct SlowCache {
    pub(super) global_mode: Option<(SlowKey, Band)>, pub(super) minor_modes: Option<(SlowKey, Band)>,
    pub(super) major_mode: Option<(MajorKey, Band)>,
    pub(super) process: Option<(ProcessKey, Band)>,
    pub(super) header_line: Option<(super::embed::LineKey, Band)>,
}
impl SlowCache {
    /// Its bands by the index a click piece names (`ClickPiece::Band`): 0
    /// `global-mode`, 1 `minor-modes`, 2 `major-mode`, 3 `process`, 4 `header-line`.
    pub(super) fn bands(&self) -> [Option<&Band>; 5] {
        [self.global_mode.as_ref().map(|x| &x.1), self.minor_modes.as_ref().map(|x| &x.1), self.major_mode.as_ref().map(|x| &x.1),
         self.process.as_ref().map(|x| &x.1), self.header_line.as_ref().map(|x| &x.1)]
    }
}

/// A header's renderer state, kept with its record (`HeaderRecord`): its
/// compiled spec and icons and the keys they were compiled under, its
/// faces, its expanded mode-line constructs and its click record.
pub(crate) struct BarState {
    pub(super) spec_epoch: super::spec::SpecKey, pub(super) spec: Vec<BarItem>, pub(super) icon_epoch: u64, pub(super) icons: [String; 7],
    faces: Option<BarFaces>, pub(super) slow: SlowCache, pub(super) click: ClickRecord,
    /// A pane header's look; none for a mode line's text.
    pub(super) look: Option<HeaderLook>,
}
impl Default for BarState {
    fn default() -> Self {
        Self { spec_epoch: (u64::MAX, (u64::MAX, u64::MAX), false), spec: vec![], icon_epoch: u64::MAX,
               icons: Default::default(), faces: None, slow: SlowCache::default(), click: ClickRecord::None, look: None }
    }
}

/// A pane header's text as expanded, before it is placed: its characters
/// in faces indexing FACES, on FACE's background, and its marks.
#[derive(Clone)]
pub(crate) struct HeaderBand {
    pub(super) text: TextSlice,
    pub(super) face: FaceHandle,
    pub(super) faces: Vec<Face>,
    pub(super) marks: BandMarks,
}

/// The inputs and output palette for one expansion. OWNER and BUFFER
/// are updated by `cached_band` when Lisp moves either during collection.
pub(super) struct Render<'a> {
    pub(super) owner: Value,
    pub(super) buffer: Value,
    pub(super) window: u64,
    pub(super) columns: usize,
    pub(super) look: Option<HeaderLook>,
    pub(super) table: &'a TableRef,
    pub(super) palette: BarFaces,
    pub(super) slow: &'a mut SlowCache,
    pub(super) embedded: bool,
    pub(super) left: usize,
    pub(super) right_text: bool,
    icons: &'a [String; 7],
    proc_key: ProcKey,
    indicators: Indicators,
    rule: Option<WidthRule>,
}

pub(super) struct PieceOut { pub(super) text: String, pub(super) runs: Vec<FaceRun>, width: usize, pub(super) name: Option<String>, pill: Option<Pill>, priority: Option<i64>, pub(super) clicks: Vec<ClickPiece> }
impl PieceOut {
    pub(super) fn new(name: Option<String>, priority: Option<i64>) -> Self {
        Self { text: String::new(), runs: vec![], width: 0, name, pill: None, priority, clicks: vec![] }
    }
    /// One unnamed blank, a column wide.
    pub(super) fn blank() -> Self { let mut blank = Self::new(None, None); blank.push_plain(" ", None); blank.width = 1; blank }
    fn push_plain(&mut self, t: &str, f: Option<FaceHandle>) {
        if t.is_empty() { return; }
        let a = self.text.len();
        self.text.push_str(t);
        if let Some(face) = f { self.runs.push(FaceRun { bytes: a..self.text.len(), face }); }
        self.clicks.push(ClickPiece::Plain(self.text.len() - a));
    }

    /// OTHER's text, runs and clicks after its own.
    fn append(&mut self, other: PieceOut) {
        let at = self.text.len();
        self.text.push_str(&other.text);
        self.runs.extend(other.runs.into_iter().map(|r| FaceRun { bytes: r.bytes.start + at..r.bytes.end + at, face: r.face }));
        self.clicks.extend(other.clicks);
    }

    /// How many blanks open its text where it opens a band's right side:
    /// those its first plain pieces hold, none on a pill.
    fn opening_blank(&self) -> usize {
        if self.pill.is_some() { return 0; }
        let blank = self.text.len() - self.text.trim_start_matches(' ').len();
        let mut plain = 0;
        for c in &self.clicks { match c { ClickPiece::Plain(n) if plain < blank => plain += n, _ => break } }
        blank.min(plain)
    }

    /// Its text cut to MAX columns under RULE (`ellipsis_cut`), an
    /// ellipsis in FACE the last: a long process status never fills a
    /// header.
    pub(super) fn cap(&mut self, max: usize, face: Option<FaceHandle>, rule: Option<&WidthRule>) {
        self.cut(ellipsis_cut(&self.text, max, rule, 55), face);
    }

    /// Its text, a header line, cut to MAX columns under RULE after its
    /// last whole segment that fits (`segment_cut`).
    pub(super) fn cap_segments(&mut self, max: usize, face: Option<FaceHandle>, rule: Option<&WidthRule>) {
        self.cut(segment_cut(&self.text, max, rule), face);
    }

    /// Its text, runs and clicks cut at byte CUT, an ellipsis in FACE after
    /// them where ELLIPSIS says.
    fn cut(&mut self, (cut, ellipsis): (usize, bool), face: Option<FaceHandle>) {
        if cut == self.text.len() { return; }
        self.text.truncate(cut);
        self.runs.retain_mut(|r| { r.bytes.end = r.bytes.end.min(cut); r.bytes.start < r.bytes.end });
        let mut at = 0;
        self.clicks = self.clicks.iter().filter_map(|&c| {
            let kept = c.len().min(cut.saturating_sub(at));
            at += c.len();
            (kept > 0).then(|| c.cut(kept))
        }).collect();
        if ellipsis { self.push_plain("…", face); }
    }
}

/// The most characters the `process` segment shows.
const PROCESS_MAX: usize = 24;

/// A region of LINES lines and CHARS characters as the `selection` segment
/// shows it: `42c` within a line, `4L 326c` across lines.
fn selection_text(lines: usize, chars: usize) -> String {
    if lines > 1 { format!("{lines}L {chars}c") } else { format!("{chars}c") }
}

fn strip_vc_backend(vc: &str) -> &str {
    let s = vc.trim();
    let i = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    if i > 0 && s.as_bytes().get(i).is_some_and(|b| matches!(b, b'-' | b':' | b'@' | b'!' | b'?')) { &s[i + 1..] } else { s }
}

pub(super) fn kept_pieces(pieces: &[PieceOut], columns: usize) -> Vec<bool> {
    let mut width: usize = pieces.iter().map(|p| p.width).sum();
    let mut keep = vec![true; pieces.len()];
    if width > columns {
        let mut ranked: Vec<(i64, usize)> = pieces.iter().enumerate().filter_map(|(i, p)| Some((p.priority?, i))).collect();
        ranked.sort_by_key(|&(prio, i)| (prio, std::cmp::Reverse(i)));
        for (_, i) in ranked { if width <= columns { break; } keep[i] = false; width -= pieces[i].width; }
    }
    keep
}

/// The PIECES COLUMNS keep (`kept_pieces`) as one band in PALETTE, and
/// what a click on each byte reads; the first shown after `right-align`
/// without its opening blanks (`PieceOut::opening_blank`), so the right
/// side starts at its text whatever was dropped before it.
fn assemble(pieces: &[PieceOut], columns: usize, palette: Vec<Face>) -> (HeaderBand, Vec<ClickPiece>) {
    let keep = kept_pieces(pieces, columns);
    let (mut utf8, mut face_runs, mut segments, mut clicks) = (String::with_capacity(96), Vec::with_capacity(12), Vec::with_capacity(pieces.len()), Vec::with_capacity(pieces.len()));
    let mut opening = false;
    for (i, p) in pieces.iter().enumerate() {
        if !keep[i] || p.text.is_empty() { continue; }
        let align = p.name.as_deref() == Some("right-align");
        let skip = if opening && !align { p.opening_blank() } else { 0 };
        opening = align || (opening && p.text.len() == skip);
        if skip == p.text.len() { continue; }
        let at = utf8.len();
        utf8.push_str(&p.text[skip..]);
        face_runs.extend(p.runs.iter().filter(|r| r.bytes.end > skip)
            .map(|r| FaceRun { bytes: r.bytes.start.max(skip) - skip + at..r.bytes.end - skip + at, face: r.face }));
        if let Some(name) = &p.name { segments.push(Segment { bytes: at..utf8.len(), name: name.clone(), pill: p.pill }); }
        let mut left = skip;
        clicks.extend(p.clicks.iter().filter_map(|&c| {
            let cut = left.min(c.len());
            left -= cut;
            (c.len() > cut).then(|| c.cut(c.len() - cut))
        }));
    }
    (HeaderBand { text: TextSlice { extends: vec![], utf8, face_runs, raw: vec![] }, face: FaceHandle(0), faces: palette,
                  marks: BandMarks { segments, icons: vec![] } }, clicks)
}

/// The items a band of LOOK renders from SPEC: a mode line's all; a
/// pane header's but the frame-wide ones unless it is their host, the
/// active pane's header or, where that has none, another's that holds them
/// for it then (`HeaderLook::host`) whatever its own segments name.
fn header_items(spec: &[BarItem], look: Option<HeaderLook>) -> impl Iterator<Item = &BarItem> {
    static FRAME_WIDE: [BarItem; 2] = [BarItem::Builtin(Builtin::State, None), BarItem::Builtin(Builtin::GlobalMode, None)];
    let host = look.is_none_or(|l| l.host);
    let borrowed = look.is_some_and(|l| l.host && !l.active);
    let has = move |b: Builtin| spec.iter().any(|i| matches!(i, BarItem::Builtin(x, _) if *x == b));
    let extra = FRAME_WIDE.iter().filter(move |w| borrowed && matches!(w, BarItem::Builtin(b, _) if !has(*b)));
    spec.iter().filter(move |i| host || !i.frame_wide()).chain(extra)
}

fn humanise_mode_name(form: Form) -> Form {
    let Form::List(mut items) = form else { return form };
    match items.first() {
        Some(Form::Sym(s)) if s == "lexical-binding" && items.len() >= 2 => { items[1] = Form::String(String::new()); Form::List(items) }
        Some(Form::Sym(s)) if s == ":eval" => Form::List(items),
        Some(Form::Sym(s)) if s == ":propertize" && items.len() >= 2 => { items[1] = humanise_mode_name(std::mem::replace(&mut items[1], Form::Sym("nil".into()))); Form::List(items) }
        _ => Form::List(items.into_iter().map(humanise_mode_name).collect()),
    }
}

impl Vm {
    #[inline] pub(super) fn sym_str(&self, v: Value) -> Option<&str> { (v.tag() == 7).then(|| v.index(7).ok()).flatten().and_then(|i| self.symbol_names.get(i.saturating_sub(1)).map(String::as_str)) }
    #[inline] pub(super) fn known_var(&mut self, k: Known) -> Value { let s = self.known_slot(k); self.var(s) }
    #[inline] pub(super) fn bar_var(&mut self, slot: usize, buf: Value) -> Result<Value> { if buf == self.buffer_cell() { self.variable_value(slot) } else { self.value_in_buffer(slot, buf) } }
    #[inline] pub(super) fn bar_known(&mut self, k: Known, buf: Value) -> Result<Value> { let s = self.known_slot(k); self.bar_var(s, buf) }
    #[inline] pub(super) fn bar_known_on(&mut self, k: Known, buf: Value) -> Result<bool> { Ok(!matches!(self.bar_known(k, buf)?, Value::NIL | Value::UNBOUND)) }

    #[inline] pub(super) fn effective_recursive_depth(&mut self) -> usize {
        let raw = self.known_var(Known::RomacsCommandLoopLevel).index_value().unwrap_or(0);
        let ignored = self.known_var(Known::RomacsPaneHeaderIgnoreRecursiveDepth).index_value().unwrap_or(0);
        raw.saturating_sub(ignored)
    }

    fn append_lisp_str(&mut self, val: Value, def: Option<FaceHandle>, bar: &mut Render<'_>, out: &mut PieceOut) -> Result<usize> {
        let (out, runs) = (&mut out.text, &mut out.runs);
        let Some(Object::String(s)) = self.object_if(val) else { return Ok(0) };
        let has_props = s.properties.has_intervals();
        let bytes = self.string_bytes(val)?;
        if bytes.is_empty() { return Ok(0); }
        let (start, valid_utf8) = (out.len(), std::str::from_utf8(&bytes).is_ok());
        out.push_str(&String::from_utf8_lossy(&bytes));
        let end = out.len();
        if !has_props || !valid_utf8 { if let Some(f) = def { runs.push(FaceRun { bytes: start..end, face: f }); } return Ok(end - start); }
        let face_key = crate::store_val::store_key(self.intern_property_key("face"));
        let named: Vec<(usize, usize, Option<String>)> = match self.object_if(val) {
            Some(Object::String(s)) => s.properties.runs().iter(0..bytes.len()).map(|(r, set)| (
                start + r.start, start + r.end,
                set.get(face_key).map(|p| self.store_pool.resolve(&p.value)).and_then(|v| self.ml_face_name(v)),
            )).collect(),
            _ => vec![],
        };
        let ft = self.face_table(bar.table);
        for (b0, b1, name) in named {
            if b0 < b1 && let Some(face) = name.as_deref().and_then(|n| bar.palette.resolve(self, ft, n)).or(def) { runs.push(FaceRun { bytes: b0..b1, face }); }
        }
        Ok(end - start)
    }

    /// BAND's text onto OUT, its runs in its own faces, and in
    /// DEF where no run of its own names a face.
    fn append_band(&self, band: &Band, def: Option<FaceHandle>, bar: &mut Render<'_>, out: &mut PieceOut) {
        let ft = self.face_table(bar.table);
        let (out, runs) = (&mut out.text, &mut out.runs);
        let base = out.len();
        out.push_str(&band.text);
        let mut own: Vec<(std::ops::Range<usize>, FaceHandle)> = band.runs.iter()
            .filter_map(|(r, name)| (r.start < r.end).then(|| bar.palette.resolve(self, ft, name)).flatten().map(|face| (r.clone(), face))).collect();
        own.sort_by_key(|(r, _)| r.start);
        let mut at = 0;
        for (r, face) in own {
            if let Some(def) = def && at < r.start { runs.push(FaceRun { bytes: base + at..base + r.start, face: def }); }
            let start = r.start.max(at);
            if start < r.end { runs.push(FaceRun { bytes: base + start..base + r.end, face }); }
            at = at.max(r.end);
        }
        if let Some(def) = def && at < band.text.len() { runs.push(FaceRun { bytes: base + at..base + band.text.len(), face: def }); }
    }

    pub(super) fn cached_band<K: PartialEq + Copy>(&mut self, slot: &mut Option<(K, Band)>, key: K, owner: &mut Value, buf: &mut Value, columns: usize,
                                        form: impl FnOnce(&mut Vm, Value) -> Result<Option<Form>>) -> Result<Band> {
        if let Some((k, band)) = slot && *k == key { self.display_state.stats.pieces_reused += 1; return Ok(band.clone()); }
        let stack = self.slot("#:vm2-pane-header-root-stack");
        let pair = self.alloc_cons(*owner, *buf);
        let prev = match self.var(stack) { Value::UNBOUND => Value::NIL, v => v };
        let pushed = self.alloc_cons(pair, prev);
        self.set_var(stack, pushed);
        let outcome = (|| {
            let b = self.cons_pair(self.cons_pair(self.var(stack))?.0)?.1;
            match form(self, b)? {
                Some(fmt) => { let (o, b) = self.cons_pair(self.cons_pair(self.var(stack))?.0)?; self.window_line(o, b, columns, |vm, st| vm.mode_line_expand(&fmt, st, Target::Bar)) }
                None => Ok(Band::new(Target::Display, &[], 0, self.buffer_width_rule(b)?)),
            }
        })();
        if let Ok((top, rest)) = self.cons_pair(self.var(stack)) {
            self.set_var(stack, if rest == Value::NIL { Value::UNBOUND } else { rest });
            if let Ok((o, b)) = self.cons_pair(top) { (*owner, *buf) = (o, b); }
        }
        let band = outcome?;
        *slot = Some((key, band.clone()));
        Ok(band)
    }

    fn global_mode_form(&mut self, buf: Value) -> Result<Option<Form>> {
        let (misc, gms, modes) = (self.bar_known(Known::ModeLineMiscInfo, buf)?, self.bar_known(Known::GlobalModeString, buf)?, self.bar_known(Known::ModeLineModes, buf)?);
        let (gnu_modes, gnu_misc) = (self.known_var(Known::RomacsPaneHeaderGnuModes), self.known_var(Known::RomacsPaneHeaderGnuMisc));
        let mut items: Vec<Form> = vec![];
        let mut cur = modes;
        while let Ok((elt, tail)) = self.cons_pair(cur) {
            let mut m = gnu_modes;
            let mut skip = self.str_view(elt).is_some_and(|s| matches!(s.bytes(), b"" | b" "));
            while !skip && let Ok((h, t)) = self.cons_pair(m) { if h == elt { skip = true; } m = t; }
            if !skip { items.push(self.mode_line_form(elt)); }
            cur = tail;
        }
        if !matches!(misc, Value::NIL | Value::UNBOUND) { if !(matches!(gms, Value::NIL | Value::UNBOUND) && misc == gnu_misc) { items.push(self.mode_line_form(misc)); } }
        else if !matches!(gms, Value::NIL | Value::UNBOUND) { items.push(Form::Sym("global-mode-string".into())); }
        Ok((!items.is_empty()).then(|| Form::List(std::iter::once(Form::String(String::new())).chain(items).collect())))
    }

    /// BAND after PREFIX onto OUT, in DEF where it names no face, clicked as
    /// CLICK of its length.
    pub(super) fn push_cached_band(&self, band: &Band, prefix: &str, def: Option<FaceHandle>,
                                   click: fn(usize) -> ClickPiece, bar: &mut Render<'_>, out: &mut PieceOut) {
        if band.text.is_empty() { return; }
        out.push_plain(prefix, None);
        self.append_band(band, def, bar, out);
        out.clicks.push(click(band.text.len()));
    }

    fn push_vc(&mut self, bar: &mut Render<'_>, out: &mut PieceOut) -> Result<()> {
        let vc = self.bar_known(Known::VcMode, bar.buffer)?;
        let Some(s) = self.str_view(vc) else { return Ok(()) };
        let branch = strip_vc_backend(&String::from_utf8_lossy(s.bytes())).to_owned();
        if branch.is_empty() { return Ok(()); }
        let dim = bar.palette.resolve(self, self.face_table(bar.table), "romacs-pane-header-dim");
        out.push_plain("  ", None);
        let icon = &bar.icons[ICON_BRANCH];
        if !icon.is_empty() { out.push_plain(&format!("{icon} "), dim); }
        out.text.push_str(&branch);
        out.clicks.push(ClickPiece::Var(self.known_slot(Known::VcMode), branch.len()));
        Ok(())
    }

    /// The process status in DIM where it names no face.
    fn push_process(&mut self, bar: &mut Render<'_>, dim: Option<FaceHandle>, out: &mut PieceOut) -> Result<()> {
        let val = self.bar_known(Known::ModeLineProcess, bar.buffer)?;
        if matches!(val, Value::NIL | Value::UNBOUND) {
            let process = crate::prim::Leaf::new(self).buffer_process(bar.buffer);
            if process != Value::NIL && let Ok(status) = crate::prim::Leaf::new(self).process_status(process)
                && let Some(name) = self.sym_str(status) {
                out.push_plain(&format!(":{name}"), dim);
            }
        } else if let Some(s) = self.str_view(val) && !s.bytes().contains(&b'%') {
            let n = self.append_lisp_str(val, dim, bar, out)?;
            if n > 0 { out.clicks.push(ClickPiece::Plain(n)); }
        } else {
            let key = (bar.window, bar.buffer.0, val.0, bar.proc_key, self.mode_line_stamp(bar.buffer), self.gc.stats.collections);
            let band = self.cached_band(&mut bar.slow.process, key, &mut bar.owner, &mut bar.buffer, bar.columns,
                |vm, b| { let v = vm.bar_known(Known::ModeLineProcess, b)?; Ok(Some(vm.mode_line_form(v))) })?;
            self.push_cached_band(&band, "", dim, |n| ClickPiece::Band(3, n), bar, out);
        }
        let rule = (!out.text.is_ascii() || out.text.len() > PROCESS_MAX).then(|| self.buffer_width_rule(bar.buffer)).transpose()?;
        out.cap(PROCESS_MAX, dim, rule.as_ref());
        Ok(())
    }

    /// A segment that reads Lisp state. A cached expansion may collect and
    /// replace both of the rooted window and buffer values in BAR.
    fn render_builtin_meta(&mut self, which: Builtin, bar: &mut Render<'_>, out: &mut PieceOut) -> Result<()> {
        let active = bar.look.is_none_or(|look| look.active);
        let name = if active { "romacs-pane-header-dim" } else { "romacs-pane-header-dim-inactive" };
        let dim = bar.palette.resolve(self, self.face_table(bar.table), name);
        match which {
            Builtin::Vc => self.push_vc(bar, out)?,
            Builtin::MajorMode => self.push_mode_name(" ", None, |n| ClickPiece::Band(2, n), bar, out)?,
            Builtin::Process => self.push_process(bar, dim, out)?,
            Builtin::GlobalMode | Builtin::MinorModes => {
                let key = (bar.window, bar.buffer.0, self.mode_line_stamp(bar.buffer), self.gc.stats.collections, bar.columns);
                if which == Builtin::GlobalMode {
                    let band = self.cached_band(&mut bar.slow.global_mode, key, &mut bar.owner, &mut bar.buffer, bar.columns, Self::global_mode_form)?;
                    self.push_cached_band(&band, "", None, |n| ClickPiece::Band(0, n), bar, out);
                } else {
                    let band = self.cached_band(&mut bar.slow.minor_modes, key, &mut bar.owner, &mut bar.buffer, bar.columns,
                        |_, _| Ok(Some(Form::List(vec![Form::String(String::new()), Form::String(" ".into()), Form::Sym("minor-mode-alist".into())]))))?;
                    self.push_cached_band(&band, "", None, |n| ClickPiece::Band(1, n), bar, out);
                }
            }
            Builtin::HeaderLine => self.push_header_line(bar, if active { None } else { dim }, out)?,
            _ => {}
        }
        Ok(())
    }

    /// A string mode name shows as-is. Other constructs, such as
    /// `emacs-lisp-mode`'s list, expand once without the binding suffix.
    fn push_mode_name(&mut self, prefix: &str, def: Option<FaceHandle>, click: fn(usize) -> ClickPiece,
                      bar: &mut Render<'_>, out: &mut PieceOut) -> Result<()> {
        let val = self.bar_known(Known::ModeName, bar.buffer)?;
        if matches!(self.object_if(val), Some(Object::String(_))) {
            out.push_plain(prefix, None);
            let n = self.append_lisp_str(val, def, bar, out)?;
            if n > 0 { out.clicks.push(click(n)); }
        } else if !matches!(val, Value::NIL | Value::UNBOUND) {
            let lex = self.bar_known(Known::LexicalBinding, bar.buffer)?.0;
            let key = (bar.window, bar.buffer.0, val.0, lex, self.mode_line_stamp(bar.buffer), self.gc.stats.collections);
            let band = self.cached_band(&mut bar.slow.major_mode, key, &mut bar.owner, &mut bar.buffer, bar.columns,
                |vm, b| { let v = vm.bar_known(Known::ModeName, b)?; Ok(Some(humanise_mode_name(vm.mode_line_form(v)))) })?;
            self.push_cached_band(&band, prefix, def, click, bar, out);
        }
        Ok(())
    }

    /// The faces a band of LOOK starts from: KEPT while they are its table's
    /// at its face key on the same base face.
    fn bar_faces(&mut self, kept: Option<BarFaces>, table: &TableRef, face_key: (u64, u64), look: Option<HeaderLook>) -> Result<BarFaces> {
        let ft = self.face_table(table);
        let base = BarFaces::base_name(self, ft, look);
        Ok(match kept { Some(f) if f.key == face_key && f.base_name == base => f, _ => BarFaces::for_table(self, ft, face_key, look)? })
    }

    /// The `tab` segment, each part in its own face: the mode's icon in a
    /// calm one (`romacs-pane-header-icon`, its colour reserved for real
    /// badges), the buffer's name cut in its middle to fit
    /// (`romacs-pane-header-tab`), its read-only or modified glyph and its
    /// narrowing (`romacs-pane-header-dim`, `romacs-pane-header-modified`),
    /// and its mode's name (`romacs-pane-header-dim`) two spaces after,
    /// unless it only repeats the buffer's name; each in its `-inactive`
    /// variant off the active pane. Beside an embedded header line the
    /// whole tab keeps to `embedded_name_budget`.
    /// A clean buffer shows no glyph. In the `pill` style on a pill of the
    /// tab face's background, which colours none of them. A floating tab
    /// (`float.rs`) names no mode, no read-only state (a page or a document
    /// always is), keeps its name short, its name in the band's own face,
    /// `romacs-pane-header-float` as its row was measured
    /// (`float_header_height`), never that face again over itself, and
    /// leaves its blanks and its pill to the floating header's
    /// (`float_pieces`, `float_marks`).
    fn push_tab(&mut self, bar: &mut Render<'_>, out: &mut PieceOut) -> Result<()> {
        let look = bar.look.unwrap_or_default();
        let icons = bar.icons;
        let names = if look.active {
            ["romacs-pane-header-tab", "romacs-pane-header-icon", "romacs-pane-header-dim", "romacs-pane-header-modified"]
        } else {
            ["romacs-pane-header-tab-inactive", "romacs-pane-header-icon-inactive", "romacs-pane-header-dim-inactive", "romacs-pane-header-modified-inactive"]
        };
        let ft = self.face_table(bar.table);
        let [name, icon, dim, modified] = names.map(|n| bar.palette.resolve(self, ft, n));
        let name = if look.floating() { Some(FaceHandle(0)) } else { name };
        out.pill = (look.shape == HeaderShape::Pill).then(|| bar.palette.pill(self, ft, names[0], None)).flatten();
        let glyph = self.bar_known(Known::RomacsPaneHeaderModeIcon, bar.buffer)?;
        let glyph = self.str_view(glyph).map(|g| String::from_utf8_lossy(g.bytes()).into_owned()).unwrap_or_default();
        let state = match bar.indicators.status {
            BufferStatus::ReadOnly if !look.floating() => Some((&icons[ICON_READ_ONLY], dim)),
            BufferStatus::Modified => Some((&icons[ICON_MODIFIED], modified)),
            _ => None,
        }.filter(|(g, _)| !g.is_empty());
        let narrow = bar.indicators.narrow.then_some(&icons[ICON_NARROW]);
        let mut mode = PieceOut::new(None, None);
        self.push_mode_name("", dim, ClickPiece::ModeName, bar, &mut mode)?;
        let full = self.buffer_state(bar.buffer)?.name.clone().unwrap_or_default();
        let mut fixed = format!("  {glyph}");
        for g in [state.map(|(g, _)| g), narrow].into_iter().flatten() { fixed.push(' '); fixed.push_str(g); }
        let (limit, show_mode) = self.tab_budget(bar, &full, &fixed, mode.text.trim())?;
        let blank = if look.floating() { "" } else { " " };
        out.push_plain(blank, None);
        out.push_plain(&glyph, icon);
        let shown = self.shown_buffer_name(&full, limit, bar.buffer, &mut bar.rule)?;
        if !shown.is_empty() {
            let at = out.text.len();
            out.text.push_str(&shown);
            if let Some(face) = name { out.runs.push(FaceRun { bytes: at..out.text.len(), face }); }
            out.clicks.push(ClickPiece::BufferName(shown.len()));
        }
        if let Some((glyph, face)) = state { out.push_plain(" ", None); out.push_plain(glyph, face); }
        if let Some(glyph) = narrow { out.push_plain(" ", None); out.push_plain(glyph, dim); }
        if show_mode {
            out.push_plain("  ", None);
            out.append(mode);
        }
        out.push_plain(blank, None);
        Ok(())
    }

    /// Columns left for the name and whether the mode still fits.
    fn tab_budget(&mut self, bar: &mut Render<'_>, full: &str, fixed: &str, label: &str) -> Result<(usize, bool)> {
        let look = bar.look.unwrap_or_default();
        let mut show_mode = !look.floating() && !label.is_empty() && !label.eq_ignore_ascii_case(full.trim_matches('*').trim());
        if !(fixed.is_ascii() && full.is_ascii()) && bar.rule.is_none() { bar.rule = Some(self.buffer_width_rule(bar.buffer)?); }
        let limit = if bar.embedded {
            let mode_cols = if show_mode { 2 + text_columns(label, bar.rule.as_ref()) } else { 0 };
            let (limit, keep_mode) = embedded_name_budget(bar.columns, text_columns(fixed, bar.rule.as_ref()), text_columns(full, bar.rule.as_ref()), mode_cols);
            show_mode &= keep_mode;
            limit
        } else if look.floating() { super::float::float_name_limit(bar.columns) } else { (bar.columns / 2).max(8) };
        Ok((limit, show_mode))
    }

    /// NAME cut to `romacs-pane-header-name-width` columns, and to at most
    /// LIMIT, its columns under BUF's width rule, kept in RULE once read: a
    /// special or prose name (`*agent: Romacs*`) at its end, its readable
    /// start kept; a file's in its middle, its extension kept.
    fn shown_buffer_name<'a>(&mut self, name: &'a str, limit: usize, buf: Value, rule: &mut Option<WidthRule>) -> Result<Cow<'a, str>> {
        let max_w = self.known_var(Known::RomacsPaneHeaderNameWidth).index_value().unwrap_or(48);
        let width = max_w.min(limit);
        if (!name.is_ascii() || name.len() > width) && rule.is_none() { *rule = Some(self.buffer_width_rule(buf)?); }
        let cut = if name.starts_with('*') || name.contains(' ') { end_cut } else { middle_cut };
        Ok(cut(name, width, rule.as_ref()))
    }

    /// A pane header's band for WINDOW at COLUMNS, from STATE's spec under
    /// its look, keeping its faces and click record in STATE; and the face
    /// of its hairline (`PaneHeaderSnapshot::rule`).
    pub(super) fn render_header_band(&mut self, state: &mut BarState, window: Value, columns: usize) -> Result<(HeaderBand, Option<FaceHandle>)> {
        let buf = self.window(window)?.buffer;
        let table = self.window_faces(window)?;
        let (pieces, mut faces) = self.render_native_pieces(state, window, buf, columns, &table)?;
        let pieces = if state.look.is_some_and(HeaderLook::floating) { super::float::float_pieces(pieces, columns) } else { pieces };
        let ft = self.face_table(&table);
        let rule = state.look
            .map(|_| ["romacs-pane-header-rule", "romacs-pane-border"].iter().find_map(|n| faces.resolve(self, ft, n)).unwrap_or(FaceHandle(0)));
        let (mut band, clicks) = assemble(&pieces, columns, faces.palette.clone());
        if state.look.is_some_and(HeaderLook::floating) {
            // One pill, outlined by its border alone: no face's box draws.
            for face in &mut band.faces { face.decor.boxed = None; }
            super::float::float_marks(&mut band.marks, band.text.utf8.len(), self.float_pill(&mut faces, ft));
        }
        (state.faces, state.click) = (Some(faces), ClickRecord::Native(clicks));
        Ok((band, rule))
    }

    /// The `buffer` segment or one of its parts (`mode-icon`,
    /// `buffer-name`, `narrow`, `modified`): `buffer` on a pill of
    /// `romacs-pane-header-tab`'s background.
    fn push_buf_part(&mut self, which: Builtin, bar: &mut Render<'_>, out: &mut PieceOut) -> Result<()> {
        let ft = self.face_table(bar.table);
        let [dim, modified] = ["romacs-pane-header-dim", "romacs-pane-header-modified"].map(|n| bar.palette.resolve(self, ft, n));
        if matches!(which, Builtin::Buffer | Builtin::ModeIcon) {
            if which == Builtin::Buffer {
                out.pill = bar.palette.pill(self, ft, "romacs-pane-header-tab", None);
                out.push_plain(" ", None);
            }
            let icon = self.bar_known(Known::RomacsPaneHeaderModeIcon, bar.buffer)?;
            let n = self.append_lisp_str(icon, None, bar, out)?;
            if n > 0 { out.clicks.push(ClickPiece::Plain(n)); }
        }
        if matches!(which, Builtin::Buffer | Builtin::BufferName) {
            let full = self.buffer_state(bar.buffer)?.name.clone().unwrap_or_default();
            let shown = self.shown_buffer_name(&full, usize::MAX, bar.buffer, &mut None)?;
            if !shown.is_empty() { out.text.push_str(&shown); out.clicks.push(ClickPiece::BufferName(shown.len())); }
        }
        if matches!(which, Builtin::Buffer | Builtin::Narrow) && bar.indicators.narrow {
            out.push_plain(&format!(" {}", bar.icons[ICON_NARROW]), dim);
        }
        if matches!(which, Builtin::Buffer | Builtin::Modified) {
            match bar.indicators.status {
                BufferStatus::ReadOnly => out.push_plain(&format!(" {}", bar.icons[ICON_READ_ONLY]), dim),
                BufferStatus::Modified => out.push_plain(&format!(" {}", bar.icons[ICON_MODIFIED]), modified),
                BufferStatus::Clean => out.push_plain(" ", None),
            }
        }
        Ok(())
    }

    fn render_builtin(&mut self, which: Builtin, rank: Option<i64>, bar: &mut Render<'_>) -> Result<PieceOut> {
        let &(name, _, priority) = BUILTINS.iter().find(|(_, x, _)| *x == which).unwrap_or(&("", Builtin::State, None));
        let mut out = PieceOut::new(Some(name.into()), rank.or(priority));
        let info = &bar.indicators;
        match which {
            Builtin::State if info.recording || info.overwrite || info.recursive > 0 => {
                let ft = self.face_table(bar.table);
                let face = bar.palette.resolve(self, ft, "romacs-pane-header-state");
                out.pill = bar.palette.pill(self, ft, "romacs-pane-header-state-pill", Some("romacs-pane-header-state-pill"));
                if info.recording { out.push_plain(&format!(" {} ", bar.icons[ICON_RECORD]), face); }
                if info.overwrite { out.push_plain(&format!(" {} ", bar.icons[ICON_OVERWRITE]), face); }
                if info.recursive > 0 {
                    let text = if info.recursive > 5 { " ... ".into() } else { format!(" {}{} ", "[".repeat(info.recursive), "]".repeat(info.recursive)) };
                    out.push_plain(&text, face);
                }
            }
            Builtin::Position => {
                let face = bar.palette.resolve(self, self.face_table(bar.table), "romacs-pane-header-dim");
                out.push_plain(&info.position, face);
            }
            Builtin::Selection => if let Some((lines, chars)) = info.region {
                let face = if bar.look.is_none_or(|look| look.active) { None }
                    else { bar.palette.resolve(self, self.face_table(bar.table), "romacs-pane-header-dim-inactive") };
                out.push_plain(&format!("  {} {}", bar.icons[ICON_REGION], selection_text(lines, chars)), face);
            },
            Builtin::Tab => self.push_tab(bar, &mut out)?,
            Builtin::Buffer | Builtin::ModeIcon | Builtin::BufferName | Builtin::Narrow | Builtin::Modified =>
                self.push_buf_part(which, bar, &mut out)?,
            Builtin::CentreAlign | Builtin::RightAlign => out.push_plain(" ", None),
            Builtin::State => {}
            other => self.render_builtin_meta(other, bar, &mut out)?,
        }
        Ok(out)
    }

    fn render_item(&mut self, item: &BarItem, bar: &mut Render<'_>) -> Result<PieceOut> {
        let mut out = match item {
            BarItem::Literal(s) => { let mut o = PieceOut::new(None, None); o.push_plain(s, None); o }
            BarItem::Var { name, slot, face, pill, pill_text, priority } => {
                let mut piece = PieceOut::new(Some(name.clone()), *priority);
                let def = face.as_deref().and_then(|n| bar.palette.resolve(self, self.face_table(bar.table), n));
                let val = self.bar_var(*slot, bar.buffer)?;
                let n = self.append_lisp_str(val, def, bar, &mut piece)?;
                if n > 0 {
                    piece.pill = pill.as_deref().and_then(|bg| bar.palette.pill(self, self.face_table(bar.table), bg, pill_text.as_deref()));
                    piece.clicks.push(ClickPiece::Var(*slot, n));
                }
                piece
            }
            BarItem::Builtin(which, rank) => self.render_builtin(*which, *rank, bar)?,
        };
        if !out.text.is_ascii() && bar.rule.is_none() { bar.rule = Some(self.buffer_width_rule(bar.buffer)?); }
        out.width = text_columns(&out.text, bar.rule.as_ref());
        Ok(out)
    }

    /// The pieces a band of STATE's look shows for OWNER's BUF at COLUMNS,
    /// one per item its spec renders (`header_items`), and their faces.
    pub(super) fn render_native_pieces(&mut self, state: &mut BarState, owner: Value, buf: Value, columns: usize,
                                      table: &TableRef) -> Result<(Vec<PieceOut>, BarFaces)> {
        let window = self.window(owner)?.id;
        let face_key = (self.display_state.face_revision, table.id());
        let proc_key = self.buffer_process_key(buf);
        self.sync_bar_spec(state)?;
        self.sync_bar_icons(state);
        let need_pos = state.spec.iter().any(|i| matches!(i, BarItem::Builtin(Builtin::Position, _)));
        let need_sel = state.spec.iter().any(|i| matches!(i, BarItem::Builtin(Builtin::Selection, _)));
        let [_, below] = self.window_dividers(owner)?;
        let text_height = self.window(owner)?.height.saturating_sub(below + self.window_tab_line_height(owner)?);
        let shows_line = header_items(&state.spec, state.look).any(|i| matches!(i, BarItem::Builtin(Builtin::HeaderLine, _)));
        let embedded = state.look.is_some() && shows_line && self.window_header_placement(owner)? == crate::window::HeaderPlacement::EmbedHeaderLine;
        let indicators = self.bar_indicators(owner, buf, text_height, need_pos, need_sel)?;
        let palette = self.bar_faces(state.faces.take(), table, face_key, state.look)?;
        let mut bar = Render {
            owner, buffer: buf, window, columns, look: state.look, table, palette, slow: &mut state.slow, embedded, left: 0,
            right_text: false, icons: &state.icons, proc_key, indicators, rule: None,
        };
        let mut pieces = Vec::with_capacity(state.spec.len() + 2);
        let mut right = false;
        let floating = bar.look.is_some_and(HeaderLook::floating);
        for item in header_items(&state.spec, bar.look) {
            let align = matches!(item, BarItem::Builtin(Builtin::RightAlign | Builtin::CentreAlign, _));
            // A floating header's alignment only parts its texts (`float_pieces`).
            if floating && align { pieces.push(PieceOut::new(None, None)); continue; }
            right |= align;
            let piece = self.render_item(item, &mut bar)?;
            if !right { bar.left += piece.width; }
            bar.right_text |= right && !align && !piece.text.trim().is_empty();
            pieces.push(piece);
        }
        Ok((pieces, bar.palette))
    }

    /// The segments of OWNER's pane header for BUF at COLUMNS as one line
    /// of text, as a mode line shows them (no look: every item, no pill).
    pub(super) fn render_native_bar_text(&mut self, owner: Value, buf: Value, columns: usize) -> Result<String> {
        let mut state = BarState::default();
        let table = self.window_faces(owner)?;
        let (pieces, faces) = self.render_native_pieces(&mut state, owner, buf, columns, &table)?;
        Ok(assemble(&pieces, columns, faces.palette).0.text.utf8)
    }
}

#[cfg(test)]
mod tests {
    use super::blend;

    #[test]
    fn a_dimmed_colour_is_its_blend() {
        assert_eq!(blend([0, 100, 200], [100, 100, 0], 45), [45, 100, 110]);
        assert_eq!(blend([10, 10, 10], [10, 10, 10], 45), [10, 10, 10]);
    }
}
