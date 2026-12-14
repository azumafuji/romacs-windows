use super::{LogoColours, TextAnimation, TextAnimationKind, paint};
use crate::face::{BoxVerticalEdges, Face};
use crate::frame_glyphs::{FrameGlyph, FrameGlyphBuffer, FrameGlyphBuilder};
use crate::types::{Color, FaceId, Px};

fn two_rows() -> TextAnimation {
    TextAnimation {
        window: 0,
        top: 0,
        cols: 3,
        rows: 2,
        anchor: None,
        rise: None,
        row_byte: None,
        fps: 25,
        moving: true,
        still: false,
        kind: TextAnimationKind::Logo {
            cell_aspect: 0.5,
            epoch: 0,
            colours: LogoColours::default(),
        },
    }
}

fn painted_cells(frame: &FrameGlyphBuffer) -> Vec<(u32, u16, char, Px, Color)> {
    let mut painted = frame
        .glyphs()
        .map(|glyph| {
            let FrameGlyph::Char {
                slot_id,
                char,
                x,
                face_id,
                ..
            } = glyph
            else {
                panic!("expected a character")
            };
            (
                slot_id.row,
                slot_id.col,
                char,
                Px(x),
                frame.faces[&face_id].foreground,
            )
        })
        .collect::<Vec<_>>();
    painted.sort_by_key(|&(row, col, ..)| (row, col));
    painted
}

#[test]
fn missing_cells_stop_at_the_last_slot_and_resume_on_the_next_row() {
    let mut frame = FrameGlyphBuffer::new();
    let base = FaceId::new(0);
    frame.faces.insert(base, Face::new(base));
    let first = u16::MAX - 1;
    let x = f32::from(first) * frame.char_width;
    let mut builder = FrameGlyphBuilder::new(&mut frame);
    for (row, y) in [(0, 0.0), (1, 16.0)] {
        builder.add_char(
            ' ',
            (x, y, row),
            (8.0, 16.0, 12.0),
            base,
            BoxVerticalEdges::Both,
        );
    }
    let ink = Some(0x12_34_56);
    let cells = [
        ('a', None),
        ('b', ink),
        ('c', None),
        ('d', ink),
        ('e', None),
        ('f', ink),
    ];
    paint(&mut frame, &two_rows(), &cells);
    assert_eq!(frame.faces.len(), 2);
    let original = frame.faces[&base].foreground;
    let tinted = Color::from_pixel(0x12_34_56);
    assert_eq!(
        painted_cells(&frame),
        [
            (0, first, 'a', Px(x), original),
            (0, u16::MAX, 'b', Px(x + 8.0), tinted),
            (1, first, 'd', Px(x), tinted),
            (1, u16::MAX, 'e', Px(x + 8.0), original),
        ]
    );
}
