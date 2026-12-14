//! Line motion and boundary scans over newlines in flat or chunked text.

/// GNU forward-line's motion of COUNT lines from byte POINT of TEXT
/// within the bytes R: the new point and the lines short.
pub(crate) fn line_motion(text: &(impl crate::text::Newlines + ?Sized), r: std::ops::Range<usize>, point: usize, count: i64) -> (usize, i64) {
    if count > 0 {
        let wanted = crate::text::newline_count(count);
        let found = text.newlines_after(point, r.end, wanted);
        if let Some(last) = found.last.filter(|_| found.count == wanted) { return (last + 1, 0); }
        // Short of lines: a last line without its newline counts as one moved.
        let partial = found.last.map_or(point, |i| i + 1) < r.end;
        return (r.end, count - found.lines() - i64::from(partial));
    }
    // The start of point's line, then -COUNT lines back.
    let wanted = crate::text::newline_count(count).saturating_add(1);
    let found = text.newlines_before(point, r.start, wanted);
    match found.last.filter(|_| found.count == wanted) {
        Some(last) => (last + 1, 0),
        None => (r.start, count + found.lines()),
    }
}

/// The start of the line LINES lines from the one holding byte POINT of
/// TEXT, within LOW..HIGH (`forward-line` from that line's start): at LOW
/// or HIGH when there are fewer lines.
pub(crate) fn line_beginning(text: &(impl crate::text::Newlines + ?Sized), low: usize, high: usize, point: usize, lines: i64) -> usize {
    if lines < 0 {
        // Point's line start is one newline back, then -LINES more.
        let wanted = crate::text::newline_count(lines).saturating_add(1);
        let found = text.newlines_before(point, low, wanted);
        return found.last.filter(|_| found.count == wanted).map_or(low, |i| i + 1);
    }
    let start = text.previous_newline(point, low).map_or(low, |i| i + 1);
    if lines == 0 { return start; }
    let wanted = crate::text::newline_count(lines);
    let found = text.newlines_after(start, high, wanted);
    found.last.filter(|_| found.count == wanted).map_or(high, |i| i + 1)
}

/// GNU `find_before_next_newline` from byte POINT of TEXT within LOW..HIGH:
/// for COUNT > 0 the `COUNT`th newline on, else the `-COUNT`th newline back;
/// with fewer newlines, HIGH or LOW.
pub(crate) fn line_end_after(text: &(impl crate::text::Newlines + ?Sized), low: usize, high: usize, point: usize, count: i64) -> usize {
    if count == 0 { return point; }
    let wanted = crate::text::newline_count(count);
    let (found, short) = if count > 0 { (text.newlines_after(point, high, wanted), high) }
        else { (text.newlines_before(point, low, wanted), low) };
    found.last.filter(|_| found.count == wanted).unwrap_or(short)
}

#[cfg(test)]
mod line_scan_tests {
    use super::{line_beginning, line_end_after};

    /// The character-vector walks the byte scans replaced, in characters.
    fn bol_chars(chars: &[char], low: usize, high: usize, point: usize, lines: i64) -> usize {
        let mut pos = point;
        while pos > low && chars[pos - 1] != '\n' { pos -= 1; }
        if lines >= 0 {
            for _ in 0..lines {
                while pos < high && chars[pos] != '\n' { pos += 1; }
                if pos == high { break; }
                pos += 1;
            }
        } else {
            for _ in lines..0 {
                if pos == low { break; }
                pos -= 1;
                while pos > low && chars[pos - 1] != '\n' { pos -= 1; }
            }
        }
        pos
    }
    fn eol_chars(chars: &[char], low: usize, high: usize, point: usize, count: i64) -> usize {
        let mut pos = point;
        if count > 0 {
            for _ in 0..count {
                match (pos..high).find(|&at| chars[at] == '\n') { Some(at) => pos = at + 1, None => return high }
            }
            return pos - 1;
        }
        for _ in count..0 {
            match (low..pos).rev().find(|&at| chars[at] == '\n') { Some(at) => pos = at, None => return low }
        }
        pos
    }

    #[test]
    fn byte_scans_agree_with_character_walks() {
        let text = "λx\n\nnaïve 日本\nend\n\nlast é";
        let chars: Vec<char> = text.chars().collect();
        let byte = |c: usize| text.char_indices().nth(c).map_or(text.len(), |(b, _)| b);
        let char_of = |b: usize| text[..b].chars().count();
        for (low, high) in [(0, chars.len()), (2, chars.len() - 3), (5, 5)] {
            for point in low..=high {
                for count in -4..=4 {
                    let (bl, bh, bp) = (byte(low), byte(high), byte(point));
                    assert_eq!(char_of(line_beginning(text.as_bytes(), bl, bh, bp, count)), bol_chars(&chars, low, high, point, count), "bol {low}..{high} at {point} by {count}");
                    assert_eq!(char_of(line_end_after(text.as_bytes(), bl, bh, bp, count)), eol_chars(&chars, low, high, point, count), "eol {low}..{high} at {point} by {count}");
                }
            }
        }
        // A store of many chunks scans as its flat text does.
        let long = text.repeat(6000);
        let rope = crate::text::Text::new(long.as_bytes()).unwrap();
        let body: &crate::text::TextBody = &rope;
        assert!(body.store_text().chunks(0..long.len()).unwrap().count() > 4);
        for point in (0..long.len()).step_by(97).filter(|&b| long.is_char_boundary(b)) {
            for count in [-30, -2, -1, 0, 1, 2, 30] {
                for (low, high) in [(0, long.len()), (1200, long.len() - 900)] {
                    let point = point.clamp(low, high);
                    assert_eq!(line_beginning(body, low, high, point, count), line_beginning(long.as_bytes(), low, high, point, count));
                    assert_eq!(line_end_after(body, low, high, point, count), line_end_after(long.as_bytes(), low, high, point, count));
                }
            }
        }
    }
}
