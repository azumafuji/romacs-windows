use super::*;

#[test]
fn only_a_cpu_adapter_is_software() {
    let software = |device_type| !RenderQualityPolicy::negotiate(
        RenderBackendProfile::from_device_type(device_type),
        &VisualConfig::default(),
    )
    .allows_dynamic_effects();
    assert!(software(wgpu::DeviceType::Cpu));
    for device_type in [
        wgpu::DeviceType::Other,
        wgpu::DeviceType::IntegratedGpu,
        wgpu::DeviceType::DiscreteGpu,
        wgpu::DeviceType::VirtualGpu,
    ] {
        assert!(!software(device_type), "{device_type:?}");
    }
}

#[test]
fn face_transitions_run_only_with_motion_on_a_gpu() {
    let ms = |profile, reduced, face_transition_ms| {
        let requested = VisualConfig {
            motion: romacs_display_protocol::MotionConfig { reduced, face_transition_ms },
            ..VisualConfig::default()
        };
        RenderQualityPolicy::negotiate(profile, &requested).face_transition().map(|d| d.as_millis())
    };
    assert_eq!(ms(RenderBackendProfile::hardware(), false, 90), Some(90));
    assert_eq!(ms(RenderBackendProfile::hardware(), true, 90), None, "reduced motion");
    assert_eq!(ms(RenderBackendProfile::hardware(), false, 0), None, "0 ms");
    if !forced_layer_animation() {
        assert_eq!(ms(RenderBackendProfile::software(), false, 90), None, "a software adapter");
    }
}
