use super::*;

#[test]
fn box_line_width_preserves_gnu_inside_and_outside_semantics() {
    let scale = DeviceScale::new(2.0).unwrap();
    let inside = BoxLineWidth::from_gnu(-2);
    assert!(inside.is_visible());
    let inside_geometry = inside.logical_geometry(scale);
    assert_eq!(inside_geometry.paint_thickness(), LogicalPixels::new(1.0).unwrap());

    let outside = BoxLineWidth::from_gnu(2);
    assert!(outside.is_visible());
    let outside_geometry = outside.logical_geometry(scale);
    assert_eq!(outside_geometry.paint_thickness(), LogicalPixels::new(1.0).unwrap());
}

#[test]
fn default_box_width_stays_one_device_pixel_at_fractional_scale() {
    let geometry = BoxLineWidth::from_gnu(1).logical_geometry(DeviceScale::new(1.5).unwrap());

    assert!((geometry.paint_thickness().get() - 0.666_666_7).abs() < 1.0e-6);
}

#[test]
fn underline_style_codes_match_gnu_face_underline_type() {
    let styles = [
        (UnderlineStyle::None, 0),
        (UnderlineStyle::Line, 1),
        (UnderlineStyle::Double, 2),
        (UnderlineStyle::Wave, 3),
        (UnderlineStyle::Dotted, 4),
        (UnderlineStyle::Dashed, 5),
    ];

    assert_eq!(UnderlineStyle::default(), UnderlineStyle::None);
    for (style, code) in styles {
        let face = Face {
            underline_style: style,
            ..Face::default()
        };
        assert_eq!(face.has_underline(), code != 0, "{style:?}");
        assert_eq!(style.gnu_code(), code);
        assert_eq!(UnderlineStyle::from_gnu_code(code), Some(style));
    }

    assert_eq!(UnderlineStyle::from_gnu_code(6), None);
}

#[test]
fn box_type_codes_match_gnu_face_box_type() {
    let boxes = [
        (BoxType::None, 0),
        (BoxType::Line, 1),
        (BoxType::Raised3D, 2),
        (BoxType::Sunken3D, 3),
    ];

    assert_eq!(BoxType::default(), BoxType::None);
    for (box_type, code) in boxes {
        assert_eq!(box_type.gnu_code(), code);
        assert_eq!(BoxType::from_gnu_code(code), Some(box_type));
    }

    assert_eq!(BoxType::from_gnu_code(4), None);
}

#[test]
fn test_default_face_values() {
    let face = Face::default();
    assert_eq!(face.id, FaceId::new(0));
    assert_eq!(face.foreground, Color::WHITE);
    assert_eq!(face.background, Color::BLACK);
    assert_eq!(face.font_family, "monospace");
    assert_eq!(crate::Px(face.font_size), crate::Px(10.0));
    assert_eq!(face.font_weight, 400);
    assert_eq!(face.attributes, FaceAttributes::empty());
    assert_eq!(face.underline_style, UnderlineStyle::None);
    assert_eq!(face.box_type, BoxType::None);
    assert_eq!(face.box_line_width, BoxLineWidth::from_gnu(0));
    assert!(face.underline_color.is_none());
    assert!(face.overline_color.is_none());
    assert!(face.strike_through_color.is_none());
    assert!(face.box_color.is_none());
    assert_eq!(face.font_ascent, 0);
    assert_eq!(face.font_descent, 0);
    assert_eq!(
        face.underline_placement,
        UnderlinePosition::FontMetric {
            offset_from_baseline: 1
        }
    );
    assert_eq!(face.underline_thickness, 1);
    let id = FaceId::new(42);
    assert_eq!(Face::new(id), Face { id, ..face });
}

#[test]
fn face_attribute_snapshot_bits_are_stable_and_lossless() {
    for (attribute, bit) in [
        (FaceAttributes::BOLD, 1),
        (FaceAttributes::ITALIC, 2),
        (FaceAttributes::UNDERLINE, 4),
        (FaceAttributes::OVERLINE, 8),
        (FaceAttributes::STRIKE_THROUGH, 16),
        (FaceAttributes::INVERSE, 32),
        (FaceAttributes::BOX, 64),
    ] {
        assert_eq!(
            serde_json::to_value(attribute).unwrap(),
            bit,
            "{attribute:?}"
        );
    }

    let bits = 0x8000_0041_u32;
    let decoded: FaceAttributes = serde_json::from_value(bits.into()).unwrap();
    assert_eq!(decoded.bits(), bits);
    assert_eq!(serde_json::to_value(decoded).unwrap(), bits);
}

#[test]
fn underline_placement_clips_to_the_last_pixel_of_the_row() {
    use UnderlinePosition::{DescentLine, FontMetric};
    let metric = |offset_from_baseline| FontMetric {
        offset_from_baseline,
    };
    for (position, requested, top_y, thickness) in [
        (DescentLine { pixels_above: 0 }, 1.0, 36.0, 1.0),
        (DescentLine { pixels_above: 2 }, 1.0, 34.0, 1.0),
        (DescentLine { pixels_above: 2 }, 3.0, 32.0, 3.0),
        (metric(0), 0.0, 34.0, 1.0),
        (metric(2), 3.0, 35.0, 2.0),
        (metric(4), 2.0, 36.0, 1.0),
    ] {
        assert_eq!(
            position.resolve(20.0, 17.0, 33.0, requested),
            UnderlineGeometry { top_y, thickness },
            "{position:?}, thickness {requested}"
        );
    }
}
