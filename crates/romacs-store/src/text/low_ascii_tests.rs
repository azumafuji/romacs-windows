use super::{Piece, Text, Tree};
use crate::CHUNK_BYTES;
use crate::chunk::TextSummary;
use crate::tree::{CumulativeSummary, Item};
use std::fmt::Write;

fn check_bound(text: &Text) {
    let mut run = 0;
    let mut longest = 0;
    for code in text.chars(0..text.len_bytes()).expect("whole text") {
        run = if code > 0x20 { 0 } else { run + 1 };
        longest = longest.max(run);
    }
    let bound = text.low_ascii_run_bound().expect("short text");
    assert!((longest..=text.len_chars()).contains(&bound));
    let folded = text.tree.items().fold(TextSummary::default(), |s, c| s.add(&c.summary()));
    assert_eq!(text.tree.summary(), folded);
}

#[test]
fn growth_and_removal_join_the_right_runs_under_snapshots() {
    let piece = Piece::from_raw_chunks([vec![b' '; 150], vec![b'!'], vec![b' '; 20]], true);
    let mut text = Text::new(&piece, true);
    let before = text.clone();
    text.insert(150, &Piece::plain(&" ".repeat(101)));
    check_bound(&text);
    let removed = text.remove(251..252, true).expect("kept");
    assert_eq!(text.low_ascii_run_bound(), Some(271));
    text.insert(251, &removed);
    check_bound(&text);
    check_bound(&before);
    assert_eq!(before.low_ascii_run_bound(), Some(171));
}

#[test]
fn slices_and_edits_recheck_their_own_nonblank_bytes() {
    check_bound(&Text::default());
    for multibyte in [false, true] {
        let mut bytes = vec![0xff; 1024];
        bytes[256] = b'!';
        bytes[767] = b'~';
        let mut text = Text::new(&Piece::from_raw(bytes, multibyte), multibyte);
        assert_eq!(text.low_ascii_run_bound(), Some(1024));
        check_bound(&text);
        let inside = text.piece(text.byte_of_char(257)..text.byte_of_char(767)).expect("slice");
        assert_eq!(Text::new(&inside, multibyte).low_ascii_run_bound(), Some(510));
        let cuts = [256, 767].map(|i| text.byte_of_char(i)..text.byte_of_char(i + 1));
        text.remove_spans(&cuts);
        assert_eq!(text.low_ascii_run_bound(), Some(1022));
    }
    let mut text = Text::new(&Piece::plain("! \tα\u{7f}~🦀"), true);
    for i in 0..=text.len_chars() {
        text.insert(text.byte_of_char(i), &Piece::plain("\nβ"));
        check_bound(&text);
    }
}

#[test]
fn raw_bytes_interrupt_low_ascii_runs_in_multibyte_text() {
    let length = 4 * CHUNK_BYTES;
    let mut text = Text::new(&Piece::from_raw(vec![0xff; length], true), true);
    assert_eq!(text.low_ascii_run_bound(), Some(2 * CHUNK_BYTES));
    text.insert(2, &Piece::raw_multibyte(&[0x80]));
    text.insert(0, &Piece::plain("  "));
    check_bound(&text);
    let _ = text.remove(0..4, false);
    check_bound(&text);
    assert_eq!(text.low_ascii_run_bound(), Some(2 * CHUNK_BYTES));
}

#[test]
fn empty_lines_and_tabs_past_64_kib_are_charged() {
    let code = "\t\n \0".repeat(3 * CHUNK_BYTES / 4);
    let mut text = Text::new(&Piece::plain(&code), true);
    assert_eq!(text.low_ascii_run_bound(), Some(code.len()));
    let before = text.clone();
    text.insert(2, &Piece::plain("!"));
    let _ = text.remove(2..3, false);
    assert_eq!(text.low_ascii_run_bound(), Some(code.len()));
    check_bound(&before);
    check_bound(&text);
}

#[test]
fn bounds_compose_associatively_even_when_saturated() {
    assert_eq!(size_of::<TextSummary>(), 4 * size_of::<usize>());
    let mut full = Piece::plain(&" ".repeat(CHUNK_BYTES)).summary;
    for _ in 0..17 { full = full.add(&full); }
    assert!(full.low_ascii_run_bound().is_none());
    let samples = [
        Piece::default(),
        Piece::plain("!"),
        Piece::plain(" a\n"),
        Piece::from_raw(vec![0x7f; CHUNK_BYTES], true),
        Piece::plain(&" ".repeat(CHUNK_BYTES - 2)),
    ].map(|p| p.summary);
    for a in samples.into_iter().chain([full]) {
        for b in samples {
            for c in samples {
                assert_eq!(a.add(&b).add(&c), a.add(&b.add(&c)));
            }
        }
    }
}

#[test]
fn numbered_text_keeps_a_small_bound_at_two_and_128_mib() {
    // Five chunks cover every alignment of the 80-byte records. Reuse
    // their backings across the large tree, just as a repeated paste does.
    let mut lines = String::new();
    let tail = "a".repeat(72);
    for i in 0..5 * CHUNK_BYTES / 80 {
        writeln!(lines, "{i:06} {tail}").expect("write string");
    }
    let sample = Text::new(&Piece::from_string(lines), true);
    let chunks: Vec<_> = sample.tree.items().collect();
    for mib in [2, 128] {
        let count = mib * 1024 * 1024 / CHUNK_BYTES;
        let items = chunks.iter().copied().cycle().take(count).cloned();
        let mut text = Text::from_tree(Tree::from_items(items), true);
        assert_eq!(text.len_chars(), count * CHUNK_BYTES);
        for slot in [2, 55, 37, 14, 109, 77] {
            text.insert(text.len_chars() * slot / 127, &Piece::plain("   "));
            assert!(text.low_ascii_run_bound().is_some_and(|n| n <= 2 * CHUNK_BYTES + 18));
        }
    }
}

#[test]
fn typing_graphic_keys_does_not_accumulate_uncertainty() {
    let mut text = Text::new(&Piece::plain(&"x".repeat(2 * CHUNK_BYTES)), true);
    let key = Piece::plain("!");
    for at in 1..=70_000 {
        text.insert(at, &key);
        assert!(text.low_ascii_run_bound().is_some_and(|n| n <= 2 * CHUNK_BYTES));
    }
}

#[test]
fn the_two_boundary_chunks_need_not_contribute_any_charge() {
    // All complete interior chunks lack a witness. The two boundary
    // chunks have one outside the whitespace, near opposite ends.
    let mut left = vec![b' '; CHUNK_BYTES];
    let mut right = left.clone();
    left[CHUNK_BYTES / 4] = b'!';
    right[CHUNK_BYTES - 1 - CHUNK_BYTES / 4] = b'?';
    let piece = Piece::from_raw_chunks([left, vec![b' '; CHUNK_BYTES], right], true);
    let mut text = Text::new(&piece, true);
    assert_eq!(text.low_ascii_run_bound(), Some(3 * CHUNK_BYTES));
    check_bound(&text);
    let _ = text.remove(CHUNK_BYTES / 4..CHUNK_BYTES / 4 + 1, false);
    assert_eq!(text.low_ascii_run_bound(), Some(3 * CHUNK_BYTES - 1));
    check_bound(&text);
}

#[test]
fn code_and_indentation_between_witnesses_keep_the_same_bound() {
    // All candidate sample positions are whitespace.
    let mut block = vec![b' '; CHUNK_BYTES];
    block[0] = b';';
    let mut text = Text::new(&Piece::from_raw_chunks(vec![block; 12], true), true);
    assert_eq!(text.low_ascii_run_bound(), Some(2 * CHUNK_BYTES));
    for _ in 0..10 {
        let line = Piece::plain("!");
        text.insert(text.len_bytes(), &line);
        for _ in 0..1024 {
            text.insert(text.len_bytes(), &Piece::plain("        "));
        }
        let at = text.len_bytes();
        text.insert(at, &Piece::plain(&"!".repeat(CHUNK_BYTES - at % CHUNK_BYTES)));
        assert_eq!(text.low_ascii_run_bound(), Some(2 * CHUNK_BYTES));
    }
    check_bound(&text);
}

fn edit_blank_chunks(width: usize, n: usize) -> (Text, Text) {
    let chunks = vec![vec![b' '; width]; n];
    let mut text = Text::new(&Piece::from_raw_chunks(chunks, true), true);
    let unchanged = text.clone();
    for i in (0..n).rev() {
        text.insert(i * width + 1, &Piece::plain("!"));
    }
    check_bound(&text);
    check_bound(&unchanged);
    (text, unchanged)
}

#[test]
fn inserting_between_two_shared_views_charges_both_blank_parts() {
    // Above the copy limit a shared chunk splits. The one-character
    // insertion does not retire the charge of either adjacent part.
    let (split, unchanged) = edit_blank_chunks(CHUNK_BYTES - 2, 12);
    assert!(split.tree.items().count() > 12);
    assert_eq!(split.low_ascii_run_bound(), Some(split.len_chars()));
    assert_eq!(unchanged.low_ascii_run_bound(), Some(unchanged.len_chars()));
}

#[test]
fn a_new_witness_retires_the_charge_of_the_chunk_it_joins() {
    let (grown, unchanged) = edit_blank_chunks(4096, 24);
    assert_eq!(grown.tree.items().count(), 24);
    assert_eq!(grown.low_ascii_run_bound(), Some(2 * CHUNK_BYTES));
    assert_eq!(unchanged.low_ascii_run_bound(), Some(24 * 4096));
}

#[test]
fn the_only_high_byte_can_be_in_any_lane_or_the_tail() {
    use crate::chunk::unproved;
    for len in [1, 63, 64, 65, 255, 256, 257, 513] {
        let mut bytes = vec![b' '; len];
        for at in 0..len {
            for b in [0, b' ', b'!', b'~', 127, 128, 255] {
                bytes[at] = b;
                let wanted = if b > b' ' { 0 } else { u32::try_from(len).unwrap() };
                assert_eq!(unproved(&bytes), wanted, "len={len} at={at} byte={b}");
            }
            bytes[at] = b' ';
        }
    }
}
