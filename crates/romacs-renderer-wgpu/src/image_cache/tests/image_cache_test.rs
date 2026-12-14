use super::*;
use crate::image_probe::{ImageProbeSource, probe_image_layout};
use crate::image_sequence::ImageSequenceCache;
use romacs_display_protocol::image::EncodedBytes;
use romacs_display_protocol::px;
use romacs_display_protocol::image_diagnostic::{ImageDiagnostic, ImageLoadIdentity};
use romacs_display_protocol::{
    AxisSize, ImageColorContext, ImageFrameDelay,
    ImageFrameIndex, ImageHeuristicMask, ImageIntrinsicExtent, ImageMaskKind, ImageMaskPolicy,
    ImageNativeExtent, ImageRealization, ImageRotation, ImageSequenceId, ImageSequenceRetirement,
    ImageSizeSpec, ResolvedImageGeometry,
};
use romacs_imaging::decode::*;
use std::io::Cursor;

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
    decode_at(data, size, rotation, fg_bg, ImageRealization::default())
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

fn decode_at(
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
    let data = br#"/* XPM */
static char *icon[] = {
"2 1 2 1",
". c #123456",
"  c None",
". "};"#;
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

fn encode_rgba(format: image::ImageFormat, width: u32, height: u32, pixels: Vec<u8>) -> Vec<u8> {
    let image = image::RgbaImage::from_raw(width, height, pixels).expect("pixel buffer");
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, format)
        .expect("format is encodable");
    bytes.into_inner()
}

fn png_bytes(pixels: Vec<u8>, width: u32, height: u32) -> Vec<u8> {
    encode_rgba(image::ImageFormat::Png, width, height, pixels)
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
        size: ImageSizeSpec::default(),
        rotation: ImageRotation::default(),
        realization: ImageRealization::default(),
        colors: ImageColorContext::default(),
        mask: ImageMaskPolicy::default(),
        frame: ImageFrameIndex::default(),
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
            let result = decoder.decode_pixels(request).unwrap();
            assert_eq!(result.metadata().mask, ImageMaskKind::AlphaChannel);
            assert_eq!(result.metadata().background, 0x12_34_56);
            assert!(result.metadata().background_transparent);
            assert_eq!(result.data.as_slice(), rgba.as_slice());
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
        let result = decoder.decode_pixels(semantic_request(bytes)).unwrap();
        let (width, height) = result.geometry.raster().dimensions();
        assert_eq!((width, height), (4096, 819), "{format} clamps to the texture limit");
        assert_eq!(result.data.len(), (width * height * 4) as usize, "{format}");
        assert_eq!(result.metadata.mask, ImageMaskKind::None, "{format}");
    }
}

/// A progressive JPEG over four megapixels decodes to the colours it was
/// encoded from, through the crates.io `zune-jpeg` that `image` decodes with.
#[test]
fn semantic_decoder_decodes_a_large_progressive_jpeg_to_its_colours() {
    let (width, height) = (2200_u16, 2000_u16);
    let ramp = |value: u16, extent: u16| u8::try_from(u32::from(value) * 255 / u32::from(extent)).unwrap();
    let colour = |x, y| [ramp(x, width), ramp(y, height), 0x80];
    let rgb: Vec<u8> = (0..height).flat_map(|y| (0..width).flat_map(move |x| colour(x, y))).collect();
    let mut bytes = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, 95);
    encoder.set_progressive(true);
    encoder
        .encode(&rgb, width, height, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    assert!(bytes.windows(2).any(|marker| marker == [0xff, 0xc2]), "a progressive (SOF2) frame");

    let decoded = SemanticImageDecoder::default()
        .decode_pixels(semantic_request(bytes))
        .unwrap();
    let (width, height) = (u32::from(width), u32::from(height));
    assert_eq!(decoded.geometry.raster().dimensions(), (width, height));
    assert_eq!(decoded.metadata.mask, ImageMaskKind::None);
    assert_eq!(decoded.data.len(), (width * height * 4) as usize);
    // Each of the 2200 * 2000 * 3 channel deltas is at most eight.
    let mut total_error = 0_u32;
    for (index, (pixel, source)) in decoded.data.chunks_exact(4).zip(rgb.chunks_exact(3)).enumerate() {
        assert_eq!(pixel[3], 255);
        for channel in 0..3 {
            let error = pixel[channel].abs_diff(source[channel]);
            assert!(error <= 8, "pixel {index} channel {channel}: {pixel:?} vs {source:?}");
            total_error += u32::from(error);
        }
    }
    let mean = f64::from(total_error) / f64::from(width * height * 3);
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
        lru_unpresented_victim(entries.iter().copied(), &RetainedImageSet::default()),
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
        lru_unpresented_victim(entries.iter().copied(), &RetainedImageSet::default()),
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
        lru_unpresented_victim(entries.iter().copied(), &RetainedImageSet::default()),
        Some(ImageId::new(1))
    );
}

#[test]
fn lru_victim_of_no_entries_is_none() {
    assert_eq!(
        lru_unpresented_victim(std::iter::empty(), &RetainedImageSet::default()),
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
    assert_eq!(lifecycle.take_releasable(&RetainedImageSet::default()), [image]);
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

#[path = "decode_diagnostic_test.rs"]
mod decode_diagnostic;
#[path = "svg_forms_test.rs"]
mod svg_forms;
#[path = "svg_geometry_test.rs"]
mod svg_geometry;
#[path = "svg_rendering_test.rs"]
mod svg_rendering;
#[path = "realization_test.rs"]
mod realization;
