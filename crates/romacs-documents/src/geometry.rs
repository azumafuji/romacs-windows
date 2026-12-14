//! Rectangles: `MuPDF`'s shapes to ours, and the pure arithmetic on them.

use crate::Rect;

#[cfg(not(windows))]
pub(crate) fn from_rect(rect: mupdf::Rect) -> Rect {
    [rect.x0, rect.y0, rect.x1, rect.y1]
}

/// The bounding box of a quad.
#[cfg(not(windows))]
pub(crate) fn from_quad(quad: &mupdf::Quad) -> Rect {
    let xs = [quad.ul.x, quad.ur.x, quad.ll.x, quad.lr.x];
    let ys = [quad.ul.y, quad.ur.y, quad.ll.y, quad.lr.y];
    [min(&xs), min(&ys), max(&xs), max(&ys)]
}

pub(crate) fn union(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// The part of `rect` inside `bounds`, or None when nothing of it is.
pub(crate) fn clip(rect: Rect, bounds: Rect) -> Option<Rect> {
    if !rect.iter().chain(&bounds).all(|n| n.is_finite()) {
        return None;
    }
    let clipped = [rect[0].max(bounds[0]), rect[1].max(bounds[1]), rect[2].min(bounds[2]), rect[3].min(bounds[3])];
    (clipped[0] < clipped[2] && clipped[1] < clipped[3]).then_some(clipped)
}

/// How far `point` lies outside `rect` on each axis: 0 inside.
pub(crate) fn distance(rect: Rect, (x, y): (f32, f32)) -> (f32, f32) {
    let dx = (rect[0] - x).max(x - rect[2]).max(0.0);
    let dy = (rect[1] - y).max(y - rect[3]).max(0.0);
    (dx, dy)
}

fn min(values: &[f32]) -> f32 {
    values.iter().copied().fold(f32::INFINITY, f32::min)
}

fn max(values: &[f32]) -> f32 {
    values.iter().copied().fold(f32::NEG_INFINITY, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_is_zero_inside_and_per_axis_outside() {
        let rect = [10.0, 10.0, 20.0, 20.0];
        assert_eq!(distance(rect, (15.0, 15.0)), (0.0, 0.0));
        assert_eq!(distance(rect, (5.0, 25.0)), (5.0, 5.0));
        assert_eq!(distance(rect, (30.0, 12.0)), (10.0, 0.0));
    }

    #[test]
    fn clip_keeps_the_part_inside_or_nothing() {
        let page = [0.0, 0.0, 612.0, 792.0];
        assert_eq!(clip([100.0, -5.0, 700.0, 50.0], page), Some([100.0, 0.0, 612.0, 50.0]));
        assert_eq!(clip([700.0, 0.0, 800.0, 10.0], page), None);
        assert_eq!(clip([10.0, 10.0, 10.0, 20.0], page), None);
        assert_eq!(clip([f32::NAN, 0.0, 10.0, 10.0], page), None);
    }

    #[test]
    #[expect(clippy::float_cmp, reason = "small exact values")]
    fn union_covers_both() {
        assert_eq!(
            union([0.0, 5.0, 2.0, 6.0], [1.0, 0.0, 4.0, 3.0]),
            [0.0, 0.0, 4.0, 6.0]
        );
    }
}
