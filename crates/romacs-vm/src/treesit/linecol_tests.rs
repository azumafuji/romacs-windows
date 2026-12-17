//! Differential and boundary tests for logarithmic `linecol_of_pos`.
use super::{BOB_LINECOL, EMPTY_LINECOL, Linecol, input, linecol_of_pos};
use crate::coordinates::text_count;
use crate::text::{Text, TextBody};

fn oracle_count_lines(text: &TextBody, start: i64, limit: i64, forward: bool) -> (i64, i64) {
    if start <= 0 {
        return (0, limit);
    }
    let (from, to) = input::offsets((start, limit));
    let found = if forward {
        text.newline_after(from, to).map(|n| text_count(n) + 2)
    } else {
        text.newline_before(from, to).map(|n| text_count(n) + 1)
    };
    found.map_or((0, limit), |at| (1, at))
}

fn oracle_linecol_of_pos(text: &TextBody, target: i64, cache: Linecol) -> Linecol {
    if target == cache.bytepos {
        return cache;
    }
    let (mut at, mut previous, mut delta) = (cache.bytepos, 0, 0);
    if cache.bytepos < target {
        while at < target {
            let (counted, stop) = oracle_count_lines(text, at, target, true);
            at = stop;
            if counted > 0 {
                previous = at;
            }
            delta += counted;
        }
        let col = if delta > 0 { target - previous } else { target - cache.bytepos + cache.col };
        return Linecol { line: cache.line + delta, col, bytepos: target };
    }
    while at > target {
        let (counted, stop) = oracle_count_lines(text, at, target, false);
        at = stop;
        delta -= counted;
    }
    let col = if delta == 0 {
        cache.col - (cache.bytepos - target)
    } else {
        let (counted, stop) = oracle_count_lines(text, at, 1, false);
        target - i64::from(stop + counted == 1)
    };
    Linecol { line: cache.line + delta, col, bytepos: target }
}

#[test]
fn matches_scan_oracle_across_small_cases_and_offsets() {
    let samples: &[&[u8]] = &[
        b"",
        b"abc",
        b"\n",
        b"\n\n",
        b"\nabc",
        b"abc\n",
        b"abc\ndef\nghi",
        b"\n\nabc\n\ndef\n",
        "αβ\nγδ\nε".as_bytes(),
    ];
    let offsets = [(0, 0), (1, 0), (100, 50), (-3, -7)];
    for &bytes in samples {
        let text = Text::new(bytes).expect("valid sample text");
        let body = text.body();
        let hi = text_count(body.len_bytes()) + 3;
        for cache_pos in -2..=hi {
            for &(line, col) in &offsets {
                let cache = Linecol { line, col, bytepos: cache_pos };
                for target in -2..=hi {
                    assert_eq!(
                        linecol_of_pos(body, target, cache),
                        oracle_linecol_of_pos(body, target, cache),
                        "bytes={bytes:?} cache={cache:?} target={target}",
                    );
                }
            }
        }
    }
}

#[test]
fn preserves_gnu_backward_precedence_quirk_and_empty_cache() {
    let text = Text::new(b"abc\ndef\nghi").expect("valid utf8");
    let body = text.body();
    let end = linecol_of_pos(body, 12, BOB_LINECOL);
    assert_eq!(end, Linecol { line: 3, col: 3, bytepos: 12 });
    // Backward across lines into line 2+: `stop + counted != 1`, so `col == target`.
    assert_eq!(linecol_of_pos(body, 6, end), Linecol { line: 2, col: 6, bytepos: 6 });
    // Backward across lines into line 1: no preceding newline, so `col == target - 1`.
    assert_eq!(linecol_of_pos(body, 3, end), Linecol { line: 1, col: 2, bytepos: 3 });
    assert_eq!(linecol_of_pos(body, 1, end), Linecol { line: 1, col: 0, bytepos: 1 });
    // Backward on the same line uses relative cache offset.
    assert_eq!(linecol_of_pos(body, 10, end), Linecol { line: 3, col: 1, bytepos: 10 });
    // Empty cache does not scan newlines in either direction.
    assert_eq!(linecol_of_pos(body, 10, EMPTY_LINECOL), Linecol { line: 0, col: 10, bytepos: 10 });
    assert_eq!(linecol_of_pos(body, -2, EMPTY_LINECOL), Linecol { line: 0, col: -2, bytepos: -2 });
}

#[test]
fn handles_multi_chunk_text_both_directions() {
    let lines = 8_000_usize;
    let line = "0123456789\n";
    let content = line.repeat(lines);
    let text = Text::new(content.as_bytes()).expect("valid utf8");
    let body = text.body();
    let len = body.len_bytes();
    assert!(body.store_text().chunks(0..len).expect("chunks").count() >= 2);
    let eof = text_count(len) + 1;
    let at_end = linecol_of_pos(body, eof, BOB_LINECOL);
    assert_eq!(at_end, Linecol { line: text_count(lines) + 1, col: 0, bytepos: eof });
    let mid = text_count(4_000 * line.len() + 5) + 1;
    assert_eq!(linecol_of_pos(body, mid, BOB_LINECOL), Linecol { line: 4_001, col: 5, bytepos: mid });
    assert_eq!(linecol_of_pos(body, mid, at_end), Linecol { line: 4_001, col: mid, bytepos: mid });
    assert_eq!(linecol_of_pos(body, 4, at_end), Linecol { line: 1, col: 3, bytepos: 4 });
}
