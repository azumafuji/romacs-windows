use super::*;
use romacs_renderer_wgpu::shader_surface::{SurfaceContract, validate_surface_wgsl};
use romacs_scene::draw::Paint;
use romacs_scene::layout;
use romacs_scene::lower;
use romacs_scene::motion::Policy;
use romacs_scene::node::SceneId;
use super::super::{Marks, NoText};
use romacs_scene::scene::Scene;

fn view() -> romacs_logo::View {
    romacs_logo::View { cols: 110, rows: 36, cell_aspect: 0.45 }
}

fn cell() -> Size {
    Size::new(9.0, 20.0)
}

fn geometry_of() -> Geometry {
    geometry(view(), cell(), false).expect("a landing fits")
}

/// The scene after SECONDS of motion under POLICY.
fn scene_at(g: &Geometry, policy: Policy, seconds: f64) -> Scene {
    scene_with(g, policy, seconds, LogoColours::default())
}

fn scene_with(g: &Geometry, policy: Policy, seconds: f64, colours: LogoColours) -> Scene {
    Scene::new(SceneId(1), 1)
        .tick(Duration::ZERO, true)
        .apply(&scene(g, colours, policy), policy)
        .expect("the landing scene applies")
        .tick(Duration::from_secs_f64(seconds), true)
}

fn uniform(scene: &Scene, i: u8) -> f32 {
    match scene.value(MARK, Prop::Uniform(i)) {
        Some(Value::Num(v)) => v,
        other => panic!("uniform {i}: {other:?}"),
    }
}

fn opacity(scene: &Scene, id: NodeId) -> f32 {
    match scene.value(id, Prop::Opacity) {
        Some(Value::Num(v)) => v,
        other => panic!("opacity: {other:?}"),
    }
}

const MARK_SURFACE: u32 = 70;
const FIELD_SURFACE: u32 = 71;

fn list_at(g: &Geometry, scene: &Scene) -> romacs_scene::draw::DrawList {
    let solved = layout::solve(scene, g.placement.size(), &std::collections::BTreeMap::new(), &mut NoText);
    lower::lower(scene, &solved, &mut Marks(MARK_SURFACE))
}

#[test]
fn the_landing_sits_where_the_braille_logo_does() {
    let g = geometry_of();
    let placed = romacs_logo::placement(view());
    let mark = Rect::new(placed.mark.0, placed.mark.1, placed.mark.0 + placed.mark.2, placed.mark.1 + placed.mark.3)
        .scale_from_origin(cell().height);
    let block = Rect::new(0.0, 0.0, 110.0 * 9.0, 36.0 * 20.0);
    assert!(block.contains_rect(g.placement), "{:?} in {block:?}", g.placement);
    // The shader box is the mark grown by its margin, in placement terms.
    let shader = g.mark + g.placement.origin().to_vec2();
    assert!((shader.inflate(-g.margin, -g.margin).x0 - mark.x0).abs() < 1e-6);
    assert!((shader.inflate(-g.margin, -g.margin).height() - mark.height()).abs() < 1e-6);
    assert!(g.word.y0 > g.mark.y1 - g.margin, "the wordmark is under the mark");
    assert_eq!(g.dot, Size::new(4.5, 5.0));
}

#[test]
fn ribbons_extend_the_sides_and_recolour_without_restarting_the_mark() {
    let g = geometry(view(), cell(), true).expect("a landing fits");
    let plain = geometry_of();
    let centre = |g: Geometry| g.mark.center() + g.placement.origin().to_vec2();
    assert_eq!(centre(g), centre(plain));
    assert!(g.mark.width() > plain.mark.width());
    let before = scene_at(&g, Policy::On, 1.0);
    assert_eq!(surface_values(&before)[7][1].to_bits(), (-1.0_f32).to_bits());
    let colours = LogoColours { ribbon: Some([0x12, 0x34, 0x56]), ..Default::default() };
    let after = before.apply(&recolour(colours, before.rev()), Policy::On).expect("recolour");
    assert_eq!(surface_values(&after)[7][1].to_bits(), 1_193_046_f32.to_bits());
    assert_eq!(uniform(&before, 3).to_bits(), uniform(&after, 3).to_bits());
}

#[test]
fn a_view_too_small_has_no_landing() {
    assert_eq!(geometry(romacs_logo::View { cols: 4, rows: 2, cell_aspect: 0.5 }, cell(), false), None);
    assert_eq!(geometry(view(), Size::new(0.0, 20.0), false), None);
}

#[test]
fn the_mark_assembles_then_turns_and_the_wordmark_rises_in() {
    let g = geometry_of();
    let open = scene_at(&g, Policy::On, 0.0);
    assert_eq!(uniform(&open, 3).to_bits(), 0.0_f32.to_bits(), "assembly starts at nothing");
    assert_eq!(opacity(&open, WORDMARK).to_bits(), 0.0_f32.to_bits());
    assert_eq!((uniform(&open, 4), uniform(&open, 5)), (4.5, 5.0), "the braille dot pitch");
    let settled = scene_at(&g, Policy::On, 3.2);
    assert_eq!(uniform(&settled, 3).to_bits(), 1.0_f32.to_bits(), "assembled within 3 s");
    assert_eq!(opacity(&settled, WORDMARK).to_bits(), 1.0_f32.to_bits());
    let (a, b) = (scene_at(&g, Policy::On, 4.0), scene_at(&g, Policy::On, 5.0));
    assert_ne!(Value::Num(uniform(&a, 0)), Value::Num(uniform(&b, 0)), "the yaw keeps swinging");
    assert!(uniform(&a, 0).abs() <= 17.0 && uniform(&b, 1).abs() <= 9.0);
    assert!(scene_at(&g, Policy::On, 600.0).animating(), "the loop never settles");
}

#[test]
fn the_six_letters_arrive_in_order_and_snap_together_under_reduced_motion() {
    let g = geometry_of();
    assert!(opacity(&scene_at(&g, Policy::On, 1.0), WORDMARK) < 0.03);
    let ringing = scene_at(&g, Policy::On, 1.72);
    let still = scene_at(&g, Policy::Reduced, 0.0);
    let end = scene_at(&g, Policy::On, 3.0);
    let alpha: Vec<_> = letters().map(|id| opacity(&ringing, id)).collect();
    assert!(alpha.windows(2).all(|pair| pair[0] > pair[1]), "{alpha:?}");
    for id in letters() {
        assert_eq!(opacity(&still, id).to_bits(), 1.0_f32.to_bits());
        assert_eq!(opacity(&end, id).to_bits(), 1.0_f32.to_bits());
        assert_eq!(end.value(id, Prop::Y), still.value(id, Prop::Y));
    }
}

#[test]
fn reduced_motion_is_the_still_frame_at_once() {
    let g = geometry_of();
    let still = scene_at(&g, Policy::Reduced, 0.0);
    assert_eq!(uniform(&still, 3).to_bits(), 1.0_f32.to_bits(), "assembled");
    assert_eq!((uniform(&still, 0), uniform(&still, 1)), (YAW.1, PITCH.1), "posed");
    assert_eq!(uniform(&still, 2).to_bits(), 1.0_f32.to_bits(), "no band of light");
    let later = scene_at(&g, Policy::Reduced, 30.0);
    assert!(!later.animating(), "nothing moves under reduced motion");
    assert_eq!(list_at(&g, &still).targets.len(), 1);
    let list = list_at(&g, &still);
    let items = &list.targets[0].items;
    assert!(matches!(items.last().map(|i| &i.paint), Some(Paint::Path(_))), "the wordmark is drawn");
    assert_eq!(items.last().map(|i| i.opacity), Some(1.0));
}

#[test]
fn the_placement_draws_the_mark_then_the_wordmark_over_nothing() {
    let g = geometry_of();
    let list = list_at(&g, &scene_at(&g, Policy::On, 3.0));
    let root = list.targets.last().expect("a root target");
    assert_eq!(root.size, g.placement.size());
    let kinds: Vec<_> = root.items.iter().map(|i| match &i.paint {
        Paint::Rect(r) => format!("rect {:?}", r.fill.map(|c| c.a)),
        Paint::Sample(s) => format!("sample {:?}", s.source),
        Paint::Path(_) => "path".to_owned(),
    }).collect();
    assert_eq!(kinds, [
        format!("sample {:?}", romacs_scene::draw::Source::Surface(MARK_SURFACE)),
        "path".to_owned(), "path".to_owned(), "path".to_owned(),
        "path".to_owned(), "path".to_owned(), "path".to_owned(),
    ]);
    assert_eq!(root.clear, Color::TRANSPARENT, "no backdrop: the frame shows through");
    let drawn = root.items[0].transform.transform_rect_bbox(Rect::from_origin_size((0.0, 0.0), g.mark.size()));
    assert!((drawn.x0 - g.mark.x0).abs() < 1e-3 && (drawn.y1 - g.mark.y1).abs() < 1e-3, "{drawn:?} at {:?}", g.mark);
}

/// The mark's key light and the wordmark take the theme's colours, and new
/// colours refit the scene in place: its motion runs on.
#[test]
fn the_landing_takes_the_themes_colours_and_keeps_its_motion() {
    let g = geometry_of();
    let stock = scene_at(&g, Policy::On, 1.0);
    let key = |s: &Scene| {
        let k = uniform(s, 7);
        [k.div_euclid(65_536.0), k.div_euclid(256.0) % 256.0, k % 256.0].map(|c| c / 255.0)
    };
    assert_eq!(uniform(&stock, 7).to_bits(), packed(key_light(LogoColours::default().mark)).to_bits());
    let blue = LogoColours { mark: [0x7a, 0xa2, 0xf7], word: [0x10, 0x20, 0x30], ribbon: None };
    let after = stock.apply(&recolour(blue, stock.rev()), Policy::On).expect("the recolour applies");
    let [r, g_, b] = key(&after);
    assert!(b.to_bits() == 1.0_f32.to_bits() && r < g_ && g_ < b, "a blue mark lights the mark blue: {:?}", key(&after));
    assert!(matches!(after.value(WORDMARK, Prop::Fill), Some(Value::Color(c)) if c == Color::rgb8(0x10, 0x20, 0x30)));
    assert_eq!(uniform(&after, 3).to_bits(), uniform(&stock, 3).to_bits(), "the assembly runs on from where it was");
    assert!(after.tracks_of(MARK).count() >= 4, "turn, light and assembly keep their motions");
    // Mid-entrance, the wordmark keeps rising and fading in as an untouched
    // scene does.
    let later = |s: &Scene| s.tick(Duration::from_secs_f64(1.6), true);
    let (control, recoloured) = (later(&stock), later(&after));
    for prop in [Prop::Y, Prop::Opacity] {
        assert_eq!(recoloured.value(WORDMARK, prop), control.value(WORDMARK, prop), "{prop:?} mid-rise");
    }
    assert_eq!(after.tracks_of(WORDMARK).count(), stock.tracks_of(WORDMARK).count(), "the rise keeps its tracks");
    assert!(stock.tracks_of(WORDMARK).count() > 0, "the wordmark is still rising at 1 s");
    // The stock accent gives the warm light the mark was drawn in.
    let [r, g_, b] = key_light(LogoColours::default().mark);
    assert!(r.to_bits() == 1.0_f32.to_bits() && (g_ - 0.86).abs() < 0.02 && (b - 0.62).abs() < 0.02, "{:?}", [r, g_, b]);
}

#[test]
fn a_refit_moves_the_scene_to_new_geometry_and_keeps_its_motion() {
    let g = geometry_of();
    let small = geometry(romacs_logo::View { cols: 80, rows: 18, cell_aspect: 0.45 }, cell(), false).expect("fits");
    let before = scene_at(&g, Policy::On, 1.0);
    let after = before.apply(&refit(&small, LogoColours::default(), before.rev()), Policy::On).expect("the refit applies");
    let revision = |s: &Scene| s.node(WORDMARK).map(|n| n.revision);
    assert!(revision(&after) > revision(&before), "the wordmark's tessellation input changed");
    assert_eq!(uniform(&after, 3).to_bits(), uniform(&before, 3).to_bits(), "the assembly runs on from where it was");
    assert!(after.tracks_of(MARK).count() >= 4, "turn, light and assembly keep their motions");
    let list = list_at(&small, &after.tick(Duration::from_secs(5), true));
    assert_eq!(list.targets[0].size, small.placement.size());
}

#[test]
fn the_shaders_compile_against_the_surface_contract() {
    validate_surface_wgsl(field_wgsl(), &[], SurfaceContract::V1).expect("field WGSL");
    let uniforms: Vec<_> = surface_layout().into_iter().map(|u| (u.name, u.components)).collect();
    validate_surface_wgsl(mark_wgsl(), &uniforms, SurfaceContract::V1).expect("mark WGSL");
    assert!(field_wgsl().contains("R_SEGMENTS"));
    let (width, height) = field_size();
    assert!(width > height && height == 640, "{width}x{height}");
}

/// The landing drawn by the renderer's own shader-surface cache and scene
/// pass on the software Vulkan adapter (lavapipe), as a frame shows it.
mod gpu {
    use super::*;
    use romacs_renderer_wgpu::image_cache::ImageCache;
    use romacs_renderer_wgpu::scene_graph::{CacheSources, ScenePass};
    use romacs_renderer_wgpu::shader_surface::SurfaceShaderLanguage;
    use romacs_renderer_wgpu::shader_surface_cache::ShaderSurfaceCache;
    use romacs_display_protocol::FrameGlyphBuffer;
    use romacs_renderer_wgpu::{WgpuGlyphAtlas, WgpuRenderer};
    use std::path::{Path, PathBuf};

    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

    pub(super) struct Gpu {
        pub device: wgpu::Device,
        queue: wgpu::Queue,
        images: ImageCache,
        surfaces: ShaderSurfaceCache,
        pub pass: ScenePass,
        mark_size: Option<(u32, u32)>,
    }

    /// The software rasterizer, or the real GPU the program would choose.
    fn adapter(software: bool) -> Option<wgpu::Adapter> {
        use romacs_renderer_wgpu::gpu_policy::test_gpu;
        if software {
            test_gpu::software_adapter().cloned()
        } else {
            test_gpu::adapter().filter(|a| a.get_info().device_type != wgpu::DeviceType::Cpu).cloned()
        }
    }

    /// One device per adapter kind for the test binary: its scene fixtures
    /// are costly to build.
    type Device = (wgpu::Device, wgpu::Queue);

    fn device(software: bool) -> Option<Device> {
        static DEVICES: std::sync::Mutex<Vec<(bool, Option<Device>)>> = std::sync::Mutex::new(Vec::new());
        let mut devices = DEVICES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, found)) = devices.iter().find(|(s, _)| *s == software) {
            return found.clone();
        }
        let made = adapter(software).map(|adapter| {
            eprintln!("landing GPU adapter: {}", adapter.get_info().name);
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("landing"),
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                trace: wgpu::Trace::Off,
            }))
            .expect("landing device")
        });
        devices.push((software, made.clone()));
        made
    }

    pub(super) fn gpu(software: bool) -> Option<Gpu> {
        let (device, queue) = device(software)?;
        let images = ImageCache::new(&device);
        let mut surfaces = ShaderSurfaceCache::new(&device);
        let (width, height) = field_size();
        surfaces
            .create_shader(&device, images.bind_group_layout(), images.sampler(), FORMAT, FIELD_SURFACE,
                           SurfaceShaderLanguage::Wgsl, field_wgsl(), &[], width, height, 1.0, false, None, None)
            .expect("field surface");
        render_surfaces(&device, &queue, &mut surfaces);
        let pass = ScenePass::new(&device, &queue, WgpuGlyphAtlas::new(&device).bind_group_layout());
        Some(Gpu { device, queue, images, surfaces, pass, mark_size: None })
    }

    fn render_surfaces(device: &wgpu::Device, queue: &wgpu::Queue, surfaces: &mut ShaderSurfaceCache) {
        let now = romacs_display_protocol::frame_time::observe_platform_now();
        surfaces.render_pending(device, queue,
                                romacs_display_protocol::frame_time::FrameSample::new(now, Duration::ZERO));
    }

    pub(super) fn wait(device: &wgpu::Device) {
        device
            .poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(Duration::from_mins(2)) })
            .expect("device poll");
    }

    pub(super) struct Picture {
        pub width: u32,
        pub height: u32,
        pub rgba: Vec<u8>,
    }

    impl Picture {
        fn fraction(&self, count: usize) -> f64 {
            f64::from(u32::try_from(count).unwrap()) / f64::from(self.width * self.height)
        }

        /// The share of pixels whose colour is far from the background and
        /// red-dominant: the lit R.
        fn red(&self) -> f64 {
            let red = self.rgba.chunks(4).filter(|p| p[0] > 90 && p[0] > p[1].saturating_add(40)).count();
            self.fraction(red)
        }

        /// The share of pixels lit well above the background.
        fn ink(&self) -> f64 {
            let lit = self.rgba.chunks(4).filter(|p| p[..3].iter().any(|&c| c > 60)).count();
            self.fraction(lit)
        }

        /// This premultiplied picture over an opaque page of sRGB colour
        /// PAGE, blended in linear light as an sRGB target blends.
        pub fn over(&self, page: [u8; 3]) -> Self {
            let rgba = self.rgba.chunks(4).flat_map(|p| {
                let a = f64::from(p[3]) / 255.0;
                let mut out = [255; 4];
                for c in 0..3 {
                    out[c] = encode(decode(p[c]) + decode(page[c]) * (1.0 - a));
                }
                out
            }).collect();
            Self { width: self.width, height: self.height, rgba }
        }

        pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
            let i = ((y * self.width + x) * 4) as usize;
            self.rgba[i..i + 4].try_into().expect("a pixel")
        }

        fn differs(&self, other: &Self) -> usize {
            self.rgba.chunks(4).zip(other.rgba.chunks(4))
                .filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 8))
                .count()
        }
    }

    pub(super) fn decode(c: u8) -> f64 {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }

    pub(super) fn encode(linear: f64) -> u8 {
        let l = linear.clamp(0.0, 1.0);
        let c = if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
        byte(c * 255.0)
    }

    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss,
             reason = "reference blending rounds each nonnegative channel to the nearest byte in f64")]
    fn byte(channel: f64) -> u8 {
        channel.round() as u8
    }

    /// Bring the mark surface to SCENE's uniforms, render it, then the
    /// placement; with READ, read the placement back.
    pub(super) fn frame(gpu: &mut Gpu, g: &Geometry, scene: &Scene, read: bool) -> Option<Picture> {
        let size = g.mark_size();
        if gpu.mark_size != Some(size) {
            let uniforms = surface_layout();
            gpu.surfaces
                .create_shader(&gpu.device, gpu.images.bind_group_layout(), gpu.images.sampler(), FORMAT,
                               MARK_SURFACE, SurfaceShaderLanguage::Wgsl, mark_wgsl(), &uniforms, size.0, size.1,
                               1.0, false, None, Some(FIELD_SURFACE))
                .expect("mark surface");
            gpu.mark_size = Some(size);
        }
        for (i, value) in surface_values(scene).into_iter().enumerate() {
            gpu.surfaces.set_uniform(MARK_SURFACE, &format!("u{i}"), value);
        }
        render_surfaces(&gpu.device, &gpu.queue, &mut gpu.surfaces);
        let list = list_at(g, scene);
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let sources = CacheSources { images: Some(&gpu.images), surfaces: Some(&gpu.surfaces) };
        let stats = gpu.pass
            .render(&gpu.device, &gpu.queue, &mut encoder, &list, 1.0,
                    &sources)
            .expect("the landing list is valid");
        assert!(stats.skipped.is_empty(), "skipped {:?}", stats.skipped);
        gpu.queue.submit([encoder.finish()]);
        gpu.pass.submitted();
        if !read {
            return None;
        }
        let texture = gpu.pass.texture(list.targets.last()?.id)?.clone();
        Some(self::read(&gpu.device, &gpu.queue, &texture))
    }

    /// TEXTURE's pixels, as stored.
    fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Picture {
        let (width, height) = (texture.width(), texture.height());
        let row = (width * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("landing readback"),
            size: u64::from(row * height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) },
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        wait(device);
        let mapped = readback.slice(..).get_mapped_range().expect("mapped");
        let rgba = mapped.chunks(row as usize).flat_map(|line| &line[..(width * 4) as usize]).copied().collect();
        Picture { width, height, rgba }
    }

    pub(super) fn write_png(path: &Path, picture: &Picture) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("png dir");
        let file = std::fs::File::create(path).expect("png file");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), picture.width, picture.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&picture.rgba).expect("png data");
    }

    fn read_png(path: &Path) -> Option<Picture> {
        let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        buf.truncate(info.buffer_size());
        Some(Picture { width: info.width, height: info.height, rgba: buf })
    }

    fn reference(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src/render_thread/page_scenes/tests/fixtures")
            .join(format!("{name}.png"))
    }

    #[test]
    fn the_ribbons_follow_the_preview_and_stop_with_the_mark() {
        let Some(mut gpu) = gpu(true) else {
            eprintln!("SKIP: no software (lavapipe) Vulkan adapter");
            return;
        };
        let g = geometry(view(), cell(), true).expect("a landing fits");
        let mut at = |rgb, policy, t| {
            let colours = LogoColours { ribbon: Some(rgb), ..Default::default() };
            frame(&mut gpu, &g, &scene_with(&g, policy, t, colours), true).expect("a picture")
        };
        let teal = [0, 184, 173];
        let still = at(teal, Policy::Reduced, 0.0);
        assert_eq!(still.differs(&at(teal, Policy::Reduced, 30.0)), 0);
        assert!(still.differs(&at([240, 150, 0], Policy::Reduced, 0.0)) > 1000);
        // The themed wings already feed the spiral before the bell rings.
        assert!(at(teal, Policy::On, 0.6).differs(&at([240, 150, 0], Policy::On, 0.6)) > 1000);
        assert!(at(teal, Policy::On, 5.0).differs(&at(teal, Policy::On, 6.0)) > 1000);
        assert_eq!(still.at(0, 0)[3], 0);
    }

    /// The strike gilds the R. With no ribbons the only amber in the
    /// scene is the setting, so the count is independent of the theme.
    #[test]
    fn the_gold_follows_the_sapphire_strike() {
        let Some(mut gpu) = gpu(true) else {
            eprintln!("SKIP: no software (lavapipe) Vulkan adapter");
            return;
        };
        let g = geometry_of();
        let mut gold = |seconds| {
            let picture = frame(&mut gpu, &g, &scene_at(&g, Policy::On, seconds), true).expect("a picture");
            picture.rgba.chunks_exact(4).filter(|p| {
                p[0] > 145 && p[1] > 95 && p[1] > p[2].saturating_add(32) && p[0] > p[1]
            }).count()
        };
        let (before, during, after) = (gold(1.2), gold(1.6), gold(2.4));
        assert!(before < during && during < after && after > 1000, "{before} -> {during} -> {after}");
    }

    /// Software frames at moments of the open and the loop: the dots, the
    /// solid, the turned object, and the still frame of reduced motion
    /// against its reference.  `ROMACS_SCENE_BLESS=1` rewrites it.
    #[test]
    fn the_landing_draws_on_the_software_adapter() {
        let Some(mut gpu) = gpu(true) else {
            eprintln!("SKIP: no software (lavapipe) Vulkan adapter");
            return;
        };
        let g = geometry_of();
        let at = |gpu: &mut Gpu, policy, t| frame(gpu, &g, &scene_at(&g, policy, t), true).expect("a picture");
        let still = at(&mut gpu, Policy::Reduced, 0.0);
        let dots = at(&mut gpu, Policy::On, 0.38);
        let solid = at(&mut gpu, Policy::On, 1.8);
        let turned = at(&mut gpu, Policy::On, 6.0);
        let later = at(&mut gpu, Policy::On, 6.5);
        if let Some(dir) = std::env::var_os("ROMACS_LANDING_FRAMES") {
            for (name, picture) in [("still", &still), ("dots", &dots), ("solid", &solid), ("turned", &turned)] {
                write_png(&PathBuf::from(&dir).join(format!("software-{name}.png")), picture);
            }
        }
        assert_eq!(still.differs(&at(&mut gpu, Policy::Reduced, 0.0)), 0, "a still frame is stable");
        assert!(still.red() > 0.08, "the lit R fills its place: {:.3}", still.red());
        assert!(dots.ink() > 0.01 && dots.red() < solid.red(),
                "dots before the solid: ink {:.3}, red {:.3} then {:.3}", dots.ink(), dots.red(), solid.red());
        assert!(turned.differs(&later) > 2000, "the loop moves");
        let path = reference("landing-still");
        if std::env::var_os("ROMACS_SCENE_BLESS").is_some() {
            write_png(&path, &still.over([0x0a; 3]));
        }
        let blessed = read_png(&path).unwrap_or_else(|| panic!("no reference at {}", path.display()));
        assert_eq!((blessed.width, blessed.height), (still.width, still.height));
        // The reference is the still frame over an opaque page of 0x0a0a0a,
        // as it drew with an opaque backdrop: composited over that page the
        // transparent placement looks the same.
        let changed = still.over([0x0a; 3]).differs(&blessed);
        assert!(still.fraction(changed) < 0.002,
                "{changed} pixels differ from {}", path.display());
    }

    const ALPHA: f32 = 0.7;

    /// The still landing as a frame shows it, through the renderer's own
    /// surface composite on the software adapter, over a translucent page
    /// far from black: where the scene draws nothing the page shows at its
    /// opacity, to the placement's edges and past them, and everywhere the
    /// placement is the scene premultiplied over the page (no backdrop, no
    /// dark halo round the glow, no holes).
    #[test]
    fn the_landing_composites_over_a_translucent_frame() {
        use crate::render_thread::page_scenes::{block, PageScene};
        use romacs_display_protocol::text_animation::{TextAnimation, TextAnimationKind};
        use romacs_display_protocol::types::FaceId;
        let Some((device, queue)) = device(true) else {
            eprintln!("SKIP: no software (lavapipe) Vulkan adapter");
            return;
        };
        let (cols, rows) = (110_u16, 36_u32);
        let (w, h) = (10 + u32::from(cols) * 9, 40 + rows * 22);
        let page = romacs_display_protocol::Color::new(0.2, 0.55, 0.45, 1.0);
        let mut page_frame = super::super::super::tests::frame(1, rows, cols);
        (page_frame.width, page_frame.height) = (px::of(w), px::of(h));
        page_frame.background = page;
        page_frame.background_alpha = ALPHA;
        page_frame.set_face_with_font(FaceId::new(3), romacs_display_protocol::Color::WHITE,
                                     Some(page), "monospace", 400, false, 14.0, 0, None, 0, None, 0, None);
        let animation = TextAnimation { window: 1, top: 0, cols: cols.into(), rows, anchor: None, rise: None, row_byte: None, fps: 25, moving: false, still: true,
                                        kind: TextAnimationKind::Logo { cell_aspect: 9.0 / 22.0, epoch: 0, colours: LogoColours::default() } };
        let mut renderer = WgpuRenderer::with_device(std::sync::Arc::new(device.clone()),
                                                     std::sync::Arc::new(queue.clone()), w, h, FORMAT, 1.0);
        let mut atlas = WgpuGlyphAtlas::new(&device);
        let mut scene = PageScene::new();
        scene.prepare(&page_frame, &animation, 0.0, None, &mut renderer);
        renderer.process_shader_surfaces();
        scene.draw(&mut renderer, &mut atlas);
        let at = block(&page_frame, &animation).expect("a block");
        page_frame.rows.push(scene.glyph(&at).expect("the landing draws as a scene"));
        let placed = scene.shown.expect("a placement") + at.origin.to_vec2();

        let shown = render_page(&device, &queue, &mut renderer, &mut atlas, &page_frame, (w, h));
        check_composite(&shown, placed, cols, rows);
        if let Some(dir) = std::env::var_os("ROMACS_LANDING_FRAMES") {
            write_png(&PathBuf::from(dir).join("software-translucent.png"), &shown);
        }
    }

    fn render_page(
        device: &wgpu::Device, queue: &wgpu::Queue, renderer: &mut WgpuRenderer,
        atlas: &mut WgpuGlyphAtlas, page_frame: &FrameGlyphBuffer, (w, h): (u32, u32),
    ) -> Picture {
        use romacs_display_protocol::{DeviceScale, GeometrySize, LogicalPixels, PresentMapping, PresentationExtent, SurfaceState};
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("landing frame"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let SurfaceState::Drawable(surface) =
            SurfaceState::from_device_size(w, h, DeviceScale::new(1.0).expect("scale")).expect("surface")
        else {
            panic!("an undrawable surface");
        };
        let mapping = PresentMapping::top_left_clip(surface, PresentationExtent::new(
            page_frame.presentation_id,
            GeometrySize::<LogicalPixels>::from_px(page_frame.width, page_frame.height).expect("size"),
        ));
        renderer.render_frame_glyphs(&target.create_view(&wgpu::TextureViewDescriptor::default()), page_frame, atlas, mapping,
                                     false);
        read(device, queue, &target)
    }

    fn check_composite(shown: &Picture, placed: Rect, cols: u16, rows: u32) {
        // The page, away from the landing and at the placement's edges.
        let page_px = shown.at(2, 2);
        assert!(page_px[3].abs_diff(romacs_display_protocol::Color::channel(ALPHA)) <= 1, "the page is translucent: {page_px:?}");
        assert!(page_px[1] > 60, "the page is far from black: {page_px:?}");
        let (x0, y0, x1, y1) = (px::extent64(placed.x0), px::extent64(placed.y0), px::extent64(placed.x1) - 1, px::extent64(placed.y1) - 1);
        for (x, y) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1), (x0.saturating_sub(1), y0 + 4), (x0, y0 + 4)] {
            let p = shown.at(x, y);
            assert!(p.iter().zip(page_px).all(|(a, b)| a.abs_diff(b) <= 1),
                    "({x}, {y}) by the placement's edge shows the page: {p:?} against {page_px:?}");
        }

        // Inside, the scene premultiplied over the page, pixel for pixel.
        let g = geometry(romacs_logo::View { cols: usize::from(cols), rows: rows as usize, cell_aspect: 9.0 / 22.0 },
                         Size::new(9.0, 22.0), false).expect("a landing fits");
        assert_eq!(g.placement.size(), placed.size());
        let mut gpu = gpu(true).expect("the software adapter");
        let drawn = frame(&mut gpu, &g, &scene_at(&g, Policy::Reduced, 0.0), true).expect("a picture");
        let (mut off, mut solid) = (0, 0);
        for y in 0..drawn.height {
            for x in 0..drawn.width {
                let top = drawn.at(x, y);
                let a = f64::from(top[3]) / 255.0;
                let mut want = [0_u8; 4];
                for c in 0..3 {
                    want[c] = encode(decode(top[c]) + decode(page_px[c]) * (1.0 - a));
                }
                want[3] = byte(f64::from(top[3]) + f64::from(page_px[3]) * (1.0 - a));
                let got = shown.at(x0 + x, y0 + y);
                off += u32::from(got.iter().zip(want).any(|(g, w)| g.abs_diff(w) > 3));
                solid += u32::from(got[3] == 255);
            }
        }
        let area = f64::from(drawn.width * drawn.height);
        assert!(f64::from(off) < area * 0.002, "{off} pixels are not the scene over the page");
        assert!(f64::from(solid) > area * 0.05, "the R is opaque over the translucent page: {solid}");
    }

    /// A window scrolls the landing out of view and back (M-> then M-<),
    /// and part way (one line up), through the render thread's own
    /// animation path on the software adapter: out of view the frame
    /// draws nothing of it and its scene and surfaces stay; back in view
    /// the same placement shows at the block, where it was, never cells;
    /// part way, it moves with the block's rows.  The scene is never
    /// retired, so its motion goes on where it was.
    #[test]
    fn the_landing_follows_its_block_out_of_view_and_back() {
        use crate::render_thread::text_animations::{Drawn, TextAnimations};
        use romacs_display_protocol::frame_glyphs::FrameGlyph;
        use romacs_display_protocol::text_animation::{TextAnimation, TextAnimationKind};
        let Some((device, queue)) = device(true) else {
            eprintln!("SKIP: no software (lavapipe) Vulkan adapter");
            return;
        };
        let (cols, rows) = (110_u16, 36_u32);
        let (w, h) = (10 + u32::from(cols) * 9, 40 + rows * 22);
        let frame = super::super::super::tests::frame(1, rows, cols);
        let animation = |top: i32| TextAnimation { window: 1, top, cols: cols.into(), rows, anchor: None, rise: None, row_byte: None, fps: 25, moving: top > -rows.cast_signed(),
                                                   still: true, kind: TextAnimationKind::Logo { cell_aspect: 9.0 / 22.0, epoch: 0, colours: LogoColours::default() } };
        let mut renderer = WgpuRenderer::with_device(std::sync::Arc::new(device.clone()),
                                                     std::sync::Arc::new(queue.clone()), w, h, FORMAT, 1.0);
        let mut atlas = WgpuGlyphAtlas::new(&device);
        let mut animations = TextAnimations::default();
        // One frame of the render thread: the evaluator's animations, the
        // scenes brought up to date and drawn, the frame painted.
        let mut show = |top: i32| {
            animations.replace(vec![(1, animation(top))]);
            animations.prepare_scenes(&frame, true, None, &mut renderer);
            renderer.process_shader_surfaces();
            animations.draw_scenes(&mut renderer, &mut atlas);
            let mut painted = frame.clone();
            animations.paint(&mut painted);
            assert!(animations.take_retired().is_empty(), "the scene is never retired (top {top})");
            let placements: Vec<u32> = painted.glyph_list().iter().filter_map(|g| match g {
                FrameGlyph::Surface { surface_id, .. } => Some(surface_id.get()),
                _ => None,
            }).collect();
            (animations.drawn(1), placements)
        };
        let (first, placement) = show(0);
        let Some(Drawn::Scene(at)) = first else { panic!("the landing draws as a scene: {first:?}") };
        assert!(at.x0 >= 5.0 && at.y0 >= 20.0, "the placement sits in the block: {at:?}");
        assert_eq!(placement.len(), 1);
        assert_eq!(show(-rows.cast_signed()), (Some(Drawn::Hidden), vec![]), "out of view nothing of it is drawn");
        assert_eq!(show(0), (Some(Drawn::Scene(at)), placement.clone()), "back in view, the same placement where it was");
        let up = at - kurbo::Vec2::new(0.0, 22.0);
        assert_eq!(show(-1), (Some(Drawn::Scene(up)), placement.clone()), "one line up, it moves with the block");
        assert_eq!(show(0), (Some(Drawn::Scene(at)), placement));
    }

    /// A frame sequence of the open and the loop for review, on the hardware
    /// adapter when there is one: `ROMACS_LANDING_FRAMES=DIR`.
    #[test]
    #[ignore = "writes a frame sequence for review; run explicitly"]
    fn landing_frame_sequence() {
        let Some(dir) = std::env::var_os("ROMACS_LANDING_FRAMES").map(PathBuf::from) else {
            eprintln!("SKIP: set ROMACS_LANDING_FRAMES");
            return;
        };
        let Some(mut gpu) = gpu(false).or_else(|| gpu(true)) else { return };
        let g = geometry(romacs_logo::View { cols: 180, rows: 48, cell_aspect: 0.5 }, Size::new(10.0, 20.0), true)
            .expect("a landing fits");
        let colours = LogoColours { ribbon: Some([245, 180, 77]), ..Default::default() };
        let at = |policy, time| scene_with(&g, policy, time, colours);
        let mut times: Vec<f64> = (0..=60).map(|i| f64::from(i) / 20.0).collect();
        times.extend((0..12).map(|i| 4.0 + f64::from(i) * 0.75));
        for (i, t) in times.iter().enumerate() {
            let picture = frame(&mut gpu, &g, &at(Policy::On, *t), true).expect("a picture");
            write_png(&dir.join(format!("frame-{i:03}-t{t:05.2}.png")), &picture);
        }
        let still = frame(&mut gpu, &g, &at(Policy::Reduced, 0.0), true).expect("a picture");
        write_png(&dir.join("reduced-still.png"), &still);
    }

    /// GPU time per landing frame at 2560x1440 on the hardware adapter
    /// against the 1 ms budget: the mark surface and the scene pass, the
    /// best of three batches each of the 168-frame entrance and 120 frames of the loop submitted
    /// back to back (wall time, so an upper bound), then the scene pass's
    /// own timestamps.  Prints both.
    #[test]
    #[ignore = "needs a hardware GPU; run explicitly"]
    fn landing_gpu_time_within_budget() {
        let Some(mut gpu) = gpu(false) else {
            eprintln!("SKIP: no hardware adapter");
            return;
        };
        // A full-screen window of 11x26 cells at 2560x1440, the landing's
        // block all but its last rows.
        let g = geometry(romacs_logo::View { cols: 232, rows: 50, cell_aspect: 11.0 / 26.0 }, Size::new(11.0, 26.0), true)
            .expect("a landing fits");
        eprintln!("landing at 2560x1440: placement {:?}, mark box {:?}", g.placement.size(), g.mark.size());
        let colours = LogoColours { ribbon: Some([0, 184, 173]), ..Default::default() };
        let at = |t| scene_with(&g, Policy::On, t, colours);
        // Two seconds of frames first, so the GPU's clocks are up.
        for i in 0..120 {
            frame(&mut gpu, &g, &at(5.0 + f64::from(i) / 60.0), false);
        }
        wait(&gpu.device);
        let mut measure = |frames: i32, time: fn(i32, i32) -> f64| {
            (0..3).map(|batch| {
                let start = std::time::Instant::now();
                for i in 0..frames {
                    frame(&mut gpu, &g, &at(time(batch, i)), false);
                }
                wait(&gpu.device);
                start.elapsed().as_secs_f64() * 1e3 / f64::from(frames)
            }).fold(f64::MAX, f64::min)
        };
        let entrance = measure(168, |_, i| f64::from(i) / 60.0);
        let per_frame = measure(120, |batch, i| 7.0 + f64::from(batch * 120 + i) / 60.0);
        eprintln!("landing entrance: {entrance:.3} ms per frame (mark + placement, wall, pipelined)");
        assert!(entrance < 1.0, "entrance exceeds the 1 ms budget");
        let mut pass_ns = u64::MAX;
        for i in 0..10 {
            frame(&mut gpu, &g, &at(8.0 + f64::from(i) / 60.0), false);
            wait(&gpu.device);
            if let Some(timings) = gpu.pass.take_timings() {
                pass_ns = pass_ns.min(timings.iter().map(|t| t.gpu_ns).sum());
            }
        }
        eprintln!("landing GPU: {per_frame:.3} ms per frame (mark + placement, wall, pipelined); \
                   placement pass {:.3} ms (timestamps)", Duration::from_nanos(pass_ns).as_secs_f64() * 1e3);
        assert!(per_frame < 1.0, "{per_frame:.3} ms per frame exceeds the 1 ms budget");
    }
}
