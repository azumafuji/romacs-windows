use super::*;

#[test]
fn a_root_surface_point_lands_on_itself_in_its_presentation() {
    let surface = GeometryPoint::<RootSurfaceSpace, LogicalPixels>::from_px(120.0, 48.0)
        .expect("a valid surface point");
    let mapped = PresentationFramePoint::on_root_surface(PresentationId::new(7), surface);
    assert_eq!(mapped.presentation(), PresentationId::new(7));
    assert_eq!((mapped.x(), mapped.y()), (120.0, 48.0));
}
