//! Synthetic COLR gradients, positions and transforms.

use super::ColorGlyphRaster;
use super::colr_tables::*;
use super::test_support::{cpal_table, glyph, glyph_bounds, pixel, rasterize_at};
use romacs_display_protocol::px;

fn across(raster: &ColorGlyphRaster, fraction: f32) -> Rgba {
    let x = px::extent(((px::of(raster.width) - 1.0) * fraction).round());
    pixel(raster, x, raster.height / 2)
}

fn sweep_sampler(
    raster: &ColorGlyphRaster,
    bounds: ttf_parser::Rect,
    (cx, cy): (i16, i16),
) -> impl Fn(f32, f32) -> Rgba + '_ {
    let scale = px::of(raster.width) / f32::from(bounds.x_max - bounds.x_min);
    move |dx, dy| {
        let x = px::extent((f32::from(cx) + dx - f32::from(bounds.x_min)) * scale);
        let y = px::extent((f32::from(bounds.y_max) - f32::from(cy) - dy) * scale);
        pixel(raster, x.min(raster.width - 1), y.min(raster.height - 1))
    }
}

#[test]
fn colrv1_linear_gradient_runs_along_its_axis() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    // The color line spans the glyph's own ink, so t = 0 is its left edge.
    // p2 sits directly above p0, making the color line run horizontally.
    let gradient = paint_linear_gradient(
        bounds.x_min,
        bounds.y_min,
        bounds.x_max,
        bounds.y_min,
        bounds.x_min,
        bounds.y_max,
        &[(0.0, 0), (1.0, 1)],
    );
    let font = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &gradient)),
        cpal_table(&[RED, GREEN]),
    );
    let raster = rasterize_at(&font, "synthetic:linear", base, [0, 0, 0, 255], 64.0)
        .expect("a linear gradient paints");

    let t = |fraction| across(&raster, fraction).map(f32::from);
    let left = t(0.05);
    let middle = t(0.5);
    let right = t(0.95);
    assert!(
        left[3] > 200.0 && left[0] > left[1] + 80.0,
        "the left end of the gradient must be the first stop: {left:?}"
    );
    assert!(
        right[3] > 200.0 && right[1] > right[0] + 80.0,
        "the right end of the gradient must be the last stop: {right:?}"
    );
    assert!(
        middle[0] < left[0] && middle[1] > left[1],
        "the middle of the gradient must interpolate: {middle:?}"
    );
}

#[test]
fn colrv1_sweep_gradient_follows_the_design_grid_angles() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    let (cx, cy) = (
        i16::midpoint(bounds.x_min, bounds.x_max),
        i16::midpoint(bounds.y_min, bounds.y_max),
    );
    let sweep = paint_sweep_gradient(
        cx,
        cy,
        0.0,
        360.0,
        &[(0.0, 0), (0.25, 1), (0.5, 2), (0.75, 3)],
    );
    let font = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &sweep)),
        cpal_table(&[RED, GREEN, BLUE, YELLOW]),
    );
    let raster = rasterize_at(&font, "synthetic:sweep", base, [0, 0, 0, 255], 64.0)
        .expect("a sweep gradient paints");

    // Design-grid angles are counter-clockwise from +x with y pointing up, so
    // from the ink center: right is stop 0, above is stop 0.25, below is 0.75.
    // The bitmap's own y axis points down.
    let sample = sweep_sampler(&raster, bounds, (cx, cy));
    let reach = f32::from(bounds.x_max - bounds.x_min) * 0.35;
    // The shader's unit angle wraps at +x, where t = 0 — the first stop. A
    // hair below the axis still rounds onto the center row, which is the seam
    // row itself.
    let right = sample(reach, -reach * 0.02).map(f32::from);
    let above = sample(0.0, reach).map(f32::from);
    let below = sample(0.0, -reach).map(f32::from);
    assert!(
        right[3] > 200.0 && right[0] > right[1] + 60.0 && right[0] > right[2] + 60.0,
        "the +x direction must be the first stop: {right:?}"
    );
    assert!(
        above[3] > 200.0 && above[1] > above[0] + 60.0 && above[1] > above[2] + 60.0,
        "the +y direction must be the quarter-turn stop: {above:?}"
    );
    assert!(
        below[3] > 200.0 && below[0] > 150.0 && below[1] > 150.0 && below[2] < 110.0,
        "the -y direction must be the three-quarter-turn stop: {below:?}"
    );
}

/// Spec: when every stop shares one offset, the first colour holds below it
/// and the last holds at and above it — a hard cut, never a ramp.
#[test]
fn equal_offset_stops_cut_hard() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    let gradient = paint_linear_gradient(
        bounds.x_min,
        bounds.y_min,
        bounds.x_max,
        bounds.y_min,
        bounds.x_min,
        bounds.y_max,
        &[(0.5, 0), (0.5, 1)],
    );
    let font = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &gradient)),
        cpal_table(&[RED, GREEN]),
    );
    let raster = rasterize_at(&font, "synthetic:hard-cut", base, [0, 0, 0, 255], 64.0)
        .expect("a hard-cut color line paints");
    let at = |fraction| across(&raster, fraction);
    let left = at(0.25);
    let right = at(0.75);
    assert!(
        left[0] > 200 && left[1] < 60,
        "below the offset the first colour holds: {left:?}"
    );
    assert!(
        right[1] > 150 && right[0] < 90,
        "above the offset the last colour holds: {right:?}"
    );
}

/// The same rule with every offset past the domain: the whole line is the
/// first colour, never a ramp.
#[test]
fn equal_offset_stops_outside_the_domain_hold_the_first_color() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    let gradient = paint_linear_gradient(
        bounds.x_min,
        bounds.y_min,
        bounds.x_max,
        bounds.y_min,
        bounds.x_min,
        bounds.y_max,
        &[(2.0, 0), (2.0, 1)],
    );
    let font = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &gradient)),
        cpal_table(&[RED, GREEN]),
    );
    let raster = rasterize_at(&font, "synthetic:offset-cut", base, [0, 0, 0, 255], 64.0)
        .expect("the constant line paints");
    let opaque: Vec<[u8; 4]> = raster
        .rgba
        .chunks_exact(4)
        .filter(|pixel| pixel[3] > 200)
        .map(|pixel| pixel.try_into().expect("pixel"))
        .collect();
    assert!(opaque.len() > 20, "the fill must cover the block");
    assert!(
        opaque.iter().all(|pixel| pixel[0] > 200 && pixel[1] < 60),
        "every covered pixel must be the first colour"
    );
}

/// Spec: the sweep arc is given in counter-clockwise degrees (stored biased
/// by 180); outside the arc the nearest end colour holds.
#[test]
fn sweep_gradient_maps_its_arc_to_degrees() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    let (cx, cy) = (
        i16::midpoint(bounds.x_min, bounds.x_max),
        i16::midpoint(bounds.y_min, bounds.y_max),
    );
    // A quarter-turn arc from +y to -y through -x, red to green.
    let sweep = paint_sweep_gradient(cx, cy, 90.0, 270.0, &[(0.0, 0), (1.0, 1)]);
    let font = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &sweep)),
        cpal_table(&[RED, GREEN]),
    );
    let raster = rasterize_at(&font, "synthetic:sweep-arc", base, [0, 0, 0, 255], 64.0)
        .expect("a sweep arc paints");
    let sample = sweep_sampler(&raster, bounds, (cx, cy));
    let reach = f32::from(bounds.x_max - bounds.x_min) * 0.35;
    let start = sample(reach * 0.02, reach); // the arc's start at +y
    let end = sample(reach * 0.02, -reach);
    let middle = sample(-reach, 0.0); // -x is the arc's midpoint
    // 30 degrees past the arc's end, far enough from the +x seam that the
    // probe lands on its own pixel row.
    let outside = sample(reach * 0.5, -reach * 0.866);
    assert!(
        start[0] > 200 && start[1] < 60,
        "the arc starts red at +y: {start:?}"
    );
    assert!(
        middle[0] > 90 && middle[1] > 90,
        "the arc's midpoint must interpolate: {middle:?}"
    );
    assert!(
        end[1] > 150 && end[0] < 90,
        "the arc ends green at -y: {end:?}"
    );
    assert!(
        outside[1] > 150 && outside[0] < 90,
        "after the arc the last colour holds: {outside:?}"
    );
}

/// Spec: a transform inside a `PaintGlyph` applies to the child paint, not to
/// the clip outline.  Scaling the paint around its own centre must not shrink
/// the region the paint is shown in.
#[test]
fn paint_transform_inside_paint_glyph_does_not_move_the_clip() {
    let (base, layer) = (glyph('A'), glyph('O'));
    let bounds = glyph_bounds('O');
    let scale = 0.6;
    let (cx, cy) = (
        f32::from(i16::midpoint(bounds.x_min, bounds.x_max)),
        f32::from(i16::midpoint(bounds.y_min, bounds.y_max)),
    );
    let about_center = [
        scale,
        0.0,
        0.0,
        scale,
        cx * (1.0 - scale),
        cy * (1.0 - scale),
    ];
    let plain = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(layer, &paint_solid(0, 1.0))),
        cpal_table(&[RED]),
    );
    let transformed = font_with_color_tables(
        colr_v1_table(
            base,
            &paint_glyph(layer, &paint_transform(&paint_solid(0, 1.0), about_center)),
        ),
        cpal_table(&[RED]),
    );
    let plain = rasterize_at(&plain, "synthetic:clip-plain", base, [0, 0, 0, 255], 64.0)
        .expect("the plain fill paints");
    let transformed = rasterize_at(
        &transformed,
        "synthetic:clip-transformed",
        base,
        [0, 0, 0, 255],
        64.0,
    )
    .expect("the transformed fill paints");
    assert_eq!(
        (plain.width, plain.height),
        (transformed.width, transformed.height),
        "the transform must not resize the clip region"
    );
    let worst = plain
        .rgba
        .iter()
        .zip(&transformed.rgba)
        .map(|(plain, transformed)| plain.abs_diff(*transformed))
        .max()
        .expect("rasters have pixels");
    assert!(
        worst == 0,
        "the transform reached the clip outline: worst channel delta {worst}"
    );
}

/// A transform inside a `PaintGlyph` must move the gradient with the paint:
/// translating the paint by `dx` is the same graphic as defining the gradient
/// `dx` further along.
#[test]
fn paint_transform_inside_paint_glyph_moves_the_gradient() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    let dx = 120i16;
    let gradient = |shift: i16| {
        paint_linear_gradient(
            bounds.x_min + shift,
            bounds.y_min,
            bounds.x_max + shift,
            bounds.y_min,
            bounds.x_min + shift,
            bounds.y_max,
            &[(0.0, 0), (1.0, 1)],
        )
    };
    let shifted = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &gradient(dx))),
        cpal_table(&[RED, GREEN]),
    );
    let translated = font_with_color_tables(
        colr_v1_table(
            base,
            &paint_glyph(
                base,
                &paint_transform(&gradient(0), [1.0, 0.0, 0.0, 1.0, f32::from(dx), 0.0]),
            ),
        ),
        cpal_table(&[RED, GREEN]),
    );
    let shifted = rasterize_at(
        &shifted,
        "synthetic:gradient-shifted",
        base,
        [0, 0, 0, 255],
        64.0,
    )
    .expect("the shifted gradient paints");
    let translated = rasterize_at(
        &translated,
        "synthetic:gradient-translated",
        base,
        [0, 0, 0, 255],
        64.0,
    )
    .expect("the translated gradient paints");
    assert_eq!(
        (shifted.width, shifted.height),
        (translated.width, translated.height)
    );
    let worst = shifted
        .rgba
        .iter()
        .zip(&translated.rgba)
        .map(|(shifted, translated)| shifted.abs_diff(*translated))
        .max()
        .expect("rasters have pixels");
    assert!(
        worst <= 2,
        "the transform did not reach the gradient: worst channel delta {worst}"
    );
}
