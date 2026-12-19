use crate::{
    Vm,
    coordinates::CharOffset,
    data::{Object, LispString},
};

#[test]
fn review_ascii_aset_flags_and_cost() {
    let mut s = LispString::new(&"a".repeat(262_144));
    s.set_code(CharOffset(0), 97).unwrap();
    assert_eq!(s.flag_scanned.get(), 0, "ASCII to ASCII must not scan the string for flags");
    s.set_code(CharOffset(0), 233).unwrap();
    assert!(s.is_utf8() && s.is_multibyte() && !s.is_ascii());
    s.set_code(CharOffset(0), 97).unwrap();
    assert!(s.is_utf8() && s.is_multibyte() && s.is_ascii());
    s.set_code(CharOffset(0), 4_194_303).unwrap();
    assert!(!s.is_utf8() && !s.is_ascii());
    s.set_code(CharOffset(0), 97).unwrap();
    assert!(s.is_utf8() && s.is_ascii() && s.is_multibyte());
    // D001 intentionally permits width changes GNU rejects. The slot must follow
    // the encoded character class without changing multibyteness or identity.
    let mut vm = Vm::new();
    let raw = vm.eval_source_raw("(progn (setq review-aset-string (make-string 2 97 t)) (aset review-aset-string 0 4194303) review-aset-string)").unwrap();
    assert!(matches!(vm.object(raw).unwrap(), Object::RawString(_)));
    let ascii = vm.eval_source_raw("(progn (aset review-aset-string 0 97) review-aset-string)").unwrap();
    assert_eq!(ascii, raw);
    let Object::String(s) = vm.object(ascii).unwrap() else { panic!("restored UTF8 slot"); };
    assert!(s.is_utf8() && s.is_ascii() && s.is_multibyte());
}

#[test]
fn populated_string_cursors_survive_compaction_and_copy() {
    let mut vm = Vm::new();
    vm.allocate_object(Object::Bytes(vec![0]));
    let s = LispString::new(&"aλ🦀".repeat(1000));
    assert_eq!(s.get(CharOffset(1234)), Some('λ'));
    assert_eq!(s.get(CharOffset(2345)), Some('🦀'));
    let mut roots = [vm.allocate_object(Object::String(Box::new(s)))];
    vm.collect(&mut roots);
    let Object::String(s) = vm.object(roots[0]).unwrap() else {
        panic!()
    };
    assert_eq!(s.get(CharOffset(1235)), Some('🦀'));
    assert_eq!(s.get(CharOffset(2344)), Some('λ'));
    let mut copy = s.clone();
    copy.set(CharOffset(0), '🦀').unwrap();
    assert_eq!(copy.get(CharOffset(2344)), Some('λ'));
    assert_eq!(s.get(CharOffset(0)), Some('a'));
}

#[test]
fn string_coordinates_are_cached_and_mutation_invalidates() {
    let mut s = LispString::new(&"aλ🦀".repeat(1000));
    for i in 0..s.len() {
        assert_eq!(s.get(CharOffset(i)), Some(['a', 'λ', '🦀'][i % 3]));
    }
    assert!(
        s.scanned.get() <= 3000,
        "sequential indexing must scan at most once"
    );
    for _ in 0..100 {
        assert_eq!(s.get(CharOffset(0)), Some('a'));
        assert_eq!(s.get(CharOffset(2999)), Some('🦀'));
    }
    s.scanned.set(0);
    for _ in 0..100 {
        for i in [750, 2250] {
            assert_eq!(s.get(CharOffset(i)), Some('a'));
        }
    }
    assert!(
        s.scanned.get() < 5000,
        "two alternating readers must not thrash"
    );
    s.set(CharOffset(0), '🦀').unwrap();
    assert_eq!(s.get(CharOffset(2250)), Some('a'));
    s.set(CharOffset(2250), 'λ').unwrap();
    assert_eq!(s.get(CharOffset(2250)), Some('λ'));
    assert_eq!(s.get(CharOffset(2251)), Some('λ'));
    assert_eq!(s.get(CharOffset(3000)), None);
    let expected: Vec<_> = s.as_str().chars().collect();
    for i in (0..s.len()).rev() {
        assert_eq!(s.get(CharOffset(i)), Some(expected[i]));
    }
    let mut seed = 17usize;
    for _ in 0..1000 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let i = seed % s.len();
        assert_eq!(s.get(CharOffset(i)), Some(expected[i]));
    }
}

#[test]
fn char_of_byte_inverts_byte_offset_and_walks_from_its_cursors() {
    let s = LispString::new(&"aλ🦀".repeat(1000));
    let starts: Vec<usize> = (0..=s.len()).map(|c| s.byte_offset(CharOffset(c)).unwrap()).collect();
    s.scanned.set(0);
    // A walk forward, then back, as a property walk asks: each lookup steps
    // from where the last one left its cursor.
    for (c, &b) in starts.iter().enumerate().chain(starts.iter().enumerate().rev()) {
        assert_eq!(s.char_of_byte(b), Some(c), "byte {b}");
    }
    assert!(s.scanned.get() <= 4 * starts[s.len()], "a walk steps each byte about twice: {}", s.scanned.get());
    // Inside a character, and past the end: none.
    assert_eq!((s.char_of_byte(2), s.char_of_byte(starts[s.len()] + 1)), (None, None));
    // The end is the length, at no cost.
    s.scanned.set(0);
    assert_eq!(s.char_of_byte(starts[s.len()]), Some(3000));
    assert!(s.scanned.get() <= 8);
    // ASCII and unibyte: the byte is the character.
    assert_eq!(LispString::new("abc").char_of_byte(2), Some(2));
    let mut vm = Vm::new();
    let raw = vm.eval_source_raw("(string-to-multibyte (unibyte-string 255 97 255))").unwrap();
    let Object::RawString(r) = vm.object(raw).unwrap() else { panic!("a multibyte string of raw bytes") };
    let raw_starts: Vec<usize> = (0..=3).map(|c| r.byte_offset(CharOffset(c)).unwrap()).collect();
    for (c, &b) in raw_starts.iter().enumerate().rev() {
        assert_eq!(r.char_of_byte(b), Some(c));
    }
    let u = LispString::from_bytes(vec![255, 128, 97], false);
    assert_eq!((u.char_of_byte(1), u.char_of_byte(3), u.char_of_byte(4)), (Some(1), Some(3), None));
}

/// `string-suffix-p` near the end between reads in the middle, on a fresh
/// string, and reads at either end, each keep the middle's cursor: a walk
/// from an end parks the cursor farther from it, not the one the middle
/// uses (#128).
#[test]
fn reads_between_the_middle_and_the_ends_keep_the_middles_cursor() {
    let s = LispString::new(&"aλ🦀".repeat(1000));
    let (middle, near_end) = (1500, s.len() - 4);
    for _ in 0..100 {
        for c in [0, near_end, middle, middle + 10, s.len()] {
            s.byte_offset(CharOffset(c));
        }
    }
    assert!(s.scanned.get() < 3000 + 100 * 40, "characters stepped: {}", s.scanned.get());
    let fresh = LispString::new(&"aλ🦀".repeat(1000));
    let starts = [middle, near_end].map(|c| s.byte_offset(CharOffset(c)).unwrap());
    for _ in 0..100 {
        assert_eq!((fresh.char_of_byte(starts[1]), fresh.char_of_byte(starts[0])), (Some(near_end), Some(middle)));
    }
    assert!(fresh.scanned.get() < 9000 + 100 * 40, "bytes stepped: {}", fresh.scanned.get());
}

#[test]
fn distant_readers_keep_both_interior_offsets() {
    let text = LispString::new(&"aλ🦀".repeat(4000));
    // Both positions are closer to each other than to the far end.
    for _ in 0..200 {
        assert_eq!(text.get(CharOffset(3000)), Some('a'));
        assert_eq!(text.get(CharOffset(6001)), Some('λ'));
    }
    assert!(text.scanned.get() <= text.len());
    text.scanned.set(0);
    for _ in 0..200 {
        assert_eq!(text.char_of_byte(8400), Some(3600));
        assert_eq!(text.char_of_byte(14700), Some(6300));
    }
    assert!(text.scanned.get() <= text.bytes().len());
}

#[test]
fn alternating_slices_keep_the_other_reader() {
    let n = 4096;
    let text = LispString::new(&"λ".repeat(4 * n));
    for _ in 0..100 {
        for start in [n, 3 * n] {
            for c in [start, start + 100] {
                assert_eq!(text.byte_offset(CharOffset(c)), Some(2 * c));
            }
        }
    }
    assert!(text.scanned.get() <= 2 * n + 400 * 100);
}
