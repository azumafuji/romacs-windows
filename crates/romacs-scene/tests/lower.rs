//! Layout, the dependency graph, and lowering to the draw list.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use common::linear;
use kurbo::{BezPath, Rect, Size};
use proptest::prelude::*;
use romacs_scene::diff::{Diff, Op, Rev};
use romacs_scene::draw::{DrawList, Paint, Source, TargetId};
use romacs_scene::graph::{self, Edge};
use romacs_scene::layout::{self, Measure, Measured};
use romacs_scene::lower::{self, Resolve};
use romacs_scene::motion::{Animate, Policy, Repeat};
use romacs_scene::node::{
    Align, AnchorId, Channel, Color, Dim, Direction, Flex, Font, ImageSource, Kind, NodeId,
    NodeSpec, PathNode, RectNode, SceneId, SceneRef, ShaderNode, Stroke, TextNode,
};
use romacs_scene::prop::{Prop, Value};
use romacs_scene::scene::Scene;

const PLACEMENT: Size = Size::new(320.0, 200.0);

/// One frame of `ROMACS_FRAME_CLOCK=step:16667us`.
const STEP: Duration = Duration::from_micros(16_667);

const FOREGROUND: Color = Color::rgb8(0xe6, 0xe1, 0xd6);

/// Images at 64×48; scenes hold no text.
struct Natural;

impl Measure for Natural {
    fn text(&mut self, _: &TextNode, _: Option<f64>) -> Measured {
        Measured::default()
    }

    fn cell(&mut self, _: &Font) -> Size {
        Size::ZERO
    }

    fn image(&mut self, _: &ImageSource) -> Option<Size> {
        Some(Size::new(64.0, 48.0))
    }
}

/// Surface 2 for other scenes, surface `1000 + node` for shaders.
struct Resources;

impl Resolve for Resources {
    fn image(&mut self, _: SceneId, _: NodeId, _: &ImageSource) -> Option<(Source, Size)> {
        Some((Source::Surface(2), Size::new(64.0, 48.0)))
    }

    fn surface(&mut self, _: SceneId, node: NodeId) -> Option<u32> {
        Some(1000 + node.0)
    }
}

fn sized(spec: NodeSpec, w: f32, h: f32) -> NodeSpec {
    spec.with(|c| {
        c.width = Dim::Px(w);
        c.height = Dim::Px(h);
    })
}

fn at(spec: NodeSpec, x: f32, y: f32) -> NodeSpec {
    spec.with(|c| {
        c.transform.x = x;
        c.transform.y = y;
    })
}

fn rect(id: u32) -> NodeSpec {
    NodeSpec::new(
        id,
        Kind::Rect(RectNode {
            fill: FOREGROUND,
            ..RectNode::default()
        }),
    )
}

/// A scene whose root holds `nodes` in order.
fn create(nodes: Vec<NodeSpec>) -> Diff {
    Diff {
        base: Rev(0),
        ops: nodes
            .into_iter()
            .enumerate()
            .map(|(i, node)| Op::Insert {
                parent: NodeId::ROOT,
                index: u32::try_from(i).expect("test indices fit u32"),
                node,
            })
            .collect(),
    }
}

/// A 320×200 backdrop (1) under a 160×90 card (2) at (80, 55).
fn card() -> Diff {
    create(vec![
        sized(rect(1), 320.0, 200.0),
        at(sized(rect(2), 160.0, 90.0), 80.0, 55.0),
    ])
}

/// A stroked line (4) in a group (5).
fn line() -> Diff {
    let mut data = BezPath::new();
    data.move_to((0.0, 40.0));
    data.line_to((240.0, 10.0));
    let line = NodeSpec::new(
        4,
        Kind::Path(PathNode {
            data: Arc::new(data),
            stroke: Stroke {
                color: FOREGROUND,
                width: 2.0,
            },
            ..PathNode::default()
        }),
    );
    create(vec![
        NodeSpec::new(5, Kind::group()).child(at(line, 40.0, 110.0)),
    ])
}

/// A shader (20) samples a target group (21) that comes after it among its
/// siblings; the group holds a rect (22) at (30, 80).
fn sampled_target() -> Diff {
    let sampler = NodeSpec::new(
        20,
        Kind::Shader(ShaderNode {
            channels: vec![Channel::Local(NodeId(21))],
            ..ShaderNode::default()
        }),
    );
    let group = NodeSpec::new(
        21,
        Kind::Group {
            flex: None,
            target: true,
        },
    );
    let inner = at(sized(rect(22), 40.0, 20.0), 30.0, 80.0);
    create(vec![
        sized(sampler, 160.0, 200.0),
        at(sized(group, 160.0, 200.0), 160.0, 0.0).child(inner),
    ])
}

/// `cards` flex columns of `rows` 14 px rects, in a flex row.
fn columns(cards: u32, rows: u32) -> Diff {
    let flex = |direction, gap, padding| {
        Some(Flex {
            direction,
            gap,
            padding: [padding; 4],
            align: Align::Stretch,
        })
    };
    let column = |c: u32| {
        let group = NodeSpec::new(
            100 + c * 1000,
            Kind::Group {
                flex: flex(Direction::Column, 2.0, 8.0),
                target: false,
            },
        )
        .with(|s| s.grow = 1.0);
        (0..rows).fold(group, |g, r| {
            g.child(rect(101 + c * 1000 + r).with(|s| s.height = Dim::Px(14.0)))
        })
    };
    let row = NodeSpec::new(
        1,
        Kind::Group {
            flex: flex(Direction::Row, 12.0, 12.0),
            target: false,
        },
    )
    .with(|c| {
        c.width = Dim::Fraction(1.0);
        c.height = Dim::Fraction(1.0);
    });
    create(vec![(0..cards).fold(row, |row, c| row.child(column(c)))])
}

fn draw_list(s: &Scene) -> DrawList {
    let solved = layout::solve(s, PLACEMENT, &BTreeMap::new(), &mut Natural);
    lower::lower(s, &solved, &mut Resources)
}

/// `draw.rs`'s contract, checked the way the renderer will refuse a list.
fn check_contract(list: &DrawList) {
    let root = list.targets.last().expect("a placement target");
    assert_eq!(root.id, TargetId(0), "the placement root is last");
    let mut seen = BTreeSet::new();
    for t in &list.targets {
        for item in &t.items {
            assert!((0.0..=1.0).contains(&item.opacity));
            if let Paint::Sample(s) = &item.paint {
                for input in std::iter::once(&Some(s.source)).chain(s.channels.iter()) {
                    if let Some(Source::Target(id)) = input {
                        assert!(seen.contains(id), "{id:?} sampled before it was rendered");
                    }
                }
            }
        }
        assert!(seen.insert(t.id), "{:?} appears twice", t.id);
    }
}

fn scene(diff: &Diff) -> Scene {
    Scene::new(SceneId(1), 1).apply(diff, Policy::On).unwrap()
}

#[test]
fn every_scene_lowers_within_the_contract() {
    for diff in [card(), line(), sampled_target(), columns(2, 3)] {
        let list = draw_list(&scene(&diff));
        check_contract(&list);
        let items: usize = list.targets.iter().map(|t| t.items.len()).sum();
        assert!(items > 0, "{diff:?} draws something");
    }
}

#[test]
fn a_target_sampled_by_an_earlier_sibling_renders_first() {
    let list = draw_list(&scene(&sampled_target()));
    let ids: Vec<_> = list.targets.iter().map(|t| t.id).collect();
    assert_eq!(ids, vec![TargetId(21), TargetId(0)]);
    assert_eq!(list.targets[0].size, Size::new(160.0, 200.0));
    // The rect is drawn into the group's own coordinates, not the placement's.
    let inner = &list.targets[0].items[0];
    assert_eq!(inner.node, 22);
    assert_eq!(inner.transform.translation(), kurbo::Vec2::new(30.0, 80.0));
    let composite = list.targets[1].items.iter().find(|i| i.node == 21).unwrap();
    assert!(
        matches!(&composite.paint, Paint::Sample(s) if s.source == Source::Target(TargetId(21)))
    );
    assert_eq!(
        composite.transform.translation(),
        kurbo::Vec2::new(160.0, 0.0)
    );
}

#[test]
fn a_card_glides_at_the_step_clock() {
    let s = scene(&card()).tick(Duration::ZERO, true);
    let glide = Diff {
        base: s.rev(),
        ops: vec![Op::Set {
            id: NodeId(2),
            prop: Prop::X,
            value: Some(Value::Num(200.0)),
            animate: Some(Animate::Motion {
                spec: linear(500),
                repeat: Repeat::Once,
            }),
        }],
    };
    let s = s.apply(&glide, Policy::On).unwrap();
    let x_at = |steps: u32| {
        let list = draw_list(&s.tick(STEP * steps, true));
        let card = list.targets[0]
            .items
            .iter()
            .find(|i| i.node == 2)
            .unwrap()
            .clone();
        card.transform.translation().x
    };
    assert!((x_at(0) - 80.0).abs() < 1e-3);
    // 15 steps of 16.667 ms is 250 ms: half of the 500 ms glide to x = 200.
    assert!((x_at(15) - 140.0).abs() < 0.1, "{}", x_at(15));
    assert!((x_at(40) - 200.0).abs() < 1e-3);
}

#[test]
fn image_fit_contains_covers_and_fills() {
    let natural = Size::new(64.0, 48.0);
    let bounds = Size::new(200.0, 100.0);
    assert_eq!(
        lower::fit(romacs_scene::node::Fit::Fill, natural, bounds),
        Rect::new(0.0, 0.0, 200.0, 100.0)
    );
    let contain = lower::fit(romacs_scene::node::Fit::Contain, natural, bounds);
    assert!(
        (contain.height() - 100.0).abs() < 1e-9
            && (contain.x0 - (200.0 - 133.333_333) / 2.0).abs() < 1e-3
    );
    let cover = lower::fit(romacs_scene::node::Fit::Cover, natural, bounds);
    assert!((cover.width() - 200.0).abs() < 1e-9 && cover.y0 < 0.0);
}

#[test]
fn flex_lays_out_columns_with_gaps() {
    let s = scene(&columns(6, 32));
    let solved = layout::solve(
        &s,
        Size::new(2560.0, 1440.0),
        &BTreeMap::new(),
        &mut Natural,
    );
    let col = |c: u32| solved.boxes[&NodeId(100 + c * 1000)];
    assert!((col(0).x0 - 12.0).abs() < 1e-3);
    assert!((col(1).x0 - (col(0).x1 + 12.0)).abs() < 1e-3);
    assert!((col(5).x1 - (2560.0 - 12.0)).abs() < 1e-3, "{:?}", col(5));
    let row = |c: u32, r: u32| solved.boxes[&NodeId(101 + c * 1000 + r)];
    assert!((row(0, 1).y0 - (row(0, 0).y1 + 2.0)).abs() < 1e-3);
}

#[test]
fn one_scene_in_two_placements_has_two_layouts() {
    let s = scene(&columns(2, 3));
    let small = layout::solve(&s, Size::new(300.0, 100.0), &BTreeMap::new(), &mut Natural);
    let large = layout::solve(&s, Size::new(900.0, 300.0), &BTreeMap::new(), &mut Natural);
    assert_ne!(small.boxes[&NodeId(1100)], large.boxes[&NodeId(1100)]);
    assert_eq!(small.boxes[&NodeId(1)].size(), Size::new(300.0, 100.0));
    assert_eq!(large.boxes[&NodeId(1)].size(), Size::new(900.0, 300.0));
}

#[test]
fn an_anchored_node_follows_its_anchor_and_hides_without_one() {
    let mark =
        NodeSpec::new(1, Kind::Rect(RectNode::default())).with(|c| c.anchor = Some(AnchorId(3)));
    let s = scene(&Diff {
        base: Rev::default(),
        ops: vec![Op::Insert {
            parent: NodeId::ROOT,
            index: 0,
            node: NodeSpec::new(5, Kind::group()).child(mark),
        }],
    });
    let at = |r: Rect| BTreeMap::from([(AnchorId(3), r)]);
    let before = layout::solve(
        &s,
        PLACEMENT,
        &at(Rect::new(10.0, 20.0, 90.0, 36.0)),
        &mut Natural,
    );
    assert_eq!(
        before.in_scene(&s, NodeId(1)),
        Some(Rect::new(10.0, 20.0, 90.0, 36.0))
    );
    // The text rewrapped after a resize: the anchor moved, the mark with it.
    let after = layout::solve(
        &s,
        PLACEMENT,
        &at(Rect::new(0.0, 52.0, 120.0, 72.0)),
        &mut Natural,
    );
    assert_eq!(
        after.in_scene(&s, NodeId(1)),
        Some(Rect::new(0.0, 52.0, 120.0, 72.0))
    );
    let gone = layout::solve(&s, PLACEMENT, &BTreeMap::new(), &mut Natural);
    assert_eq!(gone.boxes.get(&NodeId(1)), None);
}

#[test]
fn hidden_and_transparent_nodes_do_not_draw() {
    let s = scene(&card());
    let hide = |prop, value| {
        s.apply(
            &Diff {
                base: s.rev(),
                ops: vec![Op::Set {
                    id: NodeId(2),
                    prop,
                    value: Some(value),
                    animate: None,
                }],
            },
            Policy::On,
        )
        .unwrap()
    };
    for hidden in [
        hide(Prop::Visible, Value::Bool(false)),
        hide(Prop::Opacity, Value::Num(0.0)),
    ] {
        let list = draw_list(&hidden);
        assert!(list.targets[0].items.iter().all(|i| i.node != 2));
        assert!(list.targets[0].items.iter().any(|i| i.node == 1));
    }
}

#[test]
fn path_revision_is_stable_and_changes_with_its_node() {
    let s = scene(&line());
    let revision = |s: &Scene| {
        draw_list(s).targets[0]
            .items
            .iter()
            .find_map(|i| match &i.paint {
                Paint::Path(p) if i.node == 4 => Some(p.revision),
                _ => None,
            })
            .unwrap()
    };
    let set = |s: &Scene, prop, value| {
        s.apply(
            &Diff {
                base: s.rev(),
                ops: vec![Op::Set {
                    id: NodeId(4),
                    prop,
                    value: Some(value),
                    animate: None,
                }],
            },
            Policy::On,
        )
        .unwrap()
    };
    let r0 = revision(&s);
    assert_eq!(r0, revision(&s), "stable across frames");
    let moved = set(&s, Prop::X, Value::Num(3.0));
    assert_ne!(
        revision(&moved),
        r0,
        "any set on the node bumps its revision"
    );
    let wider = set(&s, Prop::StrokeWidth, Value::Num(4.0));
    assert_ne!(revision(&wider), r0);
}

#[test]
fn a_colour_motion_keeps_the_path_revision() {
    let s = scene(&line()).tick(Duration::ZERO, true);
    let s = s
        .apply(
            &Diff {
                base: s.rev(),
                ops: vec![Op::Set {
                    id: NodeId(4),
                    prop: Prop::StrokeColor,
                    value: Some(Value::Color(Color::rgb8(0xd4, 0x8a, 0x20))),
                    animate: Some(Animate::Motion {
                        spec: linear(100),
                        repeat: Repeat::Once,
                    }),
                }],
            },
            Policy::On,
        )
        .unwrap();
    let path_at = |steps| {
        draw_list(&s.tick(STEP * steps, true)).targets[0]
            .items
            .iter()
            .find_map(|i| match &i.paint {
                Paint::Path(p) if i.node == 4 => Some(p.clone()),
                _ => None,
            })
            .unwrap()
    };
    let (early, late) = (path_at(1), path_at(4));
    assert_ne!(early.stroke, late.stroke, "the stroke colour is mid-motion");
    assert_eq!(early.revision, late.revision, "colours are not tessellated");
}

#[test]
fn a_shader_binds_its_channels_in_order() {
    let s = scene(&sampled_target());
    let other = SceneRef {
        scene: SceneId(9),
        generation: 1,
        node: NodeId::ROOT,
    };
    let s = s
        .apply(
            &Diff {
                base: s.rev(),
                ops: vec![Op::Set {
                    id: NodeId(20),
                    prop: Prop::Channels,
                    value: Some(Value::Channels(
                        [Channel::Scene(other), Channel::Local(NodeId(21))].into(),
                    )),
                    animate: None,
                }],
            },
            Policy::On,
        )
        .unwrap();
    let list = draw_list(&s);
    check_contract(&list);
    let shader = list.targets[1].items.iter().find(|i| i.node == 20).unwrap();
    let Paint::Sample(sample) = &shader.paint else {
        panic!("{:?}", shader.paint)
    };
    assert_eq!(sample.source, Source::Surface(1020));
    assert_eq!(
        &*sample.channels,
        &[Some(Source::Surface(2)), Some(Source::Target(TargetId(21)))],
        "another scene binds as its surface, a local group as its target"
    );
}

#[test]
fn a_channel_to_a_hidden_target_is_unbound() {
    let s = scene(&sampled_target());
    let s = s
        .apply(
            &Diff {
                base: s.rev(),
                ops: vec![Op::Set {
                    id: NodeId(21),
                    prop: Prop::Visible,
                    value: Some(Value::Bool(false)),
                    animate: None,
                }],
            },
            Policy::On,
        )
        .unwrap();
    let list = draw_list(&s);
    check_contract(&list);
    assert_eq!(list.targets.len(), 1, "the hidden group renders no target");
    let shader = list.targets[0].items.iter().find(|i| i.node == 20).unwrap();
    let Paint::Sample(sample) = &shader.paint else {
        panic!("{:?}", shader.paint)
    };
    assert_eq!(&*sample.channels, &[None]);
}

// ── The dependency graph ────────────────────────────────────────────────

fn target(id: u32, channels: Vec<Channel>) -> NodeSpec {
    let shader = NodeSpec::new(
        id + 100,
        Kind::Shader(ShaderNode {
            channels,
            ..ShaderNode::default()
        }),
    );
    NodeSpec::new(
        id,
        Kind::Group {
            flex: None,
            target: true,
        },
    )
    .child(shader)
}

#[test]
fn a_shader_sampling_its_own_target_is_a_cycle() {
    let diff = Diff {
        base: Rev::default(),
        ops: vec![Op::Insert {
            parent: NodeId::ROOT,
            index: 0,
            node: target(1, vec![Channel::Local(NodeId(1))]),
        }],
    };
    let s = scene(&diff);
    let units = graph::units(&s);
    let cycle = graph::order(&units, &graph::edges(&s)).unwrap_err();
    assert_eq!(cycle, vec![(SceneId(1), NodeId(1))]);
}

proptest! {
    /// Any DAG over target units orders sources before consumers; adding a
    /// back edge is always reported as a cycle.
    #[test]
    fn order_is_topological(edges in prop::collection::vec((0u32..12, 0u32..12), 0..30)) {
        let unit = |n: u32| (SceneId(n % 3), NodeId(n));
        let units: BTreeSet<_> = (0..12).map(unit).collect();
        let dag: Vec<Edge> = edges
            .iter()
            .filter(|(a, b)| a > b)
            .map(|(a, b)| Edge { consumer: unit(*a), source: unit(*b) })
            .collect();
        let order = graph::order(&units, &dag).unwrap();
        let pos: BTreeMap<_, _> = order.iter().enumerate().map(|(i, u)| (*u, i)).collect();
        prop_assert_eq!(order.len(), units.len());
        for e in &dag {
            prop_assert!(pos[&e.source] < pos[&e.consumer]);
        }
        if let Some(e) = dag.first() {
            let mut cyclic = dag.clone();
            cyclic.push(Edge { consumer: e.source, source: e.consumer });
            let cycle = graph::order(&units, &cyclic).unwrap_err();
            prop_assert!(!cycle.is_empty());
            // Every step of the reported cycle is an edge.
            for (i, u) in cycle.iter().enumerate() {
                let next = cycle[(i + 1) % cycle.len()];
                prop_assert!(cyclic.iter().any(|e| e.consumer == *u && e.source == next));
            }
        }
    }
}

#[test]
fn a_size_motion_moves_the_drawn_box_not_the_layout() {
    let s = scene(&card()).tick(Duration::ZERO, true);
    let s = s
        .apply(
            &Diff {
                base: s.rev(),
                ops: vec![Op::Set {
                    id: NodeId(2),
                    prop: Prop::Width,
                    value: Some(Value::Dim(Dim::Px(260.0))),
                    animate: Some(Animate::Motion {
                        spec: linear(100),
                        repeat: Repeat::Once,
                    }),
                }],
            },
            Policy::On,
        )
        .unwrap()
        .tick(STEP * 3, true);
    let solved = layout::solve(&s, PLACEMENT, &BTreeMap::new(), &mut Natural);
    assert_eq!(
        solved.boxes[&NodeId(2)].width().to_bits(),
        260.0_f64.to_bits(),
        "layout reads the target"
    );
    let list = lower::lower(&s, &solved, &mut Resources);
    let card = list.targets[0].items.iter().find(|i| i.node == 2).unwrap();
    let Paint::Rect(r) = &card.paint else {
        panic!()
    };
    assert!(
        (r.rect.width() - 210.0).abs() < 0.1,
        "drawn at the sampled width: {}",
        r.rect.width()
    );
}

#[test]
fn a_root_transform_carries_the_whole_page() {
    let s = scene(&card());
    let s = s
        .apply(
            &Diff {
                base: s.rev(),
                ops: vec![Op::Set {
                    id: NodeId::ROOT,
                    prop: Prop::X,
                    value: Some(Value::Num(30.0)),
                    animate: None,
                }],
            },
            Policy::On,
        )
        .unwrap();
    let list = draw_list(&s);
    let x = |n| {
        list.targets[0]
            .items
            .iter()
            .find(|i| i.node == n)
            .unwrap()
            .transform
            .translation()
            .x
    };
    assert_eq!((x(1), x(2)), (30.0, 110.0));
}
