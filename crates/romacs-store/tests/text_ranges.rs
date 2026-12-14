//! GNU offsets, physical backing bytes and character boundaries at chunk seams.
mod support;

use romacs_store::internal::{Unheld, decode, encode};
use romacs_store::{Buffer, CHUNK_BYTES, Op, Piece, Slice, Text};
use support::V;

#[test]
fn internal_sequences_survive_every_input_seam() {
    let codes = [0x61, 0xE9, 0xD800, 0x3F_FF80, 0x3F_FFFF, 0x11_0000, 0x1F600];
    let bytes: Vec<_> = codes
        .iter()
        .flat_map(|&c| encode(c).expect("held"))
        .collect();
    for at in 0..=bytes.len() {
        let input = [bytes[..at].to_vec(), Vec::new(), bytes[at..].to_vec()];
        let piece = Piece::from_internal_chunks(input).expect("held");
        assert_eq!(piece.to_internal().as_ref(), bytes);
        let text = Text::new(&piece, true);
        assert!(text.chars(0..bytes.len()).expect("whole").eq(codes));
        let uni = Text::new(&piece, false);
        assert_eq!(
            uni.bytes(0..uni.len_bytes()).as_ref(),
            codes.map(|c| c.to_le_bytes()[0])
        );
    }

    let mut invalid = bytes;
    invalid.extend(encode(0x20_0000).expect("five bytes"));
    assert_eq!(
        Piece::from_internal_chunks(invalid.chunks(1).map(<[u8]>::to_vec)),
        Err(Unheld::FiveByte {
            code: 0x20_0000,
            chars: codes.len()
        })
    );
    invalid.pop();
    assert_eq!(Piece::from_internal(invalid), Err(Unheld::Malformed));
}

#[test]
fn cached_cursor_stops_where_the_first_raw_expansion_begins() {
    let input = [b"ab".to_vec(), b"cd".to_vec(), vec![0xFF], b"ef".to_vec()];
    let text = Text::new(&Piece::from_raw_chunks(input, true), true);
    let mut cursor = text.cursor();
    assert_eq!(cursor.slice_at(1), Some((Slice::Utf8("ab"), 0)));
    let mut seen = Vec::new();
    let result = cursor.visit_internal_bytes(1..8, |s| {
        seen.extend_from_slice(s);
        true
    });
    assert_eq!((result, seen.as_slice()), (Err(4), &b"bcd"[..]));
    assert_eq!(
        cursor.chunks_in(4..7).next(),
        Some((Slice::Raw(&[0xFF]), 4))
    );
    assert_eq!(cursor.visit_internal_bytes(5..8, |_| true), Err(5));
    assert_eq!(cursor.visit_internal_bytes(1..8, |s| s != b"b"), Ok(false));
    assert_eq!(
        cursor.visit_internal_bytes(8..usize::MAX, |_| false),
        Ok(true)
    );
}

fn check_positions(text: &Text, bytes: &[u8]) {
    assert_eq!(text.internal(0..usize::MAX), bytes);
    let (mut char_index, mut byte) = (0, 0);
    while byte < bytes.len() {
        let (code, width) = decode(&bytes[byte..]).expect("GNU character");
        let (start, work) = text.byte_of_char_with_work(char_index);
        assert_eq!(start, byte);
        assert!(work.scanned_bytes <= 512);
        assert_eq!(text.code_at(byte), Some(code));
        for offset in byte..byte + width {
            let (index, work) = text.char_of_byte_with_work(offset);
            assert_eq!(index, char_index);
            assert!(work.scanned_bytes <= 512);
            assert_eq!(text.is_boundary(offset), offset == byte);
        }
        byte += width;
        char_index += 1;
    }
    assert_eq!(text.len_chars(), char_index);
    assert_eq!(text.byte_of_char(usize::MAX), byte);
    assert_eq!(text.char_of_byte(usize::MAX), char_index);
}

#[test]
fn split_indexes_stay_relative_to_the_edited_view() {
    let raw = [0xFF, b'a', 0x80, b'\n'].repeat(CHUNK_BYTES / 2);
    let mut buffer: Buffer<V> = Buffer::new(&Piece::from_raw(raw, true), true);
    let original = buffer.clone();
    let expected = b"\xc1\xbfa\xc0\x80\n".repeat(CHUNK_BYTES / 2);
    let mut place = buffer.whole();
    let cut = 6 * 137..6 * (CHUNK_BYTES / 4 + 103);
    buffer
        .apply(
            Op::Delete {
                range: cut.clone(),
                keep: false,
            },
            &mut place,
        )
        .expect("cut");
    buffer
        .apply(support::insert(cut.start, "😀é"), &mut place)
        .expect("paste");
    let edited = [
        &expected[..cut.start],
        "😀é".as_bytes(),
        &expected[cut.end..],
    ]
    .concat();
    check_positions(buffer.text(), &edited);
    check_positions(original.text(), &expected);
    let range = cut.start..cut.start + "😀é".len();
    let pasted = buffer.text().piece(range).expect("pasted piece");
    assert_eq!(support::text(&Buffer::new(&pasted, true)), "😀é");
    for i in cut.start - 4..cut.start + 10 {
        for j in i..=i + 5 {
            assert_eq!(buffer.text().bytes(i..j).as_ref(), &edited[i..j]);
        }
    }
}

#[test]
fn raw_cursor_walks_both_directions_through_chunk_seams() {
    let raw = [0x80, b'x', 0xFF].repeat(CHUNK_BYTES);
    let text = Text::new(&Piece::from_raw(raw, true), true);
    let mut cursor = romacs_store::ReadCursor::default();
    let offsets = 0..=text.len_bytes();
    for at in offsets.clone().chain(offsets.rev()) {
        let expected = match at % 5 {
            0 => Some(3 * (at / 5)),
            2 => Some(3 * (at / 5) + 1),
            3 => Some(3 * (at / 5) + 2),
            _ => None,
        };
        assert_eq!(cursor.char_of_byte(&text, at), expected, "{at}");
    }
}

#[test]
fn utf8_index_splits_inside_a_block_containing_continuations() {
    let original = "aé日😀".repeat(CHUNK_BYTES / 5);
    // The UTF-8 run starts one physical byte into the backing allocation.
    let mixed = [b"\xff".as_slice(), original.as_bytes()].concat();
    let text = Text::new(&Piece::from_bytes(mixed, true), true);
    let end = original.len() - 547;
    let piece = text.piece(2 + 473..2 + end).expect("character boundaries");
    check_positions(&Text::new(&piece, true), &original.as_bytes()[473..end]);
}

#[test]
fn raw_newlines_obey_gnu_byte_limits_even_inside_a_pair() {
    let chunks = [
        b"a\xff\n".to_vec(),
        b"\x80\xff".to_vec(),
        b"\n\xff\nz".to_vec(),
    ];
    let text = Text::new(&Piece::from_raw_chunks(chunks, true), true);
    let bytes = b"a\xc1\xbf\n\xc0\x80\xc1\xbf\n\xc1\xbf\nz";
    let mut cursor = text.cursor();
    for lo in 0..=bytes.len() {
        for hi in lo..=bytes.len() {
            let first = bytes[lo..hi]
                .iter()
                .position(|&b| b == b'\n')
                .map(|i| lo + i);
            let last = bytes[lo..hi]
                .iter()
                .rposition(|&b| b == b'\n')
                .map(|i| lo + i);
            assert_eq!(text.newline_after(lo, hi), first);
            assert_eq!(cursor.newline_after(lo, hi), first);
            assert_eq!(text.newline_before(hi, lo), last);
            assert_eq!(cursor.newline_before(hi, lo), last);
            assert_eq!(text.bytes(lo..hi).as_ref(), &bytes[lo..hi]);
        }
    }
}

#[test]
fn insertion_keeps_the_typing_reserve_separate_from_paste_capacity() {
    for (piece, capacity) in [
        (Piece::plain("x"), 256),
        (Piece::from_raw(vec![0x80; 33], true), 33),
    ] {
        let mut b: Buffer<V> = Buffer::new(&Piece::default(), true);
        let mut place = b.whole();
        let op = b.insert_op(piece, None, None, &place);
        b.apply(op, &mut place).expect("inserted");
        assert_eq!(b.text().to_piece().storage_bytes(true), capacity);
    }
}

#[test]
fn cross_mode_property_lengths_follow_characters_across_chunks() {
    let count = CHUNK_BYTES + 1;
    let narrow = [CHUNK_BYTES / 2, 1, CHUNK_BYTES / 2];
    let wide = narrow.map(|n| n * 2);
    let unicode = Piece::from_string("é".repeat(count));
    let octets = Piece::from_raw(vec![0xE9; count], false);
    for (piece, mode, old, new, code) in [
        (unicode, false, wide, narrow, 0xE9),
        (octets, true, narrow, wide, 0x3F_FFE9),
    ] {
        let buffer: Buffer<V> = Buffer::new(&Piece::default(), mode);
        let props = old
            .into_iter()
            .map(|n| (n, romacs_store::PropSet::default()))
            .collect();
        let op = buffer.insert_op(piece, Some(props), None, &buffer.whole());
        let Op::Insert(ins) = op else {
            panic!("expected insert")
        };
        assert!(ins.props.iter().map(|(len, _)| *len).eq(new));
        let text = Text::new(&ins.piece, mode);
        assert_eq!(text.len_chars(), count);
        assert!(
            text.chars(0..text.len_bytes())
                .expect("whole")
                .all(|c| c == code)
        );
    }
}
