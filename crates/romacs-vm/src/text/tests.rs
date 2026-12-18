use super::contract::{self, *};
use super::*;
use crate::{coordinates::CharOffset, properties::Key, store_val::store_key};
use romacs_store::Typed;

fn sample(seed: u64, len: usize) -> usize {
    usize::try_from(seed % u64::try_from(len).unwrap()).unwrap()
}

fn bytes_of(t: &crate::text::Text) -> Vec<u8> {
    t.internal(ByteOffset(0)..ByteOffset(t.len_bytes()))
        .unwrap()
        .into_owned()
}
fn str_of(t: &crate::text::Text) -> String {
    t.slice(ByteOffset(0)..ByteOffset(t.len_bytes()))
        .unwrap()
        .into_owned()
}

#[test]
fn modification_tracks_edits_noops_failures_and_representation_changes() {
    let mut text = crate::text::Text::new(b"").unwrap();
    let initial = *text.state.modification;
    assert!(text.append_utf8(""));
    text.replace(ByteOffset(0)..ByteOffset(0), b"").unwrap();
    assert_eq!(*text.state.modification, initial);
    assert!(text.replace(ByteOffset(0)..ByteOffset(0), &[0xff]).is_err());
    assert_eq!(*text.state.modification, initial);
    assert!(text.append_utf8("λ"));
    assert_eq!(text.state.modification.modiff, 2);
    assert_eq!(text.state.modification.chars_modiff, 2);
    text.replace(ByteOffset(0)..ByteOffset(2), "λ".as_bytes()).unwrap();
    assert_eq!(text.state.modification.modiff, 4);
    let before = *text.state.modification;
    assert!(text.replace(ByteOffset(1)..ByteOffset(2), b"").is_err());
    assert_eq!(*text.state.modification, before);
    let (mut binary, _) = text.binary();
    assert_eq!(*binary.state.modification, before);
    binary.replace(ByteOffset(0)..ByteOffset(0), b"").unwrap();
    assert_eq!(*binary.state.modification, before);
    binary.replace(ByteOffset(0)..ByteOffset(2), b"abcd").unwrap();
    assert_eq!(binary.state.modification.modiff, 7);
    assert_eq!(binary.state.modification.chars_modiff, 7);
    binary.state.modification.set_modified(false);
    binary.state.modification.autosave_modiff = 8;
    let (decoded, _) = crate::text::Text::decode_binary(&binary).unwrap();
    assert_eq!(*decoded.state.modification, *binary.state.modification);
    let wrapped: crate::annotations::AnnotatedBuffer = decoded.into();
    assert_eq!(*wrapped.state.modification, *binary.state.modification);
    assert_eq!(*wrapped.clone().state.modification, *binary.state.modification);
}

struct Text(crate::text::Text);
impl std::ops::Deref for Text {
    type Target = crate::text::Text;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for Text {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Text {
    fn new(bytes: &[u8]) -> Result<Self> {
        crate::text::Text::new(bytes).map(Self)
    }
    fn len_bytes(&self) -> usize {
        self.0.len_bytes()
    }
    fn len_chars(&self) -> usize {
        self.0.len_chars()
    }
    fn widen(&mut self) {
        self.0.widen();
    }
    fn byte_of_char(&self, c: usize) -> Result<usize> {
        self.0.byte_of_char(CharOffset(c)).map(|b| b.0)
    }
    fn char_of_byte(&self, b: usize) -> Result<usize> {
        self.0.char_of_byte(ByteOffset(b)).map(|c| c.0)
    }
    fn character_at(&self, c: usize) -> Result<Option<i64>> {
        self.0.character_at(self.0.byte_of_char(CharOffset(c))?)
    }
    fn slice(&self, r: Range<usize>) -> Result<Vec<u8>> {
        self.0
            .slice(
                self.0.byte_of_char(CharOffset(r.start))?
                    ..self.0.byte_of_char(CharOffset(r.end))?,
            )
            .map(|s| s.as_bytes().to_vec())
    }
    fn replace(&mut self, r: Range<usize>, b: &[u8]) -> Result<()> {
        self.0.replace(ByteOffset(r.start)..ByteOffset(r.end), b)
    }
    fn narrow(&mut self, r: Range<usize>) -> Result<()> {
        let a = self.0.byte_of_char(CharOffset(r.start))?;
        let b = self.0.byte_of_char(CharOffset(r.end))?;
        self.0.narrow(a..b)
    }
    fn accessible(&self) -> Range<usize> {
        let r = self.0.accessible();
        self.char_of_byte(r.start.0).unwrap()..self.char_of_byte(r.end.0).unwrap()
    }
    fn append_chars(&mut self, chars: &[char]) -> bool {
        self.0.append_utf8(&chars.iter().collect::<String>())
    }
}

fn bad<T>(r: Result<T>) -> std::result::Result<T, InvalidPosition> {
    r.map_err(|_| InvalidPosition)
}
impl Coordinates for Text {
    fn len_bytes(&self) -> usize {
        Text::len_bytes(self)
    }
    fn len_chars(&self) -> usize {
        Text::len_chars(self)
    }
    fn byte_of_char(&self, c: usize) -> std::result::Result<usize, InvalidPosition> {
        bad(Text::byte_of_char(self, c))
    }
    fn char_of_byte(&self, b: usize) -> std::result::Result<usize, InvalidPosition> {
        bad(Text::char_of_byte(self, b))
    }
    fn replace(&mut self, r: Range<usize>, b: &[u8]) -> std::result::Result<(), InvalidPosition> {
        bad(Text::replace(self, r, b))
    }
}
impl RestrictedCoordinates for Text {
    fn narrow(&mut self, r: Range<usize>) -> std::result::Result<(), InvalidPosition> {
        bad(Text::narrow(self, r))
    }
    fn widen(&mut self) {
        Text::widen(self);
    }
    fn accessible_chars(&self) -> Range<usize> {
        self.accessible()
    }
}
impl EditorCoordinates for Text {
    fn mode(&self) -> Mode {
        Mode::Multibyte
    }
    fn character_at(&self, c: usize) -> std::result::Result<Option<i64>, InvalidPosition> {
        bad(Text::character_at(self, c))
    }
    fn slice_chars(&self, r: Range<usize>) -> std::result::Result<Vec<u8>, InvalidPosition> {
        bad(self.slice(r))
    }
    fn put_property(&mut self, r: Range<usize>, k: &str, v: i64) -> std::result::Result<(), InvalidPosition> {
        bad(self.slice(r.clone()))?;
        for p in r {
            let b = ByteOffset(self.byte_of_char(p).unwrap());
            let end = ByteOffset(self.byte_of_char(p + 1).unwrap());
            self.prop_put(b.0..end.0, &[(store_key(Key::test(k)), StoreVal::Int(v), Typed::None)], false);
        }
        Ok(())
    }
    fn property_at(&self, p: usize, k: &str) -> std::result::Result<Option<i64>, InvalidPosition> {
        bad(Text::character_at(self, p))?;
        let byte = self.byte_of_char(p).unwrap();
        let sk = store_key(Key::test(k));
        Ok(self.store().props_ref_at(byte).and_then(|(s, _)| s.get(sk)).map(|prop| match &prop.value {
            StoreVal::Int(n) => *n,
            _ => panic!("expected int"),
        }))
    }
}
impl MeasuredCoordinates for Text {
    fn coordinate_work(&self) -> CoordinateWork {
        let w = self.body.cursor.borrow().work();
        CoordinateWork {
            scanned_bytes: w.scanned_bytes,
            tree_steps: w.tree_steps,
        }
    }
}
fn make(b: &[u8], _m: Mode) -> Text {
    Text::new(b).unwrap()
}

#[test]
fn bounded_chunk_cursor_is_invalidated_by_mutation_and_copy_is_independent() {
    let source = "aλЖ🙂z\n".repeat(4096);
    let mut text = crate::text::Text::new(source.as_bytes()).unwrap();
    for (c, (b, ch)) in source.char_indices().enumerate() {
        assert_eq!(text.byte_of_char(CharOffset(c)), Ok(ByteOffset(b)));
        assert_eq!(text.character_at(ByteOffset(b)), Ok(Some(ch as i64)));
    }
    assert!(
        text.body.cursor.borrow().chunk_len() <= romacs_store::CHUNK_BYTES,
        "read cursor grew beyond one store chunk"
    );
    let copy = text.clone();
    text.replace(ByteOffset(0)..ByteOffset(1), "🙂".as_bytes()).unwrap();
    assert!(text.body.cursor.borrow().is_empty());
    assert_eq!(str_of(&copy), source);
    assert_eq!(text.character_at(ByteOffset(0)), Ok(Some('🙂' as i64)));
    assert_eq!(text.byte_of_char(CharOffset(1)), Ok(ByteOffset(4)));
    assert_eq!(copy.byte_of_char(CharOffset(1)), Ok(ByteOffset(1)));
}

#[test]
fn bounded_raw_conversion_and_motion_work() {
    let mut raw = Vec::with_capacity(romacs_store::CHUNK_BYTES * 4);
    let mut s = 0x5eed_1234u32;
    for _ in 0..romacs_store::CHUNK_BYTES * 4 {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let b = (s >> 24) as u8;
        raw.push(if b == b'\n' { 0x0b } else { b });
    }
    let mut text = crate::text::Text::new(&[]).unwrap();
    text.replace_piece(ByteOffset(0)..ByteOffset(0), Piece::from_raw(raw.clone(), true))
        .unwrap();
    let before = text.body.cursor.borrow().work();
    for (i, &b) in raw.iter().enumerate() {
        let want = if b < 0x80 { u32::from(b) } else { 0x3F_FF_00 + u32::from(b) };
        assert_eq!(text.character_of_char(CharOffset(i)), Ok(Some(want)));
    }
    let after_scan = text.body.cursor.borrow().work();
    assert_eq!(after_scan.scanned_bytes - before.scanned_bytes, 0);
    assert!(after_scan.tree_steps - before.tree_steps <= 64);

    let before = text.body.cursor.borrow().work();
    let mut at = ByteOffset(0);
    for _ in 0..32_768 {
        at = text.step_chars(at, 1).expect("step forward");
    }
    assert_eq!(text.char_of_byte(at), Ok(CharOffset(32_768)));
    let after_step = text.body.cursor.borrow().work();
    assert_eq!(after_step.scanned_bytes - before.scanned_bytes, 0);

    for k in 1..65 {
        let c = (k * 1_997) % raw.len();
        let before = text.body.cursor.borrow().work();
        let byte = text.byte_of_char(CharOffset(c)).unwrap();
        assert!(
            text.body.cursor.borrow().work().scanned_bytes - before.scanned_bytes <= 512,
            "random raw byte_of_char exceeded 512 B"
        );
        assert_eq!(text.char_of_byte(byte), Ok(CharOffset(c)));
    }
}

#[test]
fn near_and_far_conversions_agree_with_a_scan() {
    let source = "mostly ascii é text Ж with 🙂 and \u{f0080}, ".repeat(600);
    let text = crate::text::Text::new(source.as_bytes()).unwrap();
    let bytes: Vec<usize> = source.char_indices().map(|(b, _)| b).chain([source.len()]).collect();
    let mut seed = 0x853c_49e6_748f_ea9bu64;
    let mut c = 1000usize;
    for _ in 0..20_000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        c = if seed.is_multiple_of(4) {
            sample(seed >> 8, bytes.len())
        } else {
            let step = isize::try_from((seed >> 8) % 41).unwrap() - 20;
            c.saturating_add_signed(step).min(bytes.len() - 1)
        };
        assert_eq!(text.byte_of_char(CharOffset(c)), Ok(ByteOffset(bytes[c])), "char {c}");
        let b = bytes[(c + sample(seed >> 20, 9)).min(bytes.len() - 1)];
        assert_eq!(text.char_of_byte(ByteOffset(b)).unwrap().0, bytes.binary_search(&b).unwrap(), "byte {b}");
        let n = (seed >> 32).cast_signed() % 33 - 16;
        if let Some(at) = text.step_chars(ByteOffset(bytes[c]), n) {
            assert_eq!(at.0, bytes[c.checked_add_signed(isize::try_from(n).unwrap()).unwrap()], "step {n} from char {c}");
        }
    }
}

#[test]
fn sparse_property_insertion_does_not_rewrite_the_suffix() {
    let mut text = crate::text::Text::new(&vec![b'a'; 8192]).unwrap();
    let mut pool = crate::store_val::StorePool::default();
    let val = pool.intern(Value::TRUE);
    for at in (0..8192).step_by(8) {
        text.prop_put(at..at + 1, &[(store_key(Key::test("x")), val.clone(), Typed::None)], false);
    }
    text.replace(ByteOffset(0)..ByteOffset(0), b"prefix").unwrap();
    let sk = store_key(Key::test("x"));
    for at in (0..8192).step_by(8) {
        let got = text.store().props_ref_at(at + 6).and_then(|(s, _)| s.get(sk)).map(|p| pool.resolve(&p.value));
        assert_eq!(got, Some(Value::TRUE));
    }
}

#[test]
fn line_summaries_use_lf_and_survive_width_changing_edits() {
    let mut text = crate::text::Text::new("a\rλ\nЖ🙂\r\nlast\n".as_bytes()).unwrap();
    for inserted in ["", "🙂\nλ", "x\r\ny"] {
        text.replace(ByteOffset(0)..ByteOffset(0), inserted.as_bytes()).unwrap();
        let expected = str_of(&text);
        for (b, _) in expected.char_indices().chain(std::iter::once((expected.len(), '\0'))) {
            let prefix = &expected[..b];
            let line = prefix.bytes().filter(|&x| x == b'\n').count();
            assert_eq!(text.line_of_byte(ByteOffset(b)), Ok(line));
            let start = prefix.rfind('\n').map_or(0, |i| i + 1);
            assert_eq!(text.byte_of_line(line), Ok(ByteOffset(start)));
        }
        assert!(text.line_of_byte(ByteOffset(text.len_bytes() + 1)).is_err());
    }
}

#[test]
fn text_storage_does_not_duplicate_a_dense_scalar_directory() {
    let input = "aλЖ🙂z\n".repeat(100_000);
    let text = crate::text::Text::new(input.as_bytes()).unwrap();
    assert!(
        text.storage_bytes(true) < input.len() * 5,
        "text storage capacity exceeds five times UTF-8 input"
    );
}

#[test]
fn large_index_edits_preserve_summaries_and_relative_offsets() {
    let mut t = Text::new("aλЖ🙂z".repeat(4096).as_bytes()).unwrap();
    let mut chars: Vec<char> = "aλЖ🙂z".repeat(4096).chars().collect();
    let mut seed = 1u64;
    let long = "λЖ".repeat(100);
    for i in 0..1000 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let at = sample(seed, chars.len() + 1);
        let end = (at + (sample(seed >> 16, 200))).min(chars.len());
        let added = ["", "a", "ΩΩ🙂", "ascii", long.as_str()][sample(seed >> 32, 5)];
        let a = t.byte_of_char(at).unwrap();
        let b = t.byte_of_char(end).unwrap();
        t.replace(a..b, added.as_bytes()).unwrap();
        chars.splice(at..end, added.chars());
        assert_eq!(t.len_chars(), chars.len());
        if i % 25 == 0 {
            let text: String = chars.iter().collect();
            assert_eq!(bytes_of(&t.0), text.as_bytes());
            for (c, (b, _)) in text.char_indices().enumerate() {
                assert_eq!(t.byte_of_char(c), Ok(b));
                assert_eq!(t.char_of_byte(b), Ok(c));
            }
        }
    }
}

#[test]
fn random_edits_match_character_oracle_and_invalid_bytes_are_atomic() {
    let mut t = Text::new(b"").unwrap();
    let mut expected = String::new();
    let mut state = 1u64;
    for _ in 0..1000 {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let len = expected.chars().count();
        let at = sample(state, len + 1);
        let end = (at + (sample(state >> 16, 4))).min(len);
        let s = ["", "a", "λЖ", "🙂", "abcdef"][sample(state >> 32, 5)];
        let mut offsets: Vec<_> = expected.char_indices().map(|(b, _)| b).collect();
        offsets.push(expected.len());
        let range = offsets[at]..offsets[end];
        t.replace(range.clone(), s.as_bytes()).unwrap();
        expected.replace_range(range, s);
        assert_eq!(bytes_of(&t.0), expected.as_bytes());
        contract::assert_coordinates(&t, expected.as_bytes(), Mode::Multibyte);
    }
    let before = bytes_of(&t.0);
    for bad in [
        &[0x80][..],
        &[0xc2],
        &[0xe0, 0x80, 0x80],
        &[0xff],
        &[0xf8, 0xbf, 0xbf, 0xbf, 0xbf],
    ] {
        assert!(t.replace(0..0, bad).is_err());
        assert_eq!(bytes_of(&t.0), before);
        assert!(Text::new(bad).is_err());
    }
    assert!(Text::new(&[0xff]).is_err());
    let raw = crate::text::Text::new(&[0xc0, 0x80, 0xc1, 0xbf]).unwrap();
    assert_eq!(raw.len_chars(), 2);
    assert_eq!(bytes_of(&raw), &[0xc0, 0x80, 0xc1, 0xbf]);
}

#[test]
fn raw_bytes_keep_gnu_positions_and_round_trip() {
    let internal: &[u8] = &[b'a', 0xc1, 0xa9, 0xc3, 0xa9, b'b'];
    let mut t = crate::text::Text::new(internal).unwrap();
    assert_eq!(str_of(&t), "aééb");
    assert_eq!(bytes_of(&t), internal);
    assert_eq!(t.len_chars(), 4);
    assert!(t.has_raw() && t.is_raw_at(1) && !t.is_raw_at(3));
    assert_eq!(t.character_at(ByteOffset(1)), Ok(Some(0x3f_ff_e9)));
    assert_eq!(t.character_at(ByteOffset(3)), Ok(Some(0xe9)));
    assert_eq!(t.character_of_char(CharOffset(1)), Ok(Some(0x3f_ff_e9)));
    assert_eq!(t.character_of_char(CharOffset(2)), Ok(Some(0xe9)));
    assert_eq!(t.byte_of_char(CharOffset(3)), Ok(ByteOffset(5)));
    assert_eq!(&*t.internal(ByteOffset(1)..ByteOffset(3)).unwrap(), &[0xc1, 0xa9]);
    assert_eq!(&*t.internal(ByteOffset(3)..ByteOffset(5)).unwrap(), &[0xc3, 0xa9]);
    assert_eq!(t.find_character(0x3f_ff_e9, ByteOffset(0), ByteOffset(6)), Some(ByteOffset(1)));
    assert_eq!(t.find_character(0xe9, ByteOffset(0), ByteOffset(6)), Some(ByteOffset(3)));
    assert_eq!(t.find_character(0xe9, ByteOffset(0), ByteOffset(3)), None);
    t.replace(ByteOffset(0)..ByteOffset(0), "xyz".as_bytes()).unwrap();
    assert!(t.is_raw_at(4) && !t.is_raw_at(1));
    assert_eq!(bytes_of(&t), &[b'x', b'y', b'z', b'a', 0xc1, 0xa9, 0xc3, 0xa9, b'b']);
    t.replace(ByteOffset(4)..ByteOffset(6), &[0xc0, 0x80]).unwrap();
    assert_eq!(t.character_at(ByteOffset(4)), Ok(Some(0x3f_ff_80)));
    t.replace(ByteOffset(3)..ByteOffset(6), b"").unwrap();
    assert!(!t.has_raw());
    assert_eq!(str_of(&t), "xyzéb");
    t.overwrite(ByteOffset(3)..ByteOffset(5), &[0xc1, 0xa9]).unwrap();
    assert_eq!(t.character_at(ByteOffset(3)), Ok(Some(0x3f_ff_e9)));
    t.overwrite(ByteOffset(3)..ByteOffset(5), "é".as_bytes()).unwrap();
    assert!(!t.has_raw());
    let mut big = crate::text::Text::new("a".repeat(5000).as_bytes()).unwrap();
    big.replace(ByteOffset(2500)..ByteOffset(2500), &[0xc1, 0xbf]).unwrap();
    big.point = ByteOffset(big.len_bytes());
    assert!(big.append_utf8("tail"));
    assert_eq!(big.character_at(ByteOffset(2500)), Ok(Some(0x3f_ff_ff)));
    assert_eq!(&bytes_of(&big)[2500..2502], &[0xc1, 0xbf]);
    assert_eq!(big.len_chars(), 5005);
}

#[test]
fn raw_bytes_convert_with_unibyte_storage() {
    let mut t = crate::text::Text::new(&[b'A', 0xc1, 0xa9, b'B']).unwrap();
    t.point = ByteOffset(3);
    t.narrow(ByteOffset(1)..ByteOffset(4)).unwrap();
    t.put_property(ByteOffset(3)..ByteOffset(4), "p", Value::integer(1).unwrap()).unwrap();
    let (binary, raw) = t.binary();
    assert_eq!(raw, [1]);
    assert_eq!(binary.all_bytes().as_ref(), [b'A', 0xe9, b'B']);
    assert_eq!(binary.point, ByteOffset(2));
    assert_eq!(binary.restriction, ByteOffset(1)..ByteOffset(3));
    let non_empty: Vec<_> = binary.store().prop_runs(0..binary.len_bytes()).filter(|(_, s)| !s.is_empty()).map(|(r, _)| r).collect();
    assert_eq!(non_empty, std::slice::from_ref(&(2..3)));
    let (back, grown) = crate::text::Text::decode_binary(&binary).unwrap();
    assert_eq!(grown, [1]);
    assert_eq!(bytes_of(&back), &[b'A', 0xc1, 0xa9, b'B']);
    assert_eq!(back.point, ByteOffset(3));
    assert_eq!(back.accessible(), ByteOffset(1)..ByteOffset(4));
    assert_eq!(back.property(ByteOffset(3), "p"), Ok(Some(Value::integer(1).unwrap())));
    let (out, grown) = octets_as_multibyte(&[0xe9, b'x', 0xc3, 0xa9, 0xff]);
    assert_eq!(out, [0xc1, 0xa9, b'x', 0xc3, 0xa9, 0xc1, 0xbf]);
    assert_eq!(grown, [0, 4]);
}

#[test]
fn placeholders_read_as_what_they_stand_for() {
    let internal = [b"a\xc1\xa9\xed\xa0\x80\xf4\x9f\x98\x80".as_slice(), "é\u{e800}\u{1f600}".as_bytes()].concat();
    let t = Text::new(&internal).unwrap();
    let (_, raw) = t.shown_slice(ByteOffset(0)..ByteOffset(t.len_bytes())).unwrap();
    assert_eq!(raw, [1, 3, 6]);
    let codes: Vec<i64> = (0..7)
        .map(|c| TextBody::character_at(&t, TextBody::byte_of_char(&t, CharOffset(c)).unwrap()).unwrap().unwrap())
        .collect();
    assert_eq!(codes, [0x61, 0x3f_ffe9, 0xd800, 0x11_f600, 0xe9, 0xe800, 0x1_f600]);
    assert_eq!(t.internal(ByteOffset(0)..ByteOffset(t.len_bytes())).unwrap(), internal.as_slice());
    let whole = ByteOffset(0)..ByteOffset(t.len_bytes());
    assert_eq!(t.slice_standing_in(whole.clone(), &LETTER_STAND_INS).unwrap(), "a\u{aa}\u{3042}\u{10000}é\u{e800}\u{1f600}");
    assert_eq!(t.slice_standing_in(whole, &COLUMN_STAND_INS).unwrap(), "a\u{80}\u{20ac}\u{10000}é\u{e800}\u{1f600}");
    assert_eq!(
        t.binary().0.all_bytes().as_ref(),
        internal
            .iter()
            .copied()
            .enumerate()
            .filter(|&(i, _)| i != 2)
            .map(|(i, b)| if i == 1 { 0xe9 } else { b })
            .collect::<Vec<_>>()
    );
    let mut t = Text::new(b"ab").unwrap();
    let err = t.replace(2..2, b"c\xf8\x88\x80\x80\x80").unwrap_err();
    assert!(err.starts_with("Cannot insert character #x200000 at position 4"), "{err}");
    assert_eq!(str_of(&t.0), "ab");
}

#[test]
fn append_fast_path_updates_all_directory_boundaries() {
    let mut t = Text::new(b"").unwrap();
    let mut expected = String::new();
    for i in 0..3000 {
        let block = if i % 3 == 0 { "abcdefghij\n" } else { "aλ中🙂é\n" };
        assert!(t.append_chars(&block.chars().collect::<Vec<_>>()));
        expected.push_str(block);
    }
    for (c, (b, _)) in expected.char_indices().enumerate() {
        assert_eq!(t.byte_of_char(c), Ok(b));
        assert_eq!(t.char_of_byte(b), Ok(c));
    }
    assert_eq!(bytes_of(&t.0), expected.as_bytes());
    assert_eq!(t.point, ByteOffset(t.len_bytes()));
    assert_eq!(t.accessible(), 0..t.len_chars());
}

#[test]
fn width_changing_replace_updates_every_coordinate() {
    let mut t = Text::new("aλβЖ🙂z".as_bytes()).unwrap();
    assert_eq!(t.byte_of_char(2), Ok(3));
    t.replace(0..1, "🙂".as_bytes()).unwrap();
    assert_eq!(t.byte_of_char(2), Ok(6));
}

#[test]
fn boundaries() { contract::unicode_boundaries(make) }
#[test]
fn edits() { contract::edits(make) }
#[test]
fn invalidation() { contract::edit_invalidation(make) }
#[test]
#[should_panic(expected = "char-to-byte at 3")]
fn the_contract_catches_a_stale_coordinate() {
    contract::edits(|bytes, mode| contract::Stale::new(make(bytes, mode)));
}
#[test]
fn rejected() { contract::rejected_edits(make) }
#[test]
fn modes() {
    for bytes in [&[0xff][..], &[0xf8, 0x88, 0x80, 0x80, 0x80]] {
        assert!(Text::new(bytes).is_err(), "non-scalar encoding accepted");
    }
}
#[test]
fn narrowing() { contract::narrowing(make) }
#[test]
fn semantics() { contract::unicode_editor_semantics(make) }
#[test]
fn bounded_work() { contract::bounded_unicode_conversion_work(make) }

fn naive_columns(text: &crate::text::Text, r: Range<usize>, rule: &crate::width_rule::WidthRule) -> usize {
    let bytes = text.internal(ByteOffset(r.start)..ByteOffset(r.end)).unwrap();
    let mut rest = bytes.as_ref();
    let mut col = 0;
    while let Some((code, width)) = crate::lstring::decode_char(rest) {
        let col_code = if code > crate::lstring::MAX_5_BYTE_CHAR { 0x80 } else { code };
        col += rule.columns(col_code, col);
        rest = &rest[width..];
    }
    col
}

#[test]
fn column_prefix_reuses_exact_extending_and_appended_prefixes_with_tabs() {
    let source = "aλ\t".repeat(200);
    let mut text = crate::text::Text::new(source.as_bytes()).unwrap();
    let rule = crate::width_rule::WidthRule::plain(8);
    let prefix = 600;
    let first = text.body().column_range(0..prefix, &rule, None).unwrap();
    assert_eq!(first, Some(naive_columns(&text, 0..prefix, &rule)));
    assert!(text.body().column_prefix.get().is_some());

    let before = column_scanned_bytes();
    assert_eq!(text.body().column_range(0..prefix, &rule, None).unwrap(), first);
    assert_eq!(column_scanned_bytes() - before, 0);

    let full = text.len_bytes();
    let before = column_scanned_bytes();
    let extended = text.body().column_range(0..full, &rule, None).unwrap();
    assert_eq!(extended, Some(naive_columns(&text, 0..full, &rule)));
    assert!(column_scanned_bytes() - before <= full - prefix);

    text.point = ByteOffset(text.len_bytes());
    assert!(text.append_utf8("x\tλ"));
    assert!(text.body().column_prefix.get().is_some());
    let after_append = text.len_bytes();
    let before = column_scanned_bytes();
    let appended = text.body().column_range(0..after_append, &rule, None).unwrap();
    assert_eq!(appended, Some(naive_columns(&text, 0..after_append, &rule)));
    assert!(column_scanned_bytes() - before <= after_append - full);

    let tail = "a".repeat(400);
    text.replace(ByteOffset(after_append)..ByteOffset(after_append), tail.as_bytes()).unwrap();
    let with_ascii_tail = text.len_bytes();
    let before = column_scanned_bytes();
    let extended_ascii = text.body().column_range(0..with_ascii_tail, &rule, None).unwrap();
    assert_eq!(extended_ascii, Some(naive_columns(&text, 0..with_ascii_tail, &rule)));
    assert_eq!(column_scanned_bytes() - before, 0);

    let ascii = crate::text::Text::new("b".repeat(1000).as_bytes()).unwrap();
    let before = column_scanned_bytes();
    assert_eq!(ascii.body().column_range(0..1000, &rule, None).unwrap(), Some(1000));
    assert_eq!(column_scanned_bytes() - before, 0);
    assert_eq!(ascii.body().column_prefix.get(), None);
}

#[test]
fn column_prefix_handles_raw_bytes_and_verbatim_non_unicode() {
    let mut table = crate::char_table::CharTable::new(Value::NIL);
    table.set(0x80, Value::expect_fixnum(4)).unwrap();
    let rule = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::NIL, [&table].into_iter());

    let mut raw_octets = Vec::new();
    for _ in 0..160 {
        raw_octets.extend_from_slice(&[b'a', 0xe9, b'\t', 0x01]);
    }
    let mut raw_text = crate::text::Text::new(&[]).unwrap();
    raw_text.replace_piece(ByteOffset(0)..ByteOffset(0), Piece::from_raw(raw_octets, true)).unwrap();
    let mid = raw_text.byte_of_char(CharOffset(400)).unwrap().0;
    let end = raw_text.len_bytes();
    let first = raw_text.body().column_range(0..mid, &rule, None).unwrap();
    assert_eq!(first, Some(naive_columns(&raw_text, 0..mid, &rule)));
    let before = column_scanned_bytes();
    assert_eq!(raw_text.body().column_range(0..mid, &rule, None).unwrap(), first);
    assert_eq!(column_scanned_bytes() - before, 0);
    let ext = raw_text.body().column_range(0..end, &rule, None).unwrap();
    assert_eq!(ext, Some(naive_columns(&raw_text, 0..end, &rule)));

    let unit = b"a\xc1\xa9\xed\xa0\x80\xf4\x9f\x98\x80\t\x01";
    let mut verbatim = Vec::with_capacity(unit.len() * 60);
    for _ in 0..60 {
        verbatim.extend_from_slice(unit);
    }
    let mut vtext = crate::text::Text::new(&verbatim).unwrap();
    let cut = unit.len() * 40;
    let v_first = vtext.body().column_range(0..cut, &rule, None).unwrap();
    assert_eq!(v_first, Some(naive_columns(&vtext, 0..cut, &rule)));
    vtext.point = ByteOffset(vtext.len_bytes());
    assert!(vtext.append_utf8("\tλ"));
    let v_end = vtext.len_bytes();
    assert_eq!(
        vtext.body().column_range(0..v_end, &rule, None).unwrap(),
        Some(naive_columns(&vtext, 0..v_end, &rule))
    );
}

#[test]
fn column_prefix_invalidates_before_end_and_survives_edits_at_or_after_end() {
    let source = "aλ\t".repeat(200);
    let mut text = crate::text::Text::new(source.as_bytes()).unwrap();
    let rule = crate::width_rule::WidthRule::plain(8);
    let cut = 400;
    let want = text.body().column_range(0..cut, &rule, None).unwrap();
    assert_eq!(want, Some(naive_columns(&text, 0..cut, &rule)));

    text.replace(ByteOffset(cut)..ByteOffset(cut), "λ".as_bytes()).unwrap();
    assert!(text.body().column_prefix.get().is_some());
    text.overwrite(ByteOffset(cut)..ByteOffset(cut + 2), "β".as_bytes()).unwrap();
    assert!(text.body().column_prefix.get().is_some());
    text.delete_spans(&[
        super::spans::Span { bytes: cut..cut + 2, chars: 300..301 },
        super::spans::Span { bytes: cut + 4..cut + 8, chars: 303..306 },
    ]).unwrap();
    assert!(text.body().column_prefix.get().is_some());
    let before = column_scanned_bytes();
    assert_eq!(text.body().column_range(0..cut, &rule, None).unwrap(), want);
    assert_eq!(column_scanned_bytes() - before, 0);

    text.overwrite(ByteOffset(cut - 1)..ByteOffset(cut), b"z").unwrap();
    assert_eq!(text.body().column_prefix.get(), None);
    assert_eq!(text.body().column_range(0..cut, &rule, None).unwrap(), Some(naive_columns(&text, 0..cut, &rule)));

    text.rewrite_unanchored(ByteOffset(0)..ByteOffset(1), "λ".as_bytes()).unwrap();
    assert_eq!(text.body().column_prefix.get(), None);
    assert_eq!(text.body().column_range(0..cut + 1, &rule, None).unwrap(), Some(naive_columns(&text, 0..cut + 1, &rule)));

    text.replace(ByteOffset(10)..ByteOffset(10), b"\t").unwrap();
    assert_eq!(text.body().column_prefix.get(), None);
    assert_eq!(text.body().column_range(0..cut + 2, &rule, None).unwrap(), Some(naive_columns(&text, 0..cut + 2, &rule)));

    let start_char = text.char_of_byte(ByteOffset(0)).unwrap().0;
    let del_end = text.byte_of_char(CharOffset(start_char + 1)).unwrap().0;
    let second_start = text.byte_of_char(CharOffset(start_char + 2)).unwrap().0 - del_end;
    let second_end = text.byte_of_char(CharOffset(start_char + 3)).unwrap().0 - del_end;
    text.delete_spans(&[
        super::spans::Span { bytes: 0..del_end, chars: 0..1 },
        super::spans::Span { bytes: second_start..second_end, chars: 1..2 },
    ]).unwrap();
    assert_eq!(text.body().column_prefix.get(), None);
    let check_end = text.byte_of_char(CharOffset(200)).unwrap().0;
    assert_eq!(text.body().column_range(0..check_end, &rule, None).unwrap(), Some(naive_columns(&text, 0..check_end, &rule)));
}

#[test]
fn column_prefix_respects_exact_width_identity_and_bypasses_parents() {
    let source = "λ\t".repeat(120) + "\x01界";
    let text = crate::text::Text::new(source.as_bytes()).unwrap();
    let len = text.len_bytes();
    let mut table = crate::char_table::CharTable::new(Value::NIL);
    table.set('界' as usize, Value::expect_fixnum(2)).unwrap();
    let other = crate::char_table::CharTable::new(Value::NIL);
    let r1 = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::TRUE, [&table].into_iter());
    let r_tab4 = crate::width_rule::WidthRule::from_tables(Value::expect_fixnum(4), Value::TRUE, [&table].into_iter());
    let r_no_arrow = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::NIL, [&table].into_iter());
    let r_other = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::TRUE, [&other].into_iter());

    for (rule, expected) in [(&r1, 964), (&r_tab4, 484), (&r1, 964), (&r_no_arrow, 966),
                             (&r1, 964), (&r_other, 963), (&r1, 964)] {
        assert_eq!(text.body().column_range(0..len, rule, None).unwrap(), Some(expected));
    }
    table.set('界' as usize, Value::expect_fixnum(3)).unwrap();
    let r_edited = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::TRUE, [&table].into_iter());
    assert_eq!(text.body().column_range(0..len, &r_edited, None).unwrap(), Some(965));

    let child = crate::char_table::CharTable::new(Value::NIL);
    let mut parent = crate::char_table::CharTable::new(Value::NIL);
    parent.set('界' as usize, Value::expect_fixnum(2)).unwrap();
    let saved = text.body().column_prefix.get();
    let r_parent = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::TRUE, [&child, &parent].into_iter());
    assert_eq!(text.body().column_range(0..len, &r_parent, None).unwrap(), Some(naive_columns(&text, 0..len, &r_parent)));
    assert_eq!(text.body().column_prefix.get(), saved);
    parent.set('界' as usize, Value::expect_fixnum(4)).unwrap();
    let r_parent_edited = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::TRUE, [&child, &parent].into_iter());
    assert_eq!(
        text.body().column_range(0..len, &r_parent_edited, None).unwrap(),
        Some(naive_columns(&text, 0..len, &r_parent_edited))
    );
    assert_eq!(text.body().column_prefix.get(), saved);
}

#[test]
fn column_prefix_preserves_stop_polling_and_resets_on_snapshot_copy() {
    let stop = crate::quit::NativeStop::never();
    let rule = crate::width_rule::WidthRule::plain(8);

    let ascii = crate::text::Text::new("a".repeat(1000).as_bytes()).unwrap();
    let (res, polls) = crate::quit::query_polls::count(Some(1), || ascii.body().column_range(0..1000, &rule, Some(&stop)));
    assert_eq!(res.unwrap(), None);
    assert_eq!(polls, 1);

    let long = "aλ\t".repeat(16_000);
    let mut text = crate::text::Text::new(long.as_bytes()).unwrap();
    let len = text.len_bytes();
    let (res, polls) = crate::quit::query_polls::count(Some(1), || text.body().column_range(0..len, &rule, Some(&stop)));
    assert_eq!(res.unwrap(), None);
    assert_eq!(polls, 1);
    assert_eq!(text.body().column_prefix.get(), None);

    let full = text.body().column_range(0..len, &rule, None).unwrap();
    assert_eq!(full, Some(naive_columns(&text, 0..len, &rule)));
    let cached = text.body().column_prefix.get();
    assert!(cached.is_some());

    let (res, polls) = crate::quit::query_polls::count(Some(1), || text.body().column_range(0..len, &rule, Some(&stop)));
    assert_eq!(res.unwrap(), None);
    assert_eq!(polls, 1);
    assert_eq!(text.body().column_prefix.get(), cached);

    text.point = ByteOffset(len);
    assert!(text.append_utf8("λ"));
    let (res, polls) = crate::quit::query_polls::count(Some(1), || text.body().column_range(0..text.len_bytes(), &rule, Some(&stop)));
    assert_eq!(res.unwrap(), None);
    assert_eq!(polls, 1);
    assert_eq!(text.body().column_prefix.get(), cached);

    let mut copier = romacs_snapshot::Copier::new();
    let restored = romacs_snapshot::Schema::copy(text.body(), &mut copier);
    assert_eq!(restored.column_prefix.get(), None);
}

#[test]
fn column_prefix_requires_the_same_line_start_after_narrowing() {
    let text = crate::text::Text::new("λ".repeat(512).as_bytes()).unwrap();
    let rule = crate::width_rule::WidthRule::plain(8);
    for start in [0, 256, 128, 0] {
        let range = start..text.len_bytes();
        assert_eq!(text.body().column_range(range, &rule, None).unwrap(), Some(512 - start / 2));
    }
}

#[test]
fn column_prefix_retreats_by_suffix_width_until_a_tab() {
    let source = "λ".repeat(513) + "\t界\u{301}\x01λ";
    let text = crate::text::Text::new(source.as_bytes()).unwrap();
    let mut table = crate::char_table::CharTable::new(Value::NIL);
    table.set('界' as usize, Value::expect_fixnum(2)).unwrap();
    table.set(0x301, Value::expect_fixnum(0)).unwrap();
    let rule = crate::width_rule::WidthRule::from_tables(Value::NIL, Value::TRUE, [&table].into_iter());
    let body = text.body();
    let mut end = source.len();
    assert_eq!(body.column_range(0..end, &rule, None).unwrap(), Some(525));
    let saved = body.column_prefix.get();
    let stop = crate::quit::NativeStop::never();
    let (result, polls) = crate::quit::query_polls::count(Some(1), || body.column_range(0..end - 2, &rule, Some(&stop)));
    assert_eq!((result.unwrap(), polls), (None, 1));
    assert_eq!(body.column_prefix.get(), saved);

    for (bytes, expected) in [(2, 524), (1, 522), (2, 522), (3, 520)] {
        let before = column_scanned_bytes();
        end -= bytes;
        assert_eq!(body.column_range(0..end, &rule, None).unwrap(), Some(expected));
        assert_eq!(column_scanned_bytes() - before, bytes);
    }
    // A tab at column 513 occupies seven columns, not its width at zero.
    assert_eq!(body.column_range(0..end - 1, &rule, None).unwrap(), Some(513));
    assert_eq!(body.column_range(0..source.len(), &rule, None).unwrap(), Some(525));
}

mod tab_retreat_tests;
