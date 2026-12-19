//! A pipe table drawn as a grid within a width: its columns share the
//! width by what they hold, cells wrap at spaces, and a table too wide for
//! its narrowest columns is drawn as panels of columns, each with its
//! header. The cells read as they render: their own Markdown's faces,
//! without the marks around inline elements, a link as its label.
use super::spans::spans_with;
use super::runs::{runs, Run};
use super::{Kind, Span};
use pulldown_cmark::{Event, Parser, Tag};
use std::ops::Range;

/// A grid's text and runs, and its width with room for every column.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Grid {
    pub text: String,
    pub runs: Vec<Run>,
    pub natural_width: usize,
}

/// One cell: its text (tabs as spaces), its runs, and its hideable link
/// syntax ranges, relative to it.
struct Cell {
    text: String,
    runs: Vec<Run>,
    link_hide: Vec<Range<usize>>,
}

/// Borders above every element, and cells' own kinds above the row's.
const BORDER: u32 = u32::MAX;
const HEADER: u32 = 1;
const INLINE: u32 = 16;

/// SOURCE, a pipe table, as a grid at most WIDTH columns wide (at least
/// 6), each character as many columns as COLUMNS says. When
/// `DESCRIPTIVE_LINKS` is true, labelled links show their label alone; KNOWN
/// tells whether a reference label is defined outside SOURCE.
/// None when SOURCE holds no table.
pub(crate) fn grid(source: &str, width: usize, descriptive_links: bool, known: &dyn Fn(&str) -> bool, columns: &dyn Fn(char) -> usize) -> Option<Grid> {
    let source = &source[super::FrontMatter::read(source).end()..];
    let rows: Vec<Vec<Cell>> = rows(source, known)
        .into_iter()
        .map(|row| row.into_iter().map(|cell| shown(cell, descriptive_links)).collect())
        .collect();
    if rows.is_empty() {
        return None;
    }
    let width = width.max(6);
    let count = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let minimum = rows.iter().flatten().flat_map(|c| c.text.chars().map(columns)).max().unwrap_or(0).max(2);
    let natural: Vec<usize> = (0..count).map(|i| rows.iter().filter_map(|r| r.get(i))
        .map(|cell| cell.text.chars().map(columns).sum()).max().unwrap_or(0).max(minimum)).collect();
    let natural_width = 1 + natural.iter().map(|n| n + 3).sum::<usize>();
    let panel = ((width - 1) / (minimum + 3)).max(1);
    let mut out = Out { text: String::new(), spans: Vec::new() };
    for (n, wants) in natural.chunks(panel).enumerate() {
        if n > 0 {
            out.text.push('\n');
        }
        draw(&mut out, &rows, n * panel, &share(wants, width, minimum), columns);
    }
    out.spans.push(Span { start: 0, end: out.text.len(), kind: Kind::Table, depth: 0 });
    Some(Grid { runs: runs(&out.spans), text: out.text, natural_width })
}

struct Out {
    text: String,
    spans: Vec<Span>,
}

impl Out {
    fn border(&mut self, s: &str) {
        let start = self.text.len();
        self.text.push_str(s);
        self.spans.push(Span { start, end: self.text.len(), kind: Kind::Markup, depth: BORDER });
    }
}

/// The columns of ROWS from FIRST with WIDTHS, as one grid.
fn draw(out: &mut Out, rows: &[Vec<Cell>], first: usize, widths: &[usize], columns: &dyn Fn(char) -> usize) {
    let cols = first..first + widths.len();
    let text_width = |s: &str| s.chars().map(columns).sum::<usize>();
    let blank = Cell { text: String::new(), runs: Vec::new(), link_hide: Vec::new() };
    let rule = format!("+-{}-+\n", widths.iter().map(|&w| "-".repeat(w)).collect::<Vec<_>>().join("-+-"));
    out.border(&rule);
    for (r, row) in rows.iter().enumerate() {
        let lines: Vec<Vec<Range<usize>>> = cols.clone().zip(widths).map(|(i, &w)| wrap(&cell_at(row, i, &blank).text, w, columns)).collect();
        let height = lines.iter().map(Vec::len).max().unwrap_or(1);
        for l in 0..height {
            out.border("| ");
            for (k, (i, &w)) in cols.clone().zip(widths).enumerate() {
                if k > 0 {
                    out.border(" | ");
                }
                let c = cell_at(row, i, &blank);
                let piece = lines[k].get(l).cloned().unwrap_or(0..0);
                let start = out.text.len();
                out.text.push_str(&c.text[piece.clone()]);
                carry(&mut out.spans, &c.runs, piece.clone(), start);
                if r == 0 && !piece.is_empty() {
                    out.spans.push(Span { start, end: out.text.len(), kind: Kind::TableHeader, depth: HEADER });
                }
                let pad = w.saturating_sub(text_width(&c.text[piece]));
                out.text.extend(std::iter::repeat_n(' ', pad));
            }
            out.border(" |\n");
        }
        out.border(&rule);
    }
}

/// CELL as it reads rendered, its width what it shows: the marks around
/// its inline elements (emphasis, strike, code) left out, as
/// `romacs-markdown-hide-markup` hides them, and when `DESCRIPTIVE_LINKS`
/// is true, each labelled link's parser-owned syntax ranges left out.
fn shown(cell: Cell, descriptive_links: bool) -> Cell {
    let hidden = |r: &Run| {
        r.kinds.first() == Some(&Kind::Markup)
            && matches!(r.kinds.get(1), Some(Kind::Emphasis | Kind::Strong | Kind::Strike | Kind::Code))
    };
    let mut drops: Vec<Range<usize>> = cell.runs.iter().filter(|r| hidden(r)).map(|r| r.start..r.end).collect();
    if descriptive_links {
        drops.extend(cell.link_hide.iter().cloned());
    }
    if drops.is_empty() {
        return cell;
    }
    if !drops.is_sorted_by_key(|d| d.start) {
        drops.sort_unstable_by_key(|d| d.start);
    }
    // Where each byte of the cell lands in what it shows.
    let mut text = String::with_capacity(cell.text.len());
    let mut moved = vec![0; cell.text.len() + 1];
    let mut drop_idx = 0;
    for (at, c) in cell.text.char_indices() {
        moved[at] = text.len();
        while drop_idx < drops.len() && drops[drop_idx].end <= at {
            drop_idx += 1;
        }
        if drops.get(drop_idx).is_none_or(|d| d.start > at) {
            text.push(c);
        }
    }
    moved[cell.text.len()] = text.len();
    let runs = cell.runs.into_iter().filter(|r| !hidden(r))
        .filter_map(|r| (moved[r.start] < moved[r.end]).then(|| Run { start: moved[r.start], end: moved[r.end], kinds: r.kinds }))
        .collect();
    Cell { text, runs, link_hide: Vec::new() }
}

/// ROW's cell I, or BLANK past its end (a ragged row).
fn cell_at<'a>(row: &'a [Cell], i: usize, blank: &'a Cell) -> &'a Cell {
    row.get(i).unwrap_or(blank)
}

/// Widths for columns wanting NATURAL within WIDTH: each MINIMUM, then a
/// column at a time one more while room is left and it wants more.
fn share(natural: &[usize], width: usize, minimum: usize) -> Vec<usize> {
    let mut widths = vec![minimum; natural.len()];
    let mut room = width.saturating_sub(1 + natural.len() * (minimum + 3));
    while room > 0 && widths != natural {
        for (w, &n) in widths.iter_mut().zip(natural) {
            if room > 0 && *w < n {
                *w += 1;
                room -= 1;
            }
        }
    }
    widths
}

/// TEXT cut into lines of at most WIDTH columns, as byte ranges: a cut
/// goes after the last space that fits, else where the line is full; a
/// character wider than a line has one to itself.
fn wrap(text: &str, width: usize, columns: &dyn Fn(char) -> usize) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let (mut start, mut used, mut space) = (0usize, 0usize, None::<usize>);
    for (at, c) in text.char_indices() {
        let w = columns(c);
        if used > 0 && used + w > width {
            let cut = space.filter(|&s| s > start).unwrap_or(at);
            lines.push(start..cut);
            used = text[cut..at].chars().map(columns).sum();
            start = cut;
            space = None;
            // What the cut kept may still leave no room for this character.
            if used > 0 && used + w > width {
                lines.push(start..at);
                start = at;
                used = 0;
            }
        }
        used += w;
        if c == ' ' {
            space = Some(at + 1);
        }
    }
    lines.push(start..text.len());
    lines
}

/// RUNS of a cell, those over PIECE of it, as spans of the grid from AT.
fn carry(spans: &mut Vec<Span>, runs: &[Run], piece: Range<usize>, at: usize) {
    for run in runs.iter().filter(|r| r.start < piece.end && r.end > piece.start) {
        let (start, end) = (run.start.max(piece.start) - piece.start + at, run.end.min(piece.end) - piece.start + at);
        // Innermost first: the first kind deepest.
        for (depth, &kind) in (INLINE..).zip(run.kinds.iter().rev()) {
            spans.push(Span { start, end, kind, depth });
        }
    }
}

/// SOURCE, a pipe table, with its columns aligned: each cell padded to its
/// column's widest as COLUMNS counts characters, on the side its delimiter
/// row's colons say, and the delimiter row as wide. None when SOURCE holds
/// no table. The source's other lines (around the table) are left out.
pub(crate) fn align(source: &str, columns: &dyn Fn(char) -> usize) -> Option<String> {
    let source = &source[super::FrontMatter::read(source).end()..];
    let (aligns, rows) = align_rows(source)?;
    let count = rows.iter().map(Vec::len).max()?.max(aligns.len());
    let width = |s: &str| s.chars().map(columns).sum::<usize>();
    let widths: Vec<usize> = (0..count)
        .map(|i| rows.iter().filter_map(|r| r.get(i)).map(|c| width(c)).max().unwrap_or(0).max(3))
        .collect();
    let mut out = String::new();
    let line = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    for (r, row) in rows.iter().enumerate() {
        let cells = (0..count)
            .map(|i| {
                let text = row.get(i).map_or("", String::as_str);
                let pad = widths[i].saturating_sub(width(text));
                match aligns.get(i).copied().unwrap_or(pulldown_cmark::Alignment::None) {
                    pulldown_cmark::Alignment::Right => format!("{}{text}", " ".repeat(pad)),
                    pulldown_cmark::Alignment::Center => format!("{}{text}{}", " ".repeat(pad / 2), " ".repeat(pad - pad / 2)),
                    _ => format!("{text}{}", " ".repeat(pad)),
                }
            })
            .collect();
        out.push_str(&line(cells));
        if r == 0 {
            let rule = widths
                .iter()
                .enumerate()
                .map(|(i, &w)| match aligns.get(i).copied().unwrap_or(pulldown_cmark::Alignment::None) {
                    pulldown_cmark::Alignment::Left => format!(":{}", "-".repeat(w - 1)),
                    pulldown_cmark::Alignment::Right => format!("{}:", "-".repeat(w - 1)),
                    pulldown_cmark::Alignment::Center => format!(":{}:", "-".repeat(w - 2)),
                    pulldown_cmark::Alignment::None => "-".repeat(w),
                })
                .collect();
            out.push_str(&line(rule));
        }
    }
    Some(out)
}

/// Alignments and trimmed cell texts of SOURCE's first table, in one parse.
fn align_rows(source: &str) -> Option<(Vec<pulldown_cmark::Alignment>, Vec<Vec<String>>)> {
    let mut aligns = None;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut in_table = false;
    for (event, range) in Parser::new_ext(source, super::spans::options()).into_offset_iter() {
        match event {
            Event::Start(Tag::Table(a)) if aligns.is_none() => {
                aligns = Some(a);
                in_table = true;
            }
            Event::End(pulldown_cmark::TagEnd::Table) if in_table => break,
            Event::Start(Tag::TableHead | Tag::TableRow) if in_table => rows.push(Vec::new()),
            Event::Start(Tag::TableCell) if in_table => {
                if let Some(row) = rows.last_mut() {
                    row.push(cell_text(source, range).1);
                }
            }
            _ => {}
        }
    }
    Some((aligns?, rows))
}

/// SOURCE's table rows, header first: each cell's text and inline runs.
fn rows(source: &str, known: &dyn Fn(&str) -> bool) -> Vec<Vec<Cell>> {
    let parsed = spans_with(source, false, known);
    let all = runs(&parsed.spans);
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    let mut in_table = false;
    let mut run_cursor = 0;
    let mut hide_cursor = 0;
    for (event, range) in Parser::new_ext(source, super::spans::options()).into_offset_iter() {
        match event {
            Event::Start(Tag::Table(_)) if rows.is_empty() => in_table = true,
            Event::End(pulldown_cmark::TagEnd::Table) if in_table => {
                in_table = false;
                if !rows.is_empty() {
                    break;
                }
            }
            Event::Start(Tag::TableHead | Tag::TableRow) if in_table => rows.push(Vec::new()),
            Event::Start(Tag::TableCell) if in_table => {
                if let Some(row) = rows.last_mut() {
                    row.push(cell(source, range, &all, &mut run_cursor, &parsed.link_hide, &mut hide_cursor));
                }
            }
            _ => {}
        }
    }
    rows
}

/// Trimmed body range and tab-expanded text of a table cell at RANGE.
fn cell_text(source: &str, range: Range<usize>) -> (Range<usize>, String) {
    let raw = &source[range.clone()];
    let lead = raw.len() - raw.trim_start().len();
    let body = (range.start + lead)..(range.start + lead + raw.trim().len());
    (body.clone(), source[body].replace('\t', " "))
}

/// The cell at RANGE of SOURCE, trimmed, with the inline kinds of ALL
/// (the source's runs) and link-hide spans over it.
fn cell(
    source: &str,
    range: Range<usize>,
    all: &[Run],
    run_cursor: &mut usize,
    link_hide: &[Range<usize>],
    hide_cursor: &mut usize,
) -> Cell {
    let (body, text) = cell_text(source, range);
    let runs = slice_runs(all, run_cursor, &body);
    let link_hide = slice_ranges(link_hide, hide_cursor, &body);
    Cell { text, runs, link_hide }
}

/// Inline runs from sorted disjoint ALL intersecting BODY, advancing CURSOR.
fn slice_runs(all: &[Run], cursor: &mut usize, body: &Range<usize>) -> Vec<Run> {
    if *cursor > 0 && all[*cursor - 1].end > body.start {
        *cursor = all.partition_point(|r| r.end <= body.start);
    }
    while *cursor < all.len() && all[*cursor].end <= body.start {
        *cursor += 1;
    }
    let mut out = Vec::new();
    for r in &all[*cursor..] {
        if r.start >= body.end {
            break;
        }
        if r.end > body.start {
            let kinds: Vec<Kind> = r.kinds.iter().copied().filter(|k| !matches!(k, Kind::Table | Kind::TableHeader)).collect();
            if !kinds.is_empty() {
                out.push(Run { start: r.start.max(body.start) - body.start, end: r.end.min(body.end) - body.start, kinds });
            }
        }
    }
    out
}

/// Ranges from sorted disjoint RANGES intersecting BODY, advancing CURSOR.
fn slice_ranges(ranges: &[Range<usize>], cursor: &mut usize, body: &Range<usize>) -> Vec<Range<usize>> {
    if *cursor > 0 && ranges[*cursor - 1].end > body.start {
        *cursor = ranges.partition_point(|r| r.end <= body.start);
    }
    while *cursor < ranges.len() && ranges[*cursor].end <= body.start {
        *cursor += 1;
    }
    let mut out = Vec::new();
    for r in &ranges[*cursor..] {
        if r.start >= body.end {
            break;
        }
        if r.end > body.start {
            out.push((r.start.max(body.start) - body.start)..(r.end.min(body.end) - body.start));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn narrow(_: char) -> usize {
        1
    }

    #[test]
    fn align_handles_alignments_tabs_front_matter_and_ragged_rows() {
        let src = "---\ntitle: t\n---\n\n| a | b\tc | d |\n|:---|---:|:---:|\n| 1 | 222 |\n";
        let aligned = align(src, &narrow).expect("table");
        assert_eq!(
            aligned,
            "| a   | b c |  d  |\n| :-- | --: | :-: |\n| 1   | 222 |     |\n"
        );
        assert!(align("no table here\n", &narrow).is_none());
    }

    #[test]
    fn large_table_grid_and_align_preserve_inline_runs_and_links() {
        use std::fmt::Write;
        let mut src = String::from("| H1 | H2 | H3 | H4 |\n|---|---|---|---|\n");
        for i in 0..200 {
            let _ = writeln!(src, "| **b{i}** | `c{i}\\|x` | [l{i}](https://e.org/{i}) | ~~s{i}~~ |");
        }
        let g = grid(&src, 120, true, &|_| false, &narrow).expect("grid");
        assert!(g.text.contains("| b0 "));
        assert!(g.text.contains("| b199 "));
        assert!(g.text.contains(" l199 "));
        assert!(!g.text.contains("https://e.org/199"));
        let a = align(&src, &narrow).expect("align");
        assert!(a.contains("**b199**"));
        assert!(a.contains("[l199](https://e.org/199)"));
    }
}
