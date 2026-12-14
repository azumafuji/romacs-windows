use super::*;
use crate::model::assert_xyz;

fn region(faces: &[u32], color: [f32; 3]) -> GpuLayer {
    GpuLayer {
        color,
        paint: GpuPaint::Faces(faces.to_vec()),
    }
}

fn render_layers(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    gpu: &mut ModelGpu,
    layers: Vec<GpuLayer>,
) -> Vec<u8> {
    let mut d = draw(ModelView::default(), gpu.size_px(), [0.0, 0.0, 0.0, 1.0]);
    d.highlight.layers = layers;
    gpu.render(device, queue, &d).unwrap();
    read_rgba(device, queue, gpu)
}

fn blue_marked(px: [u8; 4]) -> bool {
    // Bone blue 0.59 * light, highlight blue 0.2 * light (light 0.864 for a
    // facing quad): about 130 against 44 after the sRGB round trip.
    px[2] < 80
}

/// Region marks paint exactly the listed faces; a point target paints a
/// disc of its radius around the barycentric point, on its own mesh.
#[test]
fn region_and_point_targets_paint_the_right_fragments() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let scene = ModelScene::new(vec![parse_obj(QUAD, remaining_limits(&[])).unwrap()]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (64, 64)).unwrap();
    // Faces fan from vertex 0: face 0 is the lower-right half (x > y),
    // face 1 the upper-left half.
    let mut d = draw(ModelView::default(), (64, 64), [0.0, 0.0, 0.0, 1.0]);
    d.highlight.faces = Some(vec![1]);
    gpu.render(&device, &queue, &d).unwrap();
    let rgba = read_rgba(&device, &queue, &gpu);
    assert!(blue_marked(pixel(&rgba, 64, 22, 22)), "face 1 marked");
    assert!(!blue_marked(pixel(&rgba, 64, 42, 42)), "face 0 not marked");

    let centre = scene.point_on(0, 0, [0.5, 0.0, 0.5]).expect("point on face 0");
    assert_xyz(centre, [0.0, 0.0, 0.0]);
    let mut d = draw(ModelView::default(), (64, 64), [0.0, 0.0, 0.0, 1.0]);
    d.highlight.point = Some(GpuPoint {
        mesh: 0,
        centre: scene.normalise(centre),
        radius: px::narrow(0.3 / scene.radius()),
    });
    gpu.render(&device, &queue, &d).unwrap();
    let rgba = read_rgba(&device, &queue, &gpu);
    assert!(blue_marked(pixel(&rgba, 64, 32, 32)), "inside the disc");
    // (18, 18) is on the quad (it spans texels 14..50) but 0.74 from the
    // centre in normalised units, beyond the 0.21 radius.
    assert!(pixel(&rgba, 64, 18, 18)[0] > 150, "on the quad");
    assert!(!blue_marked(pixel(&rgba, 64, 18, 18)), "outside the disc");
    // The same point on another mesh index paints nothing here.
    d.highlight.point = Some(GpuPoint {
        mesh: 1,
        ..d.highlight.point.unwrap()
    });
    gpu.render(&device, &queue, &d).unwrap();
    let rgba = read_rgba(&device, &queue, &gpu);
    assert!(!blue_marked(pixel(&rgba, 64, 32, 32)), "other mesh only");
}

/// The dominant channel of a lit fragment: 0 red, 1 green, 2 blue, or
/// `None` for unmarked bone (all channels well lit).
fn layer_channel(px: [u8; 4]) -> Option<usize> {
    let max = *px[..3].iter().max().unwrap();
    let low = px[..3].iter().filter(|c| **c < 40).count();
    (low == 2 && max > 150).then(|| px[..3].iter().position(|c| *c == max).unwrap())
}

/// Layers paint together, each in its colour, a later layer winning
/// where they overlap: region, whole mesh and point layers, and two
/// region layers sharing a face.
#[test]
fn layers_paint_their_colours_and_later_layers_win() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let scene = ModelScene::new(vec![parse_obj(QUAD, remaining_limits(&[])).unwrap()]).unwrap();
    let mut gpu = ModelGpu::new(&device, &queue, &scene, (64, 64)).unwrap();
    let (red, green, blue) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    let mut render = |layers| {
        let rgba = render_layers(&device, &queue, &mut gpu, layers);
        // (22, 22) is face 1 (upper left), (42, 42) face 0 and (34, 34)
        // face 0 inside the point disc around the centre.
        [(22, 22), (42, 42), (34, 34)].map(|(x, y)| layer_channel(pixel(&rgba, 64, x, y)))
    };
    let point = GpuPoint {
        mesh: 0,
        centre: scene.normalise([0.0, 0.0, 0.0]),
        radius: px::narrow(0.3 / scene.radius()),
    };
    let mesh = GpuLayer {
        color: red,
        paint: GpuPaint::Mesh(0),
    };
    let disc = GpuLayer {
        color: blue,
        paint: GpuPaint::Point(point),
    };
    let mut layers = vec![mesh, region(&[1], green), disc];
    // Green covers red on face 1, blue covers both inside the disc.
    assert_eq!(render(layers.clone()), [Some(1), Some(0), Some(2)]);
    layers.reverse();
    assert_eq!(render(layers), [Some(0), Some(0), Some(0)]);

    let mut regions = vec![region(&[0, 1], green), region(&[1], blue)];
    assert_eq!(render(regions.clone()), [Some(2), Some(1), Some(1)]);
    // Same faces, other layer numbers: the marks are rewritten.
    regions.reverse();
    assert_eq!(render(regions.clone()), [Some(1), Some(1), Some(1)]);
    assert_eq!(render(vec![]), [None, None, None]);
    // The last regions again, after none: the cached marks still apply.
    assert_eq!(render(regions), [Some(1), Some(1), Some(1)]);
}

/// A strip of five unit quads side by side: ten faces, so region marks
/// span two words (faces 0-7 in word 0, faces 8-9 in word 1).
const STRIP: &[u8] = b"v -5 -1 0\nv -3 -1 0\nv -3 1 0\nv -5 1 0\n\
v -3 -1 0\nv -1 -1 0\nv -1 1 0\nv -3 1 0\n\
v -1 -1 0\nv 1 -1 0\nv 1 1 0\nv -1 1 0\n\
v 1 -1 0\nv 3 -1 0\nv 3 1 0\nv 1 1 0\n\
v 3 -1 0\nv 5 -1 0\nv 5 1 0\nv 3 1 0\n\
f 1 2 3 4\nf 5 6 7 8\nf 9 10 11 12\nf 13 14 15 16\nf 17 18 19 20\n";

const COLOURS: [[f32; 3]; 8] = [
    [1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, 0.0, 1.0],
    [1.0, 1.0, 0.0],
    [0.0, 1.0, 1.0],
    [1.0, 0.0, 1.0],
    [0.5, 0.25, 0.75],
    [0.2, 0.6, 0.4],
];

fn face_colour(face: usize) -> [f32; 3] {
    match face {
        1..=6 => COLOURS[face],
        7 | 8 => COLOURS[7],
        _ => COLOURS[0],
    }
}

fn strip_layers() -> Vec<GpuLayer> {
    let all: Vec<u32> = (0..10).collect();
    let mut eight = vec![region(&all, COLOURS[0])];
    eight.extend((1..=6).map(|f| region(&[f], COLOURS[f as usize])));
    // Slot 7 (mark 8) on face 7 (word 0, top nibble) and face 8 (word 1).
    eight.push(region(&[7, 8], COLOURS[7]));
    eight
}

/// The fully red pixel nearest the centroid of the face painted alone.
fn probe(rgba: &[u8], w: u32, f: u32) -> (u32, u32) {
    let red: Vec<(u32, u32)> = (0..u32::try_from(rgba.len() / 4).unwrap())
        .map(|i| (i % w, i / w))
        .filter(|&(x, y)| {
            let p = pixel(rgba, w, x, y);
            p[0] > 150 && p[1] < 10 && p[2] < 10
        })
        .collect();
    assert!(red.len() > 50, "face {f} paints {} pixels", red.len());
    let n = f64::from(u32::try_from(red.len()).unwrap());
    let cx = red.iter().map(|p| f64::from(p.0)).sum::<f64>() / n;
    let cy = red.iter().map(|p| f64::from(p.1)).sum::<f64>() / n;
    *red.iter()
        .min_by(|a, b| {
            let d = |p: &(u32, u32)| (f64::from(p.0) - cx).powi(2) + (f64::from(p.1) - cy).powi(2);
            d(a).total_cmp(&d(b))
        })
        .unwrap()
}

fn check_lighting(bone: &[[u8; 4]], got: &[[u8; 4]]) {
    // Independently of the renderer: the strip is flat, so every face has
    // one light factor, read off bone; a layer colour must then show as
    // colour x light (sRGB in, sRGB texture out), midtones included.
    let light = f32::from(bone[0][0]) / 255.0 / MODEL_BONE_RGB[0];
    for ch in 0..3 {
        let modelled = MODEL_BONE_RGB[ch] * light * 255.0;
        assert!(
            (f32::from(bone[0][ch]) - modelled).abs() <= 2.0,
            "bone {:?} light {light}",
            bone[0]
        );
    }
    for (f, px) in got.iter().enumerate() {
        let colour = face_colour(f);
        for ch in 0..3 {
            let modelled = colour[ch] * light * 255.0;
            assert!(
                (f32::from(px[ch]) - modelled).abs() <= 2.0,
                "face {f} channel {ch}: {px:?} vs {colour:?} x {light}"
            );
        }
    }
    // The midtones are distinct from bone and from each other.
    assert_ne!(got[6], got[7]);
    assert!(got.iter().zip(bone).all(|(g, b)| g != b));
}

/// Every layer slot and both mark words decode exactly: eight region
/// layers in eight colours (two of them midtones) paint each face the
/// colour of the last layer listing it, byte for byte the colour that
/// layer paints alone; untouched faces stay bone; a whole-mesh layer in
/// the last slot wins everywhere.
#[test]
fn eight_layers_decode_across_mark_words_with_exact_colours() {
    let Some((device, queue)) = try_device() else {
        eprintln!("skipping: no headless wgpu adapter");
        return;
    };
    let scene = ModelScene::new(vec![parse_obj(STRIP, remaining_limits(&[])).unwrap()]).unwrap();
    assert_eq!(scene.triangle_count(), 10);
    let size = (256, 256);
    let mut gpu = ModelGpu::new(&device, &queue, &scene, size).unwrap();
    let (w, _) = size;
    let mut render = |layers| render_layers(&device, &queue, &mut gpu, layers);
    let probes: Vec<_> = (0..10)
        .map(|f| probe(&render(vec![region(&[f], COLOURS[0])]), w, f))
        .collect();
    let sample = |rgba: &[u8]| {
        probes
            .iter()
            .map(|&(x, y)| pixel(rgba, w, x, y))
            .collect::<Vec<_>>()
    };
    // What each colour looks like on its face painted alone.
    let expected: Vec<_> = (0..10u32)
        .map(|f| {
            let (x, y) = probes[f as usize];
            pixel(&render(vec![region(&[f], face_colour(f as usize))]), w, x, y)
        })
        .collect();
    let bone = sample(&render(vec![]));
    let mut eight = strip_layers();
    let got = sample(&render(eight.clone()));
    assert_eq!(got, expected);
    check_lighting(&bone, &got);

    // Slot 7 alone: only faces 7 and 8 change.
    let last = sample(&render(vec![region(&[7, 8], COLOURS[7])]));
    for f in 0..10 {
        let wanted = if f == 7 || f == 8 { expected[f] } else { bone[f] };
        assert_eq!(last[f], wanted, "face {f}");
    }
    // A whole-mesh layer in the last slot wins over every region.
    eight[7] = GpuLayer {
        color: COLOURS[7],
        paint: GpuPaint::Mesh(0),
    };
    let mesh_samples = sample(&render(eight));
    let mesh = sample(&render(vec![region(&[0], COLOURS[7])]))[0];
    assert!(mesh_samples.iter().all(|p| *p == mesh), "{mesh_samples:?}");
}
