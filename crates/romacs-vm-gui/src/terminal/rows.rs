//! Identify changed grid rows without reading the contents of retained history.

use std::collections::{HashMap, VecDeque};

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChangedRow {
    pub(crate) id: u64,
    pub(crate) line: Line,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct GridDamage {
    pub(crate) drop_history: usize,
    pub(crate) keep_history: usize,
    pub(crate) history: Vec<u64>,
    pub(crate) screen: Vec<u64>,
    pub(crate) rows: Vec<ChangedRow>,
    pub(crate) cleared: bool,
    pub(crate) reflowed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ScreenRow {
    revision: u64,
    cursor: Option<(usize, bool)>,
    bottom: bool,
}

#[derive(Default)]
pub(crate) struct KnownRows {
    history: VecDeque<u64>,
    /// Ranks start at FIRST and advancing the head does not reindex survivors.
    ranks: HashMap<u64, usize>,
    first: usize,
    screen: HashMap<u64, ScreenRow>,
    exposed_history: Option<usize>,
    width_revision: u64,
    cleared_at: u64,
}

impl KnownRows {
    fn overlap(&self, grid: &Grid<Cell>, history: usize, cleared: bool) -> (usize, usize) {
        if history != 0 && !cleared && self.width_revision == grid.width_revision() {
            let oldest = grid[grid.topmost_line()].row_stamp().0;
            if let Some(&rank) = self.ranks.get(&oldest) {
                let drop = rank - self.first;
                let end = self.exposed_history.unwrap_or(self.first + self.history.len());
                let keep = end.saturating_sub(rank).min(history);
                return (drop, keep);
            }
        }
        (self.history.len(), 0)
    }

    pub(crate) fn note_resize(&mut self, grid: &Grid<Cell>) {
        if self.width_revision != grid.width_revision() {
            return;
        }
        let first_exposed = (0..grid.screen_lines())
            .filter_map(|row| self.ranks.get(&grid[Line::from(row)].row_stamp().0).copied())
            .min();
        if let Some(first) = first_exposed {
            self.exposed_history = Some(self.exposed_history.map_or(first, |earlier| first.min(earlier)));
        }
    }

    fn trim(&mut self, drop: usize, keep: usize) {
        for id in self.history.drain(..drop) {
            self.ranks.remove(&id);
        }
        self.first += drop;
        while self.history.len() > keep {
            if let Some(id) = self.history.pop_back() {
                self.ranks.remove(&id);
            }
        }
    }

    fn screen(&mut self, grid: &Grid<Cell>, damage: &mut GridDamage, resized: bool) {
        let previous = std::mem::take(&mut self.screen);
        for row in 0..grid.screen_lines() {
            let line = Line::from(row);
            let (id, revision) = grid[line].row_stamp();
            let cursor = (grid.cursor.point.line == line)
                .then_some((grid.cursor.point.column.0, grid.cursor.input_needs_wrap));
            let state = ScreenRow { revision, cursor, bottom: row + 1 == grid.screen_lines() };
            if resized || previous.get(&id) != Some(&state) {
                damage.rows.push(ChangedRow { id, line });
            }
            self.screen.insert(id, state);
            damage.screen.push(id);
        }
    }

    pub(crate) fn capture(&mut self, grid: &Grid<Cell>, with_history: bool) -> GridDamage {
        let history = if with_history { grid.history_size() } else { 0 };
        let cleared = self.cleared_at != grid.history_clear_revision();
        let (drop, keep) = self.overlap(grid, history, cleared);
        self.exposed_history = None;
        self.trim(drop, keep);

        let mut damage = GridDamage {
            drop_history: drop,
            keep_history: keep,
            history: Vec::with_capacity(history - keep),
            screen: Vec::with_capacity(grid.screen_lines()),
            rows: Vec::new(),
            cleared,
            reflowed: self.width_revision != grid.width_revision(),
        };
        for row in keep..history {
            let line = grid.topmost_line() + row;
            let id = grid[line].row_stamp().0;
            self.ranks.insert(id, self.first + self.history.len());
            self.history.push_back(id);
            damage.history.push(id);
            damage.rows.push(ChangedRow { id, line });
        }
        self.screen(grid, &mut damage, self.width_revision != grid.width_revision());
        self.width_revision = grid.width_revision();
        self.cleared_at = grid.history_clear_revision();
        damage
    }
}
