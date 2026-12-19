use crate::{
    ImageColorContext,
    ImageNativeExtent, ImageRealization, ImageRgb, ImageRotation, ImageSequenceId, ImageSizeSpec,
};

#[test]
fn image_realization_resolves_each_geometry_space_without_crossing_units() {
    let native = ImageNativeExtent::new(40, 20);
    let realization = ImageRealization::new(0.75, 2.0, 4.0 / 3.0);

    let geometry =
        realization.resolve_geometry(ImageSizeSpec::default(), native, ImageRotation::Quarter);

    assert_eq!(geometry.layout().dimensions(), (15, 30));
    assert_eq!(geometry.reported().dimensions(), (20, 40));
    assert_eq!(geometry.raster().dimensions(), (30, 60));
}

#[test]
fn image_sequence_identity_excludes_the_retirement_sentinel() {
    assert!(ImageSequenceId::new(0).is_none());
    assert_eq!(ImageSequenceId::new(7).map(ImageSequenceId::get), Some(7));
}

#[test]
fn image_rgb_preserves_black_as_a_real_opaque_color() {
    let black = ImageRgb::from_pixel(0x0000_0000);

    assert_eq!(black.rgb24(), 0x0000_0000);
    assert_eq!(black.rgb8(), [0, 0, 0]);
    assert_eq!(black.rgba8(), [0, 0, 0, 0xff]);
    assert_eq!(
        ImageRgb::from_pixel(0xaa_12_34_56).rgb8(),
        [0x12, 0x34, 0x56]
    );
}

#[test]
fn image_color_context_keeps_foreground_and_background_roles_distinct() {
    let colors = ImageColorContext::from_pixels(0xaa_12_34_56, 0xbb_65_43_21);

    assert_eq!(colors.foreground().rgb24(), 0x12_34_56);
    assert_eq!(colors.background().rgb24(), 0x65_43_21);
    // The frame foreground defaults to the face's own; a caller that knows the
    // frame -- the layout path, whose face basis carries the default face --
    // replaces it (issue #550).
    assert_eq!(colors.frame_foreground().rgb24(), 0x12_34_56);
}

#[test]
fn unresolved_image_color_context_preserves_the_visible_monochrome_fallback() {
    let colors = ImageColorContext::default();

    assert_eq!(colors.foreground().rgb24(), 0x00ff_ffff);
    assert_eq!(colors.background().rgb24(), 0x0000_0000);
}
