use super::*;

#[test]
fn hidpi_svg_keeps_logical_layout_extent_and_uses_device_pixel_raster_extent() {
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <text x="2" y="20">HiDPI</text>
    </svg>"#;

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

    let decoded = decode_at(
        &data,
        ImageSizeSpec::new(AxisSize::Exact(16), AxisSize::AtMost(18)),
        ImageRotation::None,
        (0, 0),
        ImageRealization::with_device_scale(1.0, 2.0),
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
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <text x="2" y="20">HiDPI</text>
    </svg>"#;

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

    let decoded = decode_at(
        &data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(24)),
        ImageRotation::None,
        (0, 0),
        ImageRealization::with_device_scale(1.3 / 1.75, 1.75),
    )
    .expect("PNG decode");

    assert_eq!(decoded.metadata.layout.dimensions(), (36, 18));
    assert_eq!(decoded.geometry.raster().dimensions(), (63, 32));
}

#[test]
fn hidpi_svg_decode_metadata_stays_logical_while_texture_pixels_are_physical() {
    let data = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <text x="2" y="20">HiDPI</text>
    </svg>"#;

    let decoded = decode_at(
        data,
        ImageSizeSpec::new(AxisSize::Native, AxisSize::AtMost(24)),
        ImageRotation::None,
        (0, 0),
        ImageRealization::with_device_scale(1.0, 1.75),
    )
    .expect("SVG decode");

    assert_eq!(decoded.metadata.layout.dimensions(), (48, 24));
    // report_scale=1 when layout already lives in image-pixel space.
    assert_eq!(decoded.metadata.reported.dimensions(), (48, 24));
    assert_eq!(decoded.geometry.raster().dimensions(), (84, 42));
}

/// Real `etc/images/splash.svg` is 333×233 — the asset behind `HiDPI` #243.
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

/// `:scale default` on 1.25× `HiDPI`: layout shrinks for redisplay; pixel_*
/// recovers GNU `Fimage_size` (333×233) via `report_scale`.
#[test]
fn splash_svg_scale_default_hidpi_preserves_gnu_image_pixel_extent() {
    let path = romacs_infra::workspace_root()
        .as_path()
        .join("etc/images/splash.svg");
    let data = std::fs::read(&path).expect("splash.svg");
    // layout_scale = 1/1.25, report_scale = 1.25 (ImageScalePolicy::Default).
    let realization = ImageRealization::new(1.0 / 1.25, 1.25, 1.25);
    let decoded = decode_at(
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

/// Encode a non-square image so a swapped or mis-derived axis is visible.
fn encoded_sized_image(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
    let pixels = (0..width * height)
        .flat_map(|index| [u8::try_from(index).expect("small fixture"), 0x40, 0x80, 0xff])
        .collect::<Vec<u8>>();
    encode_rgba(format, width, height, pixels)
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
                    let decoded = decode_at(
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

    let decoded = decode_at(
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
