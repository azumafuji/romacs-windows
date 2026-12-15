use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Cell;

fn stamps(grid: &Grid<Cell>) -> Vec<(u64, u64)> {
    (grid.topmost_line().0..=grid.bottommost_line().0)
        .map(|line| grid[Line(line)].row_stamp())
        .collect()
}

#[test]
fn equal_rows_have_distinct_stamps_and_writes_keep_identity() {
    let mut grid = Grid::<Cell>::new(4, 8, 2);
    let before = stamps(&grid);
    assert!(before.windows(2).all(|rows| rows[0].0 != rows[1].0));
    grid[Line(1)][Column(2)].c = '界';
    let written = stamps(&grid);
    assert_eq!(written[1].0, before[1].0);
    assert_ne!(written[1].1, before[1].1);
    assert_eq!(written[0], before[0]);
    assert_eq!(written[2..], before[2..]);
    grid.reset_region(Line(1)..Line(2));
    let erased = stamps(&grid);
    assert_eq!(erased[1].0, before[1].0);
    assert_ne!(erased[1].1, written[1].1);
}

#[test]
fn rollover_keeps_surviving_ids_and_never_reuses_an_evicted_id() {
    let mut grid = Grid::<Cell>::new(4, 8, 2);
    let screen = Line(0)..Line(4);
    grid.scroll_up(&screen, 2);
    let before = stamps(&grid);
    grid.scroll_up(&screen, 1);
    let after = stamps(&grid);
    assert_eq!(after[..5], before[1..]);
    assert!(before.iter().all(|stamp| stamp.0 != after[5].0));

    grid.clear_history();
    assert_eq!(stamps(&grid), after[2..]);
    grid.scroll_up(&screen, 2);
    let regenerated = stamps(&grid);
    assert_eq!(regenerated[..4], after[2..]);
    assert!(
        regenerated[4..]
            .iter()
            .all(|new| after.iter().all(|old| old.0 != new.0))
    );
}

#[test]
fn partial_scroll_carries_survivors_and_keeps_fixed_rows() {
    let mut grid = Grid::<Cell>::new(4, 8, 2);
    let before = stamps(&grid);
    let region = Line(1)..Line(3);
    grid.scroll_up(&region, 1);
    let after = stamps(&grid);
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1], before[2]);
    assert_eq!(after[3], before[3]);
    assert!(before.iter().all(|stamp| stamp.0 != after[2].0));

    grid.scroll_down(&region, 1);
    let after_down = stamps(&grid);
    assert_eq!(after_down[0], before[0]);
    assert_eq!(after_down[2], before[2]);
    assert_eq!(after_down[3], before[3]);
    assert!(after.iter().all(|stamp| stamp.0 != after_down[1].0));
}

#[test]
fn resize_at_capacity_keeps_the_ids_of_remaining_rows() {
    let mut grid = Grid::<Cell>::new(4, 8, 2);
    grid.scroll_up(&(Line(0)..Line(4)), 2);
    grid.cursor.point.line = Line(3);
    let before = stamps(&grid);
    grid.resize(true, 3, 8);
    assert_eq!(stamps(&grid), before[1..]);
    grid.resize(true, 4, 8);
    assert_eq!(stamps(&grid), before[1..]);
}

#[test]
fn width_reflow_maps_a_split_row_and_then_joins_its_parts() {
    let mut grid = Grid::<Cell>::new(4, 8, 10);
    for (column, ch) in ('a'..='h').enumerate() {
        grid[Line(0)][Column(column)].c = ch;
    }
    let original = grid[Line(0)].row_stamp().0;
    let split = grid.resize_with_lineage(true, 4, 4);
    let mut halves = split
        .iter()
        .flat_map(|row| {
            row.sources
                .iter()
                .filter(move |span| span.old_row == original)
                .map(move |span| (span.old_column, span.new_column, span.columns, row.id))
        })
        .collect::<Vec<_>>();
    halves.sort_unstable();
    assert_eq!(halves.len(), 2);
    assert_eq!((halves[0].0, halves[0].1, halves[0].2), (0, 0, 4));
    assert_eq!((halves[1].0, halves[1].1, halves[1].2), (4, 0, 4));
    assert_ne!(halves[0].3, halves[1].3);

    let joined = grid.resize_with_lineage(true, 4, 8);
    let row = joined.iter().find(|row| row.id == halves[0].3).unwrap();
    assert!(row.sources.iter().any(|span| span.old_row == halves[0].3
        && span.old_column == 0
        && span.new_column == 0
        && span.columns == 4));
    assert!(row.sources.iter().any(|span| span.old_row == halves[1].3
        && span.old_column == 0
        && span.new_column == 4
        && span.columns == 4));
}

#[test]
fn resizing_alternate_reports_lineage_for_the_inactive_primary_grid() {
    use alacritty_terminal::Term;
    use alacritty_terminal::event::VoidListener;

    let size = Grid::<Cell>::new(4, 8, 0);
    let smaller = Grid::<Cell>::new(4, 4, 0);
    let mut term = Term::new(alacritty_terminal::term::Config::default(), &size, VoidListener);
    let original = term.grid()[Line(0)].row_stamp().0;
    term.grid_mut()[Line(0)][Column(0)].c = '界';
    term.swap_alt();
    let alternate = term.grid()[Line(0)].row_stamp().0;

    let result = term.resize_with_lineage(smaller);
    assert!(
        result.primary.iter().any(
            |row| row.id == original && row.sources.iter().any(|span| span.old_row == original)
        )
    );
    assert!(result.alternate.iter().any(|row| row.id == alternate));
    assert!(result.alternate.iter().all(|row| row.id != original));

    term.swap_alt();
    assert_eq!(term.grid()[Line(0)][Column(0)].c, '界');
}

#[test]
fn insert_and_delete_columns_keep_origin_of_the_shifted_cells() {
    use alacritty_terminal::Term;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::vte::ansi::Handler;

    let size = Grid::<Cell>::new(4, 8, 0);
    let mut term = Term::new(alacritty_terminal::term::Config::default(), &size, VoidListener);
    term.grid_mut().cursor.point.column = Column(2);
    let id = term.grid()[Line(0)].row_stamp().0;
    term.insert_blank(2);
    let inserted = term.grid_mut()[Line(0)].take_column_sources().unwrap();
    assert_eq!(inserted.iter().map(|span| (span.old_row, span.old_column, span.new_column, span.columns))
        .collect::<Vec<_>>(), [(id, 0, 0, 2), (id, 2, 4, 4)]);
    term.delete_chars(2);
    let deleted = term.grid_mut()[Line(0)].take_column_sources().unwrap();
    assert_eq!(deleted.iter().map(|span| (span.old_row, span.old_column, span.new_column, span.columns))
        .collect::<Vec<_>>(), [(id, 0, 0, 2), (id, 4, 2, 4)]);
}
