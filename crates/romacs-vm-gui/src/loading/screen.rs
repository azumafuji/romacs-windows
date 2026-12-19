//! Compose the loading window, fitting the failure message before the logo.

use super::{BAR, ERROR_ROWS, FAILED_COLOUR, FAILED_STAGE, Step, filled_cells};
use romacs_display_protocol::px;
use romacs_display_protocol::text_animation::{LogoColours, TextAnimation, TextAnimationKind};
use romacs_layout_input::{
    BandStretches, CursorKinds, Face, FaceHandle, FaceRun, FontAlternativeState, FontSelectionState,
    FrameChrome, FrameSnapshot, Hscroll, LineWrap, NoFont, PlacedWindowSnapshot, TextSlice,
    UnderlineRules, WindowChrome, WindowSnapshot,
};
use std::sync::Arc;

pub(super) fn rgb(colour: u32) -> [u8; 3] {
    let [_, red, green, blue] = colour.to_be_bytes();
    [red, green, blue]
}

fn between(a: [u8; 3], b: [u8; 3]) -> [u8; 3] {
    std::array::from_fn(|i| u8::midpoint(a[i], b[i]))
}

/// What one frame of the screen shows.
pub(super) struct Shown<'a> {
    /// The motion setting published by Lisp, once it is available.
    pub(super) reduced: bool,
    /// The logo's share (at most 1) of the rows the words leave it.
    pub(super) scale: f64,
    /// What startup is doing.
    pub(super) label: &'a str,
    /// How full the bar is, 0 to 1.
    pub(super) filled: f64,
    /// A line each, under the bar.
    pub(super) steps: &'a [Step],
    /// Why startup failed, under the steps.
    pub(super) error: Option<&'a str>,
}

/// TEXT in rows of at most WIDTH characters, its own lines kept, and at
/// most ROWS of them: the last of rows cut short ends in an ellipsis.
pub(super) fn wrapped(text: &str, width: usize, rows: usize) -> Vec<String> {
    let width = width.max(1);
    let mut all = text.lines().flat_map(|line| {
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() { vec![String::new()] } else { chars.chunks(width).map(|row| row.iter().collect()).collect() }
    });
    let mut kept: Vec<String> = all.by_ref().take(rows).collect();
    if all.next().is_some() && let Some(last) = kept.last_mut() {
        if last.chars().count() >= width { last.pop(); }
        last.push('…');
    }
    kept
}

/// Counted steps use whole counters. Round half up without losing a step
/// when the counters are too large for the mantissa of a float.
fn counted_cells(done: u64, total: u64, width: u32) -> usize {
    if total == 0 { return width as usize; }
    let numerator = u128::from(done.min(total)) * u128::from(width);
    let total = u128::from(total);
    usize::try_from((numerator + total / 2) / total).unwrap_or(width as usize)
}

fn step_line(step: &Step, short: u32) -> String {
    if step.failed { return format!("✗ {}", step.label); }
    let Some((done, of)) = step.count else { return step.label.clone() };
    let lit = counted_cells(done, of, short);
    format!("{}  {}{}  {done}/{of}", step.label, "━".repeat(lit), "─".repeat(short as usize - lit))
}

/// Text and its face runs, indexed in the same UTF-8 bytes.
struct Screen {
    cols: u32,
    faces: Vec<Face>,
    runs: Vec<FaceRun>,
    text: String,
}

impl Screen {
    fn new(cols: u32, face: &Face) -> Self {
        Self { cols, faces: vec![face.clone()], runs: vec![], text: String::new() }
    }

    fn highlight(&mut self, start: usize, foreground: [u8; 3]) {
        // Handle zero belongs to the default face, even when its ink matches.
        let index = if let Some(offset) = self.faces[1..].iter().position(|f| f.foreground == foreground) {
            offset + 1
        } else {
            self.faces.push(Face { foreground, ..self.faces[0].clone() });
            self.faces.len() - 1
        };
        // At most one colour per logo cell (400 by 200), plus bar and failure.
        let face = FaceHandle(u32::try_from(index).unwrap_or_default());
        let end = self.text.len();
        match self.runs.last_mut() {
            Some(last) if last.face == face && last.bytes.end == start => last.bytes.end = end,
            _ => self.runs.push(FaceRun { bytes: start..end, face }),
        }
    }

    fn logo(&mut self, rows: u32, cell_aspect: f64, still: bool) -> TextAnimation {
        let view = romacs_logo::View { cols: self.cols as usize, rows: rows as usize, cell_aspect };
        let cells = romacs_logo::frame(view, 0.0);
        for (i, (ch, colour)) in cells.into_iter().enumerate() {
            if i > 0 && i % view.cols == 0 { self.text.push('\n'); }
            let start = self.text.len();
            self.text.push(ch);
            if let Some(ink) = colour { self.highlight(start, rgb(ink)); }
        }
        self.text.push_str("\n\n");
        let mut colours = LogoColours::default();
        colours.ribbon = Some(colours.mark);
        // The scene runs at the display's rate. On software, in a small
        // window or if the GPU refuses it, keep the still text above.
        TextAnimation {
            window: 1, top: 0, cols: self.cols, rows, anchor: None, rise: None, row_byte: None,
            fps: 0, moving: !still, still, kind: TextAnimationKind::LaunchLogo { colours },
        }
    }

    fn centre(&mut self, width: usize) {
        let space = (self.cols as usize).saturating_sub(width) / 2;
        self.text.extend(std::iter::repeat_n(' ', space));
    }

    fn progress(&mut self, label: &str, filled: f64, steps: &[&Step]) {
        self.centre(label.chars().count());
        self.text.push_str(label);
        self.text.push('\n');
        let bar = self.cols.saturating_sub(4).clamp(1, BAR);
        self.centre(bar as usize);
        let full = filled_cells(filled, bar);
        let face = &self.faces[0];
        let accent = romacs_logo::mark_paths().first().map_or(face.foreground, |(colour, _)| rgb(*colour));
        let dim = between(face.foreground, face.background);
        let start = self.text.len();
        self.text.extend(std::iter::repeat_n('━', full));
        self.highlight(start, accent);
        let rest = self.text.len();
        self.text.extend(std::iter::repeat_n('─', bar as usize - full));
        self.highlight(rest, dim);
        for step in steps {
            let line = step_line(step, (bar / 3).max(4));
            self.text.push('\n');
            self.centre(line.chars().count());
            let start = self.text.len();
            self.text.push_str(&line);
            if step.failed { self.highlight(start, rgb(FAILED_COLOUR)); }
        }
    }

    fn error(&mut self, rows: &[String]) {
        let block = rows.iter().map(|row| row.chars().count()).max().unwrap_or(0);
        for row in rows {
            self.text.push('\n');
            self.centre(block);
            self.text.push_str(row);
        }
    }

    fn frame(self, width: u32, height: u32) -> FrameSnapshot {
        let snapshot = WindowSnapshot {
            id: 1, width, height, start_byte: 0, point_byte: 0, buffer_version: 0,
            text: TextSlice { extends: vec![], utf8: self.text, face_runs: self.runs, raw: vec![] },
            mode_line: None, mode_line_face: FaceHandle(0), header_line: None, header_line_face: FaceHandle(0),
            underline_rules: UnderlineRules::default(), band_stretches: BandStretches::default(),
            header_line_rule: None, vscroll_px: 0, hscroll: Hscroll::default(), tab_width: 8,
            wrap: LineWrap::default(), cursor_off: true, cursor: CursorKinds::default(), stretches: vec![],
            images: vec![], wrap_flips: vec![], line_numbers: None, chrome: WindowChrome::default(), faces: self.faces,
        };
        FrameSnapshot {
            font_selection: FontSelectionState::default(), font_alternatives: FontAlternativeState::default(),
            fontsets: Arc::default(), no_font: NoFont::default(), width, height,
            id: 1, background_alpha: 1.0, children: vec![], tab_bar: None, chrome: FrameChrome::default(),
            pane_headers: None, windows: vec![PlacedWindowSnapshot { buffer_id: None, x: 0, y: 0, snapshot }],
        }
    }
}

/// SHOWN in a WIDTH by HEIGHT window of CELL (line height, character
/// width) cells: the logo, and under it the words over the bar.
pub(super) fn snapshot(face: &Face, (width, height): (u32, u32), cell: (u32, u32), shown: &Shown<'_>) -> (FrameSnapshot, Option<TextAnimation>) {
    let Shown { reduced, scale, label, filled, steps, error } = *shown;
    let still = reduced || error.is_some();
    let (line, char_width) = (cell.0.max(1), cell.1.max(1));
    let cols = (width / char_width).saturating_sub(1).clamp(1, 400);
    let lines = (height / line) as usize;
    // A failure's words come first: when the other steps leave no row for
    // its error, only the step it was at shows; its error gets the rows
    // the words and the bar leave, and the logo only rows left over.
    let fits = error.is_none() || lines >= 3 + steps.len();
    let steps: Vec<&Step> = steps.iter().filter(|step| fits || step.stage == FAILED_STAGE).collect();
    let error_rows = ERROR_ROWS.min(lines.saturating_sub(2 + steps.len()).max(1));
    let error = error.map(|error| wrapped(error, cols.saturating_sub(4) as usize, error_rows)).unwrap_or_default();
    let room = lines.saturating_sub(5 + steps.len() + error.len());
    let mut screen = Screen::new(cols, face);
    let logo = (room > 0).then(|| {
        let room = u32::try_from(room).unwrap_or(u32::MAX);
        let rows = px::extent64(f64::from(room) * scale).clamp(1, 200);
        let aspect = (f64::from(char_width) / f64::from(line)).clamp(0.05, 2.0);
        screen.logo(rows, aspect, still)
    });
    screen.progress(label, filled, &steps);
    screen.error(&error);
    (screen.frame(width, height), logo)
}

#[test]
fn counted_steps_cover_halfway_and_large_totals() {
    assert_eq!(counted_cells(0, 0, 16), 16);
    assert_eq!(counted_cells(1, 8, 4), 1);
    assert_eq!(counted_cells(7, 5, 16), 16);
    assert_eq!(counted_cells(u64::MAX / 2, u64::MAX, 1), 0);
    assert_eq!(counted_cells(u64::MAX / 2 + 1, u64::MAX, 1), 1);
}
