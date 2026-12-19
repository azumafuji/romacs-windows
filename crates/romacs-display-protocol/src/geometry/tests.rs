use crate::geometry::{
    DeviceScale, GeometryError, GeometryPoint, GeometryRect, GeometrySize, LogicalPixels,
    ParentFrameSpace, RootSurfaceSpace, SpaceTranslation,
};

#[test]
fn device_scale_rejects_invalid_values() {
    assert!(DeviceScale::new(0.0).is_err());
    assert!(DeviceScale::new(f32::NAN).is_err());
    assert!(DeviceScale::new(f32::INFINITY).is_err());
}

#[test]
fn sizes_reject_negative_and_non_finite_extents() {
    assert!(GeometrySize::from_px(20.0, 0.0).is_ok());
    assert!(GeometrySize::from_px(-1.0, 10.0).is_err());
    assert!(GeometrySize::from_px(10.0, f32::INFINITY).is_err());
    assert!(GeometryPoint::<RootSurfaceSpace>::from_px(-3.0, f32::NAN).is_err());
}

#[test]
fn signed_parent_geometry_translates_into_root_space_without_changing_its_size() {
    let child = GeometryRect::<ParentFrameSpace, LogicalPixels>::new(-5.0, -7.0, 40.0, 30.0)
        .expect("negative origins and nonnegative extents are valid");
    let parent_to_root =
        SpaceTranslation::<ParentFrameSpace, RootSurfaceSpace, LogicalPixels>::from_px(120.0, 48.0)
            .expect("finite translation");

    let rooted: GeometryRect<RootSurfaceSpace, LogicalPixels> = parent_to_root
        .map_rect(&child)
        .expect("finite translated geometry");

    assert_eq!((rooted.x(), rooted.y()), (115.0, 41.0));
    assert_eq!((rooted.width(), rooted.height()), (40.0, 30.0));
}

#[test]
fn same_space_intersection_reports_an_unrepresentable_extent() {
    let first = GeometryRect::<RootSurfaceSpace, LogicalPixels>::new(f32::MAX, 0.0, f32::MAX, 10.0)
        .unwrap();
    let second =
        GeometryRect::<RootSurfaceSpace, LogicalPixels>::new(f32::MAX, 0.0, f32::MAX, 10.0)
            .unwrap();

    assert_eq!(
        first.try_intersection(second),
        Err(GeometryError::InvalidGeometry)
    );
}
