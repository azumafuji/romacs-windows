use super::*;
use crate::image_probe::{ImageProbeSource, probe_image_layout};
use crate::image_sequence::ImageSequenceCache;
use romacs_display_protocol::image::EncodedBytes;
use romacs_display_protocol::image_diagnostic::{ImageDiagnostic, ImageLoadIdentity};
use romacs_display_protocol::{
    AxisSize, ImageColorContext, ImageFrameDelay,
    ImageFrameIndex, ImageHeuristicMask, ImageIntrinsicExtent, ImageMaskKind, ImageMaskPolicy,
    ImageNativeExtent, ImageRealization, ImageRotation, ImageSequenceId, ImageSequenceRetirement,
    ImageSizeSpec, ResolvedImageGeometry,
};
use romacs_imaging::decode::*;
use std::io::Cursor;
use std::sync::Arc;

/// A finished decode, as the tests below inspect it.
struct DecodedImage {
    geometry: ResolvedImageGeometry,
    data: Vec<u8>,
    metadata: ImageMetadata,
}

fn decoded_image(pixels: DecodedPixels) -> DecodedImage {
    let metadata =
        Decode::metadata_from_rgba(pixels.geometry, &pixels.rgba, pixels.mask, pixels.embedded);
    DecodedImage {
        geometry: pixels.geometry,
        data: pixels.rgba,
        metadata,
    }
}

/// The production decoder chain, with an isolated resource context and a
/// fresh sequence cache.
fn decode_pixels(
    data: &[u8],
    size: ImageSizeSpec,
    rotation: ImageRotation,
    colors: ImageColorContext,
    realization: ImageRealization,
    frame: ImageFrameIndex,
) -> Option<DecodedPixels> {
    Decode::decode_data(
        EncodedBytes::copy_of(data),
        size,
        rotation,
        colors,
        realization,
        ImageMaskPolicy::Preserve,
        frame,
        crate::svg::SvgResourceContext::Isolated,
        &ImageSequenceCache::new(),
        ImageSequenceId::new(1).expect("non-zero test sequence"),
    )
}

fn decode_data_with_metadata(
    data: &[u8],
    size: ImageSizeSpec,
    rotation: ImageRotation,
    fg_bg: (u32, u32),
) -> Option<DecodedImage> {
    decode_data_with_metadata_at_scale(data, size, rotation, fg_bg, 1.0)
}

fn decode_data_with_metadata_for_frame(data: &[u8], frame: ImageFrameIndex) -> Option<DecodedImage> {
    let pixels = decode_pixels(
        data,
        ImageSizeSpec::default(),
        ImageRotation::None,
        ImageColorContext::default(),
        ImageRealization::default(),
        frame,
    )?;
    Some(decoded_image(pixels))
}

fn decode_data_with_metadata_at_scale(
    data: &[u8],
    size: ImageSizeSpec,
    rotation: ImageRotation,
    fg_bg: (u32, u32),
    raster_scale: f32,
) -> Option<DecodedImage> {
    decode_data_with_metadata_at_realization(data, size, rotation, fg_bg, 1.0, raster_scale)
}

fn decode_data_with_metadata_at_realization(
    data: &[u8],
    size: ImageSizeSpec,
    rotation: ImageRotation,
    fg_bg: (u32, u32),
    layout_scale: f32,
    device_scale: f32,
) -> Option<DecodedImage> {
    // Convenience path: layout already equals image-pixel space.
    decode_data_with_metadata_at_full_realization(
        data,
        size,
        rotation,
        fg_bg,
        ImageRealization::with_device_scale(layout_scale, device_scale),
    )
}

fn decode_data_with_metadata_at_full_realization(
    data: &[u8],
    size: ImageSizeSpec,
    rotation: ImageRotation,
    fg_bg: (u32, u32),
    realization: ImageRealization,
) -> Option<DecodedImage> {
    let pixels = decode_pixels(
        data,
        size,
        rotation,
        ImageColorContext::from_pixels(fg_bg.0, fg_bg.1),
        realization,
        ImageFrameIndex::default(),
    )?;
    Some(decoded_image(pixels))
}

fn query_data_intrinsic_extent(data: &[u8]) -> Option<ImageIntrinsicExtent> {
    crate::image_probe::probe_intrinsic_extent(ImageProbeSource::Data(data))
        .or_else(|| crate::svg::query_intrinsic_extent(data))
}

/// Header-only dimensions as a bounding integer extent.
fn query_data_dimensions(data: &[u8]) -> Option<ImageNativeExtent> {
    query_data_intrinsic_extent(data).map(|intrinsic| {
        let (width, height) = intrinsic.dimensions();
        ImageNativeExtent::new(width.ceil() as u32, height.ceil() as u32)
    })
}

#[test]
fn toolbar_svg_keeps_alpha_and_symbolic_foreground_without_recoloring_artwork() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="1"><rect width="1" height="1" fill="currentColor"/><rect x="1" width="1" height="1" fill="#123456"/></svg>"##;
    let pixels = decode_toolbar_pixels(data);
    assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
    assert_eq!(&pixels[4..8], &[0x12, 0x34, 0x56, 255]);
    assert_eq!(&pixels[8..12], &[0, 0, 0, 0]);
}

#[test]
fn toolbar_xbm_set_bits_use_foreground_and_unset_bits_are_transparent() {
    let data = b"#define icon_width 2\n#define icon_height 1\nstatic unsigned char icon_bits[] = { 0x01 };";
    assert_eq!(decode_toolbar_pixels(data), [255, 0, 0, 255, 0, 0, 0, 0]);
}

#[test]
fn toolbar_xpm_keeps_intrinsic_colors_and_transparency() {
    let data = br##"/* XPM */
static char *icon[] = {
"2 1 2 1",
". c #123456",
"  c None",
". "};"##;
    assert_eq!(
        decode_toolbar_pixels(data),
        [0x12, 0x34, 0x56, 255, 0, 0, 0, 0]
    );
}

#[test]
fn toolbar_png_keeps_intrinsic_colors_and_alpha() {
    let pixels = vec![0x12, 0x34, 0x56, 255, 0, 0, 255, 128, 0, 0, 0, 0];
    let data = png_bytes(pixels.clone(), 3, 1);
    assert_eq!(decode_toolbar_pixels(&data), pixels);
}

fn decode_toolbar_pixels(data: &[u8]) -> Vec<u8> {
    let pixels = decode_pixels(
        data,
        ImageSizeSpec::default(),
        ImageRotation::None,
        ImageColorContext::from_pixels(0xff_00_00, 0xab_cd_ef)
            .with_background_policy(romacs_display_protocol::ImageBackgroundPolicy::Transparent),
        ImageRealization::with_device_scale(1.0, 1.0),
        ImageFrameIndex::default(),
    )
    .expect("decode toolbar SVG");
    // Return the public decoder result's unpremultiplied RGBA payload.
    decoded_image(pixels).data
}

fn png_bytes(pixels: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_raw(width, height, pixels).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn encoded_image_bytes(format: image::ImageFormat) -> Vec<u8> {
    let image = image::RgbaImage::from_raw(1, 1, vec![0x12, 0x34, 0x56, 0xff]).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

fn animated_gif_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        let frames = [
            image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 1, image::Rgba([0xff, 0, 0, 0xff])),
                0,
                0,
                image::Delay::from_numer_denom_ms(20, 1),
            ),
            image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 1, image::Rgba([0, 0xff, 0, 0xff])),
                0,
                0,
                image::Delay::from_numer_denom_ms(40, 1),
            ),
        ];
        encoder.encode_frames(frames).unwrap();
    }
    bytes
}

fn semantic_request(data: Vec<u8>) -> SemanticImageRequest {
    SemanticImageRequest {
        source: SemanticImageSource::Data {
            data: EncodedBytes::new(data),
            resources: crate::svg::SvgResourceContext::Isolated,
        },
        size: Default::default(),
        rotation: Default::default(),
        realization: Default::default(),
        colors: Default::default(),
        mask: Default::default(),
        frame: Default::default(),
        sequence: ImageSequenceId::new(1).unwrap(),
        limit: romacs_display_protocol::ImageSizeLimit::UNLIMITED,
        identity: ImageLoadIdentity::unspecified(),
    }
}

#[test]
fn png_intrinsic_binary_alpha_is_not_a_clipping_bitmap() {
    let decoder = SemanticImageDecoder::default();
    for alphas in [[0, 0, 0, 0], [0, 255, 0, 255]] {
        let rgba: Vec<u8> = alphas
            .into_iter()
            .flat_map(|alpha| [0x12, 0x34, 0x56, alpha])
            .collect();
        for policy in [ImageMaskPolicy::Preserve, ImageMaskPolicy::Suppress] {
            let mut request = semantic_request(png_bytes(rgba.clone(), 2, 2));
            request.mask = policy;
            let decoded = decoder.decode_pixels(request).unwrap();
            assert_eq!(decoded.metadata().mask, ImageMaskKind::AlphaChannel);
            assert_eq!(decoded.metadata().background, 0x12_34_56);
            assert!(decoded.metadata().background_transparent);
            assert_eq!(decoded.data.as_slice(), rgba.as_slice());
        }
    }
}

#[test]
fn semantic_decoder_completes_masks_and_background_from_real_pixels() {
    let decoder = SemanticImageDecoder::default();
    for (alpha, mask, transparent) in [
        (255, ImageMaskKind::None, false),
        (0, ImageMaskKind::AlphaChannel, true),
        (128, ImageMaskKind::AlphaChannel, false),
    ] {
        let bytes = png_bytes([0x12, 0x34, 0x56, alpha].repeat(4), 2, 2);
        let result = decoder.decode(semantic_request(bytes)).unwrap();
        assert_eq!(result.layout.dimensions(), (2, 2));
        assert_eq!(result.background, 0x12_34_56);
        assert_eq!(result.background_transparent, transparent);
        assert_eq!(result.mask, mask);
    }
    let mut request = semantic_request(png_bytes([0x12, 0x34, 0x56, 0].repeat(4), 2, 2));
    request.mask = ImageMaskPolicy::Suppress;
    assert_eq!(
        decoder.decode(request).unwrap().mask,
        ImageMaskKind::AlphaChannel
    );
    let mut request = semantic_request(png_bytes([0x12, 0x34, 0x56, 255].repeat(4), 2, 2));
    request.mask = ImageMaskPolicy::Heuristic(ImageHeuristicMask::FourCorners);
    let result = decoder.decode(request).unwrap();
    assert_eq!(result.mask, ImageMaskKind::Clipping);
    assert!(result.background_transparent);
}

/// An RGB raster of `width` x `height` whose pixels vary along both axes.
fn varying_rgb(width: u32, height: u32) -> image::RgbImage {
    image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8]))
}

/// Large sources (over four megapixels) decode whole through the `image`
/// crate and realize onto the texture-clamped raster, PNG and baseline JPEG
/// alike.
#[test]
fn semantic_decoder_realizes_large_png_and_jpeg_whole() {
    let source = varying_rgb(5000, 1000);
    let mut png = Cursor::new(Vec::new());
    source.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&source)
        .unwrap();
    let decoder = SemanticImageDecoder::default();
    for (format, bytes) in [("png", png.into_inner()), ("jpeg", jpeg)] {
        let decoded = decoder.decode_pixels(semantic_request(bytes)).unwrap();
        let (width, height) = decoded.geometry.raster().dimensions();
        assert_eq!((width, height), (4096, 819), "{format} clamps to the texture limit");
        assert_eq!(decoded.data.len(), (width * height * 4) as usize, "{format}");
        assert_eq!(decoded.metadata.mask, ImageMaskKind::None, "{format}");
    }
}

/// A progressive JPEG over four megapixels decodes to the colours it was
/// encoded from, through the crates.io `zune-jpeg` that `image` decodes with.
#[test]
fn semantic_decoder_decodes_a_large_progressive_jpeg_to_its_colours() {
    let (width, height) = (2200_u32, 2000_u32);
    let colour = |x: u32, y: u32| [(x * 255 / width) as u8, (y * 255 / height) as u8, 0x80];
    let rgb: Vec<u8> = (0..height).flat_map(|y| (0..width).flat_map(move |x| colour(x, y))).collect();
    let mut bytes = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, 95);
    encoder.set_progressive(true);
    encoder
        .encode(&rgb, width as u16, height as u16, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    assert!(bytes.windows(2).any(|marker| marker == [0xff, 0xc2]), "a progressive (SOF2) frame");

    let decoded = SemanticImageDecoder::default()
        .decode_pixels(semantic_request(bytes))
        .unwrap();
    assert_eq!(decoded.geometry.raster().dimensions(), (width, height));
    assert_eq!(decoded.metadata.mask, ImageMaskKind::None);
    let mut total_error = 0_u64;
    for (index, (pixel, source)) in decoded.data.chunks_exact(4).zip(rgb.chunks_exact(3)).enumerate() {
        assert_eq!(pixel[3], 255);
        for channel in 0..3 {
            let error = pixel[channel].abs_diff(source[channel]);
            assert!(error <= 8, "pixel {index} channel {channel}: {pixel:?} vs {source:?}");
            total_error += u64::from(error);
        }
    }
    let mean = total_error as f64 / f64::from(width * height * 3);
    assert!(mean < 1.5, "mean channel error {mean}");
}

#[test]
fn semantic_decoder_completes_animation_metadata_and_retires_sequences() {
    let decoder = SemanticImageDecoder::default();
    let mut request = semantic_request(animated_gif_bytes());
    request.frame = ImageFrameIndex::new(1);
    let result = decoder.decode(request).unwrap();
    assert_eq!(result.background, 0x00_ff_00);
    assert_eq!(result.embedded.frame_count(), Some(2));
    assert_eq!(
        result.embedded.frame_delay(),
        Some(ImageFrameDelay::milliseconds(40, 1).unwrap())
    );
    assert!(decoder.cached_size_bytes() > 0);
    decoder.retire(ImageSequenceRetirement::One(
        ImageSequenceId::new(1).unwrap(),
    ));
    assert_eq!(decoder.cached_size_bytes(), 0);
    let mut request = semantic_request(animated_gif_bytes());
    request.sequence = ImageSequenceId::new(2).unwrap();
    request.frame = ImageFrameIndex::new(2);
    assert!(decoder.decode(request).is_err());
}

#[test]
fn semantic_decoder_retirement_fences_jobs_reserved_before_decode() {
    let decoder = SemanticImageDecoder::default();
    let sequence = ImageSequenceId::new(1).unwrap();
    let queued = decoder.reserve_sequence(sequence);
    decoder.retire(ImageSequenceRetirement::One(sequence));
    assert!(
        decoder
            .decode(semantic_request(animated_gif_bytes()))
            .is_ok()
    );
    assert_eq!(
        decoder.cached_size_bytes(),
        0,
        "queued work cannot resurrect retired sequence bytes"
    );
    drop(queued);
    assert_eq!(decoder.cached_size_bytes(), 0);
}

#[test]
fn semantic_decoder_admission_and_errors_do_not_accept_header_only_success() {
    let decoder = SemanticImageDecoder::default();
    let bytes = png_bytes([0x12, 0x34, 0x56, 255].repeat(4), 2, 2);
    let mut request = semantic_request(bytes.clone());
    request.limit = romacs_display_protocol::ImageSizeLimit::from_axis_pixels(1);
    assert_eq!(decoder.decode(request), Err(ImageDiagnostic::InvalidSize));
    // The complete IHDR is retained, but there are no complete decoded pixels.
    assert!(
        decoder
            .decode(semantic_request(bytes[..33].to_vec()))
            .is_err()
    );
}

#[test]
fn animated_gif_decodes_selected_frame_and_publishes_gnu_sequence_metadata() {
    let decoded = decode_data_with_metadata_for_frame(
        &animated_gif_bytes(),
        ImageFrameIndex::new(1),
    )
    .expect("animated GIF frame should decode");

    assert_eq!(decoded.data, [0, 0xff, 0, 0xff, 0, 0xff, 0, 0xff]);
    assert_eq!(decoded.metadata.embedded.frame_count(), Some(2));
    assert_eq!(
        decoded.metadata.embedded.frame_delay(),
        Some(ImageFrameDelay::milliseconds(40, 1).unwrap())
    );
}

#[test]
fn decoder_rejects_unavailable_frame_instead_of_silently_showing_frame_zero() {
    let still = png_bytes(vec![0x12, 0x34, 0x56, 0xff], 1, 1);

    assert!(
        decode_data_with_metadata_for_frame(&still, ImageFrameIndex::new(1)).is_none()
    );
    assert!(
        decode_data_with_metadata_for_frame(
            &animated_gif_bytes(),
            ImageFrameIndex::new(2),
        )
        .is_none()
    );
}

#[test]
fn decoded_opaque_png_reports_gnu_corner_background_without_lisp_background() {
    let data = png_bytes([0x12, 0x34, 0x56, 0xff].repeat(4), 2, 2);
    let decoded = decode_data_with_metadata(
        &data,
        ImageSizeSpec::default(),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();

    assert_eq!(decoded.metadata.layout.dimensions(), (2, 2));
    assert!(!decoded.metadata.background_transparent);
    assert_eq!(decoded.metadata.background, 0x12_34_56);
}

#[test]
fn decoded_transparent_png_stays_transparent_with_explicit_lisp_background() {
    let data = png_bytes([0x12, 0x34, 0x56, 0x00].repeat(4), 2, 2);
    let decoded = decode_data_with_metadata(
        &data,
        ImageSizeSpec::default(),
        ImageRotation::None,
        (0, 0xff_aa_bb_cc),
    )
    .unwrap();

    assert!(decoded.metadata.background_transparent);
    assert_eq!(decoded.metadata.mask, ImageMaskKind::AlphaChannel);
    assert_ne!(decoded.metadata.background, 0xaa_bb_cc);
}

#[test]
fn decoded_partial_alpha_is_not_misreported_as_a_clipping_mask() {
    let data = png_bytes([0x12, 0x34, 0x56, 0x80].repeat(4), 2, 2);
    let decoded = decode_data_with_metadata(
        &data,
        ImageSizeSpec::default(),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();

    assert_eq!(decoded.metadata.mask, ImageMaskKind::AlphaChannel);
    assert!(!decoded.metadata.mask.has_clipping_mask());
}

#[test]
fn mask_suppression_removes_alpha_and_mask_identity() {
    let mut rgba = vec![
        0x12, 0x34, 0x56, 0x00, 0x12, 0x34, 0x56, 0xff, 0x12, 0x34, 0x56, 0xff, 0x12, 0x34, 0x56,
        0x00,
    ];

    let mask = apply_mask_policy(&mut rgba, (2, 2), ImageMaskPolicy::Suppress);

    assert_eq!(mask, ImageMaskKind::None);
    assert!(rgba.iter().skip(3).step_by(4).all(|alpha| *alpha == 255));
}

#[test]
fn mask_suppression_does_not_discard_continuous_alpha() {
    let mut rgba = vec![0x12, 0x34, 0x56, 0x80];

    let mask = apply_mask_policy(&mut rgba, (1, 1), ImageMaskPolicy::Suppress);

    assert_eq!(mask, ImageMaskKind::AlphaChannel);
    assert_eq!(rgba[3], 0x80);
}

#[test]
fn heuristic_mask_builds_a_binary_clip_from_the_corner_background() {
    let mut rgba = vec![
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x40, 0xff, 0xff, 0xff, 0x80, 0x00, 0x00, 0x00,
        0x00,
    ];

    let mask = apply_mask_policy(
        &mut rgba,
        (2, 2),
        ImageMaskPolicy::Heuristic(ImageHeuristicMask::FourCorners),
    );

    assert_eq!(mask, ImageMaskKind::Clipping);
    assert_eq!(
        rgba.iter().skip(3).step_by(4).copied().collect::<Vec<_>>(),
        vec![0, 0, 0, 255]
    );
}

#[test]
fn heuristic_mask_accepts_gnu_sixteen_bit_rgb_components() {
    let mut rgba = vec![0xff, 0x80, 0x00, 0xff, 0xfe, 0x80, 0x00, 0xff];

    let mask = apply_mask_policy(
        &mut rgba,
        (2, 1),
        ImageMaskPolicy::Heuristic(ImageHeuristicMask::Rgb16([65535, 32896, 0])),
    );

    assert_eq!(mask, ImageMaskKind::Clipping);
    assert_eq!(rgba[3], 0);
    assert_eq!(rgba[7], 255);
}

#[test]
fn decoded_partial_alpha_png_corners_are_gnu_draw_not_transparent_mask() {
    for alpha in [1, 254] {
        let data = png_bytes([0x12, 0x34, 0x56, alpha].repeat(4), 2, 2);
        let decoded = decode_data_with_metadata(
            &data,
            ImageSizeSpec::default(),
            ImageRotation::None,
            (0, 0),
        )
        .unwrap();

        assert!(
            !decoded.metadata.background_transparent,
            "GNU mask DRAW includes nonzero alpha {alpha}"
        );
    }
}

#[test]
fn decoded_corner_mask_tie_uses_gnu_first_corner_winner() {
    let metadata = |alphas: [u8; 4]| {
        let pixels = alphas
            .into_iter()
            .flat_map(|alpha| [0x12, 0x34, 0x56, alpha])
            .collect();
        let data = png_bytes(pixels, 2, 2);
        decode_data_with_metadata(
            &data,
            ImageSizeSpec::default(),
            ImageRotation::None,
            (0, 0),
        )
        .unwrap()
        .metadata
    };

    assert!(!metadata([1, 0, 0, 254]).background_transparent);
    assert!(metadata([0, 1, 254, 0]).background_transparent);
}

#[test]
fn explicit_lisp_background_paints_the_svg_wrapper_background() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect x="1" y="1" width="2" height="2" fill="#123456"/></svg>"##;
    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0xff_aa_bb_cc),
    )
    .unwrap();

    // GNU's SVG wrapper paints a full-bleed rect with the Lisp :background
    // "instead of leaving it transparent" (src/image.c:12344).
    assert!(!decoded.metadata.background_transparent);
    assert_eq!(decoded.metadata.background, 0xaa_bb_cc);
}

#[test]
fn symbolic_widget_svg_uses_the_resolved_face_foreground() {
    let path = romacs_infra::workspace_root()
        .as_path()
        .join("etc/images/down.svg");
    let data = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("read symbolic widget SVG at {}: {error}", path.display()));

    let decoded = decode_data_with_metadata(
        &data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0x00ff_ffff, 0x0000_0000),
    )
    .expect("decode symbolic widget SVG");

    let light_opaque_pixels = decoded
        .data
        .chunks_exact(4)
        .filter(|pixel| pixel[0] >= 0x80 && pixel[1] >= 0x80 && pixel[2] >= 0x80 && pixel[3] != 0)
        .count();
    assert!(
        light_opaque_pixels >= 10,
        "GNU paints down.svg's currentColor from the white face foreground; got {light_opaque_pixels} light pixels"
    );
}

#[test]
fn symbolic_svg_explicit_root_color_overrides_the_face_foreground() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1" color="#123456">
        <rect width="1" height="1" fill="currentColor"/>
    </svg>"##;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0x00ff_ffff, 0x0000_0000),
    )
    .expect("decode explicitly colored SVG");

    assert_eq!(&decoded.data[..4], &[0x12, 0x34, 0x56, 0xff]);
}

#[test]
fn decoded_dimensionless_svg_uses_gnu_visible_geometry() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <rect width="100%" height="100%" fill="#000000"/>
        <rect width="80" height="40" fill="#ff0000"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (80, 40));

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(24)),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();

    assert_eq!(decoded.metadata.layout.dimensions(), (48, 24));
}

#[test]
fn dimensionless_svg_ignores_inline_style_percentages_during_measurement() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <rect width="80" height="40" fill="#ff0000"/>
        <path d="M 0 40 L 80 40" style="stroke: #000000; stroke-width: 100%"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (80, 40));
}

#[test]
fn dimensionless_svg_ignores_stylesheet_percentages_during_measurement() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <style>.relative { stroke: #000000; stroke-width: 100% }</style>
        <rect width="80" height="40" fill="#ff0000"/>
        <path class="relative" d="M 0 40 L 80 40"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (80, 40));
}

#[test]
fn decoded_dimensionless_svg_scales_document_coordinates_to_requested_size() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <rect width="80" height="40" fill="#000000"/>
        <rect y="36" width="80" height="4" fill="#ff0000"/>
    </svg>"##;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(20)),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();

    assert_eq!(decoded.geometry.raster().dimensions(), (40, 20));
    let (raster_width, raster_height) = decoded.geometry.raster().dimensions();
    let bottom_left = ((raster_height - 1) * raster_width * 4) as usize;
    assert_eq!(
        &decoded.data[bottom_left..bottom_left + 4],
        &[0xff, 0x00, 0x00, 0xff],
        "the natural-coordinate bottom band must be scaled into the constrained output"
    );
}

#[test]
fn large_svg_input_is_decoded_without_size_cap() {
    let mut data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">"#.to_vec();
    data.resize(8 * 1024 * 1024 + 1, b' ');
    data.extend_from_slice(b"</svg>");

    assert_eq!(query_data_dimensions(&data), Some(ImageNativeExtent::new(1, 1)));
    assert!(
        decode_data_with_metadata(
            &data,
            ImageSizeSpec::default(),
            ImageRotation::None,
            (0, 0)
        )
        .is_some()
    );
}

#[test]
fn large_svgz_input_is_decoded_without_size_cap() {
    use std::io::Write;

    let mut svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">"#.to_vec();
    svg.resize(8 * 1024 * 1024 + 1, b' ');
    svg.extend_from_slice(b"</svg>");

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(&svg).unwrap();
    let compressed = encoder.finish().unwrap();
    assert!(
        compressed.len() < 64 * 1024,
        "fixture must be a compact SVGZ"
    );

    assert_eq!(query_data_dimensions(&compressed), Some(ImageNativeExtent::new(1, 1)));
    assert!(
        decode_data_with_metadata(
            &compressed,
            ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
            ImageRotation::None,
            (0, 0)
        )
        .is_some()
    );
}

#[test]
fn fractional_svg_pending_geometry_matches_decoded_geometry() {
    let data =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="52.910000000000004" height="17.75"/>"##;
    // The public dimension query keeps its bounding-pixel contract. Pending
    // sizing must not feed that rounded answer back into the aspect ratio.
    assert_eq!(
        query_data_dimensions(data)
            .unwrap()
            .dimensions(),
        (53, 18)
    );
    let size = ImageSizeSpec::new(AxisSize::Exact(1000), AxisSize::Native);
    let intrinsic = query_data_intrinsic_extent(data).unwrap();
    let pending =
        ImageRealization::default().resolve_geometry(size, intrinsic, ImageRotation::None);
    let decoded = decode_data_with_metadata(data, size, ImageRotation::None, (0, 0))
        .expect("fractional SVG should decode");
    // Observed in GNU Emacs 31.1 by image-size-oracle.el.
    assert_eq!(pending.layout().dimensions(), (1000, 336));
    assert_eq!(pending, decoded.geometry);
}

#[test]
fn svg_physical_units_are_resolved_at_96_dpi() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="1in" height="25.4mm">
        <rect width="100%" height="100%" fill="#123456"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (96, 96));
}

#[test]
fn svg_single_explicit_dimension_uses_view_box_aspect_ratio() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="200" viewBox="0 0 100 50">
        <rect width="100" height="50" fill="#123456"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (200, 100));

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    assert_eq!(decoded.geometry.raster().dimensions(), (200, 100));
    assert_eq!(&decoded.data[0..4], &[0x12, 0x34, 0x56, 0xff]);
    assert_eq!(
        &decoded.data[decoded.data.len() - 4..],
        &[0x12, 0x34, 0x56, 0xff]
    );
}

#[test]
fn svg_height_only_and_view_box_only_documents_preserve_aspect_ratio() {
    let height_only =
        br#"<svg xmlns="http://www.w3.org/2000/svg" height="100" viewBox="0 0 100 50"/>"#;
    let view_box_only = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"/>"#;

    let height_only = query_data_dimensions(height_only).unwrap();
    let view_box_only = query_data_dimensions(view_box_only).unwrap();
    assert_eq!(height_only.dimensions(), (200, 100));
    assert_eq!(view_box_only.dimensions(), (100, 50));
}

#[test]
fn svg_percentage_root_dimensions_defer_to_view_box_or_visible_geometry() {
    let with_view_box = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%" viewBox="0 0 100 50"/>"#;
    let dimensionless = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%"><rect width="80" height="40"/></svg>"#;

    let with_view_box = query_data_dimensions(with_view_box).unwrap();
    let dimensionless = query_data_dimensions(dimensionless).unwrap();
    assert_eq!(with_view_box.dimensions(), (100, 50));
    assert_eq!(dimensionless.dimensions(), (80, 40));
}

#[test]
fn svg_rejects_empty_malformed_and_invalid_dimension_documents() {
    for data in [
        br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#.as_slice(),
        br#"<svg xmlns="http://www.w3.org/2000/svg">"#.as_slice(),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="0" height="10" viewBox="0 0 20 10"/>"#.as_slice(),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="NaN" height="10" viewBox="0 0 20 10"/>"#.as_slice(),
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="1e999" height="10" viewBox="0 0 20 10"/>"#.as_slice(),
        b"\xff\xfe\xfd".as_slice(),
    ] {
        assert!(query_data_dimensions(data).is_none());
        assert!(decode_data_with_metadata(data, ImageSizeSpec::new(AxisSize::Native, AxisSize::Native), ImageRotation::None, (0, 0)).is_none());
    }
}

#[test]
fn recursive_svg_references_fail_closed_without_panicking() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
        <defs><g id="recursive"><use href="#recursive"/></g></defs>
        <use href="#recursive"/>
    </svg>"##;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    // The recursive reference fails closed: nothing but the wrapper
    // background rect (opaque black face background) may paint.
    assert!(
        decoded
            .data
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 255])
    );
}

#[test]
fn dimensionless_svg_fallback_geometry_includes_strokes() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <path d="M 5 5 L 15 5" stroke="#123456" stroke-width="10"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (15, 10));
}

#[test]
fn dimensionless_svg_fallback_keeps_gnu_positive_extent_for_negative_origins() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <rect x="-10" y="-5" width="30" height="15" fill="#123456"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (20, 10));
}

#[test]
fn dimensionless_svg_fallback_includes_filter_layer_extent() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <defs>
            <filter id="blur" filterUnits="userSpaceOnUse" x="0" y="0" width="20" height="20">
                <feGaussianBlur stdDeviation="2"/>
            </filter>
        </defs>
        <rect x="5" y="5" width="10" height="10" fill="#123456" filter="url(#blur)"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();
    assert_eq!(dimensions.dimensions(), (20, 20));
}

#[test]
fn dimensionless_svg_preserves_object_bounding_box_filter_percentages() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <defs>
            <filter id="blur" x="-50%" y="-50%" width="200%" height="200%">
                <feGaussianBlur stdDeviation="1"/>
            </filter>
        </defs>
        <rect x="10" y="10" width="10" height="10" fill="#123456" filter="url(#blur)"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();

    assert_eq!(dimensions.dimensions(), (25, 25));
}

#[test]
fn dimensionless_svg_fallback_includes_group_transforms() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <g transform="translate(5 3)">
            <rect width="10" height="7" fill="#123456"/>
        </g>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();

    assert_eq!(dimensions.dimensions(), (15, 10));
}

#[test]
fn dimensionless_svg_fallback_includes_root_transforms() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" transform="translate(5 3)">
        <rect width="10" height="7" fill="#123456"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();

    assert_eq!(dimensions.dimensions(), (15, 10));
}

#[test]
fn dimensionless_svg_preserves_percentages_inside_a_nested_viewport() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <svg width="80" height="40">
            <rect width="100%" height="100%" fill="#123456"/>
        </svg>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();

    assert_eq!(dimensions.dimensions(), (80, 40));
}

#[test]
fn dimensionless_svg_preserves_percentages_on_a_resolved_root_axis() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80">
        <rect width="100%" height="40" fill="#123456"/>
    </svg>"##;

    let dimensions = query_data_dimensions(data).unwrap();

    assert_eq!(dimensions.dimensions(), (80, 40));
}

#[test]
fn dimensionless_svg_preserves_percentages_inside_a_symbol_viewport() {
    let symbol = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <defs>
            <symbol id="tile" viewBox="0 0 80 40">
                <rect width="100%" height="100%" fill="#123456"/>
            </symbol>
        </defs>
        <use href="#tile" width="80" height="40"/>
    </svg>"##;

    let symbol = query_data_dimensions(symbol).unwrap();

    assert_eq!(symbol.dimensions(), (80, 40));
}

#[test]
fn dimensionless_svg_fallback_includes_markers_and_rasterization_applies_clipping() {
    let marker = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <defs>
            <marker id="dot" markerUnits="userSpaceOnUse" markerWidth="10" markerHeight="10" refX="5" refY="5">
                <circle cx="5" cy="5" r="5" fill="#123456"/>
            </marker>
        </defs>
        <path d="M 5 5 L 15 5" marker-end="url(#dot)"/>
    </svg>"##;
    let clipped_data = br##"<svg xmlns="http://www.w3.org/2000/svg">
        <defs><clipPath id="clip"><rect width="10" height="10"/></clipPath></defs>
        <rect width="20" height="20" clip-path="url(#clip)" fill="#123456"/>
    </svg>"##;

    let marker = query_data_dimensions(marker).unwrap();
    let clipped = query_data_dimensions(clipped_data).unwrap();
    assert_eq!(marker.dimensions(), (20, 10));
    assert_eq!(clipped.dimensions(), (20, 20));

    let clipped = decode_data_with_metadata(
        clipped_data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    let raster_width = clipped.geometry.raster().width();
    let inside = ((5 * raster_width + 5) * 4) as usize;
    let outside = ((15 * raster_width + 15) * 4) as usize;
    assert_eq!(&clipped.data[inside..inside + 4], &[0x12, 0x34, 0x56, 0xff]);
    // Outside the clip path only the wrapper background rect (opaque black
    // face background) paints.
    assert_eq!(&clipped.data[outside..outside + 4], &[0, 0, 0, 0xff]);
}

#[test]
fn svg_masks_gradients_and_inline_css_survive_rasterization() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1">
        <style>.paint { fill: url(#gradient); color: #123456 }</style>
        <defs>
            <linearGradient id="gradient"><stop stop-color="currentColor"/><stop offset="1" stop-color="#abcdef"/></linearGradient>
            <mask id="half"><rect width="2" height="1" fill="white" fill-opacity="0.5"/></mask>
        </defs>
        <rect class="paint" width="2" height="1" color="#123456" mask="url(#half)"/>
    </svg>"##;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    // The 0.5-white mask halves the content, which the wrapper background
    // rect then composites over the opaque face background (black).
    assert_eq!(decoded.data[3], 0xff);
    assert_eq!(decoded.data[7], 0xff);
    assert_ne!(&decoded.data[..3], &decoded.data[4..7]);
}

#[test]
fn svg_group_transforms_are_applied_before_rasterization() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
        <g transform="translate(5 0)">
            <rect width="5" height="10" fill="#123456"/>
        </g>
    </svg>"##;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    assert_eq!(&decoded.data[0..4], &[0, 0, 0, 0xff]);
    let translated_pixel = (5 * 4) as usize;
    assert_eq!(
        &decoded.data[translated_pixel..translated_pixel + 4],
        &[0x12, 0x34, 0x56, 0xff]
    );
}

#[test]
fn svg_does_not_load_images_relative_to_the_process_working_directory() {
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
        <image href="crates/romacs-display-runtime/assets/window-icon.svg" width="4" height="4"/>
    </svg>"#;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    // The blocked relative reference paints nothing: only the wrapper
    // background rect (opaque black face background) remains.
    assert!(
        decoded
            .data
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 255])
    );
}

#[test]
fn svg_explicit_base_uri_resolves_a_relative_raster() {
    let repository_root = romacs_infra::workspace_root();
    let base_uri = repository_root.join("telega-avatar.svg");
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
        <image href="assets/logo-128.png" width="4" height="4"/>
    </svg>"#;

    let decoded = crate::svg::decode(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        ImageRealization::default(),
        ImageColorContext::default(),
        crate::svg::SvgResourceContext::BaseUri(base_uri.to_string_lossy().into_owned()),
    )
    .expect("an explicit :base-uri authorizes its relative raster");

    assert!(
        decoded.rgba.chunks_exact(4).any(|pixel| pixel[3] != 0),
        "the referenced raster must contribute visible pixels"
    );
}

#[test]
fn svg_base_uri_cannot_authorize_parent_directory_escape() {
    let repository_root = romacs_infra::workspace_root();
    let base_uri = repository_root
        .join("crates")
        .join("romacs-renderer-wgpu")
        .join("telega-avatar.svg");
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
        <image href="../../assets/logo-128.png" width="4" height="4"/>
    </svg>"#;

    let decoded = crate::svg::decode(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        ImageRealization::default(),
        ImageColorContext::default(),
        crate::svg::SvgResourceContext::BaseUri(base_uri.to_string_lossy().into_owned()),
    )
    .expect("outer SVG remains valid");

    // The parent-directory escape fails closed: only the wrapper background
    // rect may paint.
    assert!(
        decoded
            .rgba
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 255])
    );
}

#[test]
fn svg_keeps_embedded_data_images_enabled() {
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
        <image width="1" height="1" href="data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%23ff0000%22%2F%3E%3C%2Fsvg%3E"/>
    </svg>"#;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    assert_eq!(&decoded.data, &[0xff, 0x00, 0x00, 0xff]);
}

#[test]
fn nested_svg_cannot_escape_the_external_resource_policy() {
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
        <image width="1" height="1" href="data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Cimage%20href%3D%22romacs-display-runtime%2Fassets%2Fwindow-icon.svg%22%20width%3D%221%22%20height%3D%221%22%2F%3E%3C%2Fsvg%3E"/>
    </svg>"#;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    // Nothing but the wrapper background rect (opaque black face background)
    // may paint: the nested external resource must not escape the policy.
    assert!(
        decoded
            .data
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 255])
    );
}

#[test]
fn embedded_raster_formats_and_svgz_remain_enabled() {
    use resvg::usvg::ImageKind;
    use std::io::Write;

    let options = resvg::usvg::Options::default();
    for (mime, format, expected) in [
        ("image/png", image::ImageFormat::Png, "png"),
        ("image/jpeg", image::ImageFormat::Jpeg, "jpeg"),
        ("image/gif", image::ImageFormat::Gif, "gif"),
        ("image/webp", image::ImageFormat::WebP, "webp"),
    ] {
        let kind = crate::svg::resolve_embedded_image(
            mime,
            Arc::new(encoded_image_bytes(format)),
            &options,
        )
        .unwrap();
        assert!(
            matches!(
                (&kind, expected),
                (ImageKind::PNG(_), "png")
                    | (ImageKind::JPEG(_), "jpeg")
                    | (ImageKind::GIF(_), "gif")
                    | (ImageKind::WEBP(_), "webp")
            ),
            "wrong embedded image kind for {mime}"
        );
    }

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder
        .write_all(br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#)
        .unwrap();
    let svgz = encoder.finish().unwrap();
    assert!(matches!(
        crate::svg::resolve_embedded_image("image/svg+xml-compressed", Arc::new(svgz), &options,),
        Some(ImageKind::SVG(_))
    ));
}

#[test]
fn svg_text_uses_the_shared_system_font_database() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="24">
        <text x="1" y="18" font-family="sans-serif" font-size="18" fill="#123456">SVG</text>
    </svg>"##;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    assert!(decoded.data.chunks_exact(4).any(|pixel| pixel[3] != 0));
}

#[test]
fn semitransparent_svg_pixels_are_returned_as_straight_rgba() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
        <rect width="1" height="1" fill="#804020" fill-opacity="0.5"/>
    </svg>"##;

    let decoded = decode_data_with_metadata(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    // The wrapper background rect (face background, black here) composites
    // under the semi-transparent content, so the result is opaque straight
    // RGB — never alpha-premultiplied.
    assert_eq!(decoded.data[3], 0xff);
    for (actual, expected) in decoded.data[..3].iter().zip([0x40_u8, 0x20, 0x10]) {
        assert!(
            actual.abs_diff(expected) <= 1,
            "RGB must be straight rather than alpha-premultiplied"
        );
    }
}

#[test]
fn hidpi_svg_keeps_logical_layout_extent_and_uses_device_pixel_raster_extent() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <text x="2" y="20">HiDPI</text>
    </svg>"##;

    let decoded = crate::svg::decode(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(24)),
        ImageRotation::None,
        romacs_display_protocol::ImageRealization::with_device_scale(1.0, 1.75),
        ImageColorContext::default(),
        crate::svg::SvgResourceContext::Isolated,
    )
    .expect("SVG decode");

    assert_eq!(decoded.geometry.layout().dimensions(), (48, 24));
    assert_eq!(decoded.geometry.raster().dimensions(), (84, 42));
    let (raster_width, raster_height) = decoded.geometry.raster().dimensions();
    assert_eq!(
        decoded.rgba.len(),
        raster_width as usize * raster_height as usize * 4
    );
}

#[test]
fn telega_cell_sized_custom_emoji_stays_logical_and_renders_the_full_image_at_2x() {
    let mut pixels = Vec::with_capacity(128 * 128 * 4);
    for y in 0..128 {
        for x in 0..128 {
            let color = match (x < 64, y < 64) {
                (true, true) => [0xff, 0x00, 0x00, 0xff],
                (false, true) => [0x00, 0xff, 0x00, 0xff],
                (true, false) => [0x00, 0x00, 0xff, 0xff],
                (false, false) => [0xff, 0xff, 0x00, 0xff],
            };
            pixels.extend_from_slice(&color);
        }
    }
    let data = png_bytes(pixels, 128, 128);

    let decoded = decode_data_with_metadata_at_realization(
        &data,
        ImageSizeSpec::new(AxisSize::Exact(16), AxisSize::AtMost(18)),
        ImageRotation::None,
        (0, 0),
        1.0,
        2.0,
    )
    .expect("custom emoji decode");

    assert_eq!(decoded.metadata.layout.dimensions(), (16, 16));
    assert_eq!(decoded.geometry.raster().dimensions(), (32, 32));
    let raster_width = decoded.geometry.raster().width();
    let pixel = |x: usize, y: usize| {
        let start = (y * raster_width as usize + x) * 4;
        &decoded.data[start..start + 4]
    };
    assert_eq!(pixel(0, 0), [0xff, 0x00, 0x00, 0xff]);
    assert_eq!(pixel(31, 0), [0x00, 0xff, 0x00, 0xff]);
    assert_eq!(pixel(0, 31), [0x00, 0x00, 0xff, 0xff]);
    assert_eq!(pixel(31, 31), [0xff, 0xff, 0x00, 0xff]);
}

#[test]
fn resolved_auto_scale_controls_both_svg_layout_and_raster_extents() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <text x="2" y="20">HiDPI</text>
    </svg>"##;

    let decoded = crate::svg::decode(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(24)),
        ImageRotation::None,
        romacs_display_protocol::ImageRealization::with_device_scale(1.3 / 1.75, 1.75),
        ImageColorContext::default(),
        crate::svg::SvgResourceContext::Isolated,
    )
    .expect("SVG decode");

    // The natural 80x40 scales to 59x30, which exceeds `:max-height 24`, so the
    // clamp wins: height 24, width follows the NATIVE ratio (24 * 80/40 = 48).
    // GNU does not scale `:max-*` — only `:width`/`:height` targets are scaled
    // (src/image.c:2771-2779) — so the scale is overridden here, not compounded.
    assert_eq!(decoded.geometry.layout().dimensions(), (48, 24));
    assert_eq!(decoded.geometry.raster().dimensions(), (84, 42));
}

#[test]
fn resolved_auto_scale_controls_bitmap_layout_and_raster_extents() {
    let data = png_bytes([0x12, 0x34, 0x56, 0xff].repeat(48 * 24), 48, 24);

    let decoded = decode_data_with_metadata_at_realization(
        &data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(24)),
        ImageRotation::None,
        (0, 0),
        1.3 / 1.75,
        1.75,
    )
    .expect("PNG decode");

    assert_eq!(decoded.metadata.layout.dimensions(), (36, 18));
    assert_eq!(decoded.geometry.raster().dimensions(), (63, 32));
}

#[test]
fn hidpi_svg_decode_metadata_stays_logical_while_texture_pixels_are_physical() {
    let data = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <text x="2" y="20">HiDPI</text>
    </svg>"##;

    let decoded = decode_data_with_metadata_at_scale(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(24)),
        ImageRotation::None,
        (0, 0),
        1.75,
    )
    .expect("SVG decode");

    assert_eq!(decoded.metadata.layout.dimensions(), (48, 24));
    // report_scale=1 when layout already lives in image-pixel space.
    assert_eq!(decoded.metadata.reported.dimensions(), (48, 24));
    assert_eq!(decoded.geometry.raster().dimensions(), (84, 42));
}

/// Real `etc/images/splash.svg` is 333×233 — the asset behind HiDPI #243.
#[test]
fn splash_svg_native_extent_is_333_by_233() {
    let path = romacs_infra::workspace_root()
        .as_path()
        .join("etc/images/splash.svg");
    let data = std::fs::read(&path).unwrap_or_else(|err| {
        panic!("read splash.svg at {}: {err}", path.display());
    });
    let decoded = decode_data_with_metadata(
        &data,
        ImageSizeSpec::default(),
        ImageRotation::None,
        (0, 0),
    )
    .expect("splash.svg decode");
    assert_eq!(
        decoded.metadata.layout.dimensions(),
        (333, 233),
        "native layout extent"
    );
    assert_eq!(
        decoded.metadata.reported.dimensions(),
        (333, 233),
        "image-pixel extent matches layout when report_scale=1"
    );
}

/// `:scale default` on 1.25× HiDPI: layout shrinks for redisplay; pixel_*
/// recovers GNU Fimage_size (333×233) via report_scale.
#[test]
fn splash_svg_scale_default_hidpi_preserves_gnu_image_pixel_extent() {
    let path = romacs_infra::workspace_root()
        .as_path()
        .join("etc/images/splash.svg");
    let data = std::fs::read(&path).expect("splash.svg");
    // layout_scale = 1/1.25, report_scale = 1.25 (ImageScalePolicy::Default).
    let realization = ImageRealization::new(1.0 / 1.25, 1.25, 1.25);
    let decoded = decode_data_with_metadata_at_full_realization(
        &data,
        ImageSizeSpec::default(),
        ImageRotation::None,
        (0, 0),
        realization,
    )
    .expect("splash.svg HiDPI decode");
    // scale_image_size ceils: ceil(333*0.8)=267, ceil(233*0.8)=187.
    assert_eq!(
        decoded.metadata.layout.dimensions(),
        (267, 187),
        "logical layout for :scale default @ 1.25"
    );
    // Pixel extent re-runs compute_image_size at layout×report (=1.0), not
    // ceil(layout×report), so we recover the true native 333×233.
    assert_eq!(
        decoded.metadata.reported.dimensions(),
        (333, 233),
        "Fimage_size PIXELS recovers native via layout×report scale"
    );
    // Texture is physical: ceil(267*1.25)=334, ceil(187*1.25)=234.
    assert_eq!(decoded.geometry.raster().dimensions(), (334, 234));
}

#[test]
fn decoded_xpm_distinguishes_transparent_and_opaque_corner_backgrounds() {
    let transparent = br#"/* XPM */
static char *icon[] = {
"2 2 2 1",
". c None",
"x c #123456",
"..",
".x"};"#;
    let opaque = br#"/* XPM */
static char *icon[] = {
"2 2 1 1",
"x c #123456",
"xx",
"xx"};"#;

    let transparent = decode_data_with_metadata(
        transparent,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    let opaque = decode_data_with_metadata(
        opaque,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Native),
        ImageRotation::None,
        (0, 0),
    )
    .unwrap();
    assert!(transparent.metadata.background_transparent);
    assert!(!opaque.metadata.background_transparent);
    assert_eq!(opaque.metadata.background, 0x12_34_56);
}

#[test]
fn constrain_dimensions_only_enforces_the_texture_limit() {
    // `:max-width` / `:max-height` moved to `ImageSizeSpec::desired`, which
    // knows the native size and so can keep the aspect ratio against the right
    // numbers. What remains here is purely the GPU's 4096 texture ceiling.
    assert_eq!(constrain_dimensions(100, 100), (100, 100));
    assert_eq!(constrain_dimensions(4096, 4096), (4096, 4096));

    // Over the limit on one axis: the other follows to keep the ratio.
    assert_eq!(constrain_dimensions(8192, 4096), (4096, 2048));
    assert_eq!(constrain_dimensions(4096, 8192), (2048, 4096));

    // Never degenerate to zero.
    let (width, height) = constrain_dimensions(1, 8192);
    assert_eq!(width, 1);
    assert_eq!(height, 4096);
}

#[test]
fn lru_victim_prefers_least_recent_stamp_over_smallest_id() {
    // Insert order 1, 2, 3 (stamps 1, 2, 3), then id 1 is accessed again
    // (stamp 4). FIFO-by-smallest-id would evict 1; LRU must evict 2.
    let entries = [
        (ImageId::new(1), 4u64),
        (ImageId::new(2), 2),
        (ImageId::new(3), 3),
    ];
    assert_eq!(
        lru_unpresented_victim(entries.iter().copied(), &Default::default()),
        Some(ImageId::new(2))
    );
}

#[test]
fn lru_victim_repeated_touches_protect_hot_entries() {
    // 3 was inserted last but 1 and 3 were both re-read afterwards; the
    // coldest entry is 2 regardless of insertion order.
    let entries = [
        (ImageId::new(1), 5u64),
        (ImageId::new(2), 2),
        (ImageId::new(3), 6),
    ];
    assert_eq!(
        lru_unpresented_victim(entries.iter().copied(), &Default::default()),
        Some(ImageId::new(2))
    );
}

#[test]
fn lru_victim_matches_insert_order_when_never_touched() {
    let entries = [
        (ImageId::new(1), 1u64),
        (ImageId::new(2), 2),
        (ImageId::new(3), 3),
    ];
    assert_eq!(
        lru_unpresented_victim(entries.iter().copied(), &Default::default()),
        Some(ImageId::new(1))
    );
}

#[test]
fn lru_victim_of_no_entries_is_none() {
    assert_eq!(
        lru_unpresented_victim(std::iter::empty(), &Default::default()),
        None
    );
}

#[test]
fn retiring_image_is_released_only_after_its_presentation_stops_referencing_it() {
    let image = ImageId::new(41);
    let mut lifecycle = ImageResidencyLifecycle::default();
    lifecycle.request_retirement(image);

    let retained = [image].into_iter().collect::<RetainedImageSet>();
    assert!(lifecycle.take_releasable(&retained).is_empty());
    assert_eq!(lifecycle.take_releasable(&Default::default()), [image]);
}

#[test]
fn lru_never_selects_an_image_referenced_by_an_active_presentation() {
    let retained = [ImageId::new(1)].into_iter().collect::<RetainedImageSet>();
    let entries = [(ImageId::new(1), 1u64), (ImageId::new(2), 2)];

    assert_eq!(
        lru_unpresented_victim(entries.into_iter(), &retained),
        Some(ImageId::new(2))
    );
}

/// Encode a non-square image so a swapped or mis-derived axis is visible.
fn encoded_sized_image(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let pixels = (0..width * height)
        .flat_map(|index| [index as u8, 0x40, 0x80, 0xff])
        .collect::<Vec<u8>>();
    let image = image::RgbaImage::from_raw(width, height, pixels).expect("pixel buffer");
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, format)
        .expect("format is encodable");
    bytes.into_inner()
}

/// The invariant header-first geometry exists to protect: a layout resolved
/// from the encoded header must equal the layout the full decode reports, or a
/// pending image would move when its pixels land. Every realization input that
/// scales the native extent is exercised, because agreement must hold for the
/// pair of extents and not merely for the default spec.
#[test]
fn header_layout_equals_the_decoded_layout_for_every_probed_format() {
    let formats = [
        ("png", image::ImageFormat::Png),
        ("jpeg", image::ImageFormat::Jpeg),
        ("gif", image::ImageFormat::Gif),
        ("webp", image::ImageFormat::WebP),
        ("bmp", image::ImageFormat::Bmp),
        ("tiff", image::ImageFormat::Tiff),
        ("ico", image::ImageFormat::Ico),
    ];
    let sizes = [
        ImageSizeSpec::default(),
        ImageSizeSpec::new(AxisSize::AtMost(3), AxisSize::AtMost(9)),
        ImageSizeSpec::new(AxisSize::Exact(4), AxisSize::Native),
        ImageSizeSpec::new(AxisSize::Native, AxisSize::Exact(2)),
        ImageSizeSpec::new(AxisSize::Exact(6), AxisSize::AtMost(2)),
    ];
    let rotations = [
        ImageRotation::None,
        ImageRotation::Quarter,
        ImageRotation::Half,
        ImageRotation::ThreeQuarter,
    ];
    let realizations = [
        ImageRealization::default(),
        ImageRealization::with_device_scale(1.0, 2.0),
        ImageRealization::new(1.30 / 1.75, 1.75, 1.75),
    ];

    for (name, format) in formats {
        let data = encoded_sized_image(format, 5, 3);
        for size in sizes {
            for rotation in rotations {
                for realization in realizations {
                    let decoded = decode_data_with_metadata_at_full_realization(
                        &data,
                        size,
                        rotation,
                        (0xffff_ffff, 0),
                        realization,
                    )
                    .unwrap_or_else(|| panic!("{name} should decode"));
                    let probed = probe_image_layout(
                        ImageProbeSource::Data(&data),
                        size,
                        rotation,
                        realization,
                    )
                    .unwrap_or_else(|| panic!("{name} header should resolve"));

                    assert_eq!(
                        probed, decoded.metadata.layout,
                        "{name} header layout moved at decode ({size:?} {rotation:?} {realization:?})"
                    );
                }
            }
        }
    }
}

/// The repository fixture the catalog's pending-geometry test uses, probed as
/// a *file* rather than as bytes: the two halves of the invariant meet on one
/// file, and both extents come from one image.
#[test]
fn header_layout_of_the_repository_image_fixture_equals_its_decode() {
    let fixture = romacs_infra::workspace_root().join("test/gnu/test/data/image/blank-100x200.png");
    let path = fixture.to_str().expect("utf8 fixture path");
    let data = std::fs::read(&fixture).expect("fixture bytes");
    let size = ImageSizeSpec::new(AxisSize::AtMost(50), AxisSize::Native);
    let realization = ImageRealization::default();

    let decoded = decode_data_with_metadata_at_full_realization(
        &data,
        size,
        ImageRotation::None,
        (0xffff_ffff, 0),
        realization,
    )
    .expect("fixture should decode");
    let probed = probe_image_layout(
        ImageProbeSource::File(path),
        size,
        ImageRotation::None,
        realization,
    )
    .expect("fixture header should resolve");

    // 100x200 clamped to a 50px width keeps the aspect ratio: 50x100.
    assert_eq!(probed, decoded.metadata.layout);
    assert_eq!(probed.dimensions(), (50, 100));
}

/// An animated source's frames are composited onto the canvas its header
/// names, so a non-zero `:index` cannot change the extent.
#[test]
fn header_layout_of_a_selected_animation_frame_uses_the_canvas() {
    let data = animated_gif_bytes();

    let decoded = decode_data_with_metadata_for_frame(&data, ImageFrameIndex::new(1))
        .expect("frame 1 should decode");
    let probed = probe_image_layout(
        ImageProbeSource::Data(&data),
        ImageSizeSpec::default(),
        ImageRotation::None,
        ImageRealization::default(),
    )
    .expect("animated GIF header should resolve");

    assert_eq!(probed, decoded.metadata.layout);
}

/// The placeholder fallback must stay available: a source with no header to
/// read keeps whatever slot its request already had.
#[test]
fn probe_declines_sources_it_cannot_measure_without_decoding() {
    let spec = ImageSizeSpec::default();
    let realization = ImageRealization::default();

    assert!(
        probe_image_layout(
            ImageProbeSource::Data(b"not an image at all"),
            spec,
            ImageRotation::None,
            realization
        )
        .is_none()
    );
    assert!(
        probe_image_layout(
            ImageProbeSource::File("/nonexistent/romacs/probe.png"),
            spec,
            ImageRotation::None,
            realization
        )
        .is_none()
    );
    // A vector document's extent comes from parsing the document, including a
    // bounding-box fallback that depends on resolved resources and colors, so
    // it is not a header and is deliberately not probed.
    assert!(
        probe_image_layout(
            ImageProbeSource::Data(
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="1"/>"#
            ),
            spec,
            ImageRotation::None,
            realization
        )
        .is_none()
    );
}

#[path = "decode_diagnostic_test.rs"]
mod decode_diagnostic;
#[path = "svg_forms_test.rs"]
mod svg_forms;
