//! COLR behavior tested on synthetic color tables added to a real outline
//! fixture.
//!
//! Real color fonts exercise one shape of the spec each; these cover the
//! rules that a font in the wild cannot be relied on to contain: version 0
//! layer records (which the unified painter must still serve), the
//! foreground palette index, palette alpha, a paint graph without any clip
//! box, an unbounded graph, and composite layers.

use super::ColorGlyphRaster;
use super::colr_tables::*;
use super::test_support::{cpal_table, glyph, glyph_bounds, rasterize, rasterize_at};

/// Mean color of pixels with any coverage, in straight alpha.
fn mean_color(raster: &ColorGlyphRaster) -> [f64; 3] {
    let mut sums = [0f64; 3];
    let mut weights = 0f64;
    for pixel in raster.rgba.chunks_exact(4) {
        let weight = f64::from(pixel[3]) / 255.0;
        for channel in 0..3 {
            sums[channel] += f64::from(pixel[channel]) * weight;
        }
        weights += weight;
    }
    assert!(weights > 0.0, "raster has no covered pixels");
    sums.map(|total| total / weights)
}

/// Pixels that are fully covered must hold exactly the top layer's colour:
/// source-over with full coverage replaces the destination outright, so any
/// other value there means the layer order or the colour mapping is wrong.
fn fully_opaque_mismatches(raster: &ColorGlyphRaster, expected: Rgba) -> (usize, usize) {
    let mut opaque = 0;
    let mut mismatched = 0;
    for pixel in raster.rgba.chunks_exact(4) {
        if pixel[3] != 255 {
            continue;
        }
        opaque += 1;
        if (0..3).any(|channel| pixel[channel].abs_diff(expected[channel]) > 2) {
            mismatched += 1;
        }
    }
    (opaque, mismatched)
}

fn assert_close_to(mean: [f64; 3], expected: Rgba, tolerance: f64) {
    for channel in 0..3 {
        let delta = (mean[channel] - f64::from(expected[channel])).abs();
        assert!(
            delta <= tolerance,
            "channel {channel}: mean {mean:?} vs expected {expected:?}"
        );
    }
}
#[test]
fn colrv0_layers_paint_their_palette_colors() {
    let (base, layer_glyph) = (glyph('A'), glyph('H'));
    // The same shape twice, painted over itself: the later layer must win, in
    // palette order.  Overlapping distinct shapes could not distinguish "both
    // layers painted" from "the top layer painted".
    let green_on_top = font_with_color_tables(
        colr_v0_table(base, &[(layer_glyph, 0), (layer_glyph, 1)]),
        cpal_table(&[RED, GREEN]),
    );
    let raster = rasterize_at(
        &green_on_top,
        "synthetic:colrv0",
        base,
        [0, 0, 0, 255],
        96.0,
    )
    .expect("version 0 layer records paint");
    let (opaque, mismatched) = fully_opaque_mismatches(&raster, GREEN);
    assert!(opaque > 20, "only {opaque} fully covered pixels");
    assert_eq!(mismatched, 0, "the top layer must win where it is opaque");

    let red_on_top = font_with_color_tables(
        colr_v0_table(base, &[(layer_glyph, 1), (layer_glyph, 0)]),
        cpal_table(&[RED, GREEN]),
    );
    let raster = rasterize_at(
        &red_on_top,
        "synthetic:colrv0-reversed",
        base,
        [0, 0, 0, 255],
        96.0,
    )
    .expect("version 0 layer records paint in order");
    let (opaque, mismatched) = fully_opaque_mismatches(&raster, RED);
    assert!(opaque > 20, "only {opaque} fully covered pixels");
    assert_eq!(
        mismatched, 0,
        "reversing the layer order must reverse the result"
    );
}

#[test]
fn colrv0_foreground_index_uses_the_text_foreground() {
    let (base, layer) = (glyph('A'), glyph('H'));
    let font = font_with_color_tables(colr_v0_table(base, &[(layer, 0xFFFF)]), cpal_table(&[BLUE]));
    let raster = rasterize(&font, "synthetic:foreground", base, [200, 10, 120, 255])
        .expect("foreground layer paints");
    assert_close_to(mean_color(&raster), [200, 10, 120, 255], 8.0);
}

#[test]
fn colrv0_palette_alpha_multiplies_into_the_raster() {
    let cpal = cpal_table(&[[220, 30, 30, 128]]);
    let (base, layer) = (glyph('A'), glyph('H'));
    let font = font_with_color_tables(colr_v0_table(base, &[(layer, 0)]), cpal);

    let raster = rasterize(&font, "synthetic:alpha", base, [0, 0, 0, 255])
        .expect("translucent layer paints");
    let max_alpha = raster
        .rgba
        .chunks_exact(4)
        .map(|pixel| pixel[3])
        .max()
        .expect("pixels");
    assert!(
        (120..=132).contains(&max_alpha),
        "palette alpha 128 became {max_alpha}"
    );
}

#[test]
fn colrv1_paint_glyph_solid_needs_no_clip_box() {
    let base = glyph('A');
    let font = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &paint_solid(0, 1.0))),
        cpal_table(&[GREEN]),
    );
    let raster = rasterize(&font, "synthetic:colrv1", base, [0, 0, 0, 255])
        .expect("a bounded paint graph paints without a ClipBox");
    assert_close_to(mean_color(&raster), GREEN, 8.0);
}

#[test]
fn unbounded_root_solid_paints_nothing() {
    let base = glyph('A');
    let font = font_with_color_tables(
        colr_v1_table(base, &paint_solid(0, 1.0)),
        cpal_table(&[GREEN]),
    );
    assert_eq!(
        rasterize(&font, "synthetic:unbounded", base, [0, 0, 0, 255]),
        None,
        "an unbounded fill must not render"
    );
}

#[test]
fn paint_composite_source_mode_replaces_the_backdrop() {
    let base = glyph('A');
    let composite = paint_composite(
        &paint_glyph(base, &paint_solid(0, 1.0)),
        1, // CompositeMode::Source
        &paint_glyph(base, &paint_solid(1, 1.0)),
    );
    let font = font_with_color_tables(colr_v1_table(base, &composite), cpal_table(&[RED, GREEN]));
    let raster = rasterize(&font, "synthetic:composite", base, [0, 0, 0, 255])
        .expect("composite layers paint");
    // Source replaces the destination, so no red may survive.
    assert_close_to(mean_color(&raster), GREEN, 8.0);
}

#[test]
fn clip_box_bounds_the_raster() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    let paint = paint_glyph(base, &paint_solid(0, 1.0));
    let unclipped = font_with_color_tables(colr_v1_table(base, &paint), cpal_table(&[RED]));
    // A box over the left half of the block: the artwork must be cut at the
    // box, not merely resized.
    let half = i16::midpoint(bounds.x_min, bounds.x_max);
    let clipped = font_with_color_tables(
        colr_v1_table_with_clip_box(
            base,
            &paint,
            Some((bounds.x_min, bounds.y_min, half, bounds.y_max)),
        ),
        cpal_table(&[RED]),
    );

    let wide = rasterize_at(&unclipped, "synthetic:nobox", base, [0, 0, 0, 255], 64.0)
        .expect("the unclipped fill paints");
    let cut = rasterize_at(&clipped, "synthetic:clipbox", base, [0, 0, 0, 255], 64.0)
        .expect("the clipped fill paints");
    assert!(
        cut.width + 2 <= wide.width / 2 + 4,
        "a half-width clip box left a {} px raster of the {} px one",
        cut.width,
        wide.width
    );
    // The cut edge is still painted: the clip is a bound, not a shrink.
    let last_column: u32 = cut
        .rgba
        .chunks_exact(4)
        .skip((cut.width - 1) as usize)
        .step_by(cut.width as usize)
        .map(|pixel| u32::from(pixel[3]))
        .sum();
    assert!(last_column > 0, "the box's edge must carry ink");
}

#[test]
fn source_over_composite_does_not_erode_edges() {
    // A curved shape: its outline gives the clip mask partial coverage at the
    // rim, which is exactly where a second application of that mask would
    // square the edge alpha.
    let base = glyph('O');
    let invisible = [0, 0, 0, 0];
    // A box whose right edge cuts through the ring's ink at a fractional
    // device position: that is where a second application of the same mask to
    // the composited layer would square the edge coverage.
    let bounds = glyph_bounds('O');
    let clip_box = Some((
        bounds.x_min,
        bounds.y_min,
        bounds.x_min + 3 * (bounds.x_max - bounds.x_min) / 4,
        bounds.y_max,
    ));
    let plain = font_with_color_tables(
        colr_v1_table_with_clip_box(base, &paint_glyph(base, &paint_solid(0, 1.0)), clip_box),
        cpal_table(&[RED, invisible]),
    );
    // The same artwork one PaintComposite deep, over a backdrop that paints
    // nothing: the composited layer's clip was already applied when it was
    // filled, so applying it again would squarely multiply every edge
    // coverage and thin the shape.
    let composited = font_with_color_tables(
        colr_v1_table_with_clip_box(
            base,
            &paint_composite(
                &paint_glyph(base, &paint_solid(1, 1.0)),
                3, // CompositeMode::SourceOver
                &paint_glyph(base, &paint_solid(0, 1.0)),
            ),
            clip_box,
        ),
        cpal_table(&[RED, invisible]),
    );

    let plain_raster = rasterize_at(
        &plain,
        "synthetic:composite-plain",
        base,
        [0, 0, 0, 255],
        96.0,
    )
    .expect("the plain fill paints");
    let composited_raster = rasterize_at(
        &composited,
        "synthetic:composite-layer",
        base,
        [0, 0, 0, 255],
        96.0,
    )
    .expect("the composited fill paints");
    assert!(plain_raster.rgba.chunks_exact(4).any(|pixel| pixel[3] > 0));
    assert_eq!(
        (plain_raster.width, plain_raster.height),
        (composited_raster.width, composited_raster.height)
    );
    let worst = plain_raster
        .rgba
        .iter()
        .zip(&composited_raster.rgba)
        .map(|(plain, composited)| plain.abs_diff(*composited))
        .max()
        .expect("rasters have pixels");
    assert!(
        worst <= 1,
        "compositing eroded the artwork: worst channel delta {worst}"
    );
}

/// Nested `PaintGlyph` clips are a conjunction, and the raster must honor the
/// whole stack: the measurement pass intersects every clip, so painting only
/// the innermost one would over-paint inside the outer clip's hole.
#[test]
fn nested_paint_glyph_clips_intersect() {
    let (base, outer, inner) = (glyph('A'), glyph('O'), glyph(BLOCK));
    // Inner ink covers the outer clip's hole, so an un-intersected stack
    // paints the hole and an intersected one leaves it empty.
    let paint = paint_glyph(outer, &paint_glyph(inner, &paint_solid(0, 1.0)));
    let font = font_with_color_tables(colr_v1_table(base, &paint), cpal_table(&[RED]));
    let raster = rasterize_at(&font, "synthetic:nested-clip", base, [0, 0, 0, 255], 96.0)
        .expect("nested clips paint");

    let sample = |x: u32, y: u32| -> [u8; 4] {
        let index = ((y * raster.width + x) * 4) as usize;
        raster.rgba[index..index + 4].try_into().expect("pixel")
    };
    let (mid_x, mid_y) = (raster.width / 2, raster.height / 2);
    assert_eq!(
        sample(mid_x, mid_y)[3],
        0,
        "the inner fill must not paint inside the outer clip's hole"
    );
    // The ring itself is still painted: its left edge at mid height.
    let ring_left = (0..mid_x)
        .rev()
        .map(|x| sample(x, mid_y))
        .find(|pixel| pixel[3] > 200);
    assert!(
        ring_left.is_some(),
        "the outer clip's own stroke must still be painted"
    );
}

// --- paint graph fidelity regressions ------------------------------------

/// A `PaintGlyph` clip and the fill it bounds are the same path.  Repainting
/// that fill through the clip's own coverage multiplies every antialiased
/// edge by itself, so version 1 artwork would render thinner than the same
/// shape through a version 0 layer record.  One painter serves both versions,
/// so the two rasters must agree exactly.
#[test]
fn paint_glyph_edges_match_version0_layers() {
    let (base, layer) = (glyph('A'), glyph('O'));
    let version0 = font_with_color_tables(colr_v0_table(base, &[(layer, 0)]), cpal_table(&[RED]));
    let version1 = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(layer, &paint_solid(0, 1.0))),
        cpal_table(&[RED]),
    );
    let flat = rasterize_at(&version0, "synthetic:v0-edges", base, [0, 0, 0, 255], 64.0)
        .expect("the version 0 layer paints");
    let painted = rasterize_at(&version1, "synthetic:v1-edges", base, [0, 0, 0, 255], 64.0)
        .expect("the version 1 fill paints");
    assert_eq!((flat.width, flat.height), (painted.width, painted.height));
    let partial = flat
        .rgba
        .chunks_exact(4)
        .filter(|pixel| (1..255).contains(&pixel[3]))
        .count();
    assert!(
        partial > 12,
        "the shape needs antialiased edges for the probe: {partial} partial pixels"
    );
    let worst = flat
        .rgba
        .iter()
        .zip(&painted.rgba)
        .map(|(flat, painted)| flat.abs_diff(*painted))
        .max()
        .expect("rasters have pixels");
    assert!(
        worst <= 2,
        "the clip was applied to its own fill: worst channel delta {worst}"
    );
}

/// The same clip pushed twice around the same fill must not compound: the
/// region it paints is one copy of the outline.
#[test]
fn nested_identical_clips_apply_once() {
    let (base, layer) = (glyph('A'), glyph('O'));
    let once = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(layer, &paint_solid(0, 1.0))),
        cpal_table(&[RED]),
    );
    let twice = font_with_color_tables(
        colr_v1_table(
            base,
            &paint_glyph(layer, &paint_glyph(layer, &paint_solid(0, 1.0))),
        ),
        cpal_table(&[RED]),
    );
    let once = rasterize_at(&once, "synthetic:one-clip", base, [0, 0, 0, 255], 64.0)
        .expect("a single clip paints");
    let twice = rasterize_at(&twice, "synthetic:two-clips", base, [0, 0, 0, 255], 64.0)
        .expect("nested identical clips paint");
    assert_eq!((once.width, once.height), (twice.width, twice.height));
    let worst = once
        .rgba
        .iter()
        .zip(&twice.rgba)
        .map(|(once, twice)| once.abs_diff(*twice))
        .max()
        .expect("rasters have pixels");
    assert!(
        worst <= 2,
        "an identical clip was applied twice: worst channel delta {worst}"
    );
}

/// Spec: a clip box makes the color glyph bounded without inspecting the
/// graph, so a root fill with no shape of its own paints the box.
#[test]
fn clip_box_bounds_a_shapeless_fill() {
    let base = glyph(BLOCK);
    let bounds = glyph_bounds(BLOCK);
    let half = i16::midpoint(bounds.x_min, bounds.x_max);
    let full = font_with_color_tables(
        colr_v1_table(base, &paint_glyph(base, &paint_solid(0, 1.0))),
        cpal_table(&[RED]),
    );
    let boxed = font_with_color_tables(
        colr_v1_table_with_clip_box(
            base,
            &paint_solid(0, 1.0),
            Some((bounds.x_min, bounds.y_min, half, bounds.y_max)),
        ),
        cpal_table(&[RED]),
    );
    let full = rasterize_at(
        &full,
        "synthetic:box-solid-full",
        base,
        [0, 0, 0, 255],
        64.0,
    )
    .expect("the shaped fill paints");
    let cut = rasterize_at(&boxed, "synthetic:box-solid", base, [0, 0, 0, 255], 64.0)
        .expect("the clip box alone bounds the fill, so it must paint");
    let half_width = full.width.cast_signed() / 2;
    assert!(
        (half_width - 3..=half_width + 3).contains(&cut.width.cast_signed()),
        "the box is half the glyph but the raster is {} px of {}",
        cut.width,
        full.width
    );
    assert!(
        cut.rgba.chunks_exact(4).any(|pixel| pixel[3] == 255),
        "the box interior must be filled"
    );
}

/// Spec: an outline with no contours puts an empty clip in force.  Everything
/// inside it must disappear, however far down the graph it sits.
#[test]
fn inkless_clip_hides_its_subgraph() {
    let (base, blank) = (glyph('A'), glyph(' '));
    let font = font_with_color_tables(
        colr_v1_table(
            base,
            &paint_glyph(blank, &paint_glyph(glyph(BLOCK), &paint_solid(0, 1.0))),
        ),
        cpal_table(&[RED]),
    );
    assert_eq!(
        rasterize(&font, "synthetic:inkless-clip", base, [0, 0, 0, 255]),
        None,
        "an empty clip must clip everything away"
    );
}

/// A bare fill after a `pop_clip` has no shape of its own any more.  Nothing
/// bounds it — no clip box and no `PaintGlyph` ancestor — so the color glyph
/// definition is unbounded, and the spec requires the whole glyph not to
/// render, not just the bare fill to be skipped.
#[test]
fn a_bare_layer_fill_has_no_inherited_outline() {
    let (base, layer) = (glyph('A'), glyph('H'));
    let layers = vec![
        paint_glyph(layer, &paint_solid(0, 1.0)),
        paint_solid(1, 1.0),
    ];
    let root = paint_colr_layers(0, 2);
    let unbounded = font_with_color_tables(
        colr_v1_table_with_layers(base, &root, &layers, None),
        cpal_table(&[RED, GREEN]),
    );
    assert_eq!(
        rasterize(&unbounded, "synthetic:stale-outline", base, [0, 0, 0, 255]),
        None,
        "an unbounded color glyph must not render at all"
    );

    // The same graph under a clip box is bounded: the bare fill paints the
    // box, and the second layer covers the first.
    let bounds = glyph_bounds('H');
    let bounded = font_with_color_tables(
        colr_v1_table_with_layers(
            base,
            &root,
            &layers,
            Some((bounds.x_min, bounds.y_min, bounds.x_max, bounds.y_max)),
        ),
        cpal_table(&[RED, GREEN]),
    );
    let raster = rasterize(&bounded, "synthetic:boxed-layers", base, [0, 0, 0, 255])
        .expect("a boxed layer list paints");
    assert_close_to(mean_color(&raster), GREEN, 8.0);
}

/// Spec format 32: `COMPOSITE_SRC_IN` is bounded when *either* operand is, so
/// an unbounded backdrop must still paint: it fills the surface under the
/// source, and source-in keeps the artwork.  Skipping the unbounded fill
/// would leave the destination transparent and erase the composite's result.
#[test]
fn composite_src_in_paints_its_unbounded_backdrop() {
    let base = glyph('A');
    let composite = paint_composite(
        &paint_solid(0, 1.0),                     // backdrop: red, unbounded
        5,                                        // CompositeMode::SourceIn
        &paint_glyph(base, &paint_solid(1, 1.0)), // source: bounded green A
    );
    let font = font_with_color_tables(colr_v1_table(base, &composite), cpal_table(&[RED, GREEN]));
    let raster = rasterize(&font, "synthetic:composite-src-in", base, [0, 0, 0, 255])
        .expect("a bounded composite paints");
    let painted = raster.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
    assert!(
        painted > 100,
        "source-in of a full-surface backdrop must keep the source's ink, got {painted} painted pixels"
    );
    // The backdrop's alpha is one everywhere, so source-in is the source
    // itself: every covered pixel is the source colour, at its own coverage.
    assert_close_to(mean_color(&raster), GREEN, 8.0);
}

/// Spec format 32: `COMPOSITE_CLEAR` is always bounded, but clearing over
/// nothing observable leaves nothing to show, and the glyph measures empty.
#[test]
fn composite_clear_over_unbounded_fills_measures_empty() {
    let base = glyph('A');
    let composite = paint_composite(
        &paint_solid(0, 1.0),
        0, // CompositeMode::Clear
        &paint_solid(1, 1.0),
    );
    let font = font_with_color_tables(colr_v1_table(base, &composite), cpal_table(&[RED, GREEN]));
    assert_eq!(
        rasterize(&font, "synthetic:composite-clear", base, [0, 0, 0, 255]),
        None,
        "a clear with no bounded content shows nothing"
    );
}

/// A legal graph can fan out exponentially through the one `LayerList`;
/// ttf-parser bounds recursion depth and cycles but not the number of visits,
/// so the recorder has to stop instead of allocating millions of steps.
#[test]
fn layer_fan_out_is_capped() {
    /// `leaves` fills, then `levels` `PaintColrLayers`, each referencing
    /// every layer before it.  Nothing repeats on a path, so the graph is
    /// legal; the visit count doubles per level.
    fn fan_out(leaves: usize, levels: usize) -> (Vec<Vec<u8>>, Vec<u8>) {
        let mut layers: Vec<Vec<u8>> = (0..leaves)
            .map(|_| paint_glyph(glyph(BLOCK), &paint_solid(0, 1.0)))
            .collect();
        for _ in 0..levels {
            layers.push(paint_colr_layers(
                0,
                u8::try_from(layers.len()).expect("layer count"),
            ));
        }
        let root = paint_colr_layers(u32::try_from(layers.len()).expect("layer count") - 1, 1);
        (layers, root)
    }

    let base = glyph('A');
    let (layers, root) = fan_out(3, 7);
    let modest = font_with_color_tables(
        colr_v1_table_with_layers(base, &root, &layers, None),
        cpal_table(&[RED]),
    );
    assert!(
        rasterize_at(
            &modest,
            "synthetic:fan-out-small",
            base,
            [0, 0, 0, 255],
            8.0
        )
        .is_some(),
        "a graph below the cap must keep painting"
    );

    let (layers, root) = fan_out(3, 20);
    let exploded = font_with_color_tables(
        colr_v1_table_with_layers(base, &root, &layers, None),
        cpal_table(&[RED]),
    );
    assert_eq!(
        rasterize_at(
            &exploded,
            "synthetic:fan-out-big",
            base,
            [0, 0, 0, 255],
            8.0
        ),
        None,
        "a graph past the cap must be dropped, not allocated"
    );
}

/// Nested transforms can push device coordinates far past `i32`; the
/// measurement must reject such a glyph instead of overflowing.
#[test]
fn huge_transforms_do_not_overflow_the_measurement() {
    let base = glyph(BLOCK);
    let huge = paint_transform(
        &paint_transform(
            &paint_glyph(base, &paint_solid(0, 1.0)),
            [32000.0, 0.0, 0.0, 32000.0, -32000.0, -32000.0],
        ),
        [32000.0, 0.0, 0.0, 32000.0, 0.0, 0.0],
    );
    let font = font_with_color_tables(colr_v1_table(base, &huge), cpal_table(&[RED]));
    assert_eq!(
        rasterize(&font, "synthetic:huge-transform", base, [0, 0, 0, 255]),
        None,
        "a glyph scaled past the size cap must not render"
    );
}

/// A non-source-over composite is clipped by its contents, not by a second
/// application of the clip mask at composite time: the composited artwork
/// must have the same edges as the plain fill.
#[test]
fn non_source_over_composites_do_not_erode_edges() {
    let base = glyph('O');
    let invisible = [0, 0, 0, 0];
    let bounds = glyph_bounds('O');
    // The box's right edge must cut through the ring's ink: a box edge over
    // the counter would show no coverage anywhere and mask nothing.
    let clip_box = Some((
        bounds.x_min,
        bounds.y_min,
        bounds.x_min + 3 * (bounds.x_max - bounds.x_min) / 4,
        bounds.y_max,
    ));
    let plain = font_with_color_tables(
        colr_v1_table_with_clip_box(base, &paint_glyph(base, &paint_solid(0, 1.0)), clip_box),
        cpal_table(&[RED, invisible]),
    );
    let composited = font_with_color_tables(
        colr_v1_table_with_clip_box(
            base,
            &paint_composite(
                &paint_glyph(base, &paint_solid(1, 1.0)),
                1, // CompositeMode::Source
                &paint_glyph(base, &paint_solid(0, 1.0)),
            ),
            clip_box,
        ),
        cpal_table(&[RED, invisible]),
    );
    let plain = rasterize_at(&plain, "synthetic:source-plain", base, [0, 0, 0, 255], 96.0)
        .expect("the plain fill paints");
    let composited = rasterize_at(
        &composited,
        "synthetic:source-layer",
        base,
        [0, 0, 0, 255],
        96.0,
    )
    .expect("the composited fill paints");
    assert_eq!(
        (plain.width, plain.height),
        (composited.width, composited.height)
    );
    let worst = plain
        .rgba
        .iter()
        .zip(&composited.rgba)
        .map(|(plain, composited)| plain.abs_diff(*composited))
        .max()
        .expect("rasters have pixels");
    assert!(
        worst <= 2,
        "source compositing eroded the artwork: worst channel delta {worst}"
    );
}

/// Porter-Duff: a source-atop output is confined to the backdrop's opaque
/// region, so a bounded backdrop bounds it even when the source is a bare
/// fill.  The format-32 fallback would reject this graph outright.
#[test]
fn composite_source_atop_is_bounded_by_its_backdrop() {
    let base = glyph('A');
    let composite = paint_composite(
        &paint_glyph(base, &paint_solid(0, 1.0)), // backdrop: bounded red A
        9,                                        // CompositeMode::SourceAtop
        &paint_solid(1, 1.0),                     // source: unbounded green
    );
    let font = font_with_color_tables(colr_v1_table(base, &composite), cpal_table(&[RED, GREEN]));
    let raster = rasterize(&font, "synthetic:composite-src-atop", base, [0, 0, 0, 255])
        .expect("a backdrop-bounded source-atop paints");
    let painted = raster.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
    assert!(
        painted > 100,
        "source-atop must keep the backdrop's ink, got {painted} painted pixels"
    );
    assert_close_to(mean_color(&raster), GREEN, 8.0);
}

/// The mirror: a destination-atop output is confined to the source's opaque
/// region, so a bounded source bounds it despite a bare-fill backdrop.
#[test]
fn composite_destination_atop_is_bounded_by_its_source() {
    let base = glyph('A');
    let composite = paint_composite(
        &paint_solid(0, 1.0),                     // backdrop: unbounded red
        10,                                       // CompositeMode::DestinationAtop
        &paint_glyph(base, &paint_solid(1, 1.0)), // source: bounded green A
    );
    let font = font_with_color_tables(colr_v1_table(base, &composite), cpal_table(&[RED, GREEN]));
    let raster = rasterize(&font, "synthetic:composite-dest-atop", base, [0, 0, 0, 255])
        .expect("a source-bounded destination-atop paints");
    let painted = raster.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
    assert!(
        painted > 100,
        "destination-atop must keep the source's shape, got {painted} painted pixels"
    );
    assert_close_to(mean_color(&raster), RED, 8.0);
}
