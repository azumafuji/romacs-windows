//! Paint records for synthetic COLR tables.

use super::test_support::fixture_with_tables;

pub(super) type Rgba = [u8; 4];

pub(super) const RED: Rgba = [220, 30, 30, 255];
pub(super) const GREEN: Rgba = [30, 200, 60, 255];
pub(super) const BLUE: Rgba = [40, 60, 230, 255];
pub(super) const YELLOW: Rgba = [240, 220, 40, 255];

/// A filled rectangle: gradient sampling needs ink at every probe angle.
pub(super) const BLOCK: char = '\u{2588}';

/// Add synthetic color tables to the outline fixture.
pub(super) fn font_with_color_tables(colr: Vec<u8>, cpal: Vec<u8>) -> Vec<u8> {
    fixture_with_tables(&[(b"COLR", colr), (b"CPAL", cpal)])
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the fixture encodes rounded, saturating signed fixed-point words"
)]
fn fixed(value: f32, units: f64) -> i32 {
    (f64::from(value) * units).round() as i32
}

fn f2dot14(value: f32) -> i16 {
    let encoded = fixed(value, 16_384.0).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    i16::try_from(encoded).expect("clamped F2DOT14")
}

fn offset24(value: u32) -> [u8; 3] {
    let [high, a, b, c] = value.to_be_bytes();
    assert_eq!(high, 0, "offset exceeds 24 bits");
    [a, b, c]
}

fn table_size(bytes: &[u8]) -> u32 {
    u32::try_from(bytes.len()).expect("fixture table size")
}

/// Version 0 `COLR` with one base glyph. Layers are (glyph id, palette index).
pub(super) fn colr_v0_table(base: u16, layers: &[(u16, u16)]) -> Vec<u8> {
    let count = u16::try_from(layers.len()).expect("layer count");
    let base_records_offset = 14u32;
    let layer_records_offset = base_records_offset + 6;
    let mut table = Vec::new();
    table.extend_from_slice(&0u16.to_be_bytes()); // version
    table.extend_from_slice(&1u16.to_be_bytes()); // numBaseGlyphRecords
    table.extend_from_slice(&base_records_offset.to_be_bytes());
    table.extend_from_slice(&layer_records_offset.to_be_bytes());
    table.extend_from_slice(&count.to_be_bytes()); // numLayerRecords
    table.extend_from_slice(&base.to_be_bytes());
    table.extend_from_slice(&0u16.to_be_bytes()); // firstLayerIndex
    table.extend_from_slice(&count.to_be_bytes());
    for (glyph, palette) in layers {
        table.extend_from_slice(&glyph.to_be_bytes());
        table.extend_from_slice(&palette.to_be_bytes());
    }
    table
}

/// Version 1 `COLR` with one base glyph whose root paint table is `paint`.
pub(super) fn colr_v1_table(base: u16, paint: &[u8]) -> Vec<u8> {
    colr_v1_table_with_clip_box(base, paint, None)
}

/// Version 1 `COLR`, optionally carrying a `ClipList` whose single `ClipBox`
/// covers `base`.
///
/// The clip box is a bounding box: content outside it must not render, and it
/// is the one clip ancestor that stays active across a whole composite's
/// layers.
pub(super) fn colr_v1_table_with_clip_box(
    base: u16,
    paint: &[u8],
    clip_box: Option<(i16, i16, i16, i16)>,
) -> Vec<u8> {
    colr_v1_table_full(base, paint, None, clip_box)
}

/// Version 1 `COLR` with a `LayerList` holding `layers`, for paint graphs the
/// root reaches through `PaintColrLayers`.
pub(super) fn colr_v1_table_with_layers(
    base: u16,
    paint: &[u8],
    layers: &[Vec<u8>],
    clip_box: Option<(i16, i16, i16, i16)>,
) -> Vec<u8> {
    colr_v1_table_full(base, paint, Some(layers), clip_box)
}

/// A `LayerList` with `layers` as paint tables, offsets from the list start.
fn layer_list_bytes(layers: &[Vec<u8>]) -> Vec<u8> {
    let mut list = Vec::new();
    let count = u32::try_from(layers.len()).expect("layer count");
    list.extend_from_slice(&count.to_be_bytes());
    let mut offset = 4 + 4 * count;
    for layer in layers {
        list.extend_from_slice(&offset.to_be_bytes());
        offset += table_size(layer);
    }
    for layer in layers {
        list.extend_from_slice(layer);
    }
    list
}

fn colr_v1_table_full(
    base: u16,
    paint: &[u8],
    layers: Option<&[Vec<u8>]>,
    clip_box: Option<(i16, i16, i16, i16)>,
) -> Vec<u8> {
    let base_glyph_list_offset = 34u32;
    let list_header = 4 + 6; // count + one BaseGlyphPaintRecord
    let layer_list = layers.map(layer_list_bytes);
    let paint_end = base_glyph_list_offset + list_header + table_size(paint);
    let layer_list_offset = if layer_list.is_some() { paint_end } else { 0 };
    let table_end = paint_end + layer_list.as_deref().map_or(0, table_size);
    // A non-zero offset with no ClipList behind it makes ttf-parser reject the
    // whole table, so the field stays zero when there is nothing to point at.
    let clip_list_offset = if clip_box.is_some() { table_end } else { 0 };
    let mut table = Vec::new();
    table.extend_from_slice(&1u16.to_be_bytes()); // version
    table.extend_from_slice(&0u16.to_be_bytes()); // numBaseGlyphRecords
    table.extend_from_slice(&0u32.to_be_bytes()); // baseGlyphRecordsOffset
    table.extend_from_slice(&0u32.to_be_bytes()); // layerRecordsOffset
    table.extend_from_slice(&0u16.to_be_bytes()); // numLayerRecords
    table.extend_from_slice(&base_glyph_list_offset.to_be_bytes());
    table.extend_from_slice(&layer_list_offset.to_be_bytes());
    table.extend_from_slice(&clip_list_offset.to_be_bytes());
    table.extend_from_slice(&0u32.to_be_bytes()); // varIndexMapOffset
    table.extend_from_slice(&0u32.to_be_bytes()); // itemVariationStoreOffset
    table.extend_from_slice(&1u32.to_be_bytes()); // numBaseGlyphPaintRecords
    table.extend_from_slice(&base.to_be_bytes());
    table.extend_from_slice(&list_header.to_be_bytes()); // paint, from the list start
    table.extend_from_slice(paint);
    if let Some(layer_list) = layer_list {
        table.extend_from_slice(&layer_list);
    }
    if let Some((x_min, y_min, x_max, y_max)) = clip_box {
        table.push(1); // ClipList format
        table.extend_from_slice(&1u32.to_be_bytes()); // numClips
        table.extend_from_slice(&base.to_be_bytes()); // startGlyphID
        table.extend_from_slice(&base.to_be_bytes()); // endGlyphID
        table.extend_from_slice(&offset24(5 + 7)); // ClipBox, from the ClipList start
        table.push(1); // ClipBox format 1 (static)
        for value in [x_min, y_min, x_max, y_max] {
            table.extend_from_slice(&value.to_be_bytes());
        }
    }
    table
}

pub(super) fn paint_solid(palette_index: u16, alpha: f32) -> Vec<u8> {
    let mut paint = vec![2u8];
    paint.extend_from_slice(&palette_index.to_be_bytes());
    paint.extend_from_slice(&f2dot14(alpha).to_be_bytes());
    paint
}

/// Format 10: the glyph outline becomes the clip region for `child`.
pub(super) fn paint_glyph(glyph: u16, child: &[u8]) -> Vec<u8> {
    const HEADER: u32 = 1 + 3 + 2;
    let mut paint = vec![10u8];
    paint.extend_from_slice(&offset24(HEADER));
    paint.extend_from_slice(&glyph.to_be_bytes());
    paint.extend_from_slice(child);
    paint
}

fn append_color_line(paint: &mut Vec<u8>, stops: &[(f32, u16)]) {
    paint.push(0); // extend: pad
    paint.extend_from_slice(
        &u16::try_from(stops.len())
            .expect("stop count")
            .to_be_bytes(),
    );
    for (offset, palette_index) in stops {
        paint.extend_from_slice(&f2dot14(*offset).to_be_bytes());
        paint.extend_from_slice(&palette_index.to_be_bytes());
        paint.extend_from_slice(&f2dot14(1.0).to_be_bytes());
    }
}

/// Format 4: a linear gradient along p0 -> p1, projected along p0p2.
pub(super) fn paint_linear_gradient(
    x0: i16,
    y0: i16,
    x1: i16,
    y1: i16,
    x2: i16,
    y2: i16,
    stops: &[(f32, u16)],
) -> Vec<u8> {
    const HEADER: u32 = 1 + 3 + 12;
    let mut paint = vec![4u8];
    paint.extend_from_slice(&offset24(HEADER));
    for value in [x0, y0, x1, y1, x2, y2] {
        paint.extend_from_slice(&value.to_be_bytes());
    }
    append_color_line(&mut paint, stops);
    paint
}

/// Format 8: a sweep gradient around `center`, in counter-clockwise degrees
/// from +x in the design grid, as the spec defines them.
///
/// The spec stores degrees biased by 180 ("add 1.0 and multiply by 180° to
/// retrieve counter-clockwise degrees"), and the builder takes the degrees so
/// tests cannot repeat the mistake of encoding them raw.
pub(super) fn paint_sweep_gradient(
    center_x: i16,
    center_y: i16,
    start_degrees: f32,
    end_degrees: f32,
    stops: &[(f32, u16)],
) -> Vec<u8> {
    const HEADER: u32 = 1 + 3 + 8;
    let mut paint = vec![8u8];
    paint.extend_from_slice(&offset24(HEADER));
    for value in [center_x, center_y] {
        paint.extend_from_slice(&value.to_be_bytes());
    }
    for degrees in [start_degrees, end_degrees] {
        paint.extend_from_slice(&f2dot14(degrees / 180.0 - 1.0).to_be_bytes());
    }
    append_color_line(&mut paint, stops);
    paint
}

/// Format 1: the layer list range is painted bottom-up.
pub(super) fn paint_colr_layers(first_layer_index: u32, layers_count: u8) -> Vec<u8> {
    let mut paint = vec![1u8];
    paint.push(layers_count);
    paint.extend_from_slice(&first_layer_index.to_be_bytes());
    paint
}

/// Format 12: an affine transform applied to `child`. Matrix values are
/// 16.16 fixed point, in the order xx, yx, xy, yy, dx, dy.
pub(super) fn paint_transform(child: &[u8], matrix: [f32; 6]) -> Vec<u8> {
    const HEADER: u32 = 1 + 3 + 3;
    const MATRIX: u32 = 24;
    let mut paint = vec![12u8];
    paint.extend_from_slice(&offset24(HEADER + MATRIX)); // child, after the matrix
    paint.extend_from_slice(&offset24(HEADER)); // Affine2x3
    for value in matrix {
        let fixed = fixed(value, 65_536.0);
        paint.extend_from_slice(&fixed.to_be_bytes());
    }
    paint.extend_from_slice(child);
    paint
}

/// Format 32: `backdrop` painted first, then `source` combined with `mode`.
pub(super) fn paint_composite(backdrop: &[u8], mode: u8, source: &[u8]) -> Vec<u8> {
    const HEADER: u32 = 1 + 3 + 1 + 3;
    let mut paint = vec![32u8];
    paint.extend_from_slice(&offset24(HEADER + table_size(backdrop)));
    paint.push(mode);
    paint.extend_from_slice(&offset24(HEADER));
    paint.extend_from_slice(backdrop);
    paint.extend_from_slice(source);
    paint
}
