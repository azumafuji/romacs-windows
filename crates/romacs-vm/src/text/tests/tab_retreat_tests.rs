use super::{column_scanned_bytes, naive_columns};
use crate::quit::{NativeStop, query_polls};
use crate::text::Text;
use crate::width_rule::WidthRule;

#[test]
fn tab_retreat_crosses_tabs_and_chunk_boundary_with_bounded_scan() {
    let chunk = romacs_store::CHUNK_BYTES;
    let lead = "aλ\t".repeat(chunk / 4 - 13);
    let source = format!("{lead}{}a\tλ\t中\t🙂λ", "λ".repeat(42));
    let text = Text::new(source.as_bytes()).unwrap();
    let body = text.body();
    let rule = WidthRule::plain(8);
    let full = source.len();
    assert_eq!(body.column_range(0..full, &rule, None).unwrap(), Some(naive_columns(&text, 0..full, &rule)));

    let saved = body.column_prefix.get();
    assert!(saved.is_some());
    let stop = NativeStop::never();
    let scanned = column_scanned_bytes();
    let (res, polls) = query_polls::count(Some(1), || body.column_range(0..chunk + 10, &rule, Some(&stop)));
    assert_eq!((res.unwrap(), polls, column_scanned_bytes() - scanned), (None, 1, 0));
    assert_eq!(body.column_prefix.get(), saved);

    for end in [chunk + 10, lead.len() - 1, lead.len() - 8, lead.len() - 19] {
        let before = column_scanned_bytes();
        let got = body.column_range(0..end, &rule, None).unwrap();
        assert_eq!(got, Some(naive_columns(&text, 0..end, &rule)));
        assert!(column_scanned_bytes() - before <= 512);
    }
}

#[test]
fn tab_retreat_handles_narrowed_nonzero_start() {
    let source = "aλ\t".repeat(400) + "a\tλ\t中\ta";
    let text = Text::new(source.as_bytes()).unwrap();
    let body = text.body();
    let rule = WidthRule::plain(6);
    let start = 13;
    let full = source.len();
    assert_eq!(body.column_range(start..full, &rule, None).unwrap(), Some(naive_columns(&text, start..full, &rule)));

    for end in [full - 5, full - 10, full - 21] {
        let before = column_scanned_bytes();
        let got = body.column_range(start..end, &rule, None).unwrap();
        assert_eq!(got, Some(naive_columns(&text, start..end, &rule)));
        assert!(column_scanned_bytes() - before <= 512);
    }
}

#[test]
fn tab_retreat_falls_back_when_previous_tab_is_over_256_bytes_away() {
    let rule = WidthRule::plain(8);
    let gap = "λ".repeat(150);
    for source in [format!("a\t{gap}a\tλ\t中"), format!("{gap}a\tλ\t中")] {
        let text = Text::new(source.as_bytes()).unwrap();
        let body = text.body();
        let full = source.len();
        for end in [full - 7, full - 8] {
            assert_eq!(body.column_range(0..full, &rule, None).unwrap(), Some(naive_columns(&text, 0..full, &rule)));
            assert_eq!(body.column_range(0..end, &rule, None).unwrap(), Some(naive_columns(&text, 0..end, &rule)));
        }
    }
}

#[test]
fn tab_retreat_uses_display_width_since_previous_stop() {
    use crate::Value;

    let source = "a\t".repeat(200) + "界界\u{301}\t";
    let text = Text::new(source.as_bytes()).unwrap();
    let mut table = crate::char_table::CharTable::new(Value::NIL);
    table.set('界' as usize, Value::expect_fixnum(2)).unwrap();
    table.set('\u{301}' as usize, Value::expect_fixnum(0)).unwrap();
    let rule = WidthRule::from_tables(Value::NIL, Value::TRUE, [&table].into_iter());
    let body = text.body();
    let end = source.len();
    assert_eq!(body.column_range(0..end, &rule, None).unwrap(), Some(1608));
    let before = column_scanned_bytes();
    assert_eq!(body.column_range(0..end - 1, &rule, None).unwrap(), Some(1604));
    assert!(column_scanned_bytes() - before <= 512);
}
