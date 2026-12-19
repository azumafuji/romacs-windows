//! Paint clipping shared by every renderer layer: a primitive's face paint
//! over its domain, and clipping of newly appended vertices to a rectangle.

use super::super::vertex::{RectInstance, RoundedRectVertex};
use romacs_display_protocol::FaceId;
use romacs_display_protocol::types::Rect;

/// One face paint of a primitive: the face, the domain it fills, and the
/// clip it is drawn under.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FacePaint {
    face_id: FaceId,
    domain: Rect,
    output_clip: Option<Rect>,
}

impl FacePaint {
    pub(super) const fn new(face_id: FaceId, domain: Rect, output_clip: Option<Rect>) -> Self {
        Self {
            face_id,
            domain,
            output_clip,
        }
    }

    pub(super) const fn face_id(self) -> FaceId {
        self.face_id
    }

    pub(super) const fn clip(self) -> Option<Rect> {
        self.output_clip
    }

    pub(super) const fn domain(self) -> Rect {
        self.domain
    }
}

/// CLIP, a rect in a frame's coordinates, moved by OFFSET into its target's.
pub(super) fn moved(clip: Option<Rect>, (dx, dy): (f32, f32)) -> Option<Rect> {
    clip.map(|clip| Rect { x: clip.x + dx, y: clip.y + dy, ..clip })
}

pub(super) fn clip_geometry(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    clip: Option<&Rect>,
) -> Option<(f32, f32, f32, f32)> {
    let Some(clip) = clip else {
        return Some((x, y, width, height));
    };
    let draw_x = x.max(clip.x);
    let draw_y = y.max(clip.y);
    let right = (x + width).min(clip.x + clip.width);
    let bottom = (y + height).min(clip.y + clip.height);
    (right > draw_x && bottom > draw_y).then_some((draw_x, draw_y, right - draw_x, bottom - draw_y))
}

/// The six corners of a two-triangle quad over `(x, y, width, height)`, in
/// the order every renderer quad is encoded.
const fn quad_corners(x: f32, y: f32, width: f32, height: f32) -> [[f32; 2]; 6] {
    [
        [x, y],
        [x + width, y],
        [x + width, y + height],
        [x, y],
        [x + width, y + height],
        [x, y + height],
    ]
}

/// The `(min, max)` corners of POINTS.
fn bounds(points: impl Iterator<Item = [f32; 2]>) -> ([f32; 2], [f32; 2]) {
    points.fold(
        ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]),
        |(min, max), [x, y]| ([min[0].min(x), min[1].min(y)], [max[0].max(x), max[1].max(y)]),
    )
}

/// Clip the six-vertex quads appended since `start` without changing their
/// layer order: each becomes its first vertex `PLACE`d at the clipped corners,
/// or is dropped when nothing of it is inside.
fn clip_new_quads<V: Copy>(
    vertices: &mut Vec<V>,
    start: usize,
    clip: Option<&Rect>,
    position: impl Fn(&V) -> [f32; 2],
    place: impl Fn(V, [f32; 2]) -> V,
) {
    let Some(clip) = clip else { return };
    let original_len = vertices.len();
    let mut write = start;
    for read in (start..original_len).step_by(6) {
        let Some(quad) = vertices.get(read..read + 6) else {
            break;
        };
        let (min, max) = bounds(quad.iter().map(&position));
        let Some((x, y, width, height)) =
            clip_geometry(min[0], min[1], max[0] - min[0], max[1] - min[1], Some(clip))
        else {
            continue;
        };
        let template = quad[0];
        let clipped = quad_corners(x, y, width, height).map(|corner| place(template, corner));
        vertices[write..write + 6].copy_from_slice(&clipped);
        write += 6;
    }
    vertices.truncate(write);
}

/// Clip the rects appended since `start` to CLIP without changing their
/// layer order, dropping those wholly outside it.
pub(super) fn clip_new_rects(rects: &mut Vec<RectInstance>, start: usize, clip: Option<&Rect>) {
    let Some(clip) = clip else { return };
    let mut write = start;
    for read in start..rects.len() {
        let rect = rects[read];
        let [left, top, right, bottom] = rect.bounds;
        if let Some((x, y, width, height)) = clip_geometry(left, top, right - left, bottom - top, Some(clip)) {
            rects[write] = RectInstance { bounds: [x, y, x + width, y + height], ..rect };
            write += 1;
        }
    }
    rects.truncate(write);
}

pub(super) fn clip_new_rounded_vertices(
    vertices: &mut Vec<RoundedRectVertex>,
    start: usize,
    clip: Option<&Rect>,
) {
    clip_new_quads(vertices, start, clip, |v| v.position, |v, position| {
        RoundedRectVertex { position, ..v }
    });
}

#[cfg(test)]
mod tests;
