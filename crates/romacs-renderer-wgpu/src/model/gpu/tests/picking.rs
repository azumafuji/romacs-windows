use super::*;
use crate::model::gpu::pick::pick_weights;

#[test]
fn pick_intersection_retains_f64_precision_and_camera_fit() {
    let triangle = [
        [-0.9, -0.8, 0.123_456_789_012_3],
        [0.8, -0.7, -0.234_567_890_123_4],
        [0.1, 0.9, 0.345_678_901_234_5],
    ];
    for (yaw, pitch, logical, size_px, texel) in [
        (0.0, 0.0, (200, 100), (128, 64), (64, 32)),
        (29.0, -17.0, (100, 200), (64, 128), (32, 64)),
    ] {
        let request = PickRequest {
            view: ModelView {
                yaw,
                pitch,
                zoom: 1.3,
                target: [0.0; 3],
            },
            logical,
            size_px,
            texel,
        };
        let weights = pick_weights(triangle, &request).unwrap();
        assert!(weights.iter().all(|w| *w >= 0.0));
        assert!((weights.iter().sum::<f64>() - 1.0).abs() < 1e-14);
        let point = [0, 1, 2].map(|axis| (0..3).map(|i| weights[i] * triangle[i][axis]).sum::<f64>());
        let rotation = request.view.rotation();
        let q = [0, 1].map(|i| (0..3).map(|j| rotation[i][j] * point[j]).sum::<f64>());
        let scale = request.view.zoom * 0.8;
        let sx = scale * (f64::from(logical.1) / f64::from(logical.0)).min(1.0);
        let sy = scale * (f64::from(logical.0) / f64::from(logical.1)).min(1.0);
        let want = [
            ((f64::from(texel.0) + 0.5) / f64::from(size_px.0) * 2.0 - 1.0) / sx,
            (1.0 - (f64::from(texel.1) + 0.5) / f64::from(size_px.1) * 2.0) / sy,
        ];
        assert!((q[0] - want[0]).abs() < 1e-14);
        assert!((q[1] - want[1]).abs() < 1e-14);
    }
    let request = PickRequest {
        view: ModelView::default(),
        logical: (64, 64),
        size_px: (64, 64),
        texel: (32, 32),
    };
    assert!(pick_weights([[0.0; 3]; 3], &request).is_none());
}

fn pick_now(device: &wgpu::Device, queue: &wgpu::Queue, gpu: &mut ModelGpu, request: PickRequest) -> RawPick {
    gpu.pick_start(device, queue, &request).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match gpu.pick_poll(device) {
            PickPoll::Done(raw) => return raw,
            PickPoll::Pending => {
                assert!(std::time::Instant::now() < deadline, "pick timed out");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            other => panic!("pick failed: {other:?}"),
        }
    }
}

/// §5.4 pick cases: depth order, background, barycentric reconstruction
/// in original coordinates, a coplanar tie, and the same place picked at
/// two DPI sizes.
#[test]
fn picks_name_the_covering_face_and_point() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let near = parse_obj(b"v -1 -1 1\nv 1 -1 1\nv 0 1 1\nf 1 2 3\n", remaining_limits(&[])).unwrap();
    let far = parse_obj(
        b"v -1 -1 -1\nv 1 -1 -1\nv 0 1 -1\nf 1 2 3\n",
        remaining_limits(&[]),
    )
    .unwrap();
    // The far mesh is listed first, so only the depth test can put the near
    // one (mesh 1) on top.
    let scene = ModelScene::new(vec![far, near]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (64, 64)).unwrap();
    let request = |size: u32, texel: (u32, u32)| PickRequest {
        view: ModelView::default(),
        logical: (64, 64),
        size_px: (size, size),
        texel,
    };
    let hit = pick_now(&device, &queue, &mut gpu, request(64, (32, 36)))
        .hit
        .expect("centre hits");
    let (mesh, face) = scene.locate(hit.0).unwrap();
    assert_eq!((mesh, face), (1, 0), "nearer mesh wins");
    let point = scene.point_on(mesh, face, hit.1).unwrap();
    // Texel centre (32.5, 36.5) of 64: NDC (0.0156, -0.1406); normalised
    // position = NDC / 0.8, original = normalised * radius (centre 0).
    let r = scene.radius();
    let want_x = (32.5 / 64.0 * 2.0 - 1.0) / 0.8 * r;
    let want_y = (1.0 - 36.5 / 64.0 * 2.0) / 0.8 * r;
    assert!((point[0] - want_x).abs() < 1e-4, "{point:?} x {want_x}");
    assert!((point[1] - want_y).abs() < 1e-4, "{point:?} y {want_y}");
    assert!((point[2] - 1.0).abs() < 1e-9, "on the near plane: {point:?}");

    assert_eq!(
        pick_now(&device, &queue, &mut gpu, request(64, (0, 0))).hit,
        None,
        "corner is background"
    );

    // Twice the texels: texel (64, 72) is the same place.
    let hit2 = pick_now(&device, &queue, &mut gpu, request(128, (64, 72)))
        .hit
        .expect("hit at 2x");
    let point2 = scene.point_on(1, 0, hit2.1).unwrap();
    let want_x2 = (64.5 / 128.0 * 2.0 - 1.0) / 0.8 * r;
    assert!((point2[0] - want_x2).abs() < 1e-4, "{point2:?} x {want_x2}");

    // Coplanar duplicates: the first drawn (lowest global face) wins.
    let a = parse_obj(QUAD, remaining_limits(&[])).unwrap();
    let b = parse_obj(QUAD, remaining_limits(&[])).unwrap();
    let tie = ModelScene::new(vec![a, b]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &tie, (64, 64)).unwrap();
    let hit = pick_now(&device, &queue, &mut gpu, request(64, (42, 42)))
        .hit
        .unwrap();
    assert_eq!(tie.locate(hit.0), Some((0, 0)));
}

#[test]
fn a_second_pick_waits_for_the_first_mapping() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let scene = ModelScene::new(vec![parse_obj(QUAD, remaining_limits(&[])).unwrap()]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (32, 32)).unwrap();
    let request = PickRequest {
        view: ModelView::default(),
        logical: (32, 32),
        size_px: (32, 32),
        texel: (16, 16),
    };
    gpu.pick_start(&device, &queue, &request).unwrap();
    assert!(gpu.pick_start(&device, &queue, &request).is_err());
    let raw = pick_now_after_start(&device, &mut gpu);
    assert!(raw.hit.is_some());
    assert_eq!(gpu.pick_poll(&device), PickPoll::Idle);
}

fn pick_now_after_start(device: &wgpu::Device, gpu: &mut ModelGpu) -> RawPick {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match gpu.pick_poll(device) {
            PickPoll::Done(raw) => return raw,
            PickPoll::Pending => assert!(std::time::Instant::now() < deadline),
            other => panic!("{other:?}"),
        }
    }
}

/// The pick pass skips hidden and unpickable meshes, so a click passes
/// through a click-through ghost (or an unpickable solid) to what lies
/// behind it.
#[test]
fn picks_pass_through_hidden_and_unpickable_meshes() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let (scene, mut gpu) = stacked(&device, &queue);
    let request = PickRequest {
        view: ModelView::default(),
        logical: (64, 64),
        size_px: (64, 64),
        texel: (32, 36),
    };
    let mut mesh_at = |display: Vec<ModelMeshDisplay>| {
        gpu.render(&device, &queue, &displaying(display)).unwrap();
        pick_now(&device, &queue, &mut gpu, request)
            .hit
            .map(|(face, _)| scene.locate(face).unwrap().0)
    };
    let default = ModelMeshDisplay::default();
    assert_eq!(mesh_at(Vec::new()), Some(0), "the near mesh by default");
    assert_eq!(
        mesh_at(vec![shown(ModelMeshMode::Ghost, false, [0.0, 1.0, 0.0], None)]),
        Some(1)
    );
    assert_eq!(
        mesh_at(vec![shown(ModelMeshMode::Ghost, true, [0.0, 1.0, 0.0], None)]),
        Some(0)
    );
    assert_eq!(
        mesh_at(vec![shown(ModelMeshMode::Visible, false, [0.0, 1.0, 0.0], None)]),
        Some(1)
    );
    assert_eq!(
        mesh_at(vec![
            ModelMeshDisplay::new(ModelMeshMode::Hidden, true, None, None),
            default
        ]),
        Some(1)
    );
    let hidden = ModelMeshDisplay::new(ModelMeshMode::Hidden, true, None, None);
    assert_eq!(
        mesh_at(vec![hidden, hidden]),
        None,
        "nothing pickable: background"
    );
}

/// A panned camera draws and picks around its target: the texel over the
/// target is the target's point, in original coordinates.
#[test]
fn a_far_target_keeps_an_orbited_model_inside_the_depth_range() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let quad = parse_obj(QUAD, remaining_limits(&[])).unwrap();
    let scene = ModelScene::new(vec![quad]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (64, 64)).unwrap();
    // Looking along (1, 1, 1) at the corner target: the quad's far corner
    // lies about 4.2 deep, past the old depth mapping's reach of 4.
    let view = ModelView {
        target: [2.0, 2.0, 2.0],
        ..ModelView::new((-1.0f64 / 3.0f64.sqrt()).asin().to_degrees(), 45.0, 0.5)
    };
    let corner = [
        -0.9 * std::f64::consts::FRAC_1_SQRT_2,
        -0.9 * std::f64::consts::FRAC_1_SQRT_2,
        0.0,
    ];
    let q = view.camera_point(corner);
    assert!(q[2].abs() > 4.0, "{q:?}");
    let scale = clip_scale(&view, 64, 64);
    let ndc = [q[0] * f64::from(scale[0]), q[1] * f64::from(scale[1])];
    let texel = [(ndc[0] + 1.0) * 32.0, (1.0 - ndc[1]) * 32.0].map(|t| px::extent64(t.floor()));
    gpu.render(&device, &queue, &draw(view, (64, 64), [0.0, 0.0, 1.0, 1.0]))
        .unwrap();
    let raw = pick_now(
        &device,
        &queue,
        &mut gpu,
        PickRequest {
            view,
            logical: (64, 64),
            size_px: (64, 64),
            texel: (texel[0], texel[1]),
        },
    );
    assert!(raw.hit.is_some(), "the far corner at texel {texel:?} was clipped");
}

#[test]
fn a_panned_view_draws_and_picks_around_its_target() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let quad = parse_obj(QUAD, remaining_limits(&[])).unwrap();
    let scene = ModelScene::new(vec![quad]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (64, 64)).unwrap();
    let view = ModelView {
        target: [0.3, -0.2, 0.0],
        ..ModelView::new(0.0, 0.0, 4.0)
    };
    gpu.render(&device, &queue, &draw(view, (64, 64), [0.0, 0.0, 1.0, 1.0]))
        .unwrap();
    let raw = pick_now(
        &device,
        &queue,
        &mut gpu,
        PickRequest {
            view,
            logical: (64, 64),
            size_px: (64, 64),
            texel: (32, 32),
        },
    );
    let (face, weights) = raw.hit.expect("the target is on the quad");
    let (mesh, face) = scene.locate(face).unwrap();
    let point = scene.point_on(mesh, face, weights).unwrap();
    // Texel centre (32.5, 32.5): NDC (1/64, -1/64), so the normalised point
    // is the target plus NDC / (0.8 * zoom).
    let offset = 1.0 / 64.0 / (0.8 * 4.0);
    let want = [0.3 + offset, -0.2 - offset].map(|n| n * scene.radius());
    for axis in 0..2 {
        let got = point[axis] - scene.centre()[axis];
        assert!(
            (got - want[axis]).abs() < 1e-6,
            "axis {axis}: {point:?} want {want:?}"
        );
    }
}
