//! The mini-window's display (xdisp.c): its buffer's text with the overlay
//! strings the display iterator delivers at each position
//! (load_overlay_strings), and the height that display takes
//! (resize_mini_window). Completion UIs such as icomplete show their
//! candidates this way. Other windows do not show overlay strings yet:
//! their point visibility and scrolling (redisplay.rs) count buffer lines,
//! not display lines.
use crate::{data::Object, overlay_order::OverlayEntry, *};
use crate::width_rule::WidthRule;
use romacs_layout_input::{FaceRun, LineWrap};
use std::fmt::Write as _;
use std::ops::Range;

/// A run of display text: `len` bytes of buffer text from buffer byte
/// `buffer`, or, when `string`, an overlay string shown at buffer byte `buffer`.
#[derive(Clone, Copy, Debug, PartialEq, romacs_snapshot::Snapshot)]
pub(crate) struct Segment {
    pub display: usize,
    pub buffer: usize,
    pub len: usize,
    pub string: bool,
}

/// A buffer's text with its overlay strings spliced in.
#[derive(Default)]
pub(super) struct Spliced {
    pub text: String,
    /// The `face' property of each run of string text, in display bytes.
    pub string_faces: Vec<(Range<usize>, Value)>,
    pub segments: Vec<Segment>,
    /// (buffer byte, display byte): the first string character shown at
    /// that buffer byte whose `cursor' property is non-nil.
    pub cursors: Vec<(usize, usize)>,
}

impl Spliced {
    pub fn has_strings(&self) -> bool {
        self.segments.iter().any(|s| s.string)
    }
    /// Where BUFFER's text shows, after the strings at BUFFER.
    pub fn after_strings(&self, buffer: usize) -> usize {
        display_of(&self.segments, buffer, self.text.len())
    }
    /// Where point at BUFFER shows: on a string character there that asks
    /// for the cursor, else after the strings (set_cursor_from_row).
    pub fn cursor(&self, buffer: usize) -> usize {
        self.cursors
            .binary_search_by_key(&buffer, |&(b, _)| b)
            .map_or_else(|_| self.after_strings(buffer), |idx| self.cursors[idx].1)
    }
    /// Where a display starting at BUFFER begins: before the strings there.
    pub fn before_strings(&self, buffer: usize) -> usize {
        let idx = self.segments.partition_point(|s| s.buffer < buffer);
        match self.segments.get(idx) {
            Some(s) if s.string && s.buffer == buffer => s.display,
            _ => self.after_strings(buffer),
        }
    }
}

/// The display byte of BUFFER's own text in SEGMENTS (END past the text).
fn display_of(segments: &[Segment], buffer: usize, end: usize) -> usize {
    let idx = segments.partition_point(|s| {
        let seg_end = if s.string { s.buffer } else { s.buffer + s.len };
        seg_end <= buffer
    });
    match segments.get(idx) {
        Some(s) if !s.string && s.buffer <= buffer => s.display + (buffer - s.buffer),
        _ => end,
    }
}

/// The buffer byte shown at display byte DISPLAY: a string's own position
/// for its characters, BUFFER_END past the text.
pub(crate) fn buffer_of(segments: &[Segment], display: usize, buffer_end: usize) -> usize {
    let idx = segments.partition_point(|s| s.display + s.len <= display);
    match segments.get(idx) {
        Some(s) if s.display <= display => {
            if s.string { s.buffer } else { s.buffer + (display - s.display) }
        }
        _ => buffer_end,
    }
}

/// The buffer byte a window showing SEGMENTS ends at, its layout ending at
/// display byte DISPLAY: the end of its last row showing text (GNU's
/// window_end_pos, from try_window's last_text_row). A display that runs
/// past the last element (`Vm::window_text' closes SEGMENTS with the end of
/// the text published) ends there, but for text hidden from just after a
/// shown newline: the empty row left for it shows no text, so the row
/// before it ends the window. NEWLINE says whether a buffer byte is one.
pub(crate) fn shown_end(segments: &[Segment], display: usize, buffer_end: usize, newline: impl Fn(usize) -> bool) -> usize {
    let end = buffer_of(segments, display, buffer_end);
    match segments {
        [.., last, past] if display >= past.display && !last.string && last.len > 0 => {
            let hidden = last.buffer + last.len;
            if hidden < past.buffer && newline(hidden - 1) { hidden } else { end }
        }
        _ => end,
    }
}

fn push_merged_run(merged: &mut Vec<FaceRun>, run: FaceRun) {
    match merged.last_mut() {
        Some(last) if last.face == run.face && last.bytes.end == run.bytes.start => {
            last.bytes.end = run.bytes.end;
        }
        _ => merged.push(run),
    }
}

fn runs_disjoint_sorted(runs: &[FaceRun]) -> bool {
    runs.iter().all(|r| r.bytes.start <= r.bytes.end)
        && runs.windows(2).all(|w| w[0].bytes.end <= w[1].bytes.start)
}

fn buf_segments_sorted(segments: &[Segment]) -> bool {
    let mut prev: Option<(usize, usize)> = None;
    for s in segments.iter().filter(|s| !s.string) {
        if let Some((buf_end, disp_end)) = prev
            && (s.buffer < buf_end || s.display < disp_end)
        {
            return false;
        }
        prev = Some((s.buffer + s.len, s.display + s.len));
    }
    true
}

fn sweep_buffer_runs(runs: &[FaceRun], segments: &[Segment]) -> Vec<FaceRun> {
    let mut moved = Vec::new();
    let mut r_idx = 0;
    for s in segments.iter().filter(|s| !s.string) {
        let end = s.buffer + s.len;
        while r_idx < runs.len() && runs[r_idx].bytes.end <= s.buffer {
            r_idx += 1;
        }
        let mut j = r_idx;
        while j < runs.len() && runs[j].bytes.start < end {
            let run = &runs[j];
            if s.buffer < run.bytes.end {
                let (from, to) = (run.bytes.start.max(s.buffer), run.bytes.end.min(end));
                moved.push(FaceRun {
                    bytes: s.display + from - s.buffer..s.display + to - s.buffer,
                    face: run.face,
                });
            }
            if run.bytes.end <= end {
                r_idx = j + 1;
            }
            j += 1;
        }
    }
    moved
}

fn merge_sorted_runs(strings: Vec<FaceRun>, buf_runs: Vec<FaceRun>) -> Vec<FaceRun> {
    let mut merged = Vec::with_capacity(strings.len() + buf_runs.len());
    let mut a = strings.into_iter().peekable();
    let mut b = buf_runs.into_iter().peekable();
    while let (Some(sa), Some(sb)) = (a.peek(), b.peek()) {
        let next = if sa.bytes.start <= sb.bytes.start { a.next() } else { b.next() };
        if let Some(run) = next {
            push_merged_run(&mut merged, run);
        }
    }
    for run in a.chain(b) {
        push_merged_run(&mut merged, run);
    }
    merged
}

/// The display's face runs: RUNS over buffer bytes moved to where SEGMENTS
/// show that text, and STRINGS, already in display bytes, between them.
pub(super) fn display_face_runs(runs: &[FaceRun], segments: &[Segment], mut strings: Vec<FaceRun>) -> Vec<FaceRun> {
    if runs_disjoint_sorted(runs) && buf_segments_sorted(segments) {
        if !strings.is_sorted_by_key(|r| r.bytes.start) {
            strings.sort_by_key(|r| r.bytes.start);
        }
        let buf_runs = sweep_buffer_runs(runs, segments);
        return merge_sorted_runs(strings, buf_runs);
    }
    let mut out = strings;
    for s in segments.iter().filter(|s| !s.string) {
        let end = s.buffer + s.len;
        for run in runs.iter().filter(|r| r.bytes.start < end && s.buffer < r.bytes.end) {
            let (from, to) = (run.bytes.start.max(s.buffer), run.bytes.end.min(end));
            out.push(FaceRun { bytes: s.display + from - s.buffer..s.display + to - s.buffer, face: run.face });
        }
    }
    out.sort_by_key(|r| r.bytes.start);
    let mut merged = Vec::with_capacity(out.len());
    for run in out {
        push_merged_run(&mut merged, run);
    }
    merged
}

/// Where each display row of TEXT starts, a byte offset: every text line
/// starts one, and unless WRAP truncates, a glyph that does not fit in
/// what is left of a row of WIDTH columns starts the next, or under
/// `word-wrap' the row's last wrap point (the first glyph after spaces or
/// TABs) does, as GNU's word wrap and romacs-layout break it. A TAB goes
/// to the next stop of TAB_WIDTH columns from its line's start, counting
/// the rows before it (continuation_lines_width; a TAB that does not fit
/// counts its row as full); any other character its width by RULE
/// (width_rule.rs).
fn row_starts(text: &str, width: usize, wrap: LineWrap, rule: &WidthRule) -> Vec<usize> {
    let advance = |c: char, line_x: usize| rule.columns(c as u32, line_x);
    let mut starts = vec![0];
    // AT is the row's x, CONTINUED the line's rows before it; WRAP_AT the
    // row's last wrap point and its x.
    let (mut at, mut continued, mut space, mut wrap_at) = (0, 0, false, None::<(usize, usize)>);
    for (byte, c) in text.char_indices() {
        if c == '\n' {
            starts.push(byte + 1);
            (at, continued, space, wrap_at) = (0, 0, false, None);
            continue;
        }
        let white = c == ' ' || c == '\t';
        if wrap == LineWrap::Word && space && !white { wrap_at = Some((byte, at)); }
        space = white;
        let mut glyph = advance(c, at + continued);
        while wrap != LineWrap::Truncate && at > 0 && at + glyph > width {
            match wrap_at.take().filter(|&(_, x)| x > 0) {
                // The row's glyphs from its wrap point keep their line x.
                Some((start, x)) => { starts.push(start); at -= x; continued += x; }
                None => {
                    starts.push(byte);
                    continued += if c == '\t' { width } else { at };
                    at = 0;
                }
            }
            glyph = advance(c, at + continued);
        }
        at += glyph;
    }
    starts
}

/// Leave tabs for row measurement and layout, which know the widths
/// of the preceding glyphs. Show other controls as ^X and raw bytes as \OOO.
fn displayed(c: u32, out: &mut String) {
    match c {
        0x0a => out.push('\n'),
        0x09 => out.push('\t'),
        0x00..=0x1f | 0x7f => {
            out.push('^');
            if let Some(ch) = char::from_u32(c ^ 0x40) {
                out.push(ch);
            }
        }
        0x3f_ff80..=0x3f_ffff => {
            let _ = write!(out, "\\{:o}", c - 0x3f_ff00);
        }
        _ => out.push(char::from_u32(c).unwrap_or('\u{fffd}')),
    }
}

#[expect(clippy::needless_bitwise_bool, reason = "branch-free ASCII scan vectorizes")]
fn plain_display_ascii(chunk: &[u8]) -> bool {
    !chunk.iter().fold(false, |odd, &c| odd | ((c < 0x20) & (c != b'\n') & (c != b'\t')) | (c >= 0x7f))
}

fn push_displayed_chunk(chunk: &[u8], multibyte: bool, out: &mut String) {
    if plain_display_ascii(chunk)
        && let Ok(s) = std::str::from_utf8(chunk)
    {
        out.push_str(s);
        return;
    }
    for c in crate::lstring::chars_of(chunk, multibyte) {
        displayed(c, out);
    }
}

struct PropSetPlist<'a> {
    set: Option<&'a romacs_store::PropSet<crate::store_val::StoreVal>>,
    pool: &'a crate::store_val::StorePool,
}

impl crate::properties::Plist for PropSetPlist<'_> {
    fn property(&self, key: crate::properties::Key) -> Option<Value> {
        let set = self.set?;
        set.get(crate::store_val::store_key(key)).map(|p| self.pool.resolve(&p.value))
    }
}

struct SpliceCtx {
    at: usize,
    face: Value,
    cursor: Value,
    has_cursor: bool,
}

impl Vm {
    /// BUFFER's TEXT as WINDOW displays it, with the before- and
    /// after-strings of the overlays that apply to WINDOW.
    pub(super) fn splice_overlay_strings(&mut self, window: Value, buffer: Value, text: &str) -> Result<Spliced> {
        let groups: Vec<(usize, Vec<Value>)> = self
            .overlay_strings(window, buffer)?
            .into_iter()
            .filter(|(at, _)| *at <= text.len())
            .collect();
        let mut out = Spliced::default();
        let extra: usize = groups
            .iter()
            .flat_map(|(_, strings)| strings.iter())
            .filter_map(|&s| self.str_view(s))
            .map(|v| v.bytes().len())
            .sum();
        let _ = out.text.try_reserve(text.len().saturating_add(extra));
        let face = self.known_symbol(crate::known::Known::Face);
        let cursor = self.known_symbol(crate::known::Known::Cursor);
        let mut copied = 0;
        for (at, strings) in groups {
            if at > copied {
                out.segments.push(Segment { display: out.text.len(), buffer: copied, len: at - copied, string: false });
                out.text.push_str(&text[copied..at]);
            }
            copied = at;
            for string in strings {
                let start = out.text.len();
                self.splice_string(string, at, face, cursor, &mut out)?;
                out.segments.push(Segment { display: start, buffer: at, len: out.text.len() - start, string: true });
            }
        }
        if text.len() > copied {
            out.segments.push(Segment { display: out.text.len(), buffer: copied, len: text.len() - copied, string: false });
            out.text.push_str(&text[copied..]);
        }
        Ok(out)
    }

    fn splice_run(
        &self,
        chunk: &[u8],
        multibyte: bool,
        set: Option<&romacs_store::PropSet<crate::store_val::StoreVal>>,
        ctx: &mut SpliceCtx,
        out: &mut Spliced,
    ) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let plist = PropSetPlist { set, pool: &self.store_pool };
        let value = self.annotation_resolve(&plist, ctx.face)?;
        let start = out.text.len();
        push_displayed_chunk(chunk, multibyte, &mut out.text);
        let end = out.text.len();
        match out.string_faces.last_mut() {
            Some((run, last)) if run.end == start && *last == value => run.end = end,
            _ => out.string_faces.push((start..end, value)),
        }
        if !ctx.has_cursor && self.annotation_resolve(&plist, ctx.cursor)? != Value::NIL {
            out.cursors.push((ctx.at, start));
            ctx.has_cursor = true;
        }
        Ok(())
    }

    fn splice_string(&self, string: Value, at: usize, face: Value, cursor: Value, out: &mut Spliced) -> Result<()> {
        let mut ctx = SpliceCtx {
            at,
            face,
            cursor,
            has_cursor: out.cursors.last().is_some_and(|&(b, _)| b == at),
        };
        let (aliases, defaults) = self.textget_variables();
        let no_globals = aliases == Value::NIL && defaults == Value::NIL;
        match self.object_if(string) {
            Some(Object::String(s) | Object::RawString(s)) => {
                let view = s.view();
                if view.bytes.is_empty() {
                    return Ok(());
                }
                let runs = s.properties.runs();
                if runs.is_empty() {
                    return self.splice_run(view.bytes, view.multibyte, None, &mut ctx, out);
                }
                if !ctx.has_cursor
                    && no_globals
                    && !s.properties.has_key(crate::properties::Key::CATEGORY)
                    && crate::properties::Key::of(cursor).is_some_and(|k| !s.properties.has_key(k))
                {
                    ctx.has_cursor = true;
                }
                let mut offset = 0;
                for (len, set) in runs.runs() {
                    let stop = (offset + len).min(view.bytes.len());
                    self.splice_run(&view.bytes[offset..stop], view.multibyte, Some(set), &mut ctx, out)?;
                    offset = stop;
                    if offset >= view.bytes.len() {
                        break;
                    }
                }
                if offset < view.bytes.len() {
                    self.splice_run(&view.bytes[offset..], view.multibyte, None, &mut ctx, out)?;
                }
                Ok(())
            }
            Some(Object::Bytes(bytes)) => self.splice_run(bytes, false, None, &mut ctx, out),
            _ => Err("overlay string required".into()),
        }
    }

    /// Each buffer byte where overlay strings show in WINDOW, in order,
    /// with its strings in load_overlay_strings' order: the after-strings
    /// of overlays ending there and the before-strings of those starting there.
    fn overlay_strings(&mut self, window: Value, buffer: Value) -> Result<Vec<(usize, Vec<Value>)>> {
        let (before, after, priority) =
            (self.known_symbol(crate::known::Known::BeforeString), self.known_symbol(crate::known::Known::AfterString), self.known_symbol(crate::known::Known::Priority));
        let Ok(b) = self.shown_text(buffer) else { return Err("text buffer required".into()) };
        let end = b.len_bytes();
        let mut overlays = vec![];
        self.visit_overlays_in(buffer, coordinates::ByteOffset(0)..coordinates::ByteOffset(end), |overlay, _| overlays.push(overlay))?;
        let mut shown = vec![];
        for overlay in overlays {
            if !self.overlay_applies_to(overlay, window) { continue; }
            let Some((start, end)) = self.overlay_range(overlay)? else { continue };
            let priority = self.overlay_property(overlay, priority)?.integer_value().unwrap_or(0);
            for (key, at, is_after) in [(before, start, false), (after, end, true)] {
                let string = self.overlay_property(overlay, key)?;
                if self.str_view(string).is_some_and(|s| s.chars > 0) {
                    shown.push((at as usize, OverlayEntry { overlay, string, priority, after: is_after, start: i64::from(start) }));
                }
            }
        }
        // By position, then in itree order: decreasing start.
        shown.sort_by_key(|&(at, entry)| (at, std::cmp::Reverse(entry.start)));
        let mut out: Vec<(usize, Vec<OverlayEntry>)> = vec![];
        for (at, entry) in shown {
            match out.last_mut() {
                Some((last, entries)) if *last == at => entries.push(entry),
                _ => out.push((at, vec![entry])),
            }
        }
        Ok(out.into_iter().map(|(at, entries)| (at, overlay_order::display_order(entries))).collect())
    }

    /// xdisp.c resize_mini_window: give the mini-window the lines its
    /// display needs (each line's rows as its window wraps it), within
    /// `max-mini-window-height', as
    /// `resize-mini-windows' allows: nil never resizes; `grow-only' grows
    /// the active minibuffer and otherwise fits the echo area exactly; t
    /// always fits exactly. Display starts at the beginning unless
    /// `redisplay-adhoc-scroll-in-resize-mini-windows' is nil; when the
    /// text does not fit, that variable shows its end instead. True when
    /// the mini-window's height changed.
    /// MINI is top-level frame ROOT's mini-window; ROOT's native height
    /// bounds it.
    pub(crate) fn resize_mini_window(&mut self, root: Value, mini: Value) -> Result<bool> {
        let value = |vm: &mut Self, k: crate::known::Known| { let slot = vm.known_slot(k); vm.variable_value(slot) };
        let mode = value(self, crate::known::Known::ResizeMiniWindows)?;
        if value(self, crate::known::Known::InhibitRedisplay)? != Value::NIL { return Ok(false); }
        let adhoc = value(self, crate::known::Known::AdhocScrollInResizeMiniWindows)? != Value::NIL;
        let (buffer, marker, width) = { let w = self.window(mini)?; (w.buffer, w.start, w.width) };
        let Ok(b) = self.shown_text(buffer) else { return Err("text buffer required".into()) };
        // A placeholder counts the columns of the character it stands for.
        let (text, empty) = (b.slice_standing_in(coordinates::ByteOffset(0)..coordinates::ByteOffset(b.len_bytes()), &crate::text::COLUMN_STAND_INS)?.into_owned(), b.accessible().is_empty());
        let begv = b.char_of_byte(b.accessible().start)?.0 as i64 + 1;
        if adhoc { self.set_window_start_if_moved(marker, buffer, begv)?; }
        if mode == Value::NIL || mode == Value::UNBOUND { return Ok(false); }
        let spliced = self.splice_overlay_strings(mini, buffer, &text)?;
        let unit = self.window_state.line.max(1);
        let total = self.top_geometry(root)?.height;
        let limit = value(self, crate::known::Known::MaxMiniWindowHeight)?;
        let max = match self.object_if(limit) {
            Some(Object::Float(f)) => (f * f64::from(total)) as i64,
            _ => limit.integer_value().map_or(i64::from(total / 4), |n| n.saturating_mul(i64::from(unit))),
        }.clamp(i64::from(unit), i64::from(total.max(unit)));
        let max_lines = (max / i64::from(unit)) as usize;
        // The text area between its fringes, less the continuation glyph
        // on a window without a right fringe, as GNU's init_iterator makes
        // the last visible x: the host's advance for it where a host lays
        // the frame out (romacs-layout reserves the same), else its columns.
        let column = self.window_state.column.max(1);
        let [left, right] = self.window_fringe_widths(mini)?;
        let (wrap, rule) = (self.window_line_wrap(mini, buffer)?, self.buffer_width_rule(buffer)?);
        let area = width.saturating_sub(left + right);
        let rows = |reserved: u32| row_starts(&spliced.text, (area.saturating_sub(reserved) / column).max(1) as usize, wrap, &rule);
        // Rows that no glyph up to half a row wide changes need no measure
        // of it, as an empty or short echo area's at every redisplay.
        let starts = if right > 0 { rows(0) } else {
            let short = rows(area / 2);
            if short == rows(0) { short } else {
                let glyph = self.line_glyphs(buffer)?[1].unwrap_or('\\');
                let cells = rule.width(glyph as u32) as u32 * column;
                rows(if self.has_layout_host() { self.host_default_advance(glyph).map_or(cells, |(advance, _)| advance) } else { cells })
            }
        };
        let lines = starts.len();
        if lines > max_lines && adhoc {
            // Start at the screen row that shows the last MAX_LINES, a
            // continuation row of a text line too (xdisp.c resize_mini_window).
            let byte = buffer_of(&spliced.segments, starts[lines - max_lines], text.len());
            let Ok(b) = self.shown_text(buffer) else { return Err("text buffer required".into()) };
            let start = b.char_of_byte(coordinates::ByteOffset(byte))?.0 as i64 + 1;
            self.set_window_start_if_moved(marker, buffer, start)?;
        }
        let height = lines.min(max_lines).max(1) as u32;
        let old = self.top_geometry(root)?.mini_lines;
        // grow-only's shrink to one line, then the next cycle's growth
        // (window.c shrink_mini_window), in one step.
        let exact = mode != self.known_symbol(crate::known::Known::GrowOnly) || empty || !self.minibuffer_active();
        if height > old || (exact && height != old) {
            self.top_geometry_mut(root)?.mini_lines = height;
            return Ok(true);
        }
        Ok(false)
    }

    fn set_window_start_if_moved(&mut self, marker: Value, buffer: Value, start: i64) -> Result<()> {
        if self.marker_position_value(marker)?.integer_value() != Some(start) {
            self.set_marker_object(marker, Value::integer(start)?, buffer)?;
        }
        Ok(())
    }

    /// Whether a minibuffer is active (minibuf.c minibuf_level).
    fn minibuffer_active(&mut self) -> bool {
        let slot = self.slot("romacs--minibuf-level");
        self.variable_value(slot).ok().and_then(|v| v.integer_value()).is_some_and(|level| level > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows of 10 columns: continuation breaks at the edge, word wrap after
    /// the last run of spaces, or at the edge for a word that fills a row.
    #[test]
    fn rows_break_as_the_window_wraps_them() {
        let text = "aaaa bbbb cccc\nxxxxxxxxxxxxyy z";
        assert_eq!(row_starts(text, 10, LineWrap::Window, &WidthRule::plain(8)), vec![0, 10, 15, 25]);
        assert_eq!(row_starts(text, 10, LineWrap::Word, &WidthRule::plain(8)), vec![0, 10, 15, 25]);
        assert_eq!(row_starts("aaaa bbbbbb cc", 10, LineWrap::Word, &WidthRule::plain(8)), vec![0, 5]);
        assert_eq!(row_starts("aaaa bbbbbb cc", 10, LineWrap::Window, &WidthRule::plain(8)), vec![0, 10]);
        assert_eq!(row_starts("one  two three four", 10, LineWrap::Word, &WidthRule::plain(8)), vec![0, 9]);
        assert_eq!(row_starts("aaaa bbbbbbbbbbbbbbb", 10, LineWrap::Word, &WidthRule::plain(8)), vec![0, 5, 15]);
        assert_eq!(row_starts("aaaa bbbb cccc", 10, LineWrap::Truncate, &WidthRule::plain(8)), vec![0]);
        // A TAB that does not fit continues from the row's end, its stop
        // counted from the line's start; TAB_WIDTH sets the stops.
        assert_eq!(row_starts("aaaaaaaaa\tbbbb", 10, LineWrap::Window, &WidthRule::plain(8)), vec![0, 9]);
        assert_eq!(row_starts("ab\tc", 10, LineWrap::Window, &WidthRule::plain(4)), vec![0]);
        assert_eq!(row_starts("abcdefghi\tc", 10, LineWrap::Window, &WidthRule::plain(4)), vec![0, 9]);
    }

    fn ref_display_face_runs(runs: &[FaceRun], segments: &[Segment], strings: Vec<FaceRun>) -> Vec<FaceRun> {
        let mut out = strings;
        for s in segments.iter().filter(|s| !s.string) {
            let end = s.buffer + s.len;
            for run in runs.iter().filter(|r| r.bytes.start < end && s.buffer < r.bytes.end) {
                let (from, to) = (run.bytes.start.max(s.buffer), run.bytes.end.min(end));
                out.push(FaceRun { bytes: s.display + from - s.buffer..s.display + to - s.buffer, face: run.face });
            }
        }
        out.sort_by_key(|r| r.bytes.start);
        let mut merged: Vec<FaceRun> = vec![];
        for run in out {
            push_merged_run(&mut merged, run);
        }
        merged
    }

    #[test]
    fn display_face_runs_and_segment_lookups_match_reference() {
        use romacs_layout_input::FaceHandle;
        let segments = vec![
            Segment { display: 0, buffer: 0, len: 0, string: true },
            Segment { display: 0, buffer: 0, len: 5, string: false },
            Segment { display: 5, buffer: 5, len: 3, string: true },
            Segment { display: 8, buffer: 5, len: 4, string: true },
            Segment { display: 12, buffer: 5, len: 10, string: false },
            Segment { display: 22, buffer: 15, len: 2, string: true },
            Segment { display: 24, buffer: 15, len: 5, string: false },
        ];
        let runs = vec![
            FaceRun { bytes: 0..3, face: FaceHandle(1) },
            FaceRun { bytes: 3..12, face: FaceHandle(2) },
            FaceRun { bytes: 12..20, face: FaceHandle(3) },
        ];
        let strings = vec![
            FaceRun { bytes: 5..8, face: FaceHandle(2) },
            FaceRun { bytes: 8..10, face: FaceHandle(4) },
            FaceRun { bytes: 10..12, face: FaceHandle(2) },
            FaceRun { bytes: 22..24, face: FaceHandle(3) },
        ];
        let expected = ref_display_face_runs(&runs, &segments, strings.clone());
        let actual = display_face_runs(&runs, &segments, strings.clone());
        assert_eq!(actual, expected);

        // Unsorted fallback parity
        let unsorted_runs = vec![runs[2].clone(), runs[0].clone(), runs[1].clone()];
        assert_eq!(display_face_runs(&unsorted_runs, &segments, strings.clone()), expected);

        // Segment binary search lookups vs linear reference
        for b in 0..=25 {
            let ref_disp = segments
                .iter()
                .find(|s| !s.string && s.buffer <= b && b < s.buffer + s.len)
                .map_or(29, |s| s.display + b - s.buffer);
            assert_eq!(display_of(&segments, b, 29), ref_disp, "display_of({b})");
            let ref_before = segments
                .iter()
                .find(|s| s.string && s.buffer == b)
                .map_or(ref_disp, |s| s.display);
            let sp = Spliced {
                text: "x".repeat(29),
                string_faces: vec![],
                segments: segments.clone(),
                cursors: vec![(5, 6), (15, 23)],
            };
            assert_eq!(sp.before_strings(b), ref_before, "before_strings({b})");
            let ref_cur = sp.cursors.iter().find(|&&(cb, _)| cb == b).map_or(ref_disp, |&(_, d)| d);
            assert_eq!(sp.cursor(b), ref_cur, "cursor({b})");
        }
        for d in 0..=32 {
            let ref_buf = segments
                .iter()
                .find(|s| s.display <= d && d < s.display + s.len)
                .map_or(20, |s| if s.string { s.buffer } else { s.buffer + d - s.display });
            assert_eq!(buffer_of(&segments, d, 20), ref_buf, "buffer_of({d})");
        }
    }

    #[test]
    fn splice_overlay_strings_matches_char_by_char_property_textget() {
        let mut vm = Vm::new();
        let src = r#"
(progn
  (setplist 'my-cat '(face italic cursor t))
  (setplist 'nil-cat '(face nil))
  (setq char-property-alias-alist '((face my-face-alias)))
  (setq default-text-properties '(face underline))
  (insert "hello world")
  (let ((o1 (make-overlay 1 6))
        (o2 (make-overlay 6 6))
        (o3 (make-overlay 6 12)))
    (overlay-put o1 'before-string
      (concat (propertize "PRE" 'face 'bold)
              (propertize "\x01\t\n\x7f" 'category 'my-cat)))
    (overlay-put o1 'after-string
      (concat (propertize "A1" 'my-face-alias 'shadow)
              (propertize "C1" 'cursor 1)))
    (overlay-put o2 'before-string
      (concat (propertize "C2" 'cursor 2 'category 'nil-cat 'my-face-alias 'bold)
              "é中"
              (unibyte-string 65 255)))
    (overlay-put o3 'after-string "END"))
  (list (selected-window) (current-buffer)))
"#;
        let pair = vm.eval_source_raw(src).expect("setup");
        let (window, rest) = vm.cons_pair(pair).expect("pair");
        let (buffer, _) = vm.cons_pair(rest).expect("pair2");
        let text = "hello world";
        let actual = vm.splice_overlay_strings(window, buffer, text).expect("splice");

        // Reference char-by-char implementation using property_textget
        let face = vm.known_symbol(crate::known::Known::Face);
        let cursor = vm.known_symbol(crate::known::Known::Cursor);
        let mut expected = Spliced::default();
        let mut copied = 0;
        for (at, strings) in vm.overlay_strings(window, buffer).expect("ov").into_iter().filter(|(at, _)| *at <= text.len()) {
            if at > copied {
                expected.segments.push(Segment { display: expected.text.len(), buffer: copied, len: at - copied, string: false });
                expected.text.push_str(&text[copied..at]);
            }
            copied = at;
            for string in strings {
                let seg_start = expected.text.len();
                let chars: Vec<u32> = vm.str_view(string).expect("str").chars().collect();
                for (i, c) in chars.into_iter().enumerate() {
                    let start = expected.text.len();
                    displayed(c, &mut expected.text);
                    let pos = i64::try_from(i).expect("idx");
                    let value = vm.property_textget(string, pos, face).map_err(crate::forwarded::fault_text).expect("face");
                    match expected.string_faces.last_mut() {
                        Some((run, last)) if run.end == start && *last == value => run.end = expected.text.len(),
                        _ => expected.string_faces.push((start..expected.text.len(), value)),
                    }
                    if !expected.cursors.iter().any(|&(b, _)| b == at)
                        && vm.property_textget(string, pos, cursor).map_err(crate::forwarded::fault_text).expect("cursor") != Value::NIL
                    {
                        expected.cursors.push((at, start));
                    }
                }
                expected.segments.push(Segment { display: seg_start, buffer: at, len: expected.text.len() - seg_start, string: true });
            }
        }
        if text.len() > copied {
            expected.segments.push(Segment { display: expected.text.len(), buffer: copied, len: text.len() - copied, string: false });
            expected.text.push_str(&text[copied..]);
        }

        assert_eq!(actual.text, expected.text);
        assert_eq!(actual.string_faces, expected.string_faces);
        assert_eq!(actual.segments, expected.segments);
        assert_eq!(actual.cursors, expected.cursors);
    }
}
