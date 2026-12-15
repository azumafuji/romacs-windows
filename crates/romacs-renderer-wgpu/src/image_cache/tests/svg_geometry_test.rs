use super::*;

fn query_data_intrinsic_extent(data: &[u8]) -> Option<ImageIntrinsicExtent> {
    crate::image_probe::probe_intrinsic_extent(ImageProbeSource::Data(data))
        .or_else(|| crate::svg::query_intrinsic_extent(data))
}

/// Header-only dimensions as a bounding integer extent.
fn query_data_dimensions(data: &[u8]) -> Option<ImageNativeExtent> {
    query_data_intrinsic_extent(data).map(|intrinsic| {
        let (width, height) = intrinsic.dimensions();
        ImageNativeExtent::new(px::extent64(width.ceil()), px::extent64(height.ceil()))
    })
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
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="52.910000000000004" height="17.75"/>"#;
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
