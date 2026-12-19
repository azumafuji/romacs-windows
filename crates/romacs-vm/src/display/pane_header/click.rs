//! Pane header clicks: the string a click on a painted header reads, with
//! the projected `local-map', `keymap' and `help-echo' of its pieces and
//! the piece each character belongs to (`romacs-pane-header-piece'); and
//! the header's segments spliced into a mode line's band.
use super::mode_line::{self, Band, Target};
use super::headers::HeaderRecord;
use super::render::{BarState, HeaderBand, SlowCache, kept_pieces};
use romacs_display_protocol::px;
use romacs_layout_input::FaceHandle;
use crate::{coordinates::text_count, data::Object, store_val::StoreVal};
use std::ops::Range;
use crate::{Form, Known, Result, Value, Vm};

/// What a run of a header's bytes was made from, its length last: plain
/// text, the buffer's or the mode's name, a `:var` segment's string, or a
/// cached band (`SlowCache::bands`).
#[derive(Clone, Copy)]
pub(super) enum ClickPiece { Plain(usize), BufferName(usize), ModeName(usize), Var(usize, usize), Band(u8, usize) }

impl ClickPiece {
    /// How many of the header's bytes it covers.
    pub(super) fn len(self) -> usize {
        match self { Self::Plain(n) | Self::BufferName(n) | Self::ModeName(n) | Self::Var(_, n) | Self::Band(_, n) => n }
    }

    /// The same piece over its first N bytes; what it projects past them
    /// is cut too.
    pub(super) fn cut(self, n: usize) -> Self {
        match self {
            Self::Plain(_) => Self::Plain(n), Self::BufferName(_) => Self::BufferName(n), Self::ModeName(_) => Self::ModeName(n),
            Self::Var(slot, _) => Self::Var(slot, n), Self::Band(idx, _) => Self::Band(idx, n),
        }
    }
}

impl HeaderBand {
    /// Alignment markers reserve space but are not click targets.
    fn index_at(&self, width: u32, pad: f32, advances: &[f32], x: f64) -> Option<usize> {
        let places = self.marks.places(&self.text, px::of(width), pad, advances);
        let [_, centre, _, right, _] = self.marks.zones(&self.text);
        places.iter().enumerate().position(|(i, place)| {
            !centre.contains(&i) && !right.contains(&i)
                && place.is_some_and(|(at, width)| f64::from(at) <= x && x < f64::from(at + width))
        })
    }
}

impl Vm {
    /// Non-nil properties of SRC's visible prefix, shifted to their
    /// destination in the band or in its clickable string.
    fn click_spans<T>(&self, src: Value, offset: usize, len: usize,
                       project: impl Fn(romacs_store::Key, &StoreVal, Value) -> Option<T>) -> Vec<(Range<usize>, Vec<T>)> {
        let Some(Object::String(s)) = self.object_if(src) else { return vec![] };
        if !s.properties.has_intervals() { return vec![]; }
        s.properties.runs().iter(0..s.bytes().len().min(len)).filter_map(|(r, set)| {
            let span = offset + r.start..offset + r.end.min(len);
            let props: Vec<_> = set.props().iter().filter_map(|p| {
                let value = self.store_pool.resolve(&p.value);
                if value == Value::NIL { return None; }
                project(p.key, &p.value, value)
            }).collect();
            (!span.is_empty() && !props.is_empty()).then_some((span, props))
        }).collect()
    }

    fn piece_click_props(&mut self, buf: Value, clicks: &[ClickPiece], slow: &SlowCache, wanted: &'static [&'static str]) -> Vec<(Range<usize>, mode_line::Projected)> {
        if wanted.is_empty() { return vec![]; }
        let bands = slow.bands();
        let keys: Vec<_> = wanted.iter().map(|&n| (n, crate::store_val::store_key(self.intern_property_key(n)))).collect();
        let (mut out, mut at) = (vec![], 0usize);
        for &c in clicks {
            let n = match c {
                ClickPiece::Plain(n) | ClickPiece::ModeName(n) => n,
                ClickPiece::BufferName(n) => {
                    let map = self.known_var(Known::ModeLineBufferIdentificationKeymap);
                    if wanted.contains(&"local-map") && !matches!(map, Value::NIL | Value::UNBOUND) {
                        out.push((at..at + n, std::sync::Arc::new(vec![("local-map", std::sync::Arc::new(Form::Object(crate::handle::FormObject::new(self, map))))])));
                    }
                    n
                }
                ClickPiece::Var(variable, n) => {
                    if let Ok(src) = self.bar_var(variable, buf) {
                        let spans = self.click_spans(src, at, n, |key, _, value| {
                            keys.iter().find(|(_, id)| *id == key).map(|&(name, _)| (name, value))
                        });
                        for (range, properties) in spans {
                            let forms = properties.into_iter().map(|(name, v)| {
                                (name, std::sync::Arc::new(Form::Object(crate::handle::FormObject::new(self, v))))
                            }).collect();
                            out.push((range, std::sync::Arc::new(forms)));
                        }
                    }
                    n
                }
                ClickPiece::Band(idx, n) => {
                    if let Some(b) = bands.get(idx as usize).copied().flatten() {
                        for (r, props) in &b.props {
                            let ps: Vec<_> = props.iter().filter(|(name, _)| wanted.contains(name)).cloned().collect();
                            let (start, end) = (r.start.min(n), r.end.min(n));
                            if start < end && !ps.is_empty() { out.push((at + start..at + end, std::sync::Arc::new(ps))); }
                        }
                    }
                    n
                }
            };
            at += n;
        }
        out
    }

    /// Splice the selected window's pane header segments, rendered natively,
    /// into BAND, a mode line being expanded, without re-parsing
    /// `%`-constructs, keeping their faces and projected click properties.
    pub(in super::super) fn splice_native_bar(&mut self, band: &mut Band, state: &mode_line::SpecState, precision: i64,
                                    outer: Option<&mode_line::Propertize>) -> Result<i64> {
        let (win, buf) = (self.selected_window_value()?, self.buffer_cell());
        let cols = state.clip.unwrap_or_else(|| (self.window(win).map_or(0, |w| w.width) / self.window_state.column.max(1)).max(1) as usize);
        let table = self.window_faces(win)?;
        let mut local = BarState::default();
        let (pieces, faces) = self.render_native_pieces(&mut local, win, buf, cols, &table)?;
        let live_buf = self.buffer_cell();
        let keep = kept_pieces(&pieces, cols);
        let precision = usize::try_from(precision).ok().filter(|&n| n > 0);
        let mut written = 0;
        for (i, p) in pieces.iter().enumerate() {
            if !keep[i] || p.text.is_empty() || precision.is_some_and(|n| written >= n) { continue; }
            let limit = precision.and_then(|n| p.text.char_indices().nth(n - written)).map_or(p.text.len(), |(b, _)| b);
            let props = if band.target == Target::NoProp { vec![] } else { self.piece_click_props(live_buf, &p.clicks, &local.slow, band.projected) };
            let mut cuts: Vec<usize> = std::iter::once(0).chain(std::iter::once(limit))
                .chain(p.runs.iter().flat_map(|r| [r.bytes.start, r.bytes.end]))
                .chain(props.iter().flat_map(|(r, _)| [r.start, r.end]))
                .filter(|&b| b <= limit).collect();
            cuts.sort_unstable(); cuts.dedup();
            for w in cuts.windows(2) {
                let (a, b) = (w[0], w[1]);
                if a >= b { continue; }
                let face = p.runs.iter().find(|r| r.bytes.start <= a && a < r.bytes.end).and_then(|r| faces.name_of(r.face));
                let own_p = props.iter().find(|(r, _)| r.start <= a && a < r.end).map(|(_, pr)| pr);
                band.push_spliced(&p.text[a..b], outer, face, own_p);
            }
            written += p.text[..limit].chars().count();
        }
        Ok(text_count(written))
    }


    /// BAND, a header of BUF, as the string a
    /// click reads: each piece's click properties, and each character's
    /// `romacs-pane-header-piece`, its segment's name or, in the `tab`
    /// segment, `buffer-name` or `mode-name`.
    fn build_native_click(&mut self, buf: Value, band: &HeaderBand, slow: &SlowCache) -> Result<Value> {
        let text = &band.text.utf8;
        let (root, bslot) = (self.slot("#:vm2-click-str"), self.slot("#:vm2-click-buf"));
        self.set_var(bslot, buf);
        let s = self.make_lisp_string(text.as_bytes().to_vec(), !text.is_ascii());
        self.set_var(root, s);
        for segment in &band.marks.segments { self.put_piece(root, segment.bytes.clone(), &segment.name); }
        let bands = slow.bands();
        let mut at = 0usize;
        for &piece in &band.clicks {
            let n = match piece {
                ClickPiece::Plain(n) => n,
                ClickPiece::ModeName(n) => { self.put_piece(root, at..at + n, "mode-name"); n }
                ClickPiece::BufferName(n) => {
                    self.put_piece(root, at..at + n, "buffer-name");
                    let map = self.known_var(Known::ModeLineBufferIdentificationKeymap);
                    if !matches!(map, Value::NIL | Value::UNBOUND) {
                        let prop = crate::store_val::store_key(self.intern_property_key("local-map"));
                        let sv = self.store_pool.intern(map);
                        if let Ok(Object::String(st)) = self.object_mut(self.var(root)) {
                            let len = st.bytes().len();
                            st.properties.put_pairs(len, at..at + n, &[(prop, sv, romacs_store::Typed::None)], false);
                        }
                    }
                    n
                }
                ClickPiece::Var(variable, n) => {
                    let live_buf = self.var(bslot);
                    if self.live_buffer_value(live_buf) && let Ok(src) = self.bar_var(variable, live_buf) {
                        self.copy_click_props(root, at, n, src);
                    }
                    n
                }
                ClickPiece::Band(idx, n) => {
                    if let Some(b) = bands.get(idx as usize).copied().flatten() { self.apply_band_props(root, at, n, b, idx == super::embed::HEADER_LINE_BAND)?; }
                    n
                }
            };
            at += n;
        }
        self.set_var(bslot, Value::UNBOUND);
        Ok(self.replace_var(root, Value::UNBOUND))
    }

    /// Mark BYTES of the string in ROOT's slot as the piece NAME.
    fn put_piece(&mut self, root: usize, bytes: std::ops::Range<usize>, name: &str) {
        let (prop, piece) = (crate::store_val::store_key(self.intern_property_key("romacs-pane-header-piece")), Value::reference(self.slot(name) + 1, 7));
        let value = self.store_pool.intern(piece);
        if let Ok(Object::String(st)) = self.object_mut(self.var(root)) {
            let len = st.bytes().len();
            if bytes.start < bytes.end && bytes.end <= len { st.properties.put_pairs(len, bytes, &[(prop, value, romacs_store::Typed::None)], false); }
        }
    }

    /// `romacs--pane-header-string-at': the text of WINDOW's pane header as
    /// last painted, with the properties a click there reads, and the index
    /// of its character at X pixels from the header's left, `(STRING .
    /// INDEX)'; nil in its padding, a marker's room (the hairline's), or
    /// where WINDOW shows no header.
    pub(super) fn pane_header_string_at(&mut self, window: Value, x: f64) -> Result<Value> {
        let id = self.window(window)?.id;
        let Some(record) = self.pane_headers.0.remove(&id) else { return Ok(Value::NIL) };
        let outcome = self.header_click(window, x, &record);
        self.pane_headers.0.insert(id, record);
        outcome
    }

    fn header_click(&mut self, window: Value, x: f64, record: &HeaderRecord) -> Result<Value> {
        let Some((_, band)) = &record.painted else { return Ok(Value::NIL) };
        let advances = self.band_advances(&band.faces, FaceHandle(0), &band.text)?;
        let pad = record.state.look.unwrap_or_default().shape.pad();
        let Some(index) = band.index_at(record.width, pad, &advances, x) else { return Ok(Value::NIL) };
        let buf = self.window(window)?.buffer;
        let string = self.build_native_click(buf, band, &record.state.slow)?;
        let index = Value::integer(index)?;
        Ok(self.alloc_cons(string, index))
    }

    /// MAP, an embedded header line's `local-map' or `keymap', as the pane
    /// header it shows on reads it: a click there is a `tab-line' event,
    /// so its `header-line' bindings answer under `tab-line' too, MAP the
    /// parent for the rest. MAP itself where it binds no `header-line'.
    fn tab_line_view(&mut self, map: Value) -> Value {
        let Some(keymap) = self.resolve_keymap(map) else { return map };
        let header_line = self.intern("header-line");
        let sub = self.lookup_one_event(keymap, header_line, false, false).unwrap_or(Value::NIL);
        if self.resolve_keymap(sub).is_none() { return map; }
        let (tab_line, symbol) = (self.intern("tab-line"), self.intern("keymap"));
        let binding = self.alloc_cons(tab_line, sub);
        let bindings = self.alloc_cons(binding, keymap);
        self.alloc_cons(symbol, bindings)
    }

    fn copy_click_props(&mut self, dst_root: usize, dst_byte: usize, dst_len: usize, src: Value) {
        let keys = ["local-map", "keymap", "help-echo"].map(|n| crate::store_val::store_key(self.intern_property_key(n)));
        let spans = self.click_spans(src, dst_byte, dst_len, |key, value, _| {
            keys.contains(&key).then(|| (key, value.clone(), romacs_store::Typed::None))
        });
        if let Ok(Object::String(dst)) = self.object_mut(self.var(dst_root)) {
            let len = dst.bytes().len();
            for (range, pairs) in spans { dst.properties.put_pairs(len, range, &pairs, false); }
        }
    }

    /// BAND's click properties over its first LEN bytes, onto the string
    /// in `DST_ROOT`'s slot from `DST_BYTE`; an embedded header line's maps
    /// (`header_line`) as a pane header reads them (`tab_line_view`).
    fn apply_band_props(&mut self, dst_root: usize, dst_byte: usize, len: usize, band: &Band, header_line: bool) -> Result<()> {
        for (r, props) in &band.props {
            let (start, end) = (r.start.min(len), r.end.min(len));
            if start >= end { continue; }
            for (name, form) in props.iter() {
                let mut val = self.ml_prop_value(form)?;
                if header_line && matches!(*name, "local-map" | "keymap") { val = self.tab_line_view(val); }
                let prop = crate::store_val::store_key(self.intern_property_key(name));
                let sv = self.store_pool.intern(val);
                if let Ok(Object::String(s)) = self.object_mut(self.var(dst_root)) {
                    let total = s.bytes().len();
                    s.properties.put_pairs(total, dst_byte + start..dst_byte + end, &[(prop, sv, romacs_store::Typed::None)], false);
                }
            }
        }
        Ok(())
    }
}
