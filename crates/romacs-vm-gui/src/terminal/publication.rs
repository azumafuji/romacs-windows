//! A helper conversation's knowledge of each grid.

use std::collections::HashMap;

use alacritty_terminal::grid::{Dimensions, Grid, ReflowedRow, SourceSpan};
use alacritty_terminal::term::ResizeLineage;
use alacritty_terminal::term::cell::Cell;

use super::proto::{Damage, GridDamage, Row, State, count};
use super::rows::KnownRows;

#[derive(Default)]
struct Screen {
    known: KnownRows,
    published: bool,
    reflow: Vec<ReflowedRow>,
}

/// The rows last sent to one session; resizes between publications accumulate.
#[derive(Default)]
pub(crate) struct Publisher {
    primary: Screen,
    alternate: Screen,
    sent: u64,
    metadata: Option<State>,
}

fn remap(source: &SourceSpan, prior: &SourceSpan) -> Option<SourceSpan> {
    let start = source.old_column.max(prior.new_column);
    let end = (source.old_column + source.columns).min(prior.new_column + prior.columns);
    (start < end).then(|| SourceSpan {
        old_row: prior.old_row,
        old_column: prior.old_column + start - prior.new_column,
        new_column: source.new_column + start - source.old_column,
        columns: end - start,
    })
}

fn compose(before: &mut Vec<ReflowedRow>, mut next: Vec<ReflowedRow>) {
    if next.is_empty() {
        return;
    }
    if !before.is_empty() {
        compose_moves(before, &mut next);
    }
    *before = next;
}

fn append_column_moves(reflow: &mut Vec<ReflowedRow>, mut moves: Vec<ReflowedRow>) {
    if reflow.is_empty() {
        *reflow = moves;
        return;
    }
    if moves.is_empty() {
        return;
    }
    compose_moves(reflow, &mut moves);
    let by_id: HashMap<_, _> = moves.into_iter().map(|row| (row.id, row)).collect();
    reflow.retain(|row| !by_id.contains_key(&row.id));
    reflow.extend(by_id.into_values());
}

fn compose_moves(before: &[ReflowedRow], next: &mut [ReflowedRow]) {
    let prior: HashMap<_, _> = before.iter().map(|row| (row.id, row)).collect();
    for row in next {
        row.hard_break = row.hard_break.and_then(|id| prior.get(&id).map_or(Some(id), |r| r.hard_break));
        row.sources = row
            .sources
            .iter()
            .flat_map(|source| {
                if let Some(row) = prior.get(&source.old_row) {
                    row.sources.iter().filter_map(|origin| remap(source, origin)).collect()
                } else {
                    vec![source.clone()]
                }
            })
            .collect();
    }
}

impl Screen {
    fn capture(
        &mut self,
        grid: &mut Grid<Cell>,
        alternate: bool,
        history: bool,
        read_row: impl Fn(&alacritty_terminal::grid::Row<Cell>, usize) -> Row,
    ) -> Option<GridDamage> {
        let changes = self.known.capture(grid, history);
        let publish = !self.published
            || changes.cleared
            || changes.drop_history != 0
            || !changes.rows.is_empty()
            || !self.reflow.is_empty();
        if !publish {
            return None;
        }
        self.published = true;
        let mut moves = Vec::new();
        let columns = grid.columns();
        let rows = changes
            .rows
            .iter()
            .map(|row| {
                let cells = read_row(&grid[row.line], columns);
                if let Some(sources) = grid[row.line].take_column_sources() {
                    moves.push(ReflowedRow { id: row.id, sources, hard_break: Some(row.id) });
                }
                (row.id, cells)
            })
            .collect();
        let mut reflow = std::mem::take(&mut self.reflow);
        append_column_moves(&mut reflow, moves);
        Some(GridDamage {
            alternate,
            cleared: changes.cleared,
            reflowed: changes.reflowed,
            drop_history: count(changes.drop_history),
            keep_history: count(changes.keep_history),
            history: changes.history,
            screen: changes.screen,
            cursor_line: u16::try_from(grid.cursor.point.line.0).unwrap_or(0),
            cursor_column: u16::try_from(grid.cursor.point.column.0).unwrap_or(u16::MAX),
            cursor_wraps: grid.cursor.input_needs_wrap,
            rows,
            reflow,
        })
    }
}

impl Publisher {
    pub(crate) fn resized(&mut self, lineage: ResizeLineage, primary: &Grid<Cell>, alternate: &Grid<Cell>) {
        self.primary.known.note_resize(primary);
        self.alternate.known.note_resize(alternate);
        compose(&mut self.primary.reflow, lineage.primary);
        compose(&mut self.alternate.reflow, lineage.alternate);
    }

    pub(crate) fn sent(&self) -> u64 {
        self.sent
    }

    pub(crate) fn capture(
        &mut self,
        (primary, alternate): (&mut Grid<Cell>, &mut Grid<Cell>),
        active_alt: bool,
        history: bool,
        mut state: State,
        revision: u64,
        read_row: impl Copy + Fn(&alacritty_terminal::grid::Row<Cell>, usize) -> Row,
    ) -> Option<Damage> {
        let mut grids = Vec::with_capacity(2);
        if (!active_alt || self.primary.published)
            && let Some(damage) = self.primary.capture(primary, false, history, read_row)
        {
            grids.push(damage);
        }
        if (active_alt || self.alternate.published)
            && let Some(damage) = self.alternate.capture(alternate, true, history, read_row)
        {
            grids.push(damage);
        }
        let one_shot = state.clipboard.is_some() || !state.side.notifications.is_empty() || !state.side.completions.is_empty();
        let meta_changed = one_shot || self.metadata.as_ref() != Some(&state);
        if grids.is_empty() && !meta_changed {
            return None;
        }
        let mut saved = state.clone();
        saved.clipboard = None;
        saved.side.notifications.clear();
        saved.side.completions.clear();
        if self.metadata.as_ref().is_some_and(|sent| sent.side.marks == state.side.marks) {
            state.side.marks = None;
        }
        self.metadata = Some(saved);
        state.revision = revision;
        let base = std::mem::replace(&mut self.sent, revision);
        Some(Damage { base, state, grids })
    }
}
