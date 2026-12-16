//! VM adapters (`BufferView`) and `WindowCtx` construction for pure layout
//! queries (`LayoutHost::query`). Plain buffers borrow `&TextBody` and
//! `FaceTable::faces_borrow()` directly, reading text, spelling and overlay
//! faces as the query asks for them (`ViewFaces`); buffers with
//! display specs, invisible text, overlays that show more than a face, line
//! numbers, or mini-window splicing use `ShownText`.
use crate::annotations::AnnotatedBuffer;
use crate::data::Object;
use crate::display::{FaceTable, OverlayCursor, ShownText, TableRef};
use crate::known::Known;
use crate::properties::Key;
use crate::spell_frames::{SpellStyle, spell_marks, spell_run};
use crate::store_val::store_key;
use crate::text::{Text, TextBody};
use crate::{Result, Value, Vm};
use romacs_display_protocol::px;
use romacs_layout_input::{Face, FaceHandle, FaceRun, Query, Reply, Slice, SliceView, TextView, WindowCtx, WindowSnapshot};
use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;

fn to_layout_slice(slice: romacs_store::Slice<'_>) -> Slice<'_> {
    match slice {
        romacs_store::Slice::Utf8(s) => Slice::Utf8(s),
        romacs_store::Slice::Raw(b) => Slice::Raw(b),
        romacs_store::Slice::Verbatim(b) => Slice::Verbatim(b),
    }
}

/// Zero-copy `TextView` over a plain buffer's `TextBody`, reusing one store
/// cursor so row walks scan in O(chunk) without per-line tree seeks.
pub(crate) struct BufferView<'a> {
    body: &'a TextBody,
    bounds: Range<usize>,
    // CELL(Plain)
    cursor: RefCell<romacs_store::Cursor<'a>>,
    faces: Option<ViewFaces<'a>>,
}

impl<'a> BufferView<'a> {
    pub(crate) fn new(text: &'a Text) -> Self {
        let (r, body) = (text.accessible(), text.body());
        Self {
            body,
            bounds: r.start.0..r.end.0,
            cursor: RefCell::new(body.store_text().cursor()),
            faces: None,
        }
    }
}

/// What a `BufferView` reads for its faces as a query asks (L3-3): the
/// handles WINDOW's face table holds for the text's `face` under the faces
/// of the overlays there, as `ShownText` merges them (`Vm::element_face`).
/// The query borrows the table's rows, so it cannot make a face: one the
/// table lacks is noted in MISSING, and `Vm::query_plain` makes it and
/// asks again.
struct ViewFaces<'a> {
    vm: &'a Vm,
    // CELL(Plain)
    props: RefCell<Option<PropCursor<'a>>>,
    text: &'a AnnotatedBuffer,
    table: &'a FaceTable,
    window: Value,
    /// The symbols `face`, `window` and `priority`.
    keys: [Value; 3],
    /// Validated text aliases of `face`, in lookup order.
    aliases: Cow<'static, [Key]>,
    spell: Option<SpellStyle>,
    /// Shared by every row a query tries to certify.
    // CELL(Plain)
    cold: std::cell::Cell<usize>,
    /// Whether the buffer has overlays to read, and those read last.
    overlaid: bool,
    // CELL(Plain)
    overlays: RefCell<(Range<usize>, OverlayCursor)>,
    // CELL(Plain)
    missing: RefCell<Vec<Vec<Value>>>,
    /// The handles found so far, by the layers' hash (`layers_hash`), then
    /// the layers: a view over many distinct faces finds each in one step.
    // CELL(Plain)
    seen: RefCell<Seen>,
}

/// Face handles by layers, bucketed by the layers' hash.
type Seen = rustc_hash::FxHashMap<u64, Vec<(Vec<Value>, FaceHandle)>>;

/// LAYERS' hash, by the values themselves (`ViewFaces::seen`'s key).
fn layers_hash(layers: &[Value]) -> u64 {
    use std::hash::Hasher;
    let mut hasher = rustc_hash::FxHasher::default();
    for layer in layers { hasher.write_u64(layer.0); }
    hasher.finish()
}

type PropSet = romacs_store::PropSet<crate::store_val::StoreVal>;
/// The property runs after a `PropCursor`'s run, in order.
type PropRuns<'a> = Box<dyn Iterator<Item = (Range<usize>, &'a PropSet)> + 'a>;

/// Where a `ViewFaces` last read the text's properties: the run there and
/// the runs after it, so a walk down the rows reads each run once.
struct PropCursor<'a> {
    run: Range<usize>,
    set: Option<&'a PropSet>,
    rest: Option<PropRuns<'a>>,
}

impl<'a> ViewFaces<'a> {
    fn new(vm: &'a Vm, text: &'a AnnotatedBuffer, table: &'a FaceTable, window: Value, buffer: Value,
           keys: [Value; 3], spell: Option<SpellStyle>) -> Result<Self> {
        let mut keys_of_face = vm.annotation_aliases(vm.textget_variables_in(buffer).0, keys[0])?.filter_map(Key::of);
        // Keep the ordinary (face font-lock-face) and empty cases inline.
        let aliases: Cow<'static, [Key]> = match (keys_of_face.next(), keys_of_face.next()) {
            (None, _) => Cow::Borrowed(&[]),
            (Some(Key::FONT_LOCK_FACE), None) => Cow::Borrowed(&[Key::FONT_LOCK_FACE]),
            (first, second) => Cow::Owned(first.into_iter().chain(second).chain(keys_of_face).collect()),
        };
        Ok(Self {
            vm, text, table, window, keys, aliases, spell, cold: std::cell::Cell::new(4096),
            overlaid: !text.overlay_values.is_empty(),
            props: RefCell::default(), overlays: RefCell::default(), missing: RefCell::default(), seen: RefCell::default(),
        })
    }

    /// As in `annotation_resolve`, a stored nil masks every alias, while
    /// an alias whose value is nil leaves the next alias eligible.
    fn text_face(&self, set: &PropSet) -> Option<Value> {
        let get = |key| set.get(key).map(|p| self.vm.store_pool.resolve(&p.value));
        get(store_key(Key::FACE)).or_else(|| {
            self.aliases.iter().find_map(|&key| get(store_key(key)).filter(|&value| value != Value::NIL))
        }).filter(|&value| value != Value::NIL)
    }

    /// The store proves absence or a constant face across arbitrarily
    /// many unrelated runs. Otherwise inspect at most a row's worth of
    /// face intervals. A hash collision can cost the shortcut, never hide a face.
    fn matches_default(&self, range: Range<usize>) -> bool {
        if self.overlaid { return false; }
        if range.is_empty() { return true; }
        let props = self.text.store().props();
        let mask = self.aliases.iter().copied().chain([Key::FACE]).fold(0, |bits, key| {
            bits | romacs_store::props::key_bit(store_key(key))
        });
        // One mark is enough to require checking both variants of each
        // eligible text face. This never walks all the marks on a long line.
        let spell = if let Some(style) = &self.spell {
            let state = self.text.spell.borrow();
            let Some(mut marks) = spell_marks(self.text, &state, range.clone()) else { return false };
            marks.next().map(|_| style)
        } else { None };
        if props.summary_mask() & mask == 0 && spell.is_none() { return true; }
        let faces = self.table.faces_borrow();
        let same = |text| {
            let fits = |handle: FaceHandle| faces[handle.0 as usize].lays_out_as(&faces[0]);
            fits(self.text_handle(text, None)) && spell.and_then(|s| s.over(self.vm, text))
                .is_none_or(|layer| fits(self.text_handle(text, Some(layer))))
        };
        if props.summary_mask() & mask == 0 { return same(None); }
        if props.summary_changed_mask() & mask == 0 {
            return same(props.at(range.start).and_then(|(set, _)| self.text_face(set)));
        }
        let same = |set: &PropSet| same(self.text_face(set));
        if matches!(self.aliases.as_ref(), [] | [Key::FONT_LOCK_FACE]) {
            // The reader remembers only raw inputs. Resolve their faces
            // against this window's metrics, even when the text is unchanged.
            let keys = [Key::FACE, Key::FONT_LOCK_FACE].map(store_key);
            let mut cold = self.cold.get();
            let samples = self.vm.ui.face_inputs.borrow_mut().in_range(props, range.clone(), keys, &mut cold);
            self.cold.set(cold);
            if let Some(mut sets) = samples {
                return sets.all(|set| same(&set));
            }
        }
        let Ok(budget) = self.vm.row_columns(self.window) else { return false };
        let mut at = range.start;
        for _ in 0..budget {
            let Some((set, run)) = props.at(at) else { return false };
            if !same(set) { return false; }
            if run.end >= range.end { return true; }
            at = self.next_face_input(at, range.end);
            if at == range.end { return true; }
        }
        false
    }

    /// Skip to the first change of a face input. The property tree
    /// already maintains its proofs across splices. An explicit nil
    /// face hides aliases, so absence and nil must stay distinct.
    fn next_face_input(&self, at: usize, limit: usize) -> usize {
        let props = self.text.store().props();
        let changes = props.summary_changed_mask();
        let keys = std::iter::once(Key::FACE).chain(self.aliases.iter().copied());
        let mut stop = limit;
        for key in keys.map(store_key) {
            if changes & romacs_store::props::key_bit(key) == 0 { continue; }
            stop = props.single_prop_change_by_counted(
                romacs_store::Dir::Forward, at, stop, key,
                |a, b| a.map(|p| &p.value) == b.map(|p| &p.value),
            ).0;
            if stop == at + 1 { break; }
        }
        stop
    }

    fn text_handle(&self, text: Option<Value>, spell: Option<Value>) -> FaceHandle {
        match (spell, text) {
            (Some(over), Some(base)) => self.handle(&[over, base]),
            _ => self.handle(spell.or(text).as_slice()),
        }
    }

    fn runs(&self, range: Range<usize>, out: &mut Vec<FaceRun>) {
        let mut overlays = self.overlays_over(&range);
        let spell = self.spell.as_ref().map(|_| self.text.spell.borrow());
        let mut marks = spell.as_deref().and_then(|s| spell_marks(self.text, s, range.clone())).into_iter().flatten().peekable();
        let mut at = range.start;
        while at < range.end {
            let (run_end, set) = self.props_at(at);
            let end = run_end.min(range.end);
            let text = set.and_then(|set| self.text_face(set));
            while at < end {
                let (layer, stop) = if let Some(style) = &self.spell {
                    while marks.next_if(|mark| mark.end <= at).is_some() {}
                    let (layer, edge) = spell_run(at, marks.peek(), || style.over(self.vm, text));
                    (layer, edge.min(end))
                } else { (None, end) };
                let (face, next) = if let Some(cursor) = &mut overlays {
                    let (mut layers, next) = cursor.layers_at(at, stop);
                    layers.extend(layer);
                    layers.extend(text);
                    (self.handle(&layers), next)
                } else {
                    (self.text_handle(text, layer), stop)
                };
                match out.last_mut() {
                    _ if face.0 == 0 => {}
                    Some(last) if last.face == face && last.bytes.end == at => last.bytes.end = next,
                    _ => out.push(FaceRun { bytes: at..next, face }),
                }
                at = next;
            }
        }
    }

    /// Reuse the cursor across rows. On a miss, fetch RANGE and 512 bytes
    /// either side so nearby rows share the same overlay visit.
    fn overlays_over(&self, range: &Range<usize>) -> Option<std::cell::RefMut<'_, OverlayCursor>> {
        const AROUND: usize = 512;
        if !self.overlaid { return None; }
        let mut read = self.overlays.borrow_mut();
        if !(read.0.start <= range.start && range.end <= read.0.end) {
            let span = range.start.saturating_sub(AROUND)..range.end.saturating_add(AROUND).min(self.text.len_bytes());
            *read = (span.clone(), self.overlays_in(span));
        }
        (!read.1.is_empty()).then(|| std::cell::RefMut::map(read, |(_, cursor)| cursor))
    }

    /// The overlays over RANGE that apply to the window, with their faces,
    /// as a full build's `ElementFaces::new` finds them: read from their own properties,
    /// since a plain view's overlays have no `category' and no
    /// `char-property-alias-alist' renames one (`Vm::is_plain_for_query`).
    fn overlays_in(&self, range: Range<usize>) -> OverlayCursor {
        let (text, mut out) = (self.text, vec![]);
        let [face, window, priority] = self.keys;
        text.store().overlays().visit_in(text.overlay_owner, range.start, range.end, false, range.end == text.len_bytes(), &mut |id, start, end| {
            let Some(o) = text.overlay_values.get(&id).and_then(|&overlay| Some((overlay, self.vm.overlay(overlay).ok()?))) else { return };
            let (overlay, o) = o;
            let get = |key: Value| o.properties.iter().find(|(k, _)| *k == key).map_or(Value::NIL, |&(_, v)| v);
            let shown_in = get(window);
            if start >= end || matches!(self.vm.object_if(shown_in), Some(Object::Window(_))) && shown_in != self.window { return; }
            let (priority, secondary) = self.vm.sort_priority(get(priority));
            let item = crate::overlay_order::SortItem { overlay, start, end, priority, secondary, inserted: o.inserted };
            out.push((item, get(face)));
        });
        OverlayCursor::new(out)
    }

    /// The end of the property run at AT and its properties: from the
    /// runs after the last one read when AT is past it, else from a seek.
    fn props_at(&self, at: usize) -> (usize, Option<&'a PropSet>) {
        let mut cursor = self.props.borrow_mut();
        // A run far ahead is sought, not walked to.
        if let Some(c) = cursor.as_mut() && at >= c.run.start && at < c.run.end.saturating_add(4096) {
            if at < c.run.end { return (c.run.end, c.set); }
            let rest = c.rest.get_or_insert_with(|| Box::new(self.text.store().prop_runs(c.run.end..self.text.len_bytes())));
            while at >= c.run.end {
                let Some((run, set)) = rest.next() else { break };
                (c.run, c.set) = (run, Some(set));
            }
            if at < c.run.end { return (c.run.end, c.set); }
        }
        let (run, set) = self.text.store().props_ref_at(at).map_or((at..usize::MAX, None), |(set, run)| (run, Some(set)));
        *cursor = Some(PropCursor { run: run.clone(), set, rest: None });
        (run.end, set)
    }

    /// The handle of the face LAYERS make; the default's, noting LAYERS,
    /// where the table has none yet.
    fn handle(&self, layers: &[Value]) -> FaceHandle {
        if layers.is_empty() { return FaceHandle(0); }
        let key = layers_hash(layers);
        let known = self.seen.borrow().get(&key).and_then(|bucket| bucket.iter().find(|(seen, _)| seen.as_slice() == layers).map(|&(_, face)| face));
        if let Some(face) = known { return face; }
        // As in Vm::face_handle, strings and t only name faces inside lists.
        if let [one] = layers && (*one == Value::TRUE || self.vm.str_view(*one).is_some()) { return FaceHandle(0); }
        // A missing face is realized only between queries. Remember its
        // provisional handle too, so one query asks for it just once.
        let face = self.vm.known_face(self.table, layers).unwrap_or_else(|| {
            self.missing.borrow_mut().push(layers.to_vec());
            FaceHandle(0)
        });
        self.seen.borrow_mut().entry(key).or_default().push((layers.to_vec(), face));
        face
    }
}

impl BufferView<'_> {
    fn face_queries(self) -> Option<(Vec<Vec<Value>>, Seen)> {
        let faces = self.faces?;
        Some((faces.missing.into_inner(), faces.seen.into_inner()))
    }
}

impl TextView for BufferView<'_> {
    fn plain_ascii(&self, range: Range<usize>) -> bool {
        if !self.body.store_text().printable_ascii(range.clone()) { return false; }
        // Include a terminating newline's face even on an empty line.
        let end = range.end.saturating_add(1).min(self.bounds.end);
        self.faces.as_ref().is_none_or(|faces| faces.matches_default(range.start..end))
    }

    fn bounds(&self) -> Range<usize> { self.bounds.clone() }

    fn slices<'a>(&'a self, range: Range<usize>, out: &mut Vec<Slice<'a>>) {
        let end = range.end.min(self.bounds.end);
        let start = range.start.max(self.bounds.start).min(end);
        if start < end {
            out.extend(self.cursor.borrow_mut().chunks_in(start..end).map(|(s, _)| to_layout_slice(s)));
        }
    }

    fn newline_after(&self, at: usize, limit: usize) -> Option<usize> {
        let (at, limit) = (at.max(self.bounds.start), limit.min(self.bounds.end));
        (at < limit).then(|| self.cursor.borrow_mut().newline_after(at, limit)).flatten()
    }

    fn newline_before(&self, at: usize, limit: usize) -> Option<usize> {
        let (at, limit) = (at.min(self.bounds.end), limit.max(self.bounds.start));
        (at > limit).then(|| self.cursor.borrow_mut().newline_before(at, limit)).flatten()
    }

    fn face_runs(&self, range: Range<usize>, out: &mut Vec<FaceRun>) {
        let Some(faces) = &self.faces else { return };
        let (start, end) = (range.start.max(self.bounds.start), range.end.min(self.bounds.end));
        if start < end { faces.runs(start..end, out); }
    }

    fn floor_char_boundary(&self, at: usize) -> usize {
        if at >= self.bounds.end { return self.bounds.end; }
        if at <= self.bounds.start { return self.bounds.start; }
        if self.body.is_ascii() || !self.body.store_text().is_multibyte() { return at; }
        self.body.char_start_before(at + 1).max(self.bounds.start)
    }
}

/// Optional per-query overrides for `WindowCtx`.
#[derive(Clone, Copy, Default)]
pub(crate) struct QueryOpts {
    pub(crate) width: Option<u32>,
    pub(crate) body_height: Option<f32>,
    pub(crate) vscroll_px: Option<u32>,
    pub(crate) point_byte: Option<usize>,
}

fn has_annotations(text: &crate::annotations::AnnotatedBuffer) -> bool {
    !text.store().props_is_empty() || !text.overlay_values.is_empty()
}

impl Vm {
    /// Limit direct property checks to the cost of one nominal row.
    fn row_columns(&self, window: Value) -> Result<usize> {
        Ok((self.window(window)?.width / self.window_state.column.max(1)).max(1) as usize)
    }

    // With no annotations aliases have no source. Text-only views
    // resolve aliases of face, but cannot resolve other display effects.
    fn valid_aliases(&self, aliases: Value, annotated: bool) -> bool {
        use crate::tails::TailEnd::Proper;
        matches!(self.gnu_tails(aliases), Proper(_))
            && self.list_prefix(aliases).all(|pair| {
                self.cons_pair_if(pair).is_some_and(|(key, names)| {
                    (!annotated || key == Key::FACE.symbol()) && matches!(self.gnu_tails(names), Proper(_))
                })
            })
    }

    /// Whether a query can read BUFFER directly as shown by WINDOW.
    pub(crate) fn is_plain_for_query(&mut self, window: Value, buffer: Value) -> Result<bool> {
        let w = self.window(window)?;
        if w.mini || w.display_table != Value::NIL { return Ok(false); }
        let Ok(b) = self.shown_text(buffer) else { return Ok(false) };
        let spelling = b.spell.borrow().on();
        let (is_ascii, has_raw, props_empty) = (b.is_ascii(), b.has_raw(), b.store().props_is_empty());
        let annotated = has_annotations(b);
        let (aliases, defaults) = self.textget_variables_in(buffer);
        if defaults != Value::NIL || (aliases != Value::NIL && (!b.overlay_values.is_empty() || !self.valid_aliases(aliases, annotated))) {
            return Ok(false);
        }
        // A unibyte buffer's properties run in its own bytes.
        if (spelling || !props_empty) && matches!(self.object_if(buffer), Some(Object::ByteBuffer(_))) { return Ok(false); }
        if !props_empty {
            // The first property symbols have collision-free store bits.
            let shows = [Key::DISPLAY, Key::INVISIBLE, Key::CATEGORY].map(store_key);
            if b.store().props().summary_mask() & romacs_store::props::keys_mask(&shows) != 0 { return Ok(false); }
        }
        if !self.overlays_only_face(buffer) { return Ok(false); }
        if let Some(tb) = self.terminal_binding_for_buffer(buffer)
            && (tb.styles.has_layout_change() || (!tb.styles.is_empty() && (annotated || spelling)))
        {
            return Ok(false);
        }
        for k in [Known::DisplayLineNumbers, Known::SelectiveDisplay, Known::BufferDisplayTable, Known::StandardDisplayTable] {
            if !matches!(self.buffer_known(buffer, k)?, Value::NIL | Value::UNBOUND) { return Ok(false); }
        }
        if !matches!(self.buffer_known(buffer, Known::MarkActive)?, Value::NIL | Value::UNBOUND)
            && (spelling || !self.region_matches_default_layout(window)?)
        { return Ok(false); }
        if self.buffer_known(buffer, Known::CtlArrow)? == Value::NIL { return Ok(false); }
        if !is_ascii && (has_raw || !matches!(
            self.buffer_variable(buffer, "nobreak-char-display")?, Value::NIL | Value::UNBOUND
        )) {
            return Ok(false);
        }
        Ok(!self.glyphless_override(buffer, is_ascii)?)
    }

    /// The column walker and plain window publication both bypass the
    /// element iterator. A glyphless method can change even ASCII widths.
    pub(crate) fn glyphless_override(&mut self, buffer: Value, ascii_only: bool) -> Result<bool> {
        let table = self.buffer_known(buffer, Known::GlyphlessCharDisplay)?;
        let Some(Object::CharTable(t)) = self.object_if(table) else { return Ok(false) };
        if t.extras().is_empty() { return Ok(false); }
        if !ascii_only { return Ok(t.parent() != Value::NIL || !t.all_nil()); }
        if t.parent() == Value::NIL && matches!(t.span(0), Ok((Value::NIL, 0, 127))) { return Ok(false); }
        // A cleared override can leave a split leaf. Inspect its effective
        // slots, including inherited methods, without scanning any text.
        for code in 0..128 {
            if self.char_table_get(table, code)? != Value::NIL { return Ok(true); }
        }
        Ok(false)
    }

    /// Whether BUFFER's overlays at most give its text faces: none has a
    /// non-nil property that shows something else (`display`, `invisible`, a
    /// string, a prefix, a line height) or a `category` that could. Read
    /// once per overlay revision.
    fn overlays_only_face(&mut self, buffer: Value) -> bool {
        let Some(store) = self.overlay_store(buffer) else { return true };
        if store.overlay_values.is_empty() { return true; }
        let revision = store.overlay_revision;
        if let Some((known, only)) = self.display_state.only_face && known == revision && revision != 0 { return only; }
        let mut shows: Vec<Value> = [Known::Display, Known::Invisible, Known::Category, Known::BeforeString, Known::AfterString]
            .map(|k| self.known_symbol(k)).into();
        shows.extend(["line-prefix", "wrap-prefix", "line-height", "line-spacing"].into_iter()
            .filter_map(|name| self.names.get(name)).map(|&slot| Value::reference(slot + 1, 7)));
        let only = self.overlay_store(buffer).is_none_or(|store| store.overlay_values.values()
            .all(|&overlay| self.overlay(overlay).is_ok_and(|o| !o.properties.iter().any(|(key, value)| *value != Value::NIL && shows.contains(key)))));
        self.display_state.only_face = Some((revision, only));
        only
    }

    fn region_matches_default_layout(&mut self, window: Value) -> Result<bool> {
        let table = self.window_faces(window)?;
        let Some(region) = self.named(self.face_table(&table), "region") else { return Ok(true) };
        let faces = self.face_table(&table).faces_borrow();
        Ok(faces[region.0 as usize].lays_out_as(&faces[0]))
    }

    /// With no marks, overlays or properties a query needs no face reader.
    fn query_face_inputs(&mut self, buffer: Value) -> Option<([Value; 3], Option<SpellStyle>)> {
        let text = self.shown_text(buffer).ok()?;
        let marked = text.spell.borrow().errors_from(0).next().is_some();
        if !marked && !has_annotations(text) { return None; }
        let keys = [self.known_symbol(Known::Face), self.intern("window"), self.intern("priority")];
        Some((keys, marked.then(|| self.spell_style(buffer))))
    }

    /// QUERY's reply over WINDOW, and the faces a plain view, reading
    /// TABLE's faces, lacked for it; SHOWN's own faces when given.
    fn query_window(&mut self, window: Value, buffer: Value, shown: Option<&ShownText>, table: Option<&TableRef>, opts: QueryOpts, q: Query) -> Result<(Option<Reply>, Vec<Vec<Value>>)> {
        if !self.ui.has_layout() { return Ok((None, vec![])); }
        let inputs = if shown.is_none() { self.query_face_inputs(buffer) } else { None };
        let (columns, (width, height)) = (self.buffer_width_rule(buffer)?, self.window_body_size(window)?);
        let (window_id, vscroll) = { let w = self.window(window)?; (w.id, w.vscroll_px) };
        let [left_fringe, right_fringe] = self.window_fringe_widths(window)?;
        let line_glyphs = if shown.is_some() && (left_fringe == 0 || right_fringe == 0) { self.line_glyphs(buffer)? } else { [None; 2] };
        let (tab_width, wrap, hscroll) = (self.buffer_tab_width(buffer)?, self.window_line_wrap(window, buffer)?, self.window_hscroll_px(window, buffer)?);
        if self.font_alternatives_moved() { self.font_alternative_state()?; }
        let (fontsets, no_font) = (self.fontset_state(), self.no_font_display());
        let borrowed_faces = table.map(|t| self.face_table(t).faces_borrow());
        let owned_faces = shown.map(|s| s.published_faces(self));
        let faces: &[Face] = match (&owned_faces, &borrowed_faces) {
            (Some(f), _) => f,
            (None, Some(f)) => f,
            _ => unreachable!(),
        };
        let ctx = WindowCtx {
            window_id, width: opts.width.unwrap_or(width), body_height: opts.body_height.unwrap_or(px::of(height)),
            vscroll_px: opts.vscroll_px.unwrap_or(vscroll), hscroll, wrap, tab_width, left_fringe, right_fringe,
            line_glyphs, line_numbers: shown.and_then(ShownText::line_numbers), faces, point_byte: opts.point_byte,
            font_selection: self.display_state.font_selection_order,
            font_alternatives: &self.display_state.font_alternatives, fontsets: &fontsets, no_font: &no_font,
        };
        if let Some(s) = shown {
            // A query over copied text, and its bytes: copies per query.
            crate::host_calls::count("layout.shown-query");
            crate::host_calls::add("layout.shown-bytes", s.text.utf8.len() as u64);
            return Ok((self.ui.with_layout(|host| host.query(&s.view(), &ctx, &columns, q)).transpose()?, vec![]));
        }
        let Ok(text) = self.shown_text(buffer) else { return Ok((None, vec![])) };
        let mut view = BufferView::new(text);
        if let (Some((keys, spell)), Some(table)) = (inputs, table) {
            view.faces = Some(ViewFaces::new(self, text, self.face_table(table), window, buffer, keys, spell)?);
        }
        let reply = self.ui.with_layout(|host| host.query(&view, &ctx, &columns, q)).transpose()?;
        let Some((missing, seen)) = view.face_queries() else { return Ok((reply, vec![])) };
        // Faces used to locate the first row can lie outside the slice.
        // Include those mutable references in the window’s read set too.
        if missing.is_empty() && matches!(reply, Some(Reply::Projection(Some(_)))) {
            drop(borrowed_faces);
            for (layers, _) in seen.into_values().flatten() {
                for face in layers { self.note_read(face); }
            }
        }
        Ok((reply, missing))
    }

    /// Run QUERY over a plain buffer's `TextBody` with zero text/face copies,
    /// again after making the faces it met that WINDOW's table lacked.
    pub(crate) fn query_plain(&mut self, window: Value, buffer: Value, opts: QueryOpts, q: Query) -> Result<Option<Reply>> {
        // One table for every round, as `convert_rows' holds one: taken
        // again, a table past its limit would start empty. Each round makes
        // the faces the last lacked, which the table then knows, so a round
        // lacks only faces no round met before: the rounds end. A face a
        // round could not make answers None, never a reply in a wrong face.
        let table = self.window_faces(window)?;
        loop {
            let (reply, missing) = self.query_window(window, buffer, None, Some(&table), opts, q)?;
            if missing.is_empty() { return Ok(reply); }
            crate::host_calls::count("layout.face-miss");
            let faces = self.face_table(&table);
            for layers in &missing { self.realize_face(faces, layers); }
            if missing.iter().any(|layers| self.known_face(faces, layers).is_none()) { return Ok(None); }
        }
    }

    /// Run QUERY over a materialized `ShownText`.
    pub(crate) fn query_shown(&mut self, window: Value, buffer: Value, shown: &ShownText, opts: QueryOpts, q: Query) -> Result<Option<Reply>> {
        Ok(self.query_window(window, buffer, Some(shown), None, opts, q)?.0)
    }

    /// Run QUERY directly over an already-published `WindowSnapshot`.
    pub(crate) fn query_snapshot(&mut self, snapshot: &WindowSnapshot, buffer: Value, q: Query) -> Result<Option<Reply>> {
        if !self.ui.has_layout() { return Ok(None); }
        let columns = self.buffer_width_rule(buffer)?;
        if self.font_alternatives_moved() { self.font_alternative_state()?; }
        let (fontsets, no_font) = (self.fontset_state(), self.no_font_display());
        let view = SliceView::with_elements(&snapshot.text, &snapshot.stretches, &snapshot.images, &snapshot.wrap_flips);
        let ctx = WindowCtx {
            window_id: snapshot.id, width: snapshot.width, body_height: px::of(snapshot.height),
            vscroll_px: snapshot.vscroll_px, hscroll: snapshot.hscroll, wrap: snapshot.wrap,
            tab_width: snapshot.tab_width, left_fringe: snapshot.chrome.left_fringe,
            right_fringe: snapshot.chrome.right_fringe, line_glyphs: snapshot.chrome.line_glyphs,
            line_numbers: snapshot.line_numbers.as_ref(), faces: &snapshot.faces,
            point_byte: Some(snapshot.point_byte), font_selection: self.display_state.font_selection_order,
            font_alternatives: &self.display_state.font_alternatives, fontsets: &fontsets, no_font: &no_font,
        };
        self.ui.with_layout(|host| host.query(&view, &ctx, &columns, q)).transpose()
    }
}

#[cfg(test)]
mod spell;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_view_finds_newlines_across_4096_byte_multibyte_boundary() {
        // 1 ASCII byte at each end around 2500 2-byte 'é' chars -> both +4096 and -4096 land mid-char.
        let line = format!("a{}b", "é".repeat(2500));
        let full = format!("first\n{line}\nthird");
        let text = Text::new(full.as_bytes()).unwrap();
        let view = BufferView::new(&text);
        let line_start = 6;
        let line_nl = line_start + line.len();
        assert!(!full.is_char_boundary(line_start + 4096));
        assert!(!full.is_char_boundary(line_nl - 4096));
        assert_eq!(view.newline_after(line_start, full.len()), Some(line_nl));
        assert_eq!(view.newline_before(line_nl, 0), Some(5));
    }

    #[test]
    fn buffer_view_streams_multi_chunk_lines_backward_narrow_and_raw() {
        use crate::coordinates::ByteOffset;
        let mut text = Text::empty();
        for p in ["line0\n", "line1\n", "sp", "lit-", "line2\n", "m3a\nm3b\n"] { assert!(text.append_utf8(p)); }
        for _ in 0..100 { assert!(text.append_utf8("0123456789abcdef0123456789abcdef0123456789abcdef")); }
        assert!(text.append_utf8("\ntail\n"));
        let full = text.store_text().contiguous(0..text.len_bytes()).unwrap().unwrap().into_owned();
        let view = BufferView::new(&text);
        let read_str = |v: &BufferView<'_>, r: Range<usize>| -> String {
            let mut out = Vec::new();
            v.slices(r, &mut out);
            out.into_iter().map(|s| match s { Slice::Utf8(x) => x, _ => panic!("utf8") }).collect()
        };
        let (mut pos, mut lines) = (0, Vec::new());
        while let Some(nl) = view.newline_after(pos, full.len()) {
            lines.push(read_str(&view, pos..nl));
            pos = nl + 1;
        }
        assert_eq!(lines, full.lines().collect::<Vec<_>>());
        assert_eq!((read_str(&view, 6..11), read_str(&view, full.len() - 5..full.len() - 1)), ("line1".into(), "tail".into()));
        drop(view);
        text.narrow(ByteOffset(6)..ByteOffset(26)).unwrap();
        let narrow = BufferView::new(&text);
        assert_eq!((narrow.bounds(), narrow.newline_before(11, 0), narrow.newline_after(24, full.len())), (6..26, None, None));
        assert_eq!(read_str(&narrow, 0..full.len()), &full[6..26]);
        let raw_text = Text::from_piece(&romacs_store::Piece::from_raw(vec![0x80, b'\n', 0xFF, b'x'], true));
        let raw_view = BufferView::new(&raw_text);
        assert_eq!((raw_view.newline_after(0, raw_text.len_bytes()), raw_view.newline_before(raw_text.len_bytes(), 0)), (Some(2), Some(2)));
        let mut raw_out = Vec::new();
        raw_view.slices(3..raw_text.len_bytes(), &mut raw_out);
        assert_eq!(raw_out, vec![Slice::Raw(&[0xFF, b'x'])]);
    }

    #[test]
    fn only_face_aliases_are_safe_with_text_properties() {
        let mut vm = Vm::new();
        vm.set_frame_geometry(800, 600, 20, 10).unwrap();
        vm.eval_source(r#"(insert "abc")"#).unwrap();
        let win = vm.selected_window_value().unwrap();
        let buf = vm.window(win).unwrap().buffer;
        for (setup, plain) in [
            ("(setq char-property-alias-alist '((face . broken)))", false),
            ("(setq char-property-alias-alist '((face other) . broken))", false),
            ("(let ((x (list 'face 'other))) (setcdr (cdr x) (cdr x)) (setq char-property-alias-alist (list x)))", false),
            ("(setq char-property-alias-alist '((face other) (invisible hide)))", true),
            ("(setq default-text-properties '(face bold))", false),
            ("(setq default-text-properties nil)", true),
            ("(put-text-property 1 2 'hide t)", false),
            ("(set-text-properties 1 2 nil)", true),
            ("(setq char-property-alias-alist '((face other)))", true),
            ("(put-text-property 1 2 'other 'bold)", true),
            ("(put-text-property 2 3 'invisible t)", false),
            ("(set-text-properties 2 3 '(display \"replacement\"))", false),
            ("(set-text-properties 2 3 '(category marked))", false),
            ("(set-text-properties 2 3 nil)", true),
            ("(overlay-put (make-overlay 1 2) 'other 'bold)", false),
        ] {
            vm.eval_source(setup).unwrap();
            assert_eq!(vm.is_plain_for_query(win, buf).unwrap(), plain, "{setup}");
        }
    }

    fn first_geometry_pass(vm: &mut Vm, range: Range<usize>) -> (bool, usize) {
        let window = vm.selected_window_value().unwrap();
        let buffer = vm.window(window).unwrap().buffer;
        assert!(vm.is_plain_for_query(window, buffer).unwrap());
        let table = vm.window_faces(window).unwrap();
        let keys = [vm.known_symbol(Known::Face), vm.intern("window"), vm.intern("priority")];
        let text = vm.shown_text(buffer).unwrap();
        let faces = ViewFaces::new(vm, text, vm.face_table(&table), window, buffer, keys, None).unwrap();
        let mut view = BufferView::new(text);
        view.faces = Some(faces);
        let matched = view.plain_ascii(range);
        let missing = view.faces.unwrap().missing.into_inner();
        (matched, missing.len())
    }

    #[test]
    fn the_first_query_classifies_all_three_thousand_runs() {
        let mut vm = Vm::new();
        vm.set_frame_geometry(800, 600, 20, 10).unwrap();
        vm.eval_source(r#"(progn (insert (make-string 3000 ?x))
          (setq char-property-alias-alist '((face font-lock-face)))
          (let ((i 0)) (while (< i 3000)
            (put-text-property (1+ i) (+ i 2) 'font-lock-face (if (= (% i 2) 0) 'bold 'italic))
            (setq i (1+ i)))))"#).unwrap();
        assert_eq!(first_geometry_pass(&mut vm, 0..3000), (true, 2));
    }

    #[test]
    fn geometry_is_checked_once_even_when_face_inputs_alternate() {
        let mut vm = Vm::new();
        vm.set_frame_geometry(800, 600, 20, 10).unwrap();
        vm.eval_source(r#"(progn (insert (make-string 300 ?x) "\n")
          (setq char-property-alias-alist '((face font-lock-face)))
          (let ((i 1))
            (while (< i 301)
              (put-text-property i (1+ i) 'font-lock-face (if (= (% i 2) 0) 'bold 'italic))
              (setq i (1+ i)))))"#).unwrap();
        assert_eq!(first_geometry_pass(&mut vm, 0..300), (true, 2));
        vm.eval_source("(put-text-property 257 258 'face 'extra)").unwrap();
        assert_eq!(first_geometry_pass(&mut vm, 0..300), (true, 3));
        vm.eval_source("(setq char-property-alias-alist nil)").unwrap();
        assert_eq!(first_geometry_pass(&mut vm, 0..300), (true, 1));
    }

    #[test]
    fn unrelated_property_boundaries_do_not_break_a_uniform_geometry_run() {
        let mut vm = Vm::new();
        vm.set_frame_geometry(800, 600, 20, 10).unwrap();
        vm.eval_source(r#"(progn (insert (make-string 512 ?x) "\nz")
          (setq char-property-alias-alist '((face font-lock-face)))
          (let ((i 1))
            (while (< i 514)
              (set-text-properties i (1+ i) (list 'face nil 'inert i))
              (setq i (1+ i))))
          (put-text-property 1 514 'font-lock-face 'bold)
          (put-text-property 514 515 'face 'italic))"#).unwrap();
        // Changes outside the line must not make us walk its 513 inert runs.
        assert_eq!(first_geometry_pass(&mut vm, 0..512), (true, 0));
        vm.eval_source("(remove-text-properties 257 258 '(face nil))").unwrap();
        // Explicit nil hid the alias. Its absence exposes bold for one byte.
        assert_eq!(first_geometry_pass(&mut vm, 0..512), (true, 1));
        vm.eval_source("(set-text-properties 257 258 '(face nil))").unwrap();
        assert_eq!(first_geometry_pass(&mut vm, 0..512), (true, 0));
        vm.eval_source("(put-text-property 513 514 'face 'italic)").unwrap();
        assert_eq!(first_geometry_pass(&mut vm, 0..512), (true, 1));
    }

    #[test]
    fn view_faces_follow_textget_precedence_even_on_empty_lines() {
        let mut vm = Vm::new();
        vm.set_frame_geometry(800, 600, 20, 10).unwrap();
        vm.eval_source(r#"(progn (insert "x\n\n")
          (setq char-property-alias-alist '((face first second)))
          (set-text-properties 1 2 '(face nil first bold))
          (set-text-properties 2 3 '(first nil second italic))
          (set-text-properties 3 4 '(first (:height 223) second italic)))"#).unwrap();
        let window = vm.selected_window_value().unwrap();
        let buffer = vm.window(window).unwrap().buffer;
        assert!(vm.is_plain_for_query(window, buffer).unwrap());
        let table = vm.window_faces(window).unwrap();
        let keys = [vm.known_symbol(Known::Face), vm.intern("window"), vm.intern("priority")];
        let text = vm.shown_text(buffer).unwrap();
        let faces = ViewFaces::new(&vm, text, vm.face_table(&table), window, buffer, keys, None).unwrap();
        for (_, set) in text.store().prop_runs(0..3) {
            let raw = crate::annotations::Place::store(Some(set), &vm.store_pool);
            assert_eq!(faces.text_face(set).unwrap_or(Value::NIL), vm.annotation_resolve(&raw, keys[0]).unwrap());
        }
        let mut view = BufferView::new(text);
        view.faces = Some(faces);
        assert!(view.plain_ascii(3..3), "end of buffer is empty");
        assert!(view.plain_ascii(2..2), "the first pass requests the as yet unknown newline face");
        assert_eq!(view.faces.unwrap().missing.into_inner().len(), 1);
    }

    #[test]
    fn color_only_terminal_with_overlay_falls_back_from_plain_view() {
        use crate::terminal::binding::TerminalBinding;
        use crate::terminal::{TerminalColor, TerminalStyle, TerminalStyleRun};
        let mut vm = Vm::new();
        vm.set_frame_geometry(800, 600, 20, 10).unwrap();
        vm.eval_source("(insert \"hello world\")").unwrap();
        let win = vm.selected_window_value().unwrap();
        let buf = vm.window(win).unwrap().buffer;
        let mut binding = TerminalBinding::new(buf, 1, 80, 24);
        binding.styles.replace(
            0..0,
            vec![TerminalStyleRun {
                bytes: 0..5,
                style: TerminalStyle { foreground: TerminalColor::Ansi(1), ..Default::default() },
            }],
        );
        vm.terminal_bindings.push(binding);
        vm.buffer_state_mut(buf).unwrap().terminal = Some(1);
        assert!(vm.is_plain_for_query(win, buf).unwrap(), "plain color terminal stays zero-copy");
        vm.eval_source("(let ((ov (make-overlay 1 6))) (overlay-put ov 'face 'bold))").unwrap();
        assert!(!vm.is_plain_for_query(win, buf).unwrap(), "overlay over colored terminal falls back");
    }
}
