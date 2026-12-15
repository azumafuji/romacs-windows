use super::*;
use romacs_display_protocol::ImageBackgroundPolicy;
use romacs_display_protocol::image::AxisSize::{Exact, Native};

#[test]
fn texture_limits_scale_each_axis_before_clamping_to_one() {
    let limit = MAX_TEXTURE_SIZE;
    assert_eq!(constrain_dimensions(u32::MAX, 1), (limit, 1));
    assert_eq!(constrain_dimensions(1, u32::MAX), (1, limit));
    assert_eq!(constrain_dimensions(u32::MAX, u32::MAX), (limit, limit));
    assert_eq!(
        constrain_dimensions(limit * 2, limit + 1),
        (limit, limit / 2)
    );
    assert_eq!(constrain_dimensions(0, 0), (1, 1));
}

#[test]
fn sixteen_bit_channels_round_to_the_nearest_byte() {
    assert_eq!(rgb16_to_rgb8([0, 128, 129]), [0, 0, 1]);
    assert_eq!(rgb16_to_rgb8([65406, 65407, 65535]), [254, 255, 255]);
}

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const YELLOW: [u8; 4] = [255, 255, 0, 255];
const HALF: [u8; 4] = [255, 0, 255, 128];
const CLEAR: [u8; 4] = [0; 4];
const PIXELS: [[u8; 4]; 6] = [RED, GREEN, BLUE, YELLOW, HALF, CLEAR];
const SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="2">
    <rect width="1" height="1" fill="red"/>
    <rect x="1" width="1" height="1" fill="lime"/>
    <rect x="2" width="1" height="1" fill="blue"/>
    <rect y="1" width="1" height="1" fill="yellow"/>
    <rect x="1" y="1" width="1" height="1" fill="magenta" fill-opacity="0.5"/>
</svg>"#;

fn bitmap_and_svg(
    size: ImageSizeSpec,
    rotation: ImageRotation,
    realization: ImageRealization,
    mask: ImageMaskPolicy,
) -> [DecodedPixels; 2] {
    let colors =
        ImageColorContext::default().with_background_policy(ImageBackgroundPolicy::Transparent);
    let bitmap = NativePixels::raster(3, 2, PIXELS.concat())
        .realize_bitmap(size, rotation, realization, mask)
        .expect("realize bitmap");
    let svg = Decode::decode_svg_data(
        SVG,
        size,
        rotation,
        realization,
        colors,
        mask,
        crate::SvgResourceContext::Isolated,
    )
    .expect("render SVG");
    [bitmap, svg]
}

#[test]
fn turns_move_whole_pixels_and_preserve_continuous_alpha() {
    for (rotation, dimensions, expected) in [
        (ImageRotation::None, (3, 2), PIXELS),
        (
            ImageRotation::Quarter,
            (2, 3),
            [YELLOW, RED, HALF, GREEN, CLEAR, BLUE],
        ),
        (
            ImageRotation::Half,
            (3, 2),
            [CLEAR, HALF, YELLOW, BLUE, GREEN, RED],
        ),
        (
            ImageRotation::ThreeQuarter,
            (2, 3),
            [BLUE, CLEAR, GREEN, HALF, RED, YELLOW],
        ),
    ] {
        for pixels in bitmap_and_svg(
            ImageSizeSpec::default(),
            rotation,
            ImageRealization::default(),
            ImageMaskPolicy::Suppress,
        ) {
            assert_eq!(pixels.geometry.raster().dimensions(), dimensions);
            assert_eq!(pixels.rgba, expected.concat(), "{rotation:?}");
            assert_eq!(pixels.mask, ImageMaskKind::AlphaChannel);
        }
    }
}

#[test]
fn width_sizes_the_upright_image_in_each_coordinate_space() {
    let size = ImageSizeSpec::new(Exact(6), Native);
    let scale = ImageRealization::new(1.0, 2.0, 1.5);
    let render = |rotation| bitmap_and_svg(size, rotation, scale, ImageMaskPolicy::Preserve);
    let upright = render(ImageRotation::None);
    let turned = render(ImageRotation::Quarter);
    // The bitmap is interpolated, while the SVG paints solid blocks.
    assert_eq!(turned[1].rgba[..4], YELLOW);
    for (source, pixels) in upright.into_iter().zip(turned) {
        assert_eq!(pixels.geometry.layout().dimensions(), (4, 6));
        assert_eq!(pixels.geometry.reported().dimensions(), (6, 9));
        assert_eq!(pixels.geometry.raster().dimensions(), (8, 12));
        assert_eq!(pixels.rgba.len(), 8 * 12 * 4);
        for (index, pixel) in pixels.rgba.chunks_exact(4).enumerate() {
            let (x, y) = (index / 8, 7 - index % 8);
            let offset = (y * 12 + x) * 4;
            assert_eq!(pixel, &source.rgba[offset..offset + 4]);
        }
    }
}

#[test]
fn corner_mask_uses_the_source_bitmap_but_the_turned_svg() {
    let [bitmap, svg] = bitmap_and_svg(
        ImageSizeSpec::default(),
        ImageRotation::Quarter,
        ImageRealization::default(),
        ImageMaskPolicy::Heuristic(ImageHeuristicMask::FourCorners),
    );
    // All four corners differ. The first breaks the tie, red before the turn and yellow after.
    assert_eq!(bitmap.mask, ImageMaskKind::Clipping);
    assert_eq!(svg.mask, ImageMaskKind::Clipping);
    assert_eq!([bitmap.rgba[3], bitmap.rgba[7]], [255, 0]);
    assert_eq!([svg.rgba[3], svg.rgba[7]], [0, 255]);
}

#[test]
fn background_color_and_transparency_break_ties_independently() {
    let geometry = realized_geometry(
        ImageNativeExtent::new(2, 2),
        ImageSizeSpec::default(),
        ImageRealization::default(),
    );
    for ([a, b, c, d], transparent) in [
        ([1, 0, 0, 254], false),
        ([0, 1, 254, 0], true),
        ([255, 0, 0, 0], true),
    ] {
        let rgba = [[1, 2, 3, a], [4, 5, 6, b], [4, 5, 6, c], [1, 2, 3, d]].concat();
        let metadata = Decode::metadata_from_rgba(
            geometry,
            &rgba,
            classify_alpha(&rgba),
            ImageEmbeddedMetadata::EMPTY,
        );
        assert_eq!(metadata.background, 0x01_02_03);
        assert_eq!(metadata.background_transparent, transparent);
    }
}

#[test]
fn upright_native_bitmap_clears_a_clipping_mask_in_place() {
    let bitmap = NativePixels::raster(2, 1, [RED, CLEAR].concat());
    let allocation = bitmap.rgba.as_ptr();
    let pixels = bitmap
        .realize_bitmap(
            ImageSizeSpec::default(),
            ImageRotation::None,
            ImageRealization::default(),
            ImageMaskPolicy::Suppress,
        )
        .expect("native pixels");
    assert_eq!(pixels.rgba.as_ptr(), allocation);
    assert_eq!(pixels.mask, ImageMaskKind::None);
    assert_eq!(pixels.rgba[7], 255);
}

#[test]
fn malformed_xpm_and_svg_keep_their_declared_diagnostic() {
    use romacs_display_protocol::image_diagnostic::{ImageDiagnosticSubject, ImageFormatName};

    for (format, bytes) in [
        (
            ImageFormatName::Xpm,
            br#"/* XPM */ "2 1 1 1", "x c red", "x""#.as_slice(),
        ),
        (ImageFormatName::Svg, br#"<svg width="3" height="2">"#),
    ] {
        let subject = ImageDiagnosticSubject::Spec(format!("(image :type {format} :data ...)"));
        let request = SemanticImageRequest {
            source: SemanticImageSource::Data {
                data: EncodedBytes::copy_of(bytes),
                resources: crate::SvgResourceContext::Isolated,
            },
            size: ImageSizeSpec::default(),
            rotation: ImageRotation::Quarter,
            realization: ImageRealization::default(),
            colors: ImageColorContext::default(),
            mask: ImageMaskPolicy::Preserve,
            frame: ImageFrameIndex::new(0),
            sequence: ImageSequenceId::new(1).expect("nonzero sequence"),
            limit: romacs_display_protocol::ImageSizeLimit::UNLIMITED,
            identity: ImageLoadIdentity::new(format.clone(), subject.clone()),
        };
        assert_eq!(
            SemanticImageDecoder::default().decode(request),
            Err(ImageDiagnostic::NotAFormat { format, subject })
        );
    }
}
