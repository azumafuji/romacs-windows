//! Project identified row updates into byte edits and rich typography style runs.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use alacritty_terminal::grid::{ReflowedRow, SourceSpan};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use romacs_vm::{
    TerminalColor, TerminalCommand, TerminalDelta, TerminalEdit, TerminalFallback, TerminalLinkRun, TerminalStyle,
    TerminalStyleRun, TerminalUnderline, terminal_dim,
};

use super::proto::{self, Cell, Damage, GridDamage, State};
use super::wire_sideband::{CommandMarks, MarkAt};

fn indexed(index: usize) -> TerminalColor {
    let dims = NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize;
    let fallback = if index < 16 {
        TerminalFallback::Ansi(u8::try_from(index).unwrap_or(0))
    } else if dims.contains(&index) {
        TerminalFallback::DimAnsi(u8::try_from(index - NamedColor::DimBlack as usize).unwrap_or(0))
    } else {
        match index {
            n if n == NamedColor::BrightForeground as usize => TerminalFallback::Foreground,
            n if n == NamedColor::DimForeground as usize => TerminalFallback::DimForeground,
            _ => TerminalFallback::Rgb(proto::default_color(index)),
        }
    };
    TerminalColor::Palette { index: u16::try_from(index).unwrap_or(0), fallback }
}

fn symbolic_color(color: Color) -> TerminalColor {
    match color {
        Color::Spec(rgb) => TerminalColor::Rgb([rgb.r, rgb.g, rgb.b]),
        Color::Named(NamedColor::Foreground) => TerminalColor::Foreground,
        Color::Named(NamedColor::Background) => TerminalColor::Background,
        Color::Named(name) => indexed(name as usize),
        Color::Indexed(index) => indexed(usize::from(index)),
    }
}

fn underline_of(flags: Flags) -> TerminalUnderline {
    if flags.contains(Flags::UNDERCURL) {
        TerminalUnderline::Curly
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        TerminalUnderline::Double
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        TerminalUnderline::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        TerminalUnderline::Dashed
    } else if flags.contains(Flags::UNDERLINE) {
        TerminalUnderline::Single
    } else {
        TerminalUnderline::None
    }
}

fn cell_style(cell: &Cell) -> TerminalStyle {
    let foreground = match cell.fg {
        Color::Spec(rgb) if cell.flags.contains(Flags::DIM) => TerminalColor::Rgb(terminal_dim([rgb.r, rgb.g, rgb.b])),
        Color::Named(name) if (cell.flags & Flags::DIM_BOLD).intersects(Flags::DIM) => {
            symbolic_color(Color::Named(name.to_dim()))
        }
        Color::Indexed(index) if cell.flags & Flags::DIM_BOLD == Flags::DIM && index < 8 => {
            indexed(NamedColor::DimBlack as usize + usize::from(index))
        }
        Color::Indexed(index) if cell.flags & Flags::DIM_BOLD == Flags::DIM && index < 16 => {
            symbolic_color(Color::Indexed(index - 8))
        }
        value => symbolic_color(value),
    };
    TerminalStyle {
        foreground,
        background: symbolic_color(cell.bg),
        underline_color: cell.underline_color.map(symbolic_color),
        underline: underline_of(cell.flags),
        bold: cell.flags.contains(Flags::BOLD),
        italic: cell.flags.contains(Flags::ITALIC),
        inverse: cell.flags.contains(Flags::INVERSE),
        hidden: cell.flags.contains(Flags::HIDDEN),
        strike: cell.flags.contains(Flags::STRIKEOUT),
    }
}

/// One grid line projected to UTF-8 text and style runs.
#[derive(Clone, Default)]
pub(crate) struct Projected {
    pub(crate) text: String,
    pub(crate) styles: Vec<TerminalStyleRun>,
    pub(crate) links: Vec<TerminalLinkRun>,
    pub(crate) cursor: Option<usize>,
    /// (column, byte) after each cell whose text was not one byte.
    /// Both fit the protocol's 32-bit row length.
    columns: Vec<(u32, u32)>,
    cells: usize,
}

impl Projected {
    fn record_column(&mut self, column: usize) {
        self.columns.push((proto::count(column), proto::count(self.text.len())));
    }

    fn column_byte(&self, column: usize) -> usize {
        let column = column.min(self.cells);
        let at = self.columns.partition_point(|&(cell, _)| cell as usize <= column);
        let &(cell, byte) = self.columns[..at].last().unwrap_or(&(0, 0));
        byte as usize + (column - cell as usize)
    }

    fn cell_bytes(&self, column: usize) -> std::ops::Range<usize> {
        self.column_byte(column)..self.column_byte(column + 1)
    }
}

fn trimmed_end(row: &[Cell], columns: usize, wrapped: bool, cursor: Option<(usize, bool)>) -> usize {
    let blank = Cell::default();
    let cell = |column: usize| row.get(column).unwrap_or(&blank);
    let mut end = columns;
    if !wrapped {
        while end > 0 {
            let c = cell(end - 1);
            if c.c != ' '
                || !c.zero_width.is_empty()
                || c.bg != Color::Named(NamedColor::Background)
                || c.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
            {
                break;
            }
            end -= 1;
        }
        if let Some((column, wraps)) = cursor {
            end = end.max(column + usize::from(wraps));
        }
    }
    end
}

pub(crate) fn project(row: &[Cell], columns: usize, cursor: Option<(usize, bool)>, last: bool) -> Projected {
    let blank = Cell::default();
    let cell = |column: usize| row.get(column).unwrap_or(&blank);
    let wrapped = columns > 0 && cell(columns - 1).flags.contains(Flags::WRAPLINE);
    let end = trimmed_end(row, columns, wrapped, cursor);
    let mut out = Projected { cells: end, ..Projected::default() };
    for column in 0..end {
        if cursor.is_some_and(|(at, _)| at == column) {
            out.cursor = Some(out.text.len());
        }
        let c = cell(column);
        if c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            out.record_column(column + 1);
            continue;
        }
        let start = out.text.len();
        out.text.push(if c.c == '\t' { ' ' } else { c.c });
        out.text.extend(c.zero_width.iter());
        if out.text.len() != start + 1 {
            out.record_column(column + 1);
        }
        let style = cell_style(c);
        if style != TerminalStyle::default() {
            match out.styles.last_mut() {
                Some(run) if run.bytes.end == start && run.style == style => run.bytes.end = out.text.len(),
                _ => out.styles.push(TerminalStyleRun { bytes: start..out.text.len(), style }),
            }
        }
        if let Some(uri) = &c.hyperlink {
            match out.links.last_mut() {
                Some(run) if run.bytes.end == start && run.uri == *uri => run.bytes.end = out.text.len(),
                _ => out.links.push(TerminalLinkRun { bytes: start..out.text.len(), uri: uri.clone() }),
            }
        }
    }
    if let Some((column, wraps)) = cursor
        && (column >= end || wraps)
    {
        out.cursor = Some(out.text.len());
    }
    if !wrapped && !last {
        out.text.push('\n');
    }
    out
}

#[derive(Clone)]
struct Row {
    text: Arc<Projected>,
    id: u64,
    at: usize,
}

#[derive(Default)]
struct Grid {
    history: VecDeque<Row>,
    /// Each history row's rank: its index plus `first`, which advancing the
    /// head does not reindex.
    ranks: HashMap<u64, usize>,
    first: usize,
    screen: Vec<Row>,
    cursor: usize,
}

struct Prepared {
    drop: usize,
    keep: usize,
    history: Vec<Row>,
    screen: Vec<Row>,
    cursor: usize,
    delta: TerminalDelta,
}

struct Splices<'a> {
    edits: Vec<TerminalEdit>,
    new_text: &'a str,
    old_at: usize,
    new_at: usize,
}

impl Splices<'_> {
    fn copy_to(&mut self, old: usize, new: usize, bytes: usize) -> Result<(), ()> {
        if old < self.old_at || new < self.new_at {
            return Err(());
        }
        if old != self.old_at || new != self.new_at {
            let text = self.new_text.get(self.new_at..new).ok_or(())?.to_owned();
            self.edits.push(TerminalEdit { bytes: self.old_at..old, text });
        }
        self.old_at = old + bytes;
        self.new_at = new + bytes;
        Ok(())
    }

    fn columns(&mut self, old: &Row, new: &Row, span: &SourceSpan) -> Result<(), ()> {
        let count = span
            .columns
            .min(old.text.cells.saturating_sub(span.old_column))
            .min(new.text.cells.saturating_sub(span.new_column));
        for displacement in 0..count {
            let a = old.text.cell_bytes(span.old_column + displacement);
            let b = new.text.cell_bytes(span.new_column + displacement);
            let (before, after) = (&old.text.text[a.clone()], &new.text.text[b.clone()]);
            let keep = if before == after {
                a.len()
            } else {
                before.chars().zip(after.chars()).take_while(|(a, b)| a == b).map(|(ch, _)| ch.len_utf8()).sum()
            };
            if keep != 0 {
                self.copy_to(old.at + a.start, new.at + b.start, keep)?;
            }
        }
        Ok(())
    }

    fn row(&mut self, old: &Row, new: &Row) -> Result<(), ()> {
        if old.text.text == new.text.text {
            return self.copy_to(old.at, new.at, old.text.text.len());
        }
        self.columns(
            old,
            new,
            &SourceSpan {
                old_row: old.id,
                old_column: 0,
                new_column: 0,
                columns: old.text.cells.min(new.text.cells),
            },
        )?;
        self.newline(old, new)
    }

    fn newline(&mut self, old: &Row, new: &Row) -> Result<(), ()> {
        if old.text.text.ends_with('\n') && new.text.text.ends_with('\n') {
            let before = old.at + old.text.text.len() - 1;
            if before >= self.old_at {
                self.copy_to(before, new.at + new.text.text.len() - 1, 1)?;
            }
        }
        Ok(())
    }
}

impl Grid {
    fn origin(&self) -> usize {
        self.history.front().map_or(0, |row| row.at)
    }

    fn screen_at(&self) -> usize {
        self.history.back().map_or(0, |row| row.at + row.text.text.len() - self.origin())
    }

    fn len(&self) -> usize {
        self.screen_at() + self.screen.last().map_or(0, |row| row.at + row.text.text.len())
    }

    fn history_byte(&self, index: usize) -> usize {
        self.history.get(index).map_or_else(|| self.screen_at(), |row| row.at - self.origin())
    }

    fn old_rows(&self, first: usize) -> HashMap<u64, Row> {
        let (origin, screen_at) = (self.origin(), self.screen_at());
        let history = self.history.range(first..).map(|row| Row { at: row.at - origin, ..row.clone() });
        let screen = self.screen.iter().map(|row| Row { at: row.at + screen_at, ..row.clone() });
        history.chain(screen).map(|row| (row.id, row)).collect()
    }

    fn prepare(&self, damage: GridDamage, state: &State) -> Result<Prepared, ()> {
        let (drop, keep) = (damage.drop_history as usize, damage.keep_history as usize);
        if drop + keep > self.history.len()
            || damage.screen.len() != usize::from(state.rows)
            || usize::from(damage.cursor_line) >= damage.screen.len()
            || damage.cursor_column >= state.columns
        {
            return Err(());
        }
        let (head, kept_end) = (self.history_byte(drop), self.history_byte(drop + keep));
        let reflowed = damage.reflowed;
        if reflowed && keep != 0 {
            return Err(());
        }
        let old_rows = self.old_rows(if reflowed { 0 } else { drop + keep });
        let tail = Tail::prepare(damage, &old_rows, state.columns)?;
        let mut splices = Splices { edits: Vec::new(), new_text: &tail.text, old_at: kept_end, new_at: 0 };
        let preserve_from = if reflowed { 0 } else { head };
        if preserve_from != 0 {
            splices.edits.push(TerminalEdit { bytes: 0..preserve_from, text: String::new() });
        } else if reflowed {
            splices.old_at = 0;
        }
        tail.match_old(&old_rows, &mut splices)?;
        splices.copy_to(self.len(), tail.text.len(), 0)?;
        let edits = splices.edits;
        let stable = kept_end - head;
        let cursor = stable + tail.cursor;
        let delta = TerminalDelta {
            edits: if self.screen.is_empty() && edits.is_empty() {
                vec![TerminalEdit { bytes: 0..0, text: String::new() }]
            } else {
                edits
            },
            keep_styles: head..kept_end,
            styles: tail.styles(stable),
            links: tail.links(stable),
            cursor_byte: cursor,
            screen_start_byte: stable + tail.history_bytes,
            alternate_screen: tail.alternate,
        };
        Ok(Prepared { drop, keep, history: tail.history, screen: tail.screen, cursor, delta })
    }

    fn commit(&mut self, prepared: Prepared) -> TerminalDelta {
        for row in self.history.drain(..prepared.drop) {
            self.ranks.remove(&row.id);
        }
        self.first += prepared.drop;
        for row in self.history.drain(prepared.keep.min(self.history.len())..) {
            self.ranks.remove(&row.id);
        }
        let base = self.history.back().map_or(0, |row| row.at + row.text.text.len());
        for row in prepared.history {
            self.ranks.insert(row.id, self.first + self.history.len());
            self.history.push_back(Row { at: base + row.at, ..row });
        }
        self.screen = prepared.screen;
        self.cursor = prepared.cursor;
        prepared.delta
    }

    /// The transcript byte of AT, if its row is still here.
    fn locate(&self, at: MarkAt) -> Option<usize> {
        let column = usize::from(at.column);
        if let Some(&rank) = self.ranks.get(&at.row) {
            let row = self.history.get(rank.checked_sub(self.first)?)?;
            return Some(row.at - self.origin() + row.text.column_byte(column));
        }
        let screen_at = self.screen_at();
        let row = self.screen.iter().find(|row| row.id == at.row)?;
        Some(screen_at + row.at + row.text.column_byte(column))
    }

    /// MARKS as transcript bytes; a command none of whose marks is still
    /// here is left out.
    fn resolve(&self, marks: &[CommandMarks]) -> Vec<TerminalCommand> {
        marks
            .iter()
            .filter_map(|marks| {
                let at = |mark: Option<MarkAt>| mark.and_then(|at| self.locate(at));
                let command = TerminalCommand {
                    prompt: at(marks.prompt),
                    input: at(marks.input),
                    output: at(marks.output),
                    done: at(marks.done),
                    exit: marks.exit,
                };
                [command.prompt, command.input, command.output, command.done].iter().any(Option::is_some).then_some(command)
            })
            .collect()
    }
}

struct Tail {
    alternate: bool,
    history: Vec<Row>,
    screen: Vec<Row>,
    text: String,
    history_bytes: usize,
    cursor: usize,
    reflow: HashMap<u64, ReflowedRow>,
}

impl Tail {
    fn prepare(damage: GridDamage, old_rows: &HashMap<u64, Row>, columns: u16) -> Result<Self, ()> {
        let cursor_row = damage.cursor_line as usize;
        let last = damage.screen.len() - 1;
        let change_count = damage.rows.len();
        let mut changed: HashMap<_, _> = damage.rows.into_iter().collect();
        if changed.len() != change_count {
            return Err(());
        }
        let mut seen = HashSet::with_capacity(damage.history.len() + damage.screen.len());
        let mut text = String::new();
        let mut cursor = 0;
        let mut read = |id, cursor_at, bottom| {
            if id == 0 || !seen.insert(id) {
                return Err(());
            }
            let projection = if let Some(row) = changed.remove(&id) {
                if row.len() > usize::from(columns) {
                    return Err(());
                }
                Arc::new(project(&row, usize::from(columns), cursor_at, bottom))
            } else {
                old_rows.get(&id).ok_or(())?.text.clone()
            };
            let at = text.len();
            if let Some(within) = projection.cursor {
                cursor = at + within;
            }
            text.push_str(&projection.text);
            Ok(Row { text: projection, id, at })
        };
        let history = damage.history.into_iter().map(|id| read(id, None, false)).collect::<Result<Vec<_>, ()>>()?;
        let history_bytes = history.last().map_or(0, |row| row.at + row.text.text.len());
        let mut screen = Vec::new();
        for (line, id) in damage.screen.into_iter().enumerate() {
            let cursor_at = (line == cursor_row).then_some((usize::from(damage.cursor_column), damage.cursor_wraps));
            screen.push(read(id, cursor_at, line == last)?);
        }
        if !changed.is_empty() {
            return Err(());
        }
        let reflow = damage.reflow.into_iter().map(|row| (row.id, row)).collect();
        let mut result = Self { alternate: damage.alternate, history, screen, text, history_bytes, cursor, reflow };
        for row in &mut result.screen {
            row.at -= history_bytes;
        }
        Ok(result)
    }

    fn rows(&self) -> impl Iterator<Item = Row> + '_ {
        self.history.iter().cloned().chain(self.screen.iter().map(|row| Row {
            at: self.history_bytes + row.at,
            ..row.clone()
        }))
    }

    fn match_old(&self, old: &HashMap<u64, Row>, splices: &mut Splices<'_>) -> Result<(), ()> {
        for row in self.rows() {
            if let Some(origins) = self.reflow.get(&row.id) {
                for source in &origins.sources {
                    if let Some(old) = old.get(&source.old_row) {
                        splices.columns(old, &row, source)?;
                    }
                }
                if let Some(source) = origins.hard_break.and_then(|id| old.get(&id)) {
                    splices.newline(source, &row)?;
                }
            } else if let Some(old) = old.get(&row.id) {
                splices.row(old, &row)?;
            }
        }
        Ok(())
    }

    fn links(&self, stable: usize) -> Vec<TerminalLinkRun> {
        let mut links = Vec::new();
        for row in self.rows() {
            let at = stable + row.at;
            links.extend(row.text.links.iter().map(|run| TerminalLinkRun {
                bytes: at + run.bytes.start..at + run.bytes.end,
                uri: run.uri.clone(),
            }));
        }
        links
    }

    fn styles(&self, stable: usize) -> Vec<TerminalStyleRun> {
        let mut styles = Vec::new();
        for row in self.rows() {
            let at = stable + row.at;
            styles.extend(row.text.styles.iter().map(|run| TerminalStyleRun {
                bytes: at + run.bytes.start..at + run.bytes.end,
                style: run.style,
            }));
        }
        styles
    }
}

#[derive(Default)]
pub(crate) struct Projection {
    main: Grid,
    alternate: Grid,
    revision: u64,
}

impl Projection {
    pub(crate) fn apply(&mut self, damage: Damage) -> Result<Vec<TerminalDelta>, ()> {
        if damage.base != self.revision && damage.base != 0 {
            return Err(());
        }
        let empty = Self::default();
        let base = if damage.base == 0 { &empty } else { &*self };
        if damage.state.colors.iter().any(|(index, _)| usize::from(*index) >= proto::COLORS) {
            return Err(());
        }
        let mut pending = Vec::new();
        for grid in damage.grids {
            let alternate = grid.alternate;
            let owner = if alternate { &base.alternate } else { &base.main };
            pending.push((alternate, owner.prepare(grid, &damage.state)?));
        }
        if damage.base == 0 {
            *self = empty;
        }
        let mut deltas = Vec::new();
        for (alternate, prepared) in pending {
            let owner = if alternate { &mut self.alternate } else { &mut self.main };
            deltas.push(owner.commit(prepared));
        }
        self.revision = damage.state.revision;
        Ok(deltas)
    }

    /// The primary screen's command MARKS as transcript bytes.
    pub(crate) fn commands(&self, marks: &[CommandMarks]) -> Vec<TerminalCommand> {
        if marks.is_empty() {
            return Vec::new();
        }
        self.main.resolve(marks)
    }

    /// Plain concatenated text of the active grid (used by service diagnostics/tests).
    pub(crate) fn text(&self, alternate_screen: bool) -> String {
        let grid = if alternate_screen { &self.alternate } else { &self.main };
        let mut text = String::new();
        for row in grid.history.iter().chain(&grid.screen) {
            text.push_str(&row.text.text);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::publication::Publisher;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::Column;
    use alacritty_terminal::vte::ansi::{Processor, Rgb, StdSyncHandler};

    struct Size(usize, usize);
    impl Dimensions for Size {
        fn columns(&self) -> usize { self.0 }
        fn screen_lines(&self) -> usize { self.1 }
        fn total_lines(&self) -> usize { self.1 }
    }

    #[test]
    fn bytes_cover_combining_marks_and_skip_wide_spacers() {
        let row = [
            Cell { c: 'a', zero_width: vec!['\u{301}'], ..Cell::default() },
            Cell { c: 'b', ..Cell::default() },
            Cell { c: '界', flags: Flags::WIDE_CHAR, ..Cell::default() },
            Cell { flags: Flags::WIDE_CHAR_SPACER, ..Cell::default() },
            Cell { c: 'c', ..Cell::default() },
        ];
        let projected = project(&row, row.len(), None, true);
        assert_eq!(projected.text, "a\u{301}b界c");
        let offsets = (0..=row.len()).map(|column| projected.column_byte(column)).collect::<Vec<_>>();
        assert_eq!(offsets, [0, 3, 4, 7, 7, 8]);
    }

    #[test]
    fn cell_style_projects_bold_italic_undercurl_strike_and_underline_color() {
        let row = [Cell {
            c: 'A',
            underline_color: Some(Color::Spec(Rgb { r: 255, g: 10, b: 20 })),
            flags: Flags::BOLD | Flags::ITALIC | Flags::UNDERCURL | Flags::STRIKEOUT,
            ..Cell::default()
        }];
        let projected = project(&row, 8, None, true);
        assert_eq!(projected.text, "A");
        assert_eq!(projected.styles.len(), 1);
        let style = projected.styles[0].style;
        assert!(style.bold && style.italic && style.strike);
        assert_eq!(style.underline, TerminalUnderline::Curly);
        assert_eq!(style.underline_color, Some(TerminalColor::Rgb([255, 10, 20])));
    }

    #[test]
    fn delete_and_width_change_preserve_hard_break() {
        for (initial, cols, before, after, deleted) in [
            ("x\r\n", 16, "\x1b[H\x1b[8P\x1b[2;1H", "", 0..1),
            ("abcdefgh\r\n", 4, "", "\x1b[H\x1b[4P\x1b[2;1H", 4..8),
        ] {
            let mut term = alacritty_terminal::Term::new(alacritty_terminal::term::Config::default(), &Size(8, 4), VoidListener);
            let mut parser = Processor::<StdSyncHandler>::new();
            let mut publisher = Publisher::default();
            let mut projection = Projection::default();
            let capture = |term: &mut alacritty_terminal::Term<VoidListener>, publisher: &mut Publisher, cols, rev| {
                let state = State { columns: cols, rows: 4, running: true, ..State::default() };
                publisher
                    .capture(term.grids_mut(), false, true, state, rev, |row, columns| {
                        (0..columns)
                            .map(|col| {
                                let cell = &row[Column(col)];
                                Cell { c: cell.c, flags: cell.flags, ..Cell::default() }
                            })
                            .collect()
                    })
                    .unwrap()
            };
            parser.advance(&mut term, initial.as_bytes());
            projection.apply(capture(&mut term, &mut publisher, 8, 1)).unwrap();
            parser.advance(&mut term, before.as_bytes());
            let lineage = term.resize_with_lineage(Size(usize::from(cols), 4));
            let (primary, alternate) = term.grids_mut();
            publisher.resized(lineage, primary, alternate);
            parser.advance(&mut term, after.as_bytes());
            let delta = projection.apply(capture(&mut term, &mut publisher, cols, 2)).unwrap();
            assert_eq!(delta[0].edits, [TerminalEdit { bytes: deleted, text: String::new() }]);
        }
    }
}
