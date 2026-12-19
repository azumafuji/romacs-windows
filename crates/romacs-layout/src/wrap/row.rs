//! Walk one row. The same pen measures, probes point and emits glyphs.
//! A break carries the state before its character into the next row.
use super::draw::settle;
use super::{AT_ROW_TOP, Ask, Character, Clip, Context, Edges, Fill, Ink, Mode, Op, Pointed,
            Restart, Row, Shown, Standing, Started, Walk, Walked};
use crate::{Metrics, Px, shows_glyphs, tree};
use romacs_display_protocol::CharCell;
use romacs_layout_input::{Goal, PointPlace};
use std::ops::ControlFlow;

struct Progress {
    pen: Standing,
    restart: Restart,
    started: Started,
    horizon: usize,
    point: Option<Pointed>,
    /// Point is left of the window and waits for the first visible glyph.
    first_in_view: bool,
    settle: bool,
    images: Vec<(usize, f32)>,
}

impl Walk<'_> {
    pub(crate) fn row(&mut self, from: &Standing, restart: &Restart, mut ask: Ask) -> Walked {
        debug_assert!(ask.ops.as_ref().is_none_or(|ops| ops.is_empty()), "a row's glyphs start their own list");
        let mut row = Progress {
            pen: *from, restart: *restart, started: if ask.starting { Started::Never } else { Started::Row },
            horizon: from.state.at, point: None, first_in_view: false, settle: false, images: vec![],
        };
        let default = self.line.faces[0].metrics;
        let mut next = None;
        let mut pos = from.state.at;
        while let Some(ch) = self.line.text[pos..].chars().next() {
            let byte = pos;
            pos += ch.len_utf8();
            row.pen.state.at = byte;
            if ask.until == Some(byte) { return Walked::At(row.pen); }
            if row.started == Started::Never && Px(row.pen.x) == Px(row.pen.x0) {
                row.begin(Started::InPlace, row.pen.state, self.x0_at(byte), default.1);
            }
            // Past truncation only the distance to point matters.
            if row.pen.cut.is_some() && (row.started == Started::Never || ask.point.is_none_or(|p| p <= byte)) {
                if ask.point == Some(byte) { row.truncated_point(self.context.shift, default.2, default.0); }
                if let Some(until) = ask.until { row.pen.state.at = until; return Walked::At(row.pen); }
                let Some(point) = ask.point.filter(|&p| p > byte && p < self.line.len()) else { break };
                pos = point;
                continue;
            }
            let item = self.character(&row.pen.state, ch, &mut row.horizon);
            let fit = self.fit(&mut row, &item, ask.starting || byte != from.state.at);
            row.pen.state.advance(&item);
            let width = match fit {
                ControlFlow::Break(start) => {
                    if below(ask.clip, default.1) { self.mark(row.pen.x, ask.ops.as_deref_mut()); }
                    next = Some(start);
                    break;
                }
                ControlFlow::Continue(width) => width,
            };
            if row.pen.cut.is_none() && self.place(&mut row, &item, width, &mut ask) {
                return Walked::At(row.pen);
            }
            row.pen.x += width;
        }
        if ask.until.is_some() { row.pen.state.at = self.line.len(); return Walked::At(row.pen); }
        if next.is_none() { self.end_line(&mut row, &mut ask, from.state.at); }
        row.finish(self.line, next, ask)
    }

    fn character(&mut self, state: &Restart, ch: char, horizon: &mut usize) -> Character {
        let byte = state.at;
        *horizon = (*horizon).max(byte + ch.len_utf8());
        let slot = self.line.slot_at(byte);
        let (face_ascent, face_height, cell, space) = self.metrics(slot);
        let shown = self.shown_at(byte, ch, slot, cell, state.inside);
        if let Shown::Composed { end, .. } = shown { *horizon = (*horizon).max(end); }
        let face = (face_ascent, face_height);
        let (ascent, height) = self.rise(byte, ch, slot, &shown, face, state.cluster_rise);
        let mixed = (ascent, height) != face && !matches!(shown, Shown::Image(_));
        let opening = !state.box_open;
        let step = self.box_step(slot, byte, ch, shows_glyphs(&shown), state.box_open, horizon);
        Character { byte, ch, slot, shown, ascent, height, cell, space, step, opening, mixed }
    }

    fn advance_at(&mut self, pen: &Standing, item: &Character) -> f32 {
        let pos = (pen.x, pen.x + pen.state.continued, pen.x0);
        self.shown_advance(&item.shown, item.slot, item.space, pos) + item.step.lead + item.step.trail
    }

    /// A break normally finishes the row. At a window start inside a
    /// line it begins the first visible row and the advance is recomputed
    /// from that row's gutter. Word wrap already checked a break byte.
    fn fit(&mut self, row: &mut Progress, item: &Character, check_word: bool) -> ControlFlow<Restart, f32> {
        let pen = &mut row.pen;
        let context = self.context;
        let rule = context.mode == Mode::Truncate && self.line.stretch_at(item.byte).is_some_and(|s| s.rule.is_some());
        let width = tree::rule_fit(self.advance_at(pen, item), pen.x, rule.then_some(context.last_x + context.shift));
        if pen.cut.is_some() { return ControlFlow::Continue(width); }
        let breaking = match context.mode {
            Mode::Word => check_word && self.breaks_at(&mut pen.state.ahead, item.byte, &mut row.horizon),
            Mode::Window => pen.has_glyph && pen.x + width > context.last_x && !matches!(item.shown, Shown::Inside),
            Mode::Truncate => false,
        };
        if !breaking && row.started != Started::Never { return ControlFlow::Continue(width); }
        // A TAB that does not fit continues from the text area's edge.
        let tab = breaking && matches!(item.shown, Shown::Tab);
        let continued = pen.state.continued + if tab { context.last_x } else { pen.x };
        let start = Restart { continued, continuation: true, ..pen.state };
        if row.started != Started::Never { return ControlFlow::Break(start); }
        let how = if breaking { Started::Broke } else { Started::Forced };
        row.begin(how, start, self.x0_at(item.byte), self.line.faces[0].metrics.1);
        ControlFlow::Continue(self.advance_at(&row.pen, item))
    }

    /// Stop at a horizontal goal, truncate, or draw the character.
    fn place(&mut self, row: &mut Progress, item: &Character, width: f32, ask: &mut Ask) -> bool {
        let pen = &mut row.pen;
        let context = self.context;
        let right = pen.x + width;
        if ask.goal.is_some_and(|goal| match goal {
            Goal::Window(x) => right > x.max(pen.x0 + context.shift),
            Goal::Text(x) => right > pen.x0 + x,
        }) { return true; }
        pen.row_height = pen.row_height.max(item.height);
        pen.mixed |= item.mixed;
        // A tree connector stretches to the settled row height.
        let visible = pen.x - context.shift < context.width && ask.clip.is_none_or(|clip| {
            clip.body > 0.0 && clip.y < clip.body && (clip.y + item.height > 0.0 ||
                matches!(item.shown, Shown::Stretch(_)) && self.line.stretch_at(item.byte).is_some_and(|s| s.tree.is_some()))
        });
        if context.mode == Mode::Truncate && right > context.last_x + context.shift && item.shown.truncates() {
            if ask.goal.is_some() { return true; }
            if visible { self.mark(pen.x, ask.ops.as_deref_mut()); }
            pen.cut = Some(pen.x);
            if ask.point == Some(item.byte) { row.truncated_point(context.shift, self.line.faces[0].metrics.2, item.ascent); }
        } else {
            let visible = visible && context.in_from_left(pen.x0, pen.x, width);
            self.paint(row, item, width, visible, ask);
            row.pen.has_glyph |= !matches!(item.shown, Shown::Stretch(_)) || width > 0.0;
        }
        false
    }

    fn paint(&mut self, row: &mut Progress, item: &Character, width: f32, visible: bool, ask: &mut Ask) {
        let byte = item.byte.checked_sub(row.restart.at).and_then(|at| u32::try_from(at).ok());
        let x = row.pen.x;
        let first = row.first_in_view && visible && !matches!(item.shown, Shown::Inside);
        let at_point = ask.point == Some(item.byte);
        let ops = ask.ops.as_deref_mut().filter(|_| visible);
        let cursor = if ops.is_some() || at_point || first {
            self.draw(item, x, width, byte, ops, &mut row.images)
        } else { 0.0 };
        row.settle |= visible && match item.shown {
            Shown::Image(_) => true,
            Shown::Glyphs(_) | Shown::Composed { .. } => item.step.top > 0.0,
            _ => false,
        };
        if let Shown::Composed { advance, .. } = item.shown {
            row.pen.state.composed = (x, advance + item.step.lead);
            row.pen.composed_at = byte;
        }
        if first && let Some(point) = &mut row.point {
            row.first_in_view = false;
            point.cell = shows_glyphs(&item.shown).then_some(CharCell { x: x - self.context.shift, width: cursor, byte });
            point.rect.3 = item.ascent;
        }
        if at_point {
            row.on_character(self.context, self.line.faces[0].metrics, item, width, cursor, byte);
        }
    }

    fn end_line(&self, row: &mut Progress, ask: &mut Ask, from: usize) {
        let (line, context) = (self.line, self.context);
        let (ascent, height, cell, _) = line.faces[0].metrics;
        if row.pen.cut.is_none() { row.horizon = usize::MAX; }
        // A window start past truncation begins at the newline. At the
        // text's end instead the pen stays where the rows above left it.
        if row.started == Started::Never {
            row.restart = Restart { at: from, ..row.pen.state };
            if line.newline.is_some() {
                row.begin(Started::InPlace, row.restart, self.x0_at(line.len()), height);
            }
        }
        let pen = &row.pen;
        if ask.point == Some(line.len()) {
            let empty = line.newline.is_none() && row.restart.at == line.len();
            let mut place = pen.place(context.shift, pen.x);
            place.at_eol = true;
            place.truncated_left &= !empty;
            row.point = Some(Pointed { rect: (place.x, cell, pen.row_height, ascent), cell: None, place });
        }
        if let Some(point) = &mut row.point { point.place.truncated_right = pen.cut.is_some(); }
        let shows = below(ask.clip, pen.row_height) && (line.newline.is_none() || ask.clip.is_none_or(|c| c.body > 0.0));
        if let Some(slot) = line.extend && pen.cut.is_none() && shows {
            let from = (pen.x - context.shift).max(pen.x0);
            if context.width > from && let Some(ops) = ask.ops.as_deref_mut() {
                let rect = (from + context.shift, 0.0, context.width - from, pen.row_height);
                ops.push(Op::solid(rect, Fill::Background(slot), Ink::Face(slot), Edges::Both));
            }
        }
    }
}

fn below(clip: Option<Clip>, height: f32) -> bool {
    clip.is_none_or(|c| c.y < c.body && c.y + height > 0.0)
}

impl Context {
    /// A partly scrolled glyph shows its rest unless it would overlap a
    /// line number or the left truncation glyph.
    fn in_from_left(&self, x0: f32, x: f32, advance: f32) -> bool {
        let left = x0 + self.shift;
        let mark = self.left_mark();
        x + advance > left && (x >= left + mark || (!self.numbered && mark == 0.0))
    }
}

impl Restart {
    /// The box and sequence continue across a row boundary. A break must
    /// take its copy of this state before consuming the current character.
    fn advance(&mut self, item: &Character) {
        self.box_open = item.step.open;
        if let Shown::Composed { end, .. } = item.shown {
            self.inside = end;
            self.cluster_rise = (item.ascent, item.height);
        }
    }
}

impl Standing {
    fn place(&self, shift: f32, x: f32) -> PointPlace {
        let at = if let Some(cut) = self.cut { cut - shift }
            else if x < self.x0 + shift { self.x0 } else { x - shift };
        PointPlace { x: at, line_x: x + self.state.continued, gutter: self.x0,
                     truncated_left: shift > 0.0, truncated_right: self.cut.is_some(), at_eol: false }
    }
}

impl Progress {
    fn begin(&mut self, started: Started, restart: Restart, x0: f32, height: f32) {
        self.started = started;
        self.restart = restart;
        self.pen.state.continuation = restart.continuation;
        self.pen.state.continued = restart.continued;
        self.pen.x0 = x0;
        self.pen.x = x0;
        self.pen.row_height = height;
        self.pen.has_glyph = false;
    }

    fn truncated_point(&mut self, shift: f32, width: f32, ascent: f32) {
        let place = self.pen.place(shift, self.pen.x);
        let cell = CharCell { x: place.x, width, byte: None };
        self.point = Some(Pointed { rect: (place.x, cell.width, self.pen.row_height, ascent), cell: Some(cell), place });
    }

    /// Point inside a sequence shows on its composed glyph. Point off
    /// the left edge uses the truncation mark or the first visible glyph.
    fn on_character(&mut self, context: &Context, default: Metrics, item: &Character, width: f32, cursor: f32, byte: Option<u32>) {
        let pen = &self.pen;
        let (x, cursor, width, byte) = if matches!(item.shown, Shown::Inside) {
            let (x, advance) = pen.state.composed;
            (x, advance, advance, pen.composed_at)
        } else { (pen.x, cursor, width, byte) };
        let place = pen.place(context.shift, x);
        let in_view = context.in_from_left(pen.x0, x, width);
        let mark = context.left_mark();
        let (rect, cell) = if !in_view && mark > 0.0 {
            ((pen.x0, mark, default.1, AT_ROW_TOP), Some(CharCell { x: pen.x0, width: mark, byte: None }))
        } else {
            let shown_x = x - context.shift;
            let w = if Px(place.x) == Px(shown_x) { cursor } else { default.2 };
            let cell = (in_view && shows_glyphs(&item.shown)).then_some(CharCell { x: shown_x, width: cursor, byte });
            self.first_in_view = !in_view;
            ((place.x, w, pen.row_height, item.ascent), cell)
        };
        self.point = Some(Pointed { rect, cell, place });
    }

    fn finish(self, line: &super::LineText, next: Option<Restart>, ask: Ask) -> Walked {
        let pen = self.pen;
        let needs_glyphs = pen.mixed || self.settle;
        let unsettled = needs_glyphs && ask.ops.is_none();
        let mut height = pen.row_height;
        let mut settled = None;
        if let Some(ops) = ask.ops {
            if needs_glyphs {
                let (bottom, ascent) = settle(ops, height, &self.images, line);
                height = bottom;
                settled = Some(ascent);
            }
            tree::extend_ops(ops, height, ask.clip.is_none_or(|c| c.y + height > 0.0));
        }
        let row = Row { restart: self.restart, end: next.map_or(line.len(), |r| r.at), horizon: self.horizon,
            raw_height: pen.row_height, height, settled, continued: next.is_some(), truncated: pen.cut.is_some(),
            mixed: pen.mixed, pen: pen.x, x0: pen.x0, ops: None };
        Walked::Row { row, next, point: self.point, unsettled, started: self.started }
    }
}
