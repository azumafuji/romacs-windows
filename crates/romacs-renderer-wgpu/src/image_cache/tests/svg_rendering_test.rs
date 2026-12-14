use super::*;

use std::sync::Arc;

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
            Arc::new(encode_rgba(format, 1, 1, vec![0x12, 0x34, 0x56, 0xff])),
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
