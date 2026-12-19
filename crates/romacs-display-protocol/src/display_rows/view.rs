//! A placed row's glyph read as a frame's (`FrameGlyph`): placed as layout
//! placed it glyph by glyph, `(origin + y) + dy`, its slot on the grid row
//! of its top before settling raised it.

use super::{PlacedRow, RowExtra, RowGlyph, RowKind};
use crate::frame_glyphs::{DisplaySlotId, FrameGlyph};
use crate::types::{Px, Rect};

/// Where a glyph Y below an origin at TOP, raised by DY, is drawn.
fn raised(top: f32, y: f32, dy: f32) -> f32 {
    let at = top + y;
    if dy == 0.0 { at } else { at + dy }
}

/// The slot of a glyph at X whose unraised top is Y, in PLACED's grid.
fn slot(placed: &PlacedRow, x: f32, y: f32) -> DisplaySlotId {
    let (width, height) = placed.cell;
    let col = u16::try_from(Px(x).cells_rounded(Px(width)).get()).unwrap_or(u16::MAX);
    DisplaySlotId { window_id: placed.window, row: Px(y).cells_rounded(Px(height)).get(), col }
}

/// GLYPH of PLACED's row, as a frame's.
pub(super) fn glyph(placed: &PlacedRow, glyph: &RowGlyph) -> FrameGlyph {
    let (ex, ey) = placed.origin;
    let RowGlyph { x, y: top, dy, width, height, ascent, ch, byte, kind, look, .. } = *glyph;
    let edges = look.edges();
    let (x, y) = (ex + x, raised(ey, top, dy));
    let slot_id = slot(placed, x, ey + top);
    let (window_id, row_role, clip_rect, face_id) = (placed.window, placed.role, placed.clip, placed.face(glyph));
    let byte = (byte != RowGlyph::NO_BYTE).then_some(byte);
    let char = |char, composed| FrameGlyph::Char {
        window_id, row_role, clip_rect, ink_clip: placed.ink_clip, slot_id, char, composed, x, y, baseline: y + ascent,
        width, height, ascent, face_id, box_vertical_edges: edges, byte,
    };
    match (kind, placed.row.extra(glyph)) {
        (RowKind::Composed, Some(RowExtra::Composed { text, base })) => char(*base, Some(text.clone())),
        (RowKind::Stretch, Some(RowExtra::Stretch { bg, tree, rule })) => FrameGlyph::Stretch {
            window_id, row_role, clip_rect, slot_id, x, y, width, height, bg: *bg, face_id, box_vertical_edges: edges,
            tree: tree.clone(), rule: *rule,
        },
        (RowKind::Image, Some(RowExtra::Image { image, source, slot: [sx, sy, sw, sh] })) => FrameGlyph::Image {
            window_id, row_role, clip_rect, slot_id: Some(slot_id), image_id: *image, source_rect: *source,
            slot_rect: Rect::new(ex + sx, raised(ey, *sy, dy), *sw, *sh), box_rect: Rect::new(x, y, width, height),
            x, y, width, height, face_id, box_vertical_edges: edges,
        },
        (RowKind::Surface, Some(RowExtra::Surface(surface_id, presentation))) => FrameGlyph::Surface {
            window_id, row_role, clip_rect, slot_id: Some(slot_id), surface_id: *surface_id, presentation: *presentation, x, y, width, height, face_id,
            box_vertical_edges: edges,
        },
        _ => char(char::from_u32(ch).unwrap_or(char::REPLACEMENT_CHARACTER), None),
    }
}
