//! The *Romacs* landing as a scene: the mark as a lit, turning object (a
//! `shader` node, `landing_mark.wgsl`, reading the mark's distance field from
//! `landing_field.wgsl`) and the wordmark as six vector paths under it, over
//! nothing: the placement is transparent where neither draws, so the page's
//! own background shows through at the frame's opacity.  Every motion is a property motion the host
//! samples: the mark's assembly, its turn and its light cycle are uniforms
//! with motions, the letters rise in succession.  Under
//! reduced motion they all snap to their targets, which are the still frame.
//!
//! Pure: geometry in, a diff and WGSL out.  The mark and wordmark outlines
//! and where a view puts them come from romacs-logo, so this rendition and
//! the braille one sit in the same places.

use romacs_display_protocol::px;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use kurbo::{Affine, BezPath, PathEl, Rect, Shape, Size};
use romacs_display_protocol::motion_spec::{MotionDuration, MotionSpec, TweenSpec, UnitBezier};
use romacs_display_protocol::motion_spec::TransitionEasing;
use romacs_display_protocol::text_animation::LogoColours;
use romacs_renderer_wgpu::shader_surface::SurfaceUniformInit;
use romacs_scene::diff::{Diff, Op, Rev};
use romacs_scene::motion::{Animate, Policy, Repeat};
use romacs_scene::node::{Color, Dim, FillRule, Kind, NodeId, NodeSpec, PathNode, ShaderNode};
use romacs_scene::prop::{Prop, Value};

/// The mark's shader node.
pub(crate) const MARK: NodeId = NodeId(2);
const WORDMARK: NodeId = NodeId(3);

fn letters() -> impl Iterator<Item = NodeId> {
    (0..6).map(|i| NodeId(WORDMARK.0 + i))
}

/// Eight surface slots. The last carries the two independently variable
/// colours from the scene as a single vector.
pub(super) type SurfaceValues = [[f32; 4]; 8];

pub(super) fn surface_layout() -> [SurfaceUniformInit; 8] {
    std::array::from_fn(|i| SurfaceUniformInit {
        name: format!("u{i}"), value: [0.0; 4], components: if i == 7 { 2 } else { 1 },
    })
}

pub(super) fn surface_values(scene: &romacs_scene::scene::Scene) -> SurfaceValues {
    let value = |i| match scene.value(MARK, Prop::Uniform(i)) {
        Some(Value::Num(v)) => v,
        _ => 0.0,
    };
    [0, 1, 2, 3, 4, 5, 6, 7].map(|i| [value(i), if i == 7 { value(8) } else { 0.0 }, 0.0, 0.0])
}

fn mark_uniforms(g: &Geometry, colours: LogoColours) -> Vec<f32> {
    vec![
        YAW.0, PITCH.0, 0.0, 0.0,
        px::narrow(g.dot.width), px::narrow(g.dot.height), px::narrow(g.margin),
        packed(key_light(colours.mark)), ribbon(colours),
    ]
}

fn ribbon(colours: LogoColours) -> f32 {
    colours.ribbon.map_or(-1.0, |rgb| packed(rgb.map(|c| f32::from(c) / 255.0)))
}

/// The turn: yaw and pitch in degrees, each swinging between two values.
const YAW: (f32, f32) = (12.0, -7.0);
const PITCH: (f32, f32) = (-6.0, 4.0);
/// How far the wordmark rises as it fades in, in logical pixels.
const RISE: f64 = 14.0;

/// The margin around the mark the glow reaches into, in mark heights.
const MARGIN: f64 = 0.17;

/// The smallest mark worth drawing as an object, in logical pixels; a
/// smaller one stays in its braille cells.
const MIN_MARK: f64 = 48.0;

/// The distance field's surface size in logical pixels: its height.
const FIELD_HEIGHT: u32 = 640;

/// Where the landing draws in a block of text cells, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Geometry {
    /// The placement within the block.
    pub placement: Rect,
    /// The mark's shader box, in placement coordinates; the mark is this box
    /// less `margin` above and below, with space to the sides for ribbons.
    pub mark: Rect,
    pub margin: f64,
    /// The wordmark's box, in placement coordinates.
    pub word: Rect,
    /// The braille dot pitch: half a cell wide, a quarter high.
    pub dot: Size,
}

impl Geometry {
    pub(super) fn mark_size(&self) -> (u32, u32) {
        (px::extent64(self.mark.width().round()), px::extent64(self.mark.height().round()))
    }
}

/// The landing in a VIEW whose cells are CELL logical pixels, or `None`
/// when it would be too small to draw.
pub(crate) fn geometry(view: romacs_logo::View, cell: Size, ribbons: bool) -> Option<Geometry> {
    if !view.valid() || cell.width < 1.0 || cell.height < 1.0 {
        return None;
    }
    let placed = romacs_logo::placement(view);
    let px = |(x, y, w, h): (f64, f64, f64, f64)| {
        Rect::new(x, y, x + w, y + h).scale_from_origin(cell.height)
    };
    let (mark, word) = (px(placed.mark), px(placed.word));
    if mark.height() < MIN_MARK {
        return None;
    }
    let margin = (mark.height() * MARGIN).round();
    let cols = f64::from(u16::try_from(view.cols).ok()?);
    let rows = f64::from(u16::try_from(view.rows).ok()?);
    let block = Rect::new(0.0, 0.0, cols * cell.width, rows * cell.height);
    let sides = if ribbons {
        (0.5 * (block.width() - mark.width())).min(mark.height() * 1.1).max(margin)
    } else {
        margin
    };
    let shader = mark.inflate(sides, margin);
    let placement = shader.union(word.inflate(2.0, RISE + 2.0)).intersect(block).expand();
    if placement.is_zero_area() {
        return None;
    }
    let local = |r: Rect| r - placement.origin().to_vec2();
    Some(Geometry {
        placement,
        mark: local(shader),
        margin,
        word: local(word),
        dot: Size::new(cell.width / 2.0, cell.height / 4.0),
    })
}

/// The scene drawing GEOMETRY, from its first frame: the nodes at their
/// starting values and the motions toward their targets; unless POLICY is
/// `On`, the targets alone, the still frame.
pub(crate) fn scene(g: &Geometry, colours: LogoColours, policy: Policy) -> Diff {
    let at = |spec: NodeSpec, r: Rect| {
        spec.with(|c| {
            c.transform.x = px::narrow(r.x0);
            c.transform.y = px::narrow(r.y0);
            c.width = Dim::Px(px::narrow(r.width()));
            c.height = Dim::Px(px::narrow(r.height()));
        })
    };
    let mark = at(
        NodeSpec::new(MARK.0, Kind::Shader(ShaderNode {
            source: mark_wgsl().into(),
            uniforms: mark_uniforms(g, colours),
            fps: 0,
            channels: Vec::new(),
        })),
        g.mark,
    );
    let set = |id, prop, value: f32, spec, repeat| Op::Set {
        id,
        prop,
        value: Some(Value::Num(value)),
        animate: (policy == Policy::On).then_some(Animate::Motion { spec, repeat }),
    };
    let forever = |alternate| Repeat::Forever { alternate };
    let mut ops = vec![
        Op::Insert { parent: NodeId::ROOT, index: 0, node: mark },
        set(MARK, Prop::Uniform(0), YAW.1, tween(9000, None, TransitionEasing::EaseInOutCubic), forever(true)),
        set(MARK, Prop::Uniform(1), PITCH.1, tween(13000, None, TransitionEasing::EaseInOutCubic), forever(true)),
        set(MARK, Prop::Uniform(2), 1.0, tween(7000, None, TransitionEasing::Linear), forever(false)),
        set(MARK, Prop::Uniform(3), 1.0, tween(romacs_logo::landing::ENTRANCE_MS, None, TransitionEasing::Linear), Repeat::Once),
    ];
    for (id, data) in letters().zip(wordmark(g.word.size())) {
        let path = PathNode { data, fill: rgb(colours.word), rule: FillRule::EvenOdd, ..PathNode::default() };
        let node = at(NodeSpec::new(id.0, Kind::Path(path)), g.word + kurbo::Vec2::new(0.0, RISE))
            .with(|c| c.opacity = 0.0);
        let i = id.0 - WORDMARK.0;
        let rise = tween(1870 + 145 * u64::from(i), Some(UnitBezier::new(0.96, 0.0, 0.66, 0.0)), TransitionEasing::CubicBezier);
        ops.push(Op::Insert { parent: NodeId::ROOT, index: i + 1, node });
        ops.push(set(id, Prop::Opacity, 1.0, rise, Repeat::Once));
        ops.push(set(id, Prop::Y, px::narrow(g.word.y0), rise, Repeat::Once));
    }
    Diff { base: Rev(0), ops }
}

/// The diff that moves the scene `SCENE_REV` built for other geometry onto
/// GEOMETRY, motions running on; a running rise of the wordmark ends where
/// it is.
pub(crate) fn refit(g: &Geometry, colours: LogoColours, scene_rev: Rev) -> Diff {
    let set = |id, prop, value| Op::Set { id, prop, value: Some(value), animate: None };
    let px = |v: f64| Value::Dim(Dim::Px(px::narrow(v)));
    let num = |v: f64| Value::Num(px::narrow(v));
    let mut ops = vec![
        set(MARK, Prop::X, num(g.mark.x0)),
        set(MARK, Prop::Y, num(g.mark.y0)),
        set(MARK, Prop::Width, px(g.mark.width())),
        set(MARK, Prop::Height, px(g.mark.height())),
        set(MARK, Prop::Uniform(4), num(g.dot.width)),
        set(MARK, Prop::Uniform(5), num(g.dot.height)),
        set(MARK, Prop::Uniform(6), num(g.margin)),
    ];
    for (id, data) in letters().zip(wordmark(g.word.size())) {
        ops.extend([
            set(id, Prop::PathData, Value::Path(data)),
            set(id, Prop::X, num(g.word.x0)),
            set(id, Prop::Y, num(g.word.y0)),
            set(id, Prop::Width, px(g.word.width())),
            set(id, Prop::Height, px(g.word.height())),
        ]);
    }
    ops.extend(recolour(colours, scene_rev).ops);
    Diff { base: scene_rev, ops }
}

/// The scene in COLOURS and nothing else changed, so every motion runs on.
pub(crate) fn recolour(colours: LogoColours, scene_rev: Rev) -> Diff {
    let set = |id, prop, value| Op::Set { id, prop, value: Some(value), animate: None };
    let mut ops = vec![
        set(MARK, Prop::Uniform(7), Value::Num(packed(key_light(colours.mark)))),
        set(MARK, Prop::Uniform(8), Value::Num(ribbon(colours))),
    ];
    ops.extend(letters().map(|id| set(id, Prop::Fill, Value::Color(rgb(colours.word)))));
    Diff { base: scene_rev, ops }
}

/// The distance field's surface size in logical pixels.
pub(crate) fn field_size() -> (u32, u32) {
    let (half, _) = halves();
    (px::extent64((f64::from(FIELD_HEIGHT) * half.0 / half.1).round()), FIELD_HEIGHT)
}

fn tween(ms: u64, bezier: Option<UnitBezier>, easing: TransitionEasing) -> MotionSpec {
    MotionDuration::new(Duration::from_millis(ms)).map_or(MotionSpec::Instant, |duration| {
        MotionSpec::Tween(TweenSpec { duration, easing, bezier })
    })
}

fn rgb([r, g, b]: [u8; 3]) -> Color {
    Color::rgb8(r, g, b)
}

/// The mark's key light for the theme colour MARK: white tinted toward
/// MARK at its full brightness, so it keeps the mark lit on any theme and
/// takes the theme's hue.  The stock accent gives the warm light the mark
/// was drawn with.
pub(crate) fn key_light(mark: [u8; 3]) -> [f32; 3] {
    let peak = f32::from(mark.into_iter().max().unwrap_or(0)).max(1.0);
    mark.map(|c| 1.0 - KEY_TINT * (1.0 - f32::from(c) / peak))
}

/// How far the key light is tinted toward the theme colour.
const KEY_TINT: f32 = 0.43;

/// RGB, each from 0 to 1, as one uniform: 8 bits a channel, 0xRRGGBB, which
/// an f32 holds exactly (`landing_mark.wgsl` `key_light` unpacks it).
pub(crate) fn packed(rgb: [f32; 3]) -> f32 {
    let [r, g, b] = rgb.map(romacs_display_protocol::Color::channel);
    f32::from(u16::from_be_bytes([r, g])) * 256.0 + f32::from(b)
}

/// The wordmark's outlines scaled into a box of SIZE, from its top left.
/// Keep the spacing of the source artwork by scaling every letter about
/// the same origin. Each gets its own opacity and vertical motion.
fn wordmark(size: Size) -> impl Iterator<Item = Arc<BezPath>> {
    let paths = romacs_logo::wordmark_paths().into_iter()
        .map(|d| BezPath::from_svg(d).unwrap_or_default()).collect::<Vec<_>>();
    let bounds = paths.iter().map(Shape::bounding_box).reduce(|a, b| a.union(b)).unwrap_or_default();
    let transform = Affine::scale(size.height / bounds.height().max(f64::EPSILON))
        * Affine::translate(-bounds.origin().to_vec2());
    paths.into_iter().map(move |p| Arc::new(transform * p))
}

/// The mark's outlines in object space: its height spans y -1 to 1, y up,
/// centred.  The R (with its counter) first, then the crescent.
fn mark_outlines() -> (BezPath, BezPath) {
    let mut paths = romacs_logo::mark_paths()
        .into_iter()
        .map(|(_, d)| BezPath::from_svg(d).unwrap_or_default());
    let (mut r, mut crescent) = (paths.next().unwrap_or_default(), paths.next().unwrap_or_default());
    let bounds = r.bounding_box().union(crescent.bounding_box());
    let to_object = Affine::scale_non_uniform(2.0 / bounds.height(), -2.0 / bounds.height())
        * Affine::translate(-bounds.center().to_vec2());
    r.apply_affine(to_object);
    // Leave room between the two bevels as the mark turns.
    let centre = crescent.bounding_box().center().to_vec2();
    let inset = Affine::translate(centre) * Affine::scale_non_uniform(0.98, 0.89) * Affine::translate(-centre);
    crescent.apply_affine(Affine::translate((-0.035, 0.0)) * to_object * inset);
    (r, crescent)
}

/// The mark's half extent in object space and the field's.
fn halves() -> ((f64, f64), (f64, f64)) {
    static HALVES: OnceLock<((f64, f64), (f64, f64))> = OnceLock::new();
    *HALVES.get_or_init(|| {
        let (r, crescent) = mark_outlines();
        let b = r.bounding_box().union(crescent.bounding_box());
        let mark = (b.width() / 2.0, b.height() / 2.0);
        (mark, (mark.0 + 0.38, mark.1 + 0.38))
    })
}

/// Line segments along PATH, within TOLERANCE.
fn segments(path: &BezPath, tolerance: f64) -> Vec<[f64; 4]> {
    let mut out = Vec::new();
    let (mut start, mut at) = (kurbo::Point::ZERO, kurbo::Point::ZERO);
    kurbo::flatten(path, tolerance, |el| match el {
        PathEl::MoveTo(p) => (start, at) = (p, p),
        PathEl::LineTo(p) => {
            out.push([at.x, at.y, p.x, p.y]);
            at = p;
        }
        PathEl::ClosePath => {
            if at != start {
                out.push([at.x, at.y, start.x, start.y]);
            }
            at = start;
        }
        _ => {}
    });
    out
}

fn vec2(name: &str, (x, y): (f64, f64)) -> String {
    format!("const {name}: vec2<f32> = vec2<f32>({x:.5}, {y:.5});\n")
}

/// The distance field's WGSL: `landing_field.wgsl` after the mark's segments.
pub(crate) fn field_wgsl() -> &'static str {
    static SOURCE: OnceLock<String> = OnceLock::new();
    SOURCE.get_or_init(|| {
        let (r, crescent) = mark_outlines();
        let (r, crescent) = (segments(&r, 0.00055), segments(&crescent, 0.00055));
        let all: Vec<String> = r.iter().chain(&crescent)
            .map(|[ax, ay, bx, by]| format!("vec4<f32>({ax:.5}, {ay:.5}, {bx:.5}, {by:.5})"))
            .collect();
        let (_, field) = halves();
        format!(
            "const SEGMENT_COUNT: u32 = {n}u;\nconst R_SEGMENTS: u32 = {nr}u;\n{half}\
             var<private> SEGMENTS: array<vec4<f32>, {n}> = array<vec4<f32>, {n}>(\n{list});\n{body}",
            n = all.len(),
            nr = r.len(),
            half = vec2("FIELD_HALF", field),
            list = all.join(",\n"),
            body = include_str!("landing_field.wgsl"),
        )
    })
}

/// The lit mark's WGSL: `landing_mark.wgsl` after the extents it shares with
/// the field.
pub(crate) fn mark_wgsl() -> &'static str {
    static SOURCE: OnceLock<String> = OnceLock::new();
    SOURCE.get_or_init(|| {
        let (mark, field) = halves();
        format!("{}{}{}", vec2("FIELD_HALF", field), vec2("MARK_HALF", mark), include_str!("landing_mark.wgsl"))
    })
}

#[cfg(test)]
#[path = "tests/landing_test.rs"]
mod tests;
