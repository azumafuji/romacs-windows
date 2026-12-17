//! Window text preparation, shown-text byte mapping, mini-window splicing,
//! and display-element detection.
use super::{FaceTable, TableRef, WindowFaces, buffer_of, decorated, mini_window, shown_rows};
use crate::{Result, Value, Vm, coordinates::{ByteOffset, CharOffset, text_count}};
use romacs_display_protocol::px;
use romacs_layout_input::{Face, FaceHandle, FaceRun, TextSlice};

/// A window's question, its rows unless a span, its highlighted region and
/// whether it is the mini-window (`Vm::question`).
type Asked = (shown_rows::Question, Option<usize>, Option<std::ops::Range<usize>>, bool);

/// What laying a window out from its start established, in its buffer's
/// bytes: where its last displayed row ends, where its fully visible rows
/// end (MAX: through the end of its text), and its text area's height.
#[derive(Clone, Copy, Debug, PartialEq, romacs_snapshot::Snapshot)]
pub(crate) struct Laid {
    pub end: usize,
    pub visible_end: usize,
    pub body_height: f32,
}

/// A window's text as a snapshot publishes it (`Vm::window_text`): byte
/// offsets are into TEXT, which starts at buffer byte BASE.
pub(crate) struct ShownText {
    pub(crate) text: TextSlice,
    pub(super) start_byte: usize,
    pub(crate) point_byte: usize,
    pub(super) faces: WindowFaces,
    pub(crate) base: usize,
    /// Buffer byte range published into TEXT (including leading/trailing invisible text).
    pub(crate) range: std::ops::Range<usize>,
    /// TEXT reaches the end of the accessible text, not only the last row
    /// the window can show.
    pub(crate) at_zv: bool,
    pub(super) table: TableRef,
    /// The merged face rows FACES gained, by `face` value.
    pub(super) merged: std::collections::HashMap<u64, FaceHandle>,
    /// Where TEXT is the display elements of the buffer (`display`
    /// strings and spaces, overlay strings, invisible text left out), not
    /// its characters: which buffer bytes its bytes show, and its stretches.
    /// BASE is then 0 and the segments hold buffer bytes.
    pub(super) segments: Option<Vec<mini_window::Segment>>,
    pub(super) stretches: Vec<romacs_layout_input::Stretch>,
    /// The characters shown as images, in byte order.
    pub(super) images: Vec<romacs_layout_input::InlineImage>,
    pub(super) wrap_flips: Vec<usize>,
    pub(super) line_numbers: Option<romacs_layout_input::LineNumbers>,
    /// Which of its kept walk's marks TEXT's elements are, when one is kept
    /// (`shown_rows::Walk::published`).
    pub(super) marks: Option<shown_rows::Published>,
}

impl ShownText {
    /// The buffer byte TEXT's byte DISPLAY shows.
    pub(crate) fn buffer_byte(&self, display: usize) -> usize {
        self.segments.as_deref().map_or(self.base + display, |s| shown_byte(s, display))
    }
    /// If display byte DISPLAY lies inside a string segment at BUFFER whose
    /// rendered text is TEXT, its character offset within that string.
    pub(crate) fn string_offset(&self, display: usize, buffer: usize, text: &str) -> Option<usize> {
        let segs = self.segments.as_deref()?;
        let idx = segs.partition_point(|s| s.display + s.len <= display);
        let seg = segs
            .get(idx)
            .filter(|s| s.string && s.buffer == buffer && s.display <= display)?;
        (self.text.utf8.get(seg.display..seg.display + seg.len)? == text)
            .then(|| self.text.utf8[seg.display..display].chars().count())
    }
    /// Borrow this `ShownText` as a `SliceView`.
    pub(crate) fn view(&self) -> romacs_layout_input::SliceView<'_> {
        romacs_layout_input::SliceView::with_elements(&self.text, &self.stretches, &self.images, &self.wrap_flips)
    }
    pub(crate) fn start_byte(&self) -> usize { self.start_byte }
    /// The display byte where buffer byte `buffer` begins in this `ShownText`.
    pub(crate) fn display_byte(&self, buffer: usize) -> usize {
        let len = self.text.utf8.len();
        let Some(segs) = self.segments.as_deref() else {
            return buffer.saturating_sub(self.base).min(len);
        };
        let idx = segs.partition_point(|s| {
            if s.string { s.buffer < buffer } else { s.buffer + s.len <= buffer }
        });
        let Some(s) = segs.get(idx) else { return len };
        if s.string || buffer < s.buffer {
            s.display
        } else {
            s.display + (buffer - s.buffer)
        }
    }
    pub(crate) fn line_numbers(&self) -> Option<&romacs_layout_input::LineNumbers> { self.line_numbers.as_ref() }
    pub(crate) fn published_faces(&self, vm: &Vm) -> Vec<Face> { self.faces.published(vm.face_table(&self.table)) }
    pub(crate) fn has_segments(&self) -> bool { self.segments.is_some() }
}

/// The labels LABELS gives the lines starting at STARTS, (display byte,
/// buffer byte) in TEXT, whose accessible part starts at BEGV; none for
/// the empty line at END, the end of a text reaching ZV.
pub(super) fn line_numbers(
    vm: &Vm,
    table: &FaceTable,
    text: &crate::text::TextBody,
    begv: usize,
    labels: &crate::prim::LineLabels,
    starts: Vec<(usize, usize)>,
    end: Option<usize>,
) -> romacs_layout_input::LineNumbers {
    let face = vm.named(table, "line-number").unwrap_or(FaceHandle(0));
    let current = vm.named(table, "line-number-current-line").unwrap_or(face);
    let line_of = |byte| text_count(text.line_of_byte(ByteOffset(byte)).unwrap_or(0));
    let first = line_of(begv);
    let mut out = vec![];
    for (display, buffer) in starts {
        if Some(display) == end { break; }
        let line = line_of(buffer) - first;
        out.push((display, labels.label(line), line == labels.point_line));
    }
    romacs_layout_input::LineNumbers { columns: labels.width + 2, face, current, labels: out }
}

/// Whether every byte of CHUNK shows as itself: printable ASCII, a
/// newline or a TAB. Branch-free, so that it vectorizes.
#[expect(clippy::needless_bitwise_bool, reason = "a lazy `||` branches per byte and keeps the scan from vectorizing")]
pub(super) fn plain_bytes(chunk: &[u8]) -> bool {
    !chunk.iter().fold(false, |odd, &c| odd | ((c < 0x20) & (c != b'\n') & (c != b'\t')) | (c >= 0x7f))
}

/// The buffer byte a display's byte DISPLAY shows (SEGMENTS'), past them
/// the end of their text.
pub(super) fn shown_byte(segments: &[mini_window::Segment], display: usize) -> usize {
    let end = segments.last().map_or(0, |s| if s.string { s.buffer } else { s.buffer + s.len });
    buffer_of(segments, display, end)
}

/// The record of END, a layout of LEN display bytes ending at the buffer
/// byte given.
pub(super) fn laid(
    end: &romacs_layout_input::WindowEnd,
    byte_end: usize,
    base: usize,
    len: usize,
    at_zv: bool,
    segments: Option<&[mini_window::Segment]>,
) -> Laid {
    let byte = |display: usize| segments.map_or(base + display, |s| shown_byte(s, display));
    let visible_end = match end.visible_end > len { true if at_zv => usize::MAX, true => byte(len), false => byte(end.visible_end) };
    Laid { end: byte_end, visible_end, body_height: end.body_height }
}

fn move_raw_bytes(raw: &[usize], segments: &[mini_window::Segment]) -> Vec<usize> {
    if raw.is_empty() {
        return Vec::new();
    }
    if !raw.is_sorted() {
        return segments
            .iter()
            .filter(|s| !s.string)
            .flat_map(|s| {
                let (display, from, len) = (s.display, s.buffer, s.len);
                raw.iter()
                    .filter(move |&&p| (from..from + len).contains(&p))
                    .map(move |&p| p - from + display)
            })
            .collect();
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut ri = 0;
    for s in segments.iter().filter(|s| !s.string) {
        let (from, to, display) = (s.buffer, s.buffer + s.len, s.display);
        while ri < raw.len() && raw[ri] < from {
            ri += 1;
        }
        while ri < raw.len() && raw[ri] < to {
            out.push(raw[ri] - from + display);
            ri += 1;
        }
    }
    out
}

fn push_string_newline_extends(
    text: &str,
    s: mini_window::Segment,
    runs: &[FaceRun],
    run_idx: &mut usize,
    default_decorated: bool,
    moved: &mut Vec<romacs_layout_input::Extend>,
) {
    let slice = text.as_bytes().get(s.display..s.display + s.len).unwrap_or(&[]);
    for offset in memchr::memchr_iter(b'\n', slice) {
        let byte = s.display + offset;
        while *run_idx < runs.len() && runs[*run_idx].bytes.end <= byte {
            *run_idx += 1;
        }
        let face = runs
            .get(*run_idx)
            .filter(|run| run.bytes.start <= byte)
            .map_or(FaceHandle(0), |run| run.face);
        if face != FaceHandle(0) || default_decorated {
            moved.push(romacs_layout_input::Extend { byte, face });
        }
    }
}

fn push_buffer_extends(
    s: mini_window::Segment,
    buf_end: usize,
    extends: &[romacs_layout_input::Extend],
    ext_idx: &mut usize,
    sorted: bool,
    moved: &mut Vec<romacs_layout_input::Extend>,
) {
    let (from, to, display) = (s.buffer, s.buffer + s.len, s.display);
    if sorted {
        while *ext_idx < extends.len() && extends[*ext_idx].byte < from {
            *ext_idx += 1;
        }
        while *ext_idx < extends.len() && extends[*ext_idx].byte < to {
            let e = extends[*ext_idx];
            if e.byte != buf_end {
                moved.push(romacs_layout_input::Extend { byte: e.byte - from + display, face: e.face });
            }
            *ext_idx += 1;
        }
    } else {
        moved.extend(
            extends
                .iter()
                .filter(|e| e.byte != buf_end && (from..to).contains(&e.byte))
                .map(|e| romacs_layout_input::Extend { byte: e.byte - from + display, face: e.face }),
        );
    }
}

fn move_extends(
    text: &str,
    buf_end: usize,
    runs: &[FaceRun],
    extends: &[romacs_layout_input::Extend],
    segments: &[mini_window::Segment],
    default_decorated: bool,
) -> Vec<romacs_layout_input::Extend> {
    let mut moved = Vec::with_capacity(extends.len());
    let sorted = extends.is_sorted_by_key(|e| e.byte);
    let (mut run_idx, mut ext_idx) = (0, 0);
    for &s in segments {
        if s.string {
            push_string_newline_extends(text, s, runs, &mut run_idx, default_decorated, &mut moved);
        } else {
            push_buffer_extends(s, buf_end, extends, &mut ext_idx, sorted, &mut moved);
        }
    }
    if sorted {
        while ext_idx < extends.len() && extends[ext_idx].byte < buf_end {
            ext_idx += 1;
        }
        while ext_idx < extends.len() && extends[ext_idx].byte == buf_end {
            moved.push(romacs_layout_input::Extend { byte: text.len(), face: extends[ext_idx].face });
            ext_idx += 1;
        }
    } else {
        moved.extend(
            extends
                .iter()
                .filter(|e| e.byte == buf_end)
                .map(|e| romacs_layout_input::Extend { byte: text.len(), face: e.face }),
        );
        moved.sort_by_key(|e| e.byte);
    }
    moved.dedup_by_key(|e| e.byte);
    moved
}

impl Vm {
    /// The mini-window's text with its overlay strings spliced in: SHOWN's
    /// text, start and point become what the window shows, and the answer
    /// is how that text maps to the buffer's. None, SHOWN as it was, where
    /// no overlay has a string to show.
    pub(super) fn splice_mini_window(&mut self, window: Value, buffer: Value, shown: &mut ShownText) -> Result<Option<Vec<mini_window::Segment>>> {
        let spliced = self.splice_overlay_strings(window, buffer, &shown.text.utf8)?;
        if !spliced.has_strings() { return Ok(None); }
        self.note_string();
        let TextSlice { utf8, face_runs, raw, extends } = &shown.text;
        let mut strings = Vec::with_capacity(spliced.string_faces.len());
        let ft = self.face_table(&shown.table);
        for (bytes, value) in &spliced.string_faces {
            strings.push(FaceRun { bytes: bytes.clone(), face: self.face_handle(ft, &mut shown.merged, *value) });
        }
        let runs = mini_window::display_face_runs(face_runs, &spliced.segments, strings);
        let raw = move_raw_bytes(raw, &spliced.segments);
        let moved = move_extends(
            &spliced.text,
            utf8.len(),
            &runs,
            extends,
            &spliced.segments,
            decorated(&shown.faces.default),
        );
        let (start, point) = (spliced.before_strings(shown.start_byte), spliced.cursor(shown.point_byte));
        shown.text = TextSlice { utf8: spliced.text, face_runs: runs, raw, extends: moved };
        (shown.start_byte, shown.point_byte) = (start, point);
        Ok(Some(spliced.segments))
    }
    /// The text WINDOW shows from its start, as a snapshot publishes it:
    /// for any window but the mini-window, only the bytes the rows of a
    /// window HEIGHT pixels tall can show, so that a frame costs what its
    /// windows show rather than what their buffers hold. Runs no Lisp.
    /// SPAN, buffer bytes, overrides the start and the rows: the text from
    /// SPAN's start through its end.
    pub(super) fn window_text(&mut self, window: Value, height: u32, span: Option<std::ops::Range<usize>>) -> Result<ShownText> {
        self.window_text_kept(window, height, span, true, None)
    }
    /// What WINDOW's text asked for HEIGHT and SPAN (`window_text`) is: its
    /// bytes, where it starts and point is, its line labels; and the rows
    /// it has unless a span, the region it highlights and whether it is
    /// the mini-window.
    fn question(&mut self, window: Value, height: u32, span: Option<std::ops::Range<usize>>, at: Option<usize>)
        -> Result<Asked> {
        let w = self.window(window)?;
        let (buffer, start, mini, vscroll) = (w.buffer, w.start, w.mini, w.vscroll_px);
        let start = self
            .marker_position_value(start)?
            .integer_value()
            .unwrap_or(1);
        self.mirror_shown(buffer)?;
        let point = self.window_point_value(window)?.as_integer()?;
        let region = self.snapshot_region(window, buffer, point)?;
        let table = self.display_faces_for(window, buffer)?;
        let floor = self.row_floor_of(&table);
        let (shown, start_byte, start, point_byte, point, at_zv, rows) = {
            let Ok(b) = self.shown_text(buffer) else {
                return Err("Unicode display buffer required".into());
            };
            let (point_byte, point) = match at {
                Some(at) => (at, b.char_of_byte(ByteOffset(at))?.position()),
                None => (b.byte_of_char(CharOffset::from_position(point).ok_or("index out of range")?)?.0, point),
            };
            let start_byte = match &span { Some(span) => span.start, None => b
                .byte_of_char(CharOffset::from_position(start).ok_or("index out of range")?)?
                .0 };
            // The mini-window splices overlay strings into its whole buffer.
            // Any other window publishes only the bytes its rows can show, so a
            // frame costs what the window shows, not what its buffer holds.
            let accessible = b.accessible();
            let rows = (span.is_none() && !mini).then(|| height.saturating_add(vscroll).div_ceil(floor) as usize);
            let shown = if let Some(span) = span { span.start.max(accessible.start.0)..span.end.min(accessible.end.0) } else if mini { 0..b.len_bytes() } else {
                crate::window::shown_bytes(b, accessible.start.0..accessible.end.0, start_byte, rows.unwrap_or(0))
            };
            let at_zv = shown.end >= accessible.end.0;
            // The display starts at START_BYTE, SPAN's start when given.
            let start = b.char_of_byte(ByteOffset(start_byte.clamp(accessible.start.0, accessible.end.0)))?.position();
            (shown, start_byte, start, point_byte, point, at_zv, rows)
        };
        // Labelled as from START, a span's too: GNU's iterator sizes them
        // from the line it starts on, not from the window's start.
        let labels = crate::prim::Leaf::new(self).window_line_numbers(window, start).ok().flatten();
        Ok((shown_rows::Question { shown, start_byte, start, point_byte, point, at_zv, labels }, rows, region, mini))
    }
    /// `window_text`, its rows read from the walk the window keeps when
    /// KEPT (`shown_rows`), else converted afresh; its cursor at buffer
    /// byte AT when given, else at point.
    pub(crate) fn window_text_kept(&mut self, window: Value, height: u32, span: Option<std::ops::Range<usize>>, kept: bool, at: Option<usize>) -> Result<ShownText> {
        // Conversion consults buffer-local variables, including aliases in
        // text properties. Use the same buffer as motion and the walk key.
        self.with_window_buffer(window, |vm, _| vm.window_text_in(window, height, span, kept, at))
    }

    fn window_text_in(&mut self, window: Value, height: u32, span: Option<std::ops::Range<usize>>, kept: bool, at: Option<usize>) -> Result<ShownText> {
        let asked = span.clone();
        let (mut question, rows, region, mini) = self.question(window, height, span, at)?;
        let buffer = self.window(window)?.buffer;
        // Where the window shows more than its buffer's characters, it
        // publishes the elements GNU's iterator delivers; where the iterator
        // refuses them, the characters. A window showing line numbers is
        // converted for each question: their width depends on point. A
        // walk is kept only while its window is converted (`keep_walk`):
        // a question outside that keys none.
        // The layout host first certifies the plain text it can show.
        // Testing the original span for display elements would scan
        // every byte of a long line, even outside the viewport.
        // An explicit position can differ from the actual point whose
        // row takes the scroll. Keep both positions in one coordinate space.
        if region.is_none() && let Some(rows) = rows
            && (at.is_none() || !self.hscrolls_current_line(window, buffer)?)
            && let Some(shown) = self.project_rows(window, buffer, &mut question, rows)? {
            self.display_state.faces.note_shown(self.window(window)?.id, &shown);
            return Ok(shown);
        }
        let elements = !mini && self.shows_elements(window, buffer, question.shown.clone())?;
        let converting = self.display_state.converting(self.window(window)?.id);
        let keyed = kept && converting && !mini && question.labels.is_none();
        let walk = if elements { self.element_walk(window, &mut question, rows, region.as_ref(), keyed)? } else { None };
        let walk = if let Some(walk) = walk { walk } else {
            let key = keyed.then(|| self.walk_key(window, region.as_ref(), false)).transpose()?;
            self.walk_over(window, question.shown.clone(), false, region.as_ref(), key)?.ok_or("window text unconverted")?
        };
        let shown = self.shown_from(window, &walk, question)?;
        if asked.is_none() { self.display_state.faces.note_shown(self.window(window)?.id, &shown); }
        self.keep_walk(window, walk)?;
        if keyed && self.display_check() { self.check_rows(window, height, asked.as_ref(), &shown)?; }
        Ok(shown)
    }
    /// Ask the layout host for a bounded publication only when the
    /// logical span would fill at least a chunk. Explicit caller spans
    /// (motion, measurement), display elements and the mini-window do
    /// their own conversion.
    fn project_rows(&mut self, window: Value, buffer: Value, question: &mut shown_rows::Question, rows: usize) -> Result<Option<ShownText>> {
        use romacs_layout_input::{Query, Reply};

        if question.shown.len() < romacs_store::CHUNK_BYTES || question.labels.is_some()
            || self.terminal_binding_for_buffer(buffer).is_some()
        {
            return Ok(None);
        }
        let query = Query::Project { start: question.start_byte, limit: question.shown.end, rows };
        let opts = crate::layout_view::QueryOpts { point_byte: Some(question.point_byte), ..Default::default() };
        match self.query_redisplay(window, buffer, opts, query)? {
            Some(Reply::Projection(Some(span))) => {
                question.at_zv &= span.end == question.shown.end;
                question.shown = span;
            }
            Some(Reply::Clipped(ranges)) => return self.clipped_rows(window, question, ranges).map(Some),
            _ => {}
        }
        Ok(None)
    }

    /// The element walk QUESTION's rows need, for a window of ROWS rows
    /// unless a span: hidden and replaced newlines end no row, so its text
    /// grows until as many newlines show as the window has rows. None
    /// where GNU's iterator refuses them. Kept by the window when KEYED.
    fn element_walk(&mut self, window: Value, question: &mut shown_rows::Question, rows: Option<usize>, region: Option<&std::ops::Range<usize>>, keyed: bool)
        -> Result<Option<shown_rows::Walk>> {
        let buffer = self.window(window)?.buffer;
        let key = keyed.then(|| self.walk_key(window, region, true)).transpose()?;
        let mut lines = rows.unwrap_or(0);
        loop {
            let Some(walk) = self.walk_over(window, question.shown.clone(), true, region, key.clone())? else { return Ok(None) };
            let Ok(b) = self.shown_text(buffer) else { return Err("Unicode display buffer required".into()) };
            let accessible = b.accessible();
            let to = b.char_of_byte(ByteOffset(question.shown.end))?.position();
            let shown = walk.newlines(question, to, question.shown.end >= accessible.end.0);
            let Some(rows) = rows.filter(|&rows| !question.at_zv && shown < rows) else { return Ok(Some(walk)) };
            lines *= 2;
            question.shown = crate::window::shown_bytes(b, accessible.start.0..accessible.end.0, question.start_byte, rows + lines);
            question.at_zv = question.shown.end >= accessible.end.0;
            self.keep_walk(window, walk)?;
        }
    }
    /// `produce_stretch_glyph`: each RELATIVE space FACTOR times the pixel
    /// width of its glyph C in FACES, among STRETCHES by byte.
    pub(super) fn relative_stretches(&mut self, relative: Vec<(usize, FaceHandle, char, f64)>, mut faces: Vec<Face>,
                                     stretches: &mut Vec<romacs_layout_input::Stretch>) -> Result<()> {
        for (byte, face, c, factor) in relative {
            let runs = vec![FaceRun { bytes: 0..c.len_utf8(), face }];
            let input = self.measure_input(faces, c.to_string(), runs)?;
            let advance = if self.ui.has_layout() { self.host_layout(&input)?.glyphs[0].0 } else { self.window_state.column };
            faces = input.faces;
            let width = romacs_layout_input::StretchWidth::Width { width: px::truncate64(factor * f64::from(advance)), zero_ok: false };
            let at = stretches.partition_point(|s: &romacs_layout_input::Stretch| s.byte < byte);
            stretches.insert(at, romacs_layout_input::Stretch { byte, width, tree: None, rule: None });
        }
        Ok(())
    }
    /// Whether WINDOW shows BUFFER's bytes SHOWN as more than its
    /// characters: text there has a `display' or `invisible' property, maybe
    /// through a category or an alias, or an overlay there has one, or a
    /// string to show.
    fn shows_elements(&mut self, window: Value, buffer: Value, shown: std::ops::Range<usize>) -> Result<bool> {
        use crate::known::Known;
        let display = [Known::Display, Known::Invisible].map(|k| self.known_symbol(k));
        let keys = [Known::Display, Known::Invisible, Known::BeforeString, Known::AfterString].map(|k| self.known_symbol(k));
        let names = [Known::Display, Known::Invisible, Known::Category].map(|k| self.known_symbol(k));
        let Ok(b) = self.shown_text(buffer) else { return Ok(false) };
        let (at, end) = (ByteOffset(shown.start), ByteOffset(shown.end));
        // An overlay ending at the start shows its after-string there, one
        // starting at the end its before-string: the characters around.
        let low = b.char_start_before(shown.start);
        let high = b.char_end_at(shown.end);
        let around = ByteOffset(low)..ByteOffset(high);
        for name in names {
            if b.store().props_is_empty() { break; }
            let Some(key) = crate::properties::Key::of(name) else { continue };
            let sk = crate::store_val::store_key(key);
            if b.store().props_ref_at(at.0).is_some_and(|(s, _)| s.get(sk).is_some())
                || b.store().props().single_prop_change(romacs_store::Dir::Forward, at.0, end.0, sk).0 < end.0
            {
                return Ok(true);
            }
        }
        let (aliases, defaults) = self.textget_variables();
        for entry in self.list_values(aliases)? {
            if self.cons_pair(entry).is_ok_and(|(key, _)| display.contains(&key)) { return Ok(true); }
        }
        if defaults != Value::NIL { return Ok(true); }
        let mut found = false;
        let mut overlays = vec![];
        self.visit_overlays_in(buffer, around, |overlay, _| overlays.push(overlay))?;
        for overlay in overlays {
            if !self.overlay_applies_to(overlay, window) { continue; }
            for key in keys { found |= self.overlay_get(overlay, key)? != Value::NIL; }
        }
        // A character GNU shows as an escape, a control sequence, a box or a
        // display table's glyphs: the elements carry them, each glyph in
        // its own face, for the host to paint and measure as GNU shows them.
        if !found {
            // The glyph scan skips ordinary ASCII. Honor its explicit
            // substitutions even if no other byte needs the iterator.
            if self.glyphless_override(buffer, true)? { return Ok(true); }
            let Ok(b) = self.shown_text(buffer) else { return Ok(false) };
            let plain = b.store_text().chunks(shown.clone()).is_ok_and(|mut it| {
                it.all(|(slice, _)| plain_bytes(slice.as_bytes()))
            });
            let tables = [Known::BufferDisplayTable, Known::StandardDisplayTable].into_iter()
                .map(|k| { let slot = self.known_slot(k); self.value_in_buffer(slot, buffer) })
                .any(|v| v.is_ok_and(|v| v != Value::NIL && v != Value::UNBOUND));
            if !plain || tables { found = crate::prim::Leaf::new(self).window_text_shows_glyphs(window, shown.start, shown.end).unwrap_or(false); }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use romacs_layout_input::Extend;

    fn ref_move_raw(raw: &[usize], segments: &[mini_window::Segment]) -> Vec<usize> {
        segments
            .iter()
            .filter(|s| !s.string)
            .flat_map(|s| {
                let (display, from, len) = (s.display, s.buffer, s.len);
                raw.iter()
                    .filter(move |&&p| (from..from + len).contains(&p))
                    .map(move |&p| p - from + display)
            })
            .collect()
    }

    fn ref_move_extends(
        text: &str,
        buf_end: usize,
        runs: &[FaceRun],
        extends: &[Extend],
        segments: &[mini_window::Segment],
        default_decorated: bool,
    ) -> Vec<Extend> {
        let mut moved = vec![];
        for s in segments {
            if s.string {
                for (offset, c) in text.get(s.display..s.display + s.len).unwrap_or("").char_indices() {
                    let byte = s.display + offset;
                    let face = runs.iter().find(|run| run.bytes.contains(&byte)).map_or(FaceHandle(0), |run| run.face);
                    if c == '\n' && (face != FaceHandle(0) || default_decorated) {
                        moved.push(Extend { byte, face });
                    }
                }
            } else {
                let (from, len, display) = (s.buffer, s.len, s.display);
                moved.extend(
                    extends
                        .iter()
                        .filter(|e| e.byte != buf_end && (from..from + len).contains(&e.byte))
                        .map(|e| Extend { byte: e.byte - from + display, face: e.face }),
                );
            }
        }
        moved.extend(
            extends
                .iter()
                .filter(|e| e.byte == buf_end)
                .map(|e| Extend { byte: text.len(), face: e.face }),
        );
        moved.sort_by_key(|e| e.byte);
        moved.dedup_by_key(|e| e.byte);
        moved
    }

    #[test]
    fn raw_and_newline_offsets_keep_native_width_through_a_splice() {
        let base = usize::MAX / 2;
        let segment = mini_window::Segment { display: base + 5, buffer: base, len: 3, string: false };
        let face = FaceHandle(3);
        assert_eq!(move_raw_bytes(&[base, base + 2], &[segment]), [base + 5, base + 7]);
        let extends = [Extend { byte: base + 1, face }];
        let mut moved = Vec::new();
        let mut index = 0;
        push_buffer_extends(segment, base + 3, &extends, &mut index, true, &mut moved);
        assert_eq!(moved, [Extend { byte: base + 6, face }]);
    }

    #[test]
    fn move_raw_extends_and_display_byte_match_reference() {
        let segments = vec![
            mini_window::Segment { display: 0, buffer: 0, len: 5, string: true },
            mini_window::Segment { display: 5, buffer: 0, len: 4, string: false },
            mini_window::Segment { display: 9, buffer: 4, len: 0, string: true },
            mini_window::Segment { display: 9, buffer: 4, len: 6, string: true },
            mini_window::Segment { display: 15, buffer: 4, len: 6, string: false },
            mini_window::Segment { display: 21, buffer: 10, len: 3, string: true },
        ];
        let text = "ab\nc\ndefgXX\nYY\nhijklmZ\n!";
        assert_eq!(text.len(), 24);
        let runs = vec![
            FaceRun { bytes: 0..3, face: FaceHandle(0) },
            FaceRun { bytes: 3..12, face: FaceHandle(2) },
            FaceRun { bytes: 12..18, face: FaceHandle(0) },
            FaceRun { bytes: 18..24, face: FaceHandle(5) },
        ];
        let raw = vec![1, 3, 5, 9];
        let extends = vec![
            Extend { byte: 2, face: FaceHandle(1) },
            Extend { byte: 2, face: FaceHandle(9) },
            Extend { byte: 6, face: FaceHandle(3) },
            Extend { byte: 10, face: FaceHandle(4) },
        ];
        assert_eq!(move_raw_bytes(&raw, &segments), ref_move_raw(&raw, &segments));
        for default_dec in [false, true] {
            assert_eq!(
                move_extends(text, 10, &runs, &extends, &segments, default_dec),
                ref_move_extends(text, 10, &runs, &extends, &segments, default_dec),
                "default_decorated={default_dec}"
            );
        }

        // Verify ShownText::display_byte and string_offset binary search vs linear scan
        let mut vm = Vm::new();
        let win = vm.eval_source_raw("(selected-window)").expect("win");
        let buf = vm.eval_source_raw("(current-buffer)").expect("buf");
        let table = vm.display_faces_for(win, buf).expect("table");
        let faces = WindowFaces::new(vm.face_table(&table));
        let shown = ShownText {
            text: TextSlice { utf8: text.to_owned(), face_runs: runs, raw: vec![], extends: vec![] },
            start_byte: 0,
            point_byte: 0,
            faces,
            base: 0,
            range: 0..10,
            at_zv: true,
            table,
            merged: std::collections::HashMap::new(),
            segments: Some(segments.clone()),
            stretches: vec![],
            images: vec![],
            wrap_flips: vec![],
            line_numbers: None,
            marks: None,
        };
        for b in 0..=14 {
            let mut ref_disp = text.len();
            for s in &segments {
                if s.string {
                    if s.buffer >= b { ref_disp = s.display; break; }
                } else if b < s.buffer {
                    ref_disp = s.display; break;
                } else if b < s.buffer + s.len {
                    ref_disp = s.display + (b - s.buffer); break;
                }
            }
            assert_eq!(shown.display_byte(b), ref_disp, "display_byte({b})");
        }
        assert_eq!(shown.string_offset(11, 4, &text[9..15]), Some(2));
        assert_eq!(shown.string_offset(6, 0, &text[5..9]), None);
    }
}
