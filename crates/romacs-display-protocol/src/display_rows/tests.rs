use std::sync::Arc;

use super::{DisplayRow, FrameRow, FrameRows, Look, PlacedRow, RowExtra, RowGlyph, RowInk, RowKind};
use crate::face::BoxVerticalEdges;
use crate::frame_glyphs::{DisplaySlotId, FrameGlyph, GlyphRowRole};
use crate::types::{Color, DisplayWindowId, FaceId, Rect};

fn glyph(kind: RowKind, (x, y, dy): (f32, f32, f32), ch: u32, (slot, ink): (u16, RowInk)) -> RowGlyph {
    RowGlyph { x, y, dy, width: 8.0, height: 16.0, ascent: 12.0, ch, byte: RowGlyph::NO_BYTE, slot, kind, look: Look::new(BoxVerticalEdges::Both, ink) }
}

fn placed(origin: (f32, f32), row: DisplayRow) -> PlacedRow {
    PlacedRow {
        origin,
        window: DisplayWindowId::new(1),
        role: GlyphRowRole::Text,
        clip: Some(Rect::new(0.0, 0.0, 100.0, 100.0)),
        ink_clip: None,
        cell: (8.0, 16.0),
        palette: [FaceId::new(5), FaceId::new(6), FaceId::new(7), FaceId::new(8)].into(),
        row: Arc::new(row),
    }
}

/// A glyph is drawn at `(origin + y) + dy` and keeps the slot of the top
/// it has before settling raised it.
#[test]
fn a_raised_glyph_keeps_its_unraised_slot() {
    let row = DisplayRow::new(vec![glyph(RowKind::Char, (8.0, 16.0, -9.0), u32::from('a'), (1, RowInk::Face))], vec![]);
    let [FrameGlyph::Char { x, y, baseline, slot_id, face_id, char, byte, .. }] = placed((2.0, 32.0), row).glyphs().collect::<Vec<_>>()[..] else {
        panic!("one character");
    };
    assert_eq!((x, y, baseline, char, face_id, byte), (10.0, 39.0, 51.0, 'a', FaceId::new(8), None));
    assert_eq!(slot_id, DisplaySlotId { window_id: DisplayWindowId::new(1), row: 3, col: 1 });
}

/// A stretch reads its fill from its extra, a composed character its text.
#[test]
fn extras_read_back_whole() {
    let extras = vec![RowExtra::Stretch { bg: Color::BLUE, tree: None, rule: None }, RowExtra::Composed { text: "e\u{301}".into(), base: 'e' }];
    let row = DisplayRow::new(vec![glyph(RowKind::Stretch, (0.0, 0.0, 0.0), 0, (0, RowInk::Face)), glyph(RowKind::Composed, (8.0, 0.0, 0.0), 1, (0, RowInk::Face))], extras);
    assert!(row.flags.composed && !row.flags.images);
    let glyphs: Vec<_> = placed((0.0, 0.0), row).glyphs().collect();
    assert!(matches!(&glyphs[0], FrameGlyph::Stretch { bg, face_id, .. } if *bg == Color::BLUE && *face_id == FaceId::new(5)));
    assert!(matches!(&glyphs[1], FrameGlyph::Char { char: 'e', composed: Some(text), .. } if &**text == "e\u{301}"));
}

/// A row a cache keeps is known by an id no other row has; one frozen
/// for a single layout, by its glyphs alone. Either way a row compares by
/// its glyphs, and knows where they reach.
#[test]
fn only_a_kept_row_has_an_id() {
    let row = || DisplayRow::new(vec![glyph(RowKind::Char, (0.0, 4.0, -2.0), u32::from('a'), (0, RowInk::Face))], vec![]);
    let (passing, kept, again) = (row(), row().lasting(), row().lasting());
    assert!(!passing.id.lasts() && kept.id.lasts() && kept.id != again.id);
    assert_eq!(passing, kept);
    assert_eq!(kept.extent, (2.0, 18.0));
}

/// Two frames read alike whatever their rows' ids and however they are
/// cut into rows; a change copies only the row it is in.
#[test]
fn rows_compare_and_change_as_glyphs() {
    let row = || DisplayRow::new(vec![glyph(RowKind::Char, (0.0, 0.0, 0.0), u32::from('a'), (0, RowInk::Face)); 2], vec![]);
    let mut packed = FrameRows::default();
    packed.place(placed((0.0, 0.0), row()));
    packed.place(placed((0.0, 16.0), row()));
    let loose = FrameRows::from(packed.glyphs().collect::<Vec<_>>());
    assert_eq!(packed, loose);
    let kept = packed.clone();
    packed.update(3..4, |_, glyph| if let FrameGlyph::Char { char, .. } = glyph { *char = 'z' });
    assert_ne!(packed, kept);
    let rows: Vec<_> = packed.rows().collect();
    let kept_rows: Vec<_> = kept.rows().collect();
    assert!(matches!((rows[0], kept_rows[0]), (FrameRow::Placed(a), FrameRow::Placed(b)) if Arc::ptr_eq(&a.row, &b.row)));
    assert!(matches!(rows[1], FrameRow::Loose { .. }));
    assert_eq!(packed.glyphs_from(1).count(), 3);
    assert_eq!(packed.glyphs_from(3).count(), 1);
    assert_eq!(packed.get(3).and_then(|glyph| if let FrameGlyph::Char { char, .. } = glyph { Some(char) } else { None }), Some('z'));
}

/// A glyph keeps its box edges and its ink whatever its slot: a slot's
/// inks are three palette entries, none another slot's.
#[test]
fn a_glyph_keeps_its_slot_ink_and_edges() {
    let edges = [BoxVerticalEdges::Unboxed, BoxVerticalEdges::Neither, BoxVerticalEdges::Left, BoxVerticalEdges::Right, BoxVerticalEdges::Both];
    for (edge, ink) in edges.into_iter().flat_map(|edge| RowInk::ALL.map(|ink| (edge, ink))) {
        let look = Look::new(edge, ink);
        assert_eq!((look.edges(), look.ink()), (edge, ink));
    }
    let slots = [0, 21_845, 21_846, u16::MAX];
    let at: Vec<usize> = slots.into_iter().flat_map(|slot| RowInk::ALL.map(|ink| ink.at(slot))).collect();
    assert!(at.windows(2).all(|pair| pair[0] < pair[1]) && at[at.len() - 1] == 3 * usize::from(u16::MAX) + 2, "{at:?}");
}
