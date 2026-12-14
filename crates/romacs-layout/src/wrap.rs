//! Rows: one line wrapped in one context, a row at a time.
//!
//! `Walk::row` is the body of the frame-at-once loop for a single row: it
//! reads characters from a `Standing` (the loop's state between two
//! characters) until the row breaks or the line ends, and answers the row,
//! the state the next row starts from, and, when asked, where a byte of
//! the row is. The row question measures; a paint also collects the row's
//! glyphs as `Op`s relative to the row's own origin. Both run this one
//! loop, so a row's geometry is the same number whoever asks.
mod draw;
mod row;

use crate::faces::{Faces, Fonts};
use crate::line::LineText;
use crate::{BoxStep, Shown, px, shown};
use romacs_display_protocol::{BoxVerticalEdges as Edges, CharCell, frame_glyphs::{RuleStyle, TreeConnector}};
use romacs_font::cluster::representative_char_for_cluster;
use romacs_layout_input::{PointPlace, cluster::cluster_end, stretch_advance, tab_advance};
use std::rc::Rc;

/// How a line wider than its window shows: GNU's `it->line_wrap`, a
/// horizontally scrolled window truncating its lines (`init_iterator`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode { Truncate, Window, Word }

/// Everything a line's rows read that is neither the line nor the view:
/// the text area's WIDTH; the wrap MODE; `LAST_X`, where a row's next glyph
/// may not pass (the width less the continuation or truncation glyph a
/// window without a right fringe shows, `GLYPHS_MARK`, that glyph SPECIAL);
/// the glyph a scrolled row shows on its left without a left fringe and
/// its advance (`LEFT_GLYPH`, DOLLAR; 0 with a fringe); the tab width; the
/// line's gutter X0 and whether the window numbers its lines; the line's
/// horizontal scroll SHIFT; and GHOSTS, the slots whose face no character
/// of the window's text shows in (a bit each, slot N bit N % 64 of word
/// N / 64), which answer no metrics: none for a line every slot of which
/// shows a character.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Context {
    pub(crate) width: f32,
    pub(crate) mode: Mode,
    pub(crate) last_x: f32,
    pub(crate) glyphs_mark: bool,
    pub(crate) special: char,
    pub(crate) left_glyph: char,
    pub(crate) dollar: f32,
    pub(crate) tab_width: u32,
    /// The gutter before the line's rows, and the width of a line
    /// number's glyph, which a label inside the line gives its rows.
    pub(crate) x0: f32,
    pub(crate) number_cell: f32,
    pub(crate) numbered: bool,
    pub(crate) shift: f32,
    pub(crate) ghosts: Option<Rc<[u64]>>,
}

impl Context {
    /// The advance of a scrolled row's left truncation glyph.
    pub(crate) fn left_mark(&self) -> f32 { if self.shift > 0.0 { self.dollar } else { 0.0 } }
}

/// GNU's word wrap (`move_it_in_display_line_to`), one row ahead of the
/// layout: the row it scans from (ROW), the width of the rows of the line
/// before that one, the break it found (NEXT), whether the line has no
/// more (DONE), and the box state where its row starts. A row breaks when
/// its next glyph would pass the last x, at its last wrap point (the first
/// glyph after whitespace) or with none at that glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Ahead {
    row: usize,
    continued: f32,
    next: Option<usize>,
    done: bool,
    box_open: bool,
}

impl Ahead {
    /// At a line's start.
    pub(crate) const START: Ahead = Ahead { row: 0, continued: 0.0, next: None, done: false, box_open: false };

    /// This state in a line whose bytes from the row's start on moved as
    /// SHIFT says. Only word wrap moves the look-ahead off its start; a
    /// state still at it names no byte, and stays as it is.
    fn moved(self, shift: Shift) -> Self {
        if self == Ahead::START { return self; }
        Ahead { row: shift.at(self.row), next: self.next.map(|next| shift.at(next)), ..self }
    }
}

/// What a row needs of the rows before it in its line: its first byte;
/// the width of those rows (GNU's `continuation_lines_width`, which TAB
/// stops and `:align-to` read); whether the glyph before it is in a box
/// run; whether it continues a line; word wrap's look-ahead; and the
/// composed sequence in progress (where it ends, its ascent and height,
/// its glyph's x and advance), which is live at a row's start only when a
/// row broke inside one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Restart {
    pub(crate) at: usize,
    pub(crate) continued: f32,
    pub(crate) box_open: bool,
    pub(crate) continuation: bool,
    pub(crate) ahead: Ahead,
    pub(crate) inside: usize,
    pub(crate) cluster_rise: (f32, f32),
    pub(crate) composed: (f32, f32),
}

impl Restart {
    /// A line's first row, in a line whose default face rises RISE.
    pub(crate) fn start(rise: (f32, f32)) -> Self {
        Restart { at: 0, continued: 0.0, box_open: false, continuation: false, ahead: Ahead::START, inside: 0, cluster_rise: rise, composed: (0.0, 0.0) }
    }

    /// This state in a line whose bytes from here on moved as SHIFT says.
    pub(crate) fn moved(self, shift: Shift) -> Self {
        Restart { at: shift.at(self.at), ahead: self.ahead.moved(shift), inside: if self.inside > self.at { shift.at(self.inside) } else { self.inside }, ..self }
    }
}

/// How the bytes after an edit moved: the line was OLD bytes long and is
/// NEW bytes long. A byte AT shifts from the edit's end in the old line on;
/// one BACK from there in the new line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shift {
    pub(crate) old: usize,
    pub(crate) new: usize,
}

impl Shift {
    /// Byte BYTE of the old line, at or after the edit's end, in the new one.
    pub(crate) fn at(self, byte: usize) -> usize { byte + self.new - self.old }
    /// Byte BYTE of the new line, at or after the edit's end, in the old one.
    pub(crate) fn back(self, byte: usize) -> usize { byte + self.old - self.new }
}

/// The pen between characters, including the state a new row inherits.
/// MIXED survives a restart above the window start.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Standing {
    pub(crate) state: Restart,
    x0: f32,
    x: f32,
    has_glyph: bool,
    cut: Option<f32>,
    /// Byte of the composed sequence from this row's start, when seen.
    composed_at: Option<u32>,
    row_height: f32,
    mixed: bool,
}

/// Whose face a glyph is drawn in: a slot of its line, or the face that
/// slot's glyphless glyphs show their text in, or their box's lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ink { Face(u16), Digits(u16), Line(u16) }

/// The colour a stretch paints: a slot's background or foreground, or a pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fill { Background(u16), Foreground(u16), Pixel(u32) }

/// A glyph of a row, relative to the row's origin (its left edge before
/// any horizontal scroll, its top): Y is where the frame-at-once layout
/// first put it, DY how far settling the row on one baseline then moved it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    /// A character's glyph; BYTE the row's byte of the buffer character
    /// it shows, if one does.
    Char { ch: char, x: f32, y: f32, dy: f32, width: f32, height: f32, ascent: f32, ink: Ink, edges: Edges, byte: Option<u32> },
    /// A composed sequence's glyph.
    Composed { text: Box<str>, ch: char, x: f32, dy: f32, width: f32, height: f32, ascent: f32, slot: u16, edges: Edges, byte: Option<u32> },
    /// TREE the connector a `(tree ...)' stretch draws in it, RULE the rule a `(space ... :rule STYLE)' draws.
    Stretch { x: f32, y: f32, dy: f32, width: f32, height: f32, fill: Fill, ink: Ink, edges: Edges, tree: Option<Box<TreeConnector>>, rule: Option<RuleStyle> },
    /// An image in its slot; SLOT is the slot's x, y, width and height.
    Image { image: u32, x: f32, y: f32, dy: f32, width: f32, height: f32, source: [f32; 4], slot: [f32; 4], face: u16 },
    Surface { surface: (u32, romacs_display_protocol::SurfacePresentation), x: f32, y: f32, dy: f32, width: f32, height: f32, face: u16 },
}

impl Op {
    /// A plain filled rectangle in the row, before baseline adjustment.
    fn solid((x, y, width, height): (f32, f32, f32, f32), fill: Fill, ink: Ink, edges: Edges) -> Self {
        Self::Stretch { x, y, dy: 0.0, width, height, fill, ink, edges, tree: None, rule: None }
    }
}

/// One row of a line in a context.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) restart: Restart,
    /// The first byte after it: the next row's first, or the line's length.
    pub(crate) end: usize,
    /// One past the last byte wrapping it read; `usize::MAX` when it read
    /// that the line ends.
    pub(crate) horizon: usize,
    /// Its height before and after it is settled on one baseline, and
    /// that baseline below its top when it was settled.
    pub(crate) raw_height: f32,
    pub(crate) height: f32,
    pub(crate) settled: Option<f32>,
    /// It breaks onto the next row; the text area truncated it.
    pub(crate) continued: bool,
    pub(crate) truncated: bool,
    /// A glyph of another font's metrics is on it.
    pub(crate) mixed: bool,
    /// Where the pen stood when it ended, and its gutter.
    pub(crate) pen: f32,
    pub(crate) x0: f32,
    /// Its glyphs, frozen once something painted it (`crate::frozen`).
    pub(crate) ops: Option<std::sync::Arc<romacs_display_protocol::display_rows::DisplayRow>>,
}

impl Row {
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Row>() + self.ops.as_ref().map_or(0, |row| row.bytes())
    }
}

/// Where the row being walked is in its window, when part of it may be
/// out of view: its top Y in a text area BODY tall. A glyph wholly above
/// the text area is not drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Clip {
    pub(crate) y: f32,
    pub(crate) body: f32,
}

/// Point on a row: its cursor's x on the row, width, height and ascent
/// (the row's top is its y, before the row is settled), the x on the row
/// and width of the character it shows on, unclipped, and its place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pointed {
    pub(crate) rect: (f32, f32, f32, f32),
    pub(crate) cell: Option<CharCell>,
    pub(crate) place: PointPlace,
}

/// What a walk is asked for beside the row.
#[derive(Default)]
pub(crate) struct Ask<'a> {
    /// The row's place in its window; none when all of it is in view.
    pub(crate) clip: Option<Clip>,
    /// A byte of the line to place: point, when it is in this line.
    pub(crate) point: Option<usize>,
    /// Where to collect the row's glyphs.
    pub(crate) ops: Option<&'a mut Vec<Op>>,
    /// Stop before this byte and answer the state there.
    pub(crate) until: Option<usize>,
    /// Stop at the drawn glyph that reaches past this goal and answer the
    /// state there: a Lisp query's goal (`romacs_layout_input::Goal`).
    pub(crate) goal: Option<romacs_layout_input::Goal>,
    /// The walk starts above the window's start, which is its first byte:
    /// nothing is drawn until the row that starts there begins.
    pub(crate) starting: bool,
}

/// How the first row of a window that starts inside a line began: the
/// frame-at-once loop's three cases, and the fourth where it never did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Started {
    /// The walk began at a row's start.
    Row,
    /// In place: the pen stood at the row's left edge.
    InPlace,
    /// The row above broke there.
    Broke,
    /// The row was broken there.
    Forced,
    /// Nothing was drawn before the line ended: the start is past a
    /// truncation, or at the line's end.
    Never,
}

/// What a walk found.
pub(crate) enum Walked {
    /// A row, the state the line's next row starts from (none when the
    /// line ended), point when it was asked for and is on the row, whether
    /// the row needs its glyphs to know its height, and how it began.
    Row { row: Row, next: Option<Restart>, point: Option<Pointed>, unsettled: bool, started: Started },
    /// The state before the byte the walk was to stop at.
    At(Standing),
}

/// One character, measured before deciding which row owns it.
struct Character {
    byte: usize,
    ch: char,
    slot: u16,
    shown: Shown,
    ascent: f32,
    height: f32,
    cell: f32,
    space: f32,
    step: BoxStep,
    opening: bool,
    mixed: bool,
}

/// A line being wrapped in a context.
pub(crate) struct Walk<'a> {
    pub(crate) line: &'a LineText,
    pub(crate) context: &'a Context,
    pub(crate) faces: &'a mut Faces,
    pub(crate) fonts: Fonts<'a>,
}

impl Walk<'_> {
    /// The state a row starts in from RESTART.
    pub(crate) fn standing(&self, restart: &Restart, mixed: bool) -> Standing {
        let x0 = self.x0_at(restart.at);
        Standing { state: *restart, x0, x: x0, has_glyph: false, cut: None, composed_at: None,
                   row_height: self.line.faces[0].metrics.1, mixed }
    }

    /// The gutter of a row of the line that starts at BYTE: the line's,
    /// or a label's inside it at or before BYTE.
    pub(crate) fn x0_at(&self, byte: usize) -> f32 {
        let labels = &self.line.labels;
        if labels.is_empty() { return self.context.x0; }
        match labels.partition_point(|label| label.0 <= byte).checked_sub(1) {
            Some(at) => f32::from(labels[at].1) * self.context.number_cell,
            None => self.context.x0,
        }
    }

    /// The metrics of the face in SLOT: none of a face no character of
    /// the window's text shows in.
    fn metrics(&self, slot: u16) -> crate::Metrics {
        let slot = usize::from(slot);
        let ghost = self.context.ghosts.as_ref().and_then(|bits| bits.get(slot / 64)).is_some_and(|word| word >> (slot % 64) & 1 == 1);
        if ghost { (0.0, 0.0, 0.0, 0.0) } else { self.line.faces[slot].metrics }
    }

    fn advance(&mut self, slot: u16, ch: char) -> f32 {
        self.line.faces[slot as usize].advance(ch, self.faces, &mut self.fonts)
    }

    /// What the character CH at BYTE shows as, in SLOT with nominal
    /// advance CELL. INSIDE is the end of the current sequence.
    fn shown_at(&mut self, byte: usize, ch: char, slot: u16, cell: f32, inside: usize) -> Shown {
        let line = self.line;
        if let Some(image) = line.image_at(byte) { return Shown::Image(image); }
        if let Some(stretch) = line.stretch_at(byte) { return Shown::Stretch(stretch.width); }
        let raw = line.is_raw(byte);
        // No sequence starts at, or holds, an ASCII character; a simple
        // line has none.
        if ch.is_ascii() || line.simple { return shown(ch, raw); }
        if byte < inside { return Shown::Inside; }
        if !raw && let Some(end) = cluster_end(&line.text, byte) {
            let representative = representative_char_for_cluster(&line.text[byte..end]);
            return Shown::Composed { end, advance: representative.map_or(cell, |c| self.advance(slot, c)) };
        }
        shown(ch, raw)
    }

    /// The ascent and height a character adds to its row, shown as SHOWN
    /// at BYTE: a glyph's are its font's, an escape's its face's, a
    /// composed sequence's its representative's, which a character within
    /// one takes (CLUSTER).
    fn rise(&mut self, byte: usize, ch: char, slot: u16, shown: &Shown, face: (f32, f32), cluster: (f32, f32)) -> (f32, f32) {
        let real = &self.line.faces[slot as usize];
        match shown {
            // An escape draws ASCII, never the character itself.
            Shown::Glyphs(_) if ch.is_ascii() || ch.is_control() || self.line.is_raw(byte) => face,
            Shown::Glyphs(_) => real.rise(ch, self.faces, &mut self.fonts),
            Shown::Composed { end, .. } => {
                let representative = representative_char_for_cluster(&self.line.text[byte..*end]).unwrap_or(ch);
                if representative.is_ascii() { face } else { real.rise(representative, self.faces, &mut self.fonts) }
            }
            Shown::Image(image) => (px::signed(image.ascent), px::signed(image.ascent + image.descent)),
            Shown::Inside => cluster,
            _ => face,
        }
    }

    /// The advance of SHOWN in SLOT's face (CELL wide, SPACE its space's
    /// width) at row X, line x `LINE_X`: a TAB to its next stop as from
    /// after the line number, a stretch as GNU's (up to the last x on a
    /// continued row), glyphs by their own advances.
    fn shown_advance(&mut self, shown: &Shown, slot: u16, space: f32, (x, line_x, x0): (f32, f32, f32)) -> f32 {
        let context = self.context;
        match shown {
            Shown::Tab => px::narrow(tab_advance(f64::from(line_x - x0), f64::from(space), context.tab_width)),
            Shown::Stretch(width) => {
                let last_x = (context.mode != Mode::Truncate).then_some(f64::from(context.last_x));
                px::narrow(stretch_advance(*width, f64::from(x), f64::from(line_x), last_x))
            }
            Shown::Image(image) => px::signed(image.width),
            Shown::Glyphs(glyphs) => glyphs.chars().map(|glyph| self.advance(slot, glyph)).sum(),
            Shown::Composed { advance, .. } => *advance,
            Shown::Inside => 0.0,
        }
    }

    /// The box run at CH, at BYTE in SLOT's face: PADS for text, whose
    /// run's ends are spacers outside it, not for a TAB or a stretch; OPEN
    /// when the glyph before is in a run. HORIZON takes the character
    /// after, whose face a boxed one reads.
    fn box_step(&self, slot: u16, byte: usize, ch: char, pads: bool, open: bool, horizon: &mut usize) -> BoxStep {
        let line = self.line;
        if !line.boxed { return BoxStep::NONE; }
        let Some(boxed) = line.faces[slot as usize].boxed() else { return BoxStep::NONE };
        let next = byte + ch.len_utf8();
        let ends = match line.text[next..].chars().next() {
            // The line's end: its newline's, or the text's.
            None => { *horizon = usize::MAX; true }
            Some(after) => {
                *horizon = (*horizon).max(next + after.len_utf8());
                line.faces[line.slot_at(next) as usize].boxed().is_none()
            }
        };
        BoxStep::new(boxed, pads, open, ends)
    }

    /// Whether a row breaks at BYTE under word wrap; BYTEs ascend.
    fn breaks_at(&mut self, ahead: &mut Ahead, byte: usize, horizon: &mut usize) -> bool {
        while !ahead.done && ahead.next.is_none_or(|next| next < byte) {
            ahead.next = self.row_break(ahead, horizon);
            ahead.done = ahead.next.is_none();
        }
        ahead.next == Some(byte)
    }

    /// The break of the row AHEAD scans, or none when the line ends on it.
    fn row_break(&mut self, ahead: &mut Ahead, horizon: &mut usize) -> Option<usize> {
        let (line, context) = (self.line, self.context);
        let (row, x0) = (ahead.row, self.x0_at(ahead.row));
        let (mut x, mut has_glyph, mut may_wrap, mut wrap_at) = (x0, false, false, None::<(usize, f32, bool)>);
        let mut inside = 0;
        for (byte, ch) in line.text[row..].char_indices().map(|(at, ch)| (row + at, ch)) {
            *horizon = (*horizon).max(byte + ch.len_utf8());
            let whitespace = (ch == ' ' || ch == '\t') != line.flipped(byte);
            // The box state before BYTE, where the row may restart.
            let before = ahead.box_open;
            if may_wrap && !whitespace { wrap_at = Some((byte, x, before)); }
            may_wrap = whitespace;
            let slot = line.slot_at(byte);
            let (_, _, cell, space) = self.metrics(slot);
            let shown = self.shown_at(byte, ch, slot, cell, inside);
            if let Shown::Composed { end, .. } = shown { inside = end; }
            // A box run's sides count as painting counts them.
            let step = self.box_step(slot, byte, ch, crate::shows_glyphs(&shown), ahead.box_open, horizon);
            ahead.box_open = step.open;
            let advance = self.shown_advance(&shown, slot, space, (x, x + ahead.continued, x0)) + step.lead + step.trail;
            // No row breaks inside a composed sequence.
            if has_glyph && x + advance > context.last_x && !matches!(shown, Shown::Inside) {
                let (at, x, open) = wrap_at.unwrap_or((byte, if matches!(shown, Shown::Tab) { context.last_x } else { x }, before));
                ahead.box_open = open;
                (ahead.row, ahead.continued) = (at, ahead.continued + x);
                return Some(at);
            }
            has_glyph |= !matches!(shown, Shown::Stretch(_)) || advance > 0.0;
            x += advance;
        }
        *horizon = usize::MAX;
        ahead.box_open = false;
        None
    }
}

/// The ascent of a cursor on a row's left truncation glyph: one no row
/// reaches, so the cursor stays at the row's top, where that glyph is drawn.
pub(crate) const AT_ROW_TOP: f32 = f32::INFINITY;

/// The cursor rectangle RECT (x, width, height, ascent) of a row settled
/// on ASCENT and HEIGHT tall: how far below the row's top it sits, and
/// its height, as the row's glyph does.
pub(crate) fn settled_cursor(rect: (f32, f32, f32, f32), ascent: f32, height: f32) -> (f32, f32) {
    let shift = (ascent - rect.3).max(0.0);
    (shift, rect.2.min(height - shift))
}
