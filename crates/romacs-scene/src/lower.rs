//! Lowering one placement to the renderer's [`DrawList`].
//!
//! A fold over [`crate::walk`]: each drawn node becomes zero or more items in
//! its target, and the targets are ordered by the dependency graph with the
//! placement root last, as `draw.rs`'s contract requires.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use kurbo::{Rect, Size};

use crate::draw::{
    self, DrawList, Fill, Item, Paint, PathPaint, PathStroke, RectPaint, SamplePaint, Source,
    Target, TargetId,
};
use crate::graph;
use crate::layout::Solved;
use crate::node::{Channel, Color, Fit, ImageSource, Kind, NodeId, PathNode, RectNode, SceneId};
use crate::scene::Scene;
use crate::walk::{Placed, walk};

/// Host resources a scene refers to by node.
pub trait Resolve {
    /// The texture of an `image` node and its natural size: a cached image,
    /// or another scene's target installed as a surface.
    fn image(
        &mut self,
        scene: SceneId,
        node: NodeId,
        source: &ImageSource,
    ) -> Option<(Source, Size)>;
    /// The surface a `shader` or `model` node renders into.
    fn surface(&mut self, scene: SceneId, node: NodeId) -> Option<u32>;
}

/// The draw list of `scene` laid out as `solved`, at its document time.
pub fn lower(scene: &Scene, solved: &Solved, resolve: &mut dyn Resolve) -> DrawList {
    let mut items: BTreeMap<NodeId, Vec<Item>> = BTreeMap::new();
    let mut sizes = BTreeMap::from([(NodeId::ROOT, solved.size)]);
    walk(scene, solved, &mut |p| {
        if p.node.kind.is_target() {
            sizes.insert(p.id, p.size);
        }
        if p.id == NodeId::ROOT || p.opacity <= 0.0 {
            return;
        }
        let out = items.entry(p.target).or_default();
        out.extend(
            paints(scene.id, &p, resolve)
                .into_iter()
                .map(|(paint, clip)| Item {
                    node: p.id.0,
                    transform: p.transform,
                    opacity: p.opacity,
                    clip: clip.or(p.clip),
                    paint,
                }),
        );
    });
    let order = graph::order(&graph::units(scene), &graph::edges(scene)).unwrap_or_default();
    let mut rendered = BTreeSet::new();
    let targets = order
        .into_iter()
        .map(|(_, id)| id)
        .filter(|id| *id != NodeId::ROOT && sizes.contains_key(id))
        .chain([NodeId::ROOT])
        .map(|id| {
            let items = items.remove(&id).unwrap_or_default();
            let target = Target {
                id: TargetId(id.0),
                size: sizes[&id],
                clear: Color::TRANSPARENT,
                items: items
                    .into_iter()
                    .map(|item| unbind_unrendered(item, &rendered))
                    .collect(),
            };
            rendered.insert(target.id);
            target
        })
        .collect();
    DrawList { targets }
}

/// Unbind the channels of `item` that name a target not rendered before
/// it, such as a hidden group: the shader samples them as unbound rather
/// than the renderer refusing the list.
fn unbind_unrendered(mut item: Item, rendered: &BTreeSet<TargetId>) -> Item {
    if let Paint::Sample(sample) = &mut item.paint {
        sample.channels = sample
            .channels
            .iter()
            .map(|c| c.filter(|s| !matches!(s, Source::Target(id) if !rendered.contains(id))))
            .collect();
    }
    item
}

/// A node's paints, each with a clip override when it needs one.
fn paints(scene: SceneId, p: &Placed<'_>, resolve: &mut dyn Resolve) -> Vec<(Paint, Option<Rect>)> {
    let bounds = Rect::from_origin_size((0.0, 0.0), p.size);
    match &p.node.kind {
        Kind::Group { target: true, .. } => {
            vec![(sample(Source::Target(TargetId(p.id.0)), bounds), None)]
        }
        Kind::Group { .. } => Vec::new(),
        Kind::Rect(r) => vec![(rect_paint(r, bounds), None)],
        Kind::Path(path) => vec![(path_paint(path, p.node.revision), None)],
        Kind::Image(i) => resolve
            .image(scene, p.id, &i.source)
            .map(|(source, natural)| {
                let rect = fit(i.fit, natural, p.size);
                let overflows = !bounds.contains_rect(rect);
                let clip = overflows.then(|| {
                    let own = p.transform.transform_rect_bbox(bounds);
                    p.clip.map_or(own, |c| c.intersect(own))
                });
                (sample(source, rect), clip)
            })
            .into_iter()
            .collect(),
        Kind::Shader(s) => resolve
            .surface(scene, p.id)
            .map(|id| {
                let paint = Paint::Sample(SamplePaint {
                    source: Source::Surface(id),
                    rect: bounds,
                    radius: 0.0,
                    channels: s
                        .channels
                        .iter()
                        .map(|c| channel(scene, p.id, c, resolve))
                        .collect(),
                });
                (paint, None)
            })
            .into_iter()
            .collect(),
        Kind::Model(_) => resolve
            .surface(scene, p.id)
            .map(|id| (sample(Source::Surface(id), bounds), None))
            .into_iter()
            .collect(),
    }
}

fn sample(source: Source, rect: Rect) -> Paint {
    Paint::Sample(SamplePaint {
        source,
        rect,
        radius: 0.0,
        channels: Arc::default(),
    })
}

fn visible(color: Color) -> Option<Color> {
    (color.a > 0.0).then_some(color)
}

fn rect_paint(r: &RectNode, bounds: Rect) -> Paint {
    Paint::Rect(RectPaint {
        rect: bounds,
        radius: f64::from(r.radius),
        fill: visible(r.fill),
        stroke: visible(r.stroke.color)
            .filter(|_| r.stroke.width > 0.0)
            .map(|color| draw::Stroke {
                width: f64::from(r.stroke.width),
                color,
            }),
        shadow: visible(r.shadow.color).map(|color| draw::Shadow {
            offset: kurbo::Vec2::new(f64::from(r.shadow.dx), f64::from(r.shadow.dy)),
            blur: f64::from(r.shadow.blur),
            spread: f64::from(r.shadow.spread),
            color,
        }),
        glow: visible(r.glow.color)
            .filter(|_| r.glow.radius > 0.0)
            .map(|color| draw::Glow {
                radius: f64::from(r.glow.radius),
                color,
            }),
    })
}

fn path_paint(path: &PathNode, revision: u64) -> Paint {
    let fill = visible(path.fill).map(|color| Fill {
        color,
        rule: path.rule,
    });
    let stroke = visible(path.stroke.color)
        .filter(|_| path.stroke.width > 0.0)
        .map(|color| PathStroke {
            width: f64::from(path.stroke.width),
            color,
            join: path.join,
            cap: path.cap,
            dash: path.dash.iter().map(|d| f64::from(*d)).collect(),
            dash_offset: f64::from(path.dash_offset),
        });
    Paint::Path(PathPaint {
        path: path.data.clone(),
        revision: tessellation_revision(revision, fill.as_ref(), stroke.as_ref()),
        fill,
        stroke,
    })
}

/// The texture a shader channel binds: a target group of this scene, or
/// another scene's texture as an `image` of it would sample.
fn channel(
    scene: SceneId,
    node: NodeId,
    channel: &Channel,
    resolve: &mut dyn Resolve,
) -> Option<Source> {
    match channel {
        Channel::Local(target) => Some(Source::Target(TargetId(target.0))),
        Channel::Scene(r) => resolve
            .image(scene, node, &ImageSource::Scene(*r))
            .map(|(source, _)| source),
    }
}

/// Where an image of `natural` size lands in a box of `size`.
#[must_use]
pub fn fit(fit: Fit, natural: Size, size: Size) -> Rect {
    if natural.width <= 0.0 || natural.height <= 0.0 {
        return Rect::from_origin_size((0.0, 0.0), size);
    }
    let (sx, sy) = (size.width / natural.width, size.height / natural.height);
    let scaled = match fit {
        Fit::Fill => return Rect::from_origin_size((0.0, 0.0), size),
        Fit::Contain => natural * sx.min(sy),
        Fit::Cover => natural * sx.max(sy),
        Fit::None => natural,
    };
    let origin = (
        (size.width - scaled.width) / 2.0,
        (size.height - scaled.height) / 2.0,
    );
    Rect::from_origin_size(origin, scaled)
}

/// Identifies a path's tessellation inputs: the node's last property change
/// plus the sampled fill rule and stroke geometry, so a settling stroke-width
/// motion changes it and a colour motion does not.
fn tessellation_revision(
    node_revision: u64,
    fill: Option<&Fill>,
    stroke: Option<&PathStroke>,
) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    node_revision.hash(&mut h);
    fill.map(|f| f.rule as u8).hash(&mut h);
    stroke
        .map(|s| {
            (
                s.width.to_bits(),
                s.join as u8,
                s.cap as u8,
                s.dash.iter().map(|d| d.to_bits()).collect::<Vec<_>>(),
                s.dash_offset.to_bits(),
            )
        })
        .hash(&mut h);
    h.finish()
}
