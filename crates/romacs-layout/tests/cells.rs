//! A batch session's layout (`LayoutEngine::cells`): rows of a cell's
//! height, each character as many cells wide as the width rule it is given
//! says, the continuation glyph taking the last column of a window without
//! fringes, and lines laid out under another rule laid out again.
pub mod support;

use romacs_layout_input::Columns;

/// CJK characters WIDE columns, the rest one, under rule KEY.
struct Rule { wide: u32, key: u64 }
impl Columns for Rule {
    fn key(&self) -> u64 { self.key }
    fn columns(&self, ch: char) -> u32 { if ('\u{4e00}'..='\u{9fff}').contains(&ch) { self.wide } else { 1 } }
}

/// TEXT in a window ten cells wide, its rows' starts.
fn rows(engine: &mut romacs_layout::LayoutEngine, text: &str, rule: &Rule) -> Vec<(usize, f32, f32)> {
    let face = support::face("no such family", 16.0);
    let snapshot = support::window(10, 100, support::slice(text), vec![face]);
    let frame = support::frame(10, 100, vec![support::placed(0, 0, snapshot)]);
    let ends = engine.lay_out(&frame, rule).unwrap();
    ends[0].rows.iter().map(|row| (row.start, row.y, row.height)).collect()
}

#[test]
fn cells_wrap_at_the_last_column_by_the_rule_given() {
    let mut engine = romacs_layout::LayoutEngine::cells(1, 1);
    let text = "0123456789abc\n中中中中中x";
    // Nine characters and the continuation glyph; four wide characters,
    // as the fifth would reach the glyph's column.
    let wide = rows(&mut engine, text, &Rule { wide: 2, key: 1 });
    assert_eq!(wide, vec![(0, 0.0, 1.0), (9, 1.0, 1.0), (14, 2.0, 1.0), (26, 3.0, 1.0)]);
    // Another rule: the line is laid out again, not served as it was.
    let narrow = rows(&mut engine, text, &Rule { wide: 1, key: 2 });
    assert_eq!(narrow, vec![(0, 0.0, 1.0), (9, 1.0, 1.0), (14, 2.0, 1.0)]);
    assert!(engine.font_inputs().is_empty(), "a layout in cells opens no font");
}

#[test]
fn cells_measure_each_character_by_the_rule() {
    let mut engine = romacs_layout::LayoutEngine::cells(20, 10);
    let input = support::measure_input(support::slice("a中\n"), vec![support::face("", 16.0)]);
    let measured = engine.measure(&input, &Rule { wide: 2, key: 1 }).unwrap();
    assert_eq!(measured.glyphs, vec![(10, 20), (20, 20), (0, 20)]);
    assert_eq!(measured.face_heights, vec![20]);
}
