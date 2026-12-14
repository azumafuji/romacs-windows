use super::*;

mod layers;
mod picking;
use romacs_display_protocol::model::{MODEL_BONE_RGB, ModelMeshDisplay, ModelMeshMode};
use crate::model::obj::parse_obj;
use crate::model::scene::remaining_limits;

/// A headless device, or `None` to skip; `ROMACS_MODEL_REQUIRE_EVIDENCE=1`
/// makes a missing adapter a failure instead of a silent pass.
fn try_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let device = open_device();
    assert!(
        device.is_some() || std::env::var_os("ROMACS_MODEL_REQUIRE_EVIDENCE").is_none(),
        "GPU evidence required but no headless wgpu adapter"
    );
    device
}

fn open_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    open_device_with(wgpu::Limits::default())
}

fn open_device_with(required_limits: wgpu::Limits) -> Option<(wgpu::Device, wgpu::Queue)> {
    crate::gpu_policy::test_gpu::device(&wgpu::DeviceDescriptor {
        label: Some("model-gpu-test"),
        required_limits,
        ..Default::default()
    })
}

/// Test-only readback of the resolved texture as tightly packed RGBA8.
fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, gpu: &ModelGpu) -> Vec<u8> {
    let texture = &gpu.targets.texture;
    assert_eq!(gpu.size_px(), (texture.width(), texture.height()));
    crate::gpu_policy::test_gpu::read_texture(device, queue, texture, std::time::Duration::from_secs(10))
}

/// A plain draw: `view`, square-or-not logical size, no highlight.
fn draw(view: ModelView, logical: (u32, u32), background: [f32; 4]) -> ModelDraw {
    ModelDraw {
        view,
        logical,
        background,
        highlight: GpuHighlight::default(),
        display: Vec::new(),
    }
}

fn selecting(mut d: ModelDraw, mesh: u16) -> ModelDraw {
    d.highlight.mesh = Some(mesh);
    d
}

fn pixel(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

#[test]
fn rotation_is_ry_times_rx() {
    let r = ModelView {
        yaw: 90.0,
        pitch: 0.0,
        zoom: 1.0,
        target: [0.0; 3],
    }
    .rotation();
    // Ry(90) maps +x to -z and +z to +x.
    let apply = |v: [f64; 3]| [0, 1, 2].map(|i| r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2]);
    let x = apply([1.0, 0.0, 0.0]);
    assert!((x[2] + 1.0).abs() < 1e-12 && x[0].abs() < 1e-12);
    let r = ModelView {
        yaw: 0.0,
        pitch: 90.0,
        zoom: 1.0,
        target: [0.0; 3],
    }
    .rotation();
    // Rx(90) maps +y to +z.
    let y = [0, 1, 2].map(|i| r[i][1]);
    assert!((y[2] - 1.0).abs() < 1e-12);
}

#[test]
fn clip_scale_fits_the_shorter_axis() {
    let v = ModelView::default();
    for (width, height, expected) in [(100, 100, [0.8, 0.8]), (200, 100, [0.4, 0.8]), (100, 200, [0.8, 0.4])] {
        let scale = clip_scale(&v, width, height);
        assert!(scale.eq(&expected), "{width} × {height}: {scale:?} != {expected:?}");
    }
}

/// Regression (Sol slice review MUST 3): clamping each edge on its own
/// turned a 2048x512 model at scale 2 into a 2048x1024 texture, so a
/// circle composited into the 4:1 slot came out twice as wide.
#[test]
fn target_size_keeps_the_logical_aspect_when_capped() {
    assert_eq!(model_target_px(2048, 512, 2.0, 2048), (2048, 512));
    assert_eq!(model_target_px(512, 2048, 2.0, 2048), (512, 2048));
    assert_eq!(model_target_px(520, 520, 1.5, 2048), (780, 780));
    assert_eq!(model_target_px(300, 200, 1.0, 2048), (300, 200));
    assert_eq!(
        model_target_px(1, 10_000, 1.0, 2048),
        (1, 2048),
        "never zero"
    );
    assert_eq!(
        model_target_px(100, 50, f32::NAN, 2048),
        (100, 50),
        "bad scale is 1"
    );
    for (w, h, s) in [
        (2048u32, 512u32, 2.0f32),
        (1500, 700, 3.0),
        (4000, 3000, 1.25),
    ] {
        let (pw, ph) = model_target_px(w, h, s, 2048);
        let (logical, physical) = (f64::from(w) / f64::from(h), f64::from(pw) / f64::from(ph));
        assert!(pw <= 2048 && ph <= 2048);
        assert!(
            (physical / logical - 1.0).abs() < 0.01,
            "{w}x{h}@{s} -> {pw}x{ph}"
        );
    }
}

/// Targets beyond the device's texture limit are an error, never a wgpu
/// validation panic.
#[test]
fn oversized_target_is_an_error() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let mesh = parse_obj(
        b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        remaining_limits(&[]),
    )
    .unwrap();
    let scene = ModelScene::new(vec![mesh]).unwrap();
    let over = device.limits().max_texture_dimension_2d + 1;
    assert!(ModelGpu::new(&device, &queue, &scene, (over, 4)).is_err());
    assert!(ModelGpu::new(&device, &queue, &scene, (4, 0)).is_err());
}

/// Regression (Sol slice review r2 MUST 1): a GPU resource rejected at
/// creation must come back as an error, never unwind. A destroyed device
/// rejects every buffer before any driver allocation, so this exercises the
/// invalid-resource path (`create_buffer_init` panicked mapping the invalid
/// buffer), not real out-of-memory recovery.
#[test]
fn rejected_resources_are_an_error_not_a_panic() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let mesh = parse_obj(
        b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        remaining_limits(&[]),
    )
    .unwrap();
    let scene = ModelScene::new(vec![mesh]).unwrap();
    device.destroy();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ModelGpu::new(&device, &queue, &scene, (16, 16)).map(|_| ())
    }));
    assert!(
        matches!(outcome, Ok(Err(_))),
        "rejected creation must be Err (unwound: {})",
        outcome.is_err()
    );
}

/// Drawing and picking on a device lost after creation must not unwind.
/// wgpu reports device loss through its callback rather than error scopes,
/// so the outcome may be Ok; what matters is that the render thread lives.
#[test]
fn drawing_after_device_loss_does_not_unwind() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let mesh = parse_obj(
        b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        remaining_limits(&[]),
    )
    .unwrap();
    let scene = ModelScene::new(vec![mesh]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (16, 16)).unwrap();
    device.destroy();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = gpu.render(
            &device,
            &queue,
            &draw(ModelView::default(), (16, 16), [0.0, 0.0, 0.0, 1.0]),
        );
        let _ = gpu.pick_start(
            &device,
            &queue,
            &PickRequest {
                view: ModelView::default(),
                logical: (16, 16),
                size_px: (16, 16),
                texel: (8, 8),
            },
        );
        let _ = gpu.pick_poll(&device);
        let _ = gpu.resize(&device, (8, 8));
    }));
    assert!(outcome.is_ok(), "device loss unwound");
}

/// A one-triangle scene.
fn triangle() -> ModelScene {
    let mesh = parse_obj(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n", remaining_limits(&[])).unwrap();
    ModelScene::new(vec![mesh]).unwrap()
}

/// `ModelGpu::new` on DEVICE as an Err, never Ok or an unwind; then the
/// device still completes ordinary submitted work.
fn refused_and_device_survives(device: &wgpu::Device, queue: &wgpu::Queue) -> String {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ModelGpu::new(device, queue, &triangle(), (16, 16)).map(|_| ())
    }));
    let error = outcome.expect("the refusal unwound").expect_err("the model must be refused");
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("after"),
        size: 16,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, &[7u8; 16]);
    queue.submit(None);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device
        .poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(std::time::Duration::from_secs(10)) })
        .unwrap();
    assert_eq!(&buffer.slice(..).get_mapped_range().unwrap()[..], &[7u8; 16]);
    error
}

/// A device with an OpenGL 3.3 GPU's limits (no storage buffers) refuses a
/// model with the words the display logs for it, before any GPU work.
#[test]
fn a_gl33_device_refuses_the_model_and_survives() {
    let device = crate::gpu_policy::test_gpu::gl33_device();
    assert!(
        device.is_some() || std::env::var_os("ROMACS_MODEL_REQUIRE_EVIDENCE").is_none(),
        "GPU evidence required but no headless wgpu adapter"
    );
    let Some((device, queue)) = device else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let lacking = unsupported(&device.limits(), wgpu::DownlevelFlags::all()).expect("no storage buffers");
    assert_eq!(refused_and_device_survives(&device, &queue), format!("off on this GPU: {lacking}"));
}

/// What the limits preflight cannot see (here a device without the
/// uniform buffer the camera needs; on hardware, an adapter without
/// `DownlevelFlags::VERTEX_STORAGE`) the GPU error scope turns into an error.
#[test]
fn a_rejection_past_the_preflight_is_a_scoped_error_and_the_device_survives() {
    let device = open_device_with(wgpu::Limits {
        max_uniform_buffers_per_shader_stage: 0,
        ..wgpu::Limits::default()
    });
    assert!(
        device.is_some() || std::env::var_os("ROMACS_MODEL_REQUIRE_EVIDENCE").is_none(),
        "GPU evidence required but no headless wgpu adapter"
    );
    let Some((device, queue)) = device else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    assert_eq!(unsupported(&device.limits(), wgpu::DownlevelFlags::all()), None);
    let error = refused_and_device_survives(&device, &queue);
    assert!(error.starts_with("model GPU resources rejected"), "rejected by the scope: {error}");
}

#[test]
fn view_validation_matches_gnosis() {
    assert!(
        ModelView {
            yaw: 0.0,
            pitch: -90.0,
            zoom: 1.1,
            target: [0.0; 3],
        }
        .validated()
        .is_ok()
    );
    assert!(
        ModelView {
            yaw: f64::NAN,
            pitch: 0.0,
            zoom: 1.0,
            target: [0.0; 3],
        }
        .validated()
        .is_err()
    );
    assert!(
        ModelView {
            yaw: 0.0,
            pitch: 0.0,
            zoom: 0.05,
            target: [0.0; 3],
        }
        .validated()
        .is_err()
    );
    assert!(
        ModelView {
            yaw: 2e6,
            pitch: 0.0,
            zoom: 1.0,
            target: [0.0; 3],
        }
        .validated()
        .is_err()
    );
}

#[test]
fn nearer_triangle_wins_and_background_clears() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    // Two overlapping triangles: the near one (z = +1, towards the viewer)
    // is mesh 0 and drawn first, the far one (z = -1) is mesh 1 and drawn
    // last, so only the depth test keeps the near one on top; the selected
    // far mesh must not show.
    let far = parse_obj(
        b"v -1 -1 -1\nv 1 -1 -1\nv 0 1 -1\nf 1 2 3\n",
        remaining_limits(&[]),
    )
    .unwrap();
    let near = parse_obj(
        b"v -1 -1 1\nv 1 -1 1\nv 0 1 1\nf 1 2 3\n",
        remaining_limits(&[]),
    )
    .unwrap();
    let scene = ModelScene::new(vec![near, far]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (64, 64)).unwrap();
    gpu.render(
        &device,
        &queue,
        &selecting(
            draw(ModelView::default(), (64, 64), [0.0, 0.0, 1.0, 1.0]),
            1,
        ),
    )
    .unwrap();
    let rgba = read_rgba(&device, &queue, &gpu);
    let centre = pixel(&rgba, 64, 32, 34);
    // Facing normal (0,0,1): light = 0.28 + 0.72 * |n.l| with
    // l = normalize(-0.4,0.6,1) -> 0.28 + 0.72 * 0.8111 = 0.864.
    // bone red 0.92 * 0.864 = 0.795 -> 203 after sRGB encode of its decode.
    assert!(
        (i32::from(centre[0]) - 203).abs() <= 2,
        "near (unselected) bone triangle on top: {centre:?}"
    );
    assert!(centre[2] < 160, "not the blue background: {centre:?}");
    assert_eq!(
        pixel(&rgba, 64, 0, 0),
        [0, 0, 255, 255],
        "corner is background"
    );
}

/// The background is an Emacs (sRGB) colour like every face colour, so the
/// texture holds its bytes unchanged.  Regression: the slice GUI proof showed
/// `[0.02 0.02 0.03]` as srgb(39,39,48) because the clear colour was taken
/// as linear and encoded a second time.
#[test]
fn background_is_srgb_and_lands_as_its_own_bytes() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let mesh = parse_obj(
        b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n",
        remaining_limits(&[]),
    )
    .unwrap();
    let scene = ModelScene::new(vec![mesh]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (16, 16)).unwrap();
    gpu.render(
        &device,
        &queue,
        &draw(ModelView::default(), (16, 16), [0.02, 0.02, 0.03, 1.0]),
    )
    .unwrap();
    let rgba = read_rgba(&device, &queue, &gpu);
    let corner = pixel(&rgba, 16, 0, 0);
    for (got, want) in corner.iter().zip([5u8, 5, 8, 255]) {
        assert!(
            (i32::from(*got) - i32::from(want)).abs() <= 1,
            "corner {corner:?} != sRGB bytes [5, 5, 8, 255]"
        );
    }
}

/// Render the real Gnosis scene to a PNG for visual evidence, when present.
/// `ROMACS_MODEL_PNG_SCENE` is a directory of OBJ files (rendered in name
/// order) and `ROMACS_MODEL_PNG_OUT` the PNG to write.
#[test]
fn render_real_scene_png() {
    let (Ok(dir), Ok(out)) = (
        std::env::var("ROMACS_MODEL_PNG_SCENE"),
        std::env::var("ROMACS_MODEL_PNG_OUT"),
    ) else {
        assert!(
            std::env::var_os("ROMACS_MODEL_REQUIRE_EVIDENCE").is_none(),
            "render evidence required but ROMACS_MODEL_PNG_* unset"
        );
        eprintln!("skipping: no real scene");
        return;
    };
    let Some((device, queue)) = try_device() else {
        panic!("no wgpu adapter for the real-scene render");
    };
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "obj"))
        .collect();
    paths.sort();
    let never = || false;
    let mut meshes = Vec::new();
    for path in &paths {
        let mesh =
            crate::model::read_obj_file(path, None, remaining_limits(&meshes), &never).unwrap();
        meshes.push(mesh);
    }
    let scene = ModelScene::new(meshes).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (768, 768)).unwrap();
    let view = ModelView {
        yaw: 0.0,
        pitch: -90.0,
        zoom: 1.1,
        target: [0.0; 3],
    };
    gpu.render(
        &device,
        &queue,
        &selecting(draw(view, (768, 768), [0.0, 0.0, 0.0, 1.0]), 1),
    )
    .unwrap();
    let rgba = read_rgba(&device, &queue, &gpu);
    image::save_buffer(&out, &rgba, 768, 768, image::ColorType::Rgba8).unwrap();
    eprintln!(
        "wrote {out}: {} meshes, {} triangles, {} GPU bytes",
        scene.meshes().len(),
        scene.triangle_count(),
        gpu.geometry_bytes + target_bytes(768, 768)
    );
}

/// Deferred Sol slice SHOULD: a combined yaw and pitch, checked against
/// canvas-3d's own construction (`ry @ rx` of the two 4x4 matrices,
/// render.py) multiplied out here, not against the closed form under test.
#[test]
fn combined_yaw_and_pitch_match_canvas_3d() {
    let (yaw, pitch) = (30.0f64, -50.0f64);
    let (y, p) = (yaw.to_radians(), pitch.to_radians());
    let (cy, sy, cp, sp) = (y.cos(), y.sin(), p.cos(), p.sin());
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rx = [[1.0, 0.0, 0.0], [0.0, cp, -sp], [0.0, sp, cp]];
    let mut want = [[0.0f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            want[i][j] = (0..3).map(|k| ry[i][k] * rx[k][j]).sum();
        }
    }
    let got = ModelView {
        yaw,
        pitch,
        zoom: 1.0,
        target: [0.0; 3],
    }
    .rotation();
    for i in 0..3 {
        for j in 0..3 {
            assert!((got[i][j] - want[i][j]).abs() < 1e-15, "{i},{j}");
        }
    }
}

/// Deferred Sol slice SHOULD: the camera fit follows the logical aspect,
/// so a capped or rounded physical target frames the model as its glyph.
#[test]
fn camera_fit_uses_the_logical_aspect() {
    let v = ModelView::default();
    // 2048x32 logical renders at 2048x32 (or less when capped); the fit is
    // the logical 64:1, whatever the physical rounding.
    let [sx, sy] = clip_scale(&v, 2048, 32);
    assert!((f64::from(sx) - 0.8 / 64.0).abs() < 1e-7 && sy.eq(&0.8));
}

#[test]
fn byte_accounting_matches_the_design_formula() {
    let uniform = std::mem::size_of::<CameraUniform>() as u64;
    // Region marks: 4 bits per face, 64 faces in 8 words.
    assert_eq!(
        geometry_bytes(10, 64),
        160 + 768 + 1024 + 32 + 2 * uniform + 255 * 32 + 12 + 256
    );
    assert_eq!(target_bytes(10, 20), 200 * 36);
}

const QUAD: &[u8] = b"v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\nf 1 2 3 4\n";

#[test]
fn resize_replaces_the_targets_and_keeps_drawing() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let scene = ModelScene::new(vec![parse_obj(QUAD, remaining_limits(&[])).unwrap()]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (32, 32)).unwrap();
    gpu.resize(&device, (48, 24)).unwrap();
    assert_eq!(gpu.size_px(), (48, 24));
    assert_eq!(
        (gpu.texture().0.width(), gpu.texture().0.height()),
        (48, 24)
    );
    gpu.render(
        &device,
        &queue,
        &draw(ModelView::default(), (48, 24), [0.0, 0.0, 0.0, 1.0]),
    )
    .unwrap();
    let rgba = read_rgba(&device, &queue, &gpu);
    assert!(pixel(&rgba, 48, 24, 12)[0] > 150, "quad drawn after resize");
    let over = device.limits().max_texture_dimension_2d + 1;
    assert!(gpu.resize(&device, (over, 4)).is_err());
    assert_eq!(
        gpu.size_px(),
        (48, 24),
        "failed resize keeps the old targets"
    );
}

/// Near (mesh 0, z = +1) and far (mesh 1, z = -1) triangles over the
/// centre, on a blue background.
fn stacked(device: &wgpu::Device, queue: &wgpu::Queue) -> (ModelScene, ModelGpu) {
    let near = parse_obj(b"v -1 -1 1\nv 1 -1 1\nv 0 1 1\nf 1 2 3\n", remaining_limits(&[])).unwrap();
    let far = parse_obj(b"v -1 -1 -1\nv 1 -1 -1\nv 0 1 -1\nf 1 2 3\n", remaining_limits(&[])).unwrap();
    let scene = ModelScene::new(vec![near, far]).unwrap();
    let gpu = ModelGpu::new(device, queue, &scene, (64, 64)).unwrap();
    (scene, gpu)
}

fn displaying(display: Vec<ModelMeshDisplay>) -> ModelDraw {
    ModelDraw {
        display,
        ..draw(ModelView::default(), (64, 64), [0.0, 0.0, 1.0, 1.0])
    }
}

fn shown(mode: ModelMeshMode, pickable: bool, rgb: [f32; 3], alpha: Option<f32>) -> ModelMeshDisplay {
    ModelMeshDisplay::new(mode, pickable, Some(rgb), alpha)
}

/// Per-mesh display: a visible mesh in its own colour, a hidden one not
/// drawn, and a ghost blended over what lies behind it, which shows
/// through.
#[test]
fn mesh_display_colours_hides_and_ghosts() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let (_, mut gpu) = stacked(&device, &queue);
    let mut centre = |display| {
        gpu.render(&device, &queue, &displaying(display)).unwrap();
        pixel(&read_rgba(&device, &queue, &gpu), 64, 32, 34)
    };
    let bone = centre(Vec::new());
    assert!((i32::from(bone[0]) - 203).abs() <= 2, "default is bone: {bone:?}");
    let green = centre(vec![shown(ModelMeshMode::Visible, true, [0.0, 1.0, 0.0], None)]);
    assert!(green[1] > 200 && green[0] < 10 && green[2] < 10, "near mesh in its colour: {green:?}");
    let hidden = centre(vec![
        shown(ModelMeshMode::Hidden, true, [0.0, 1.0, 0.0], None),
        ModelMeshDisplay::default(),
    ]);
    assert_eq!(hidden, bone, "the far bone mesh shows where the near one is hidden");
    let both_hidden = centre(vec![ModelMeshDisplay::new(ModelMeshMode::Hidden, true, None, None); 2]);
    assert_eq!(both_hidden, [0, 0, 255, 255], "nothing drawn: background");
    let ghost = centre(vec![shown(ModelMeshMode::Ghost, false, [0.0, 1.0, 0.0], Some(0.5))]);
    assert!(ghost[1] > bone[1] && ghost[0] < bone[0] && ghost[0] > 60, "green ghost over the bone: {ghost:?}");
    // A ghost writes no depth: the far mesh behind it is still drawn
    // first, so a ghost alone over the background blends with blue.
    let lone_ghost = centre(vec![
        shown(ModelMeshMode::Ghost, false, [0.0, 1.0, 0.0], Some(0.5)),
        ModelMeshDisplay::new(ModelMeshMode::Hidden, true, None, None),
    ]);
    assert!(lone_ghost[2] > 100 && lone_ghost[1] > 100, "ghost over the background: {lone_ghost:?}");
    // Back to the default display: the bone picture exactly.
    assert_eq!(centre(Vec::new()), bone);
}
