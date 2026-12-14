//! The dependency graph of rendered targets (§2.2, §2.4).
//!
//! A unit is a texture the host renders: a scene's root or one of its target
//! groups. A unit depends on every unit something inside it samples (shader
//! channels, an `image` of another scene) and on every target group nested
//! directly in it, whose texture it composites. Sources render first.

use std::collections::{BTreeMap, BTreeSet};

use crate::node::{Channel, ImageSource, Kind, NodeId, SceneId};
use crate::scene::Scene;

/// A rendered texture: `(scene, root or target group)`.
pub type Unit = (SceneId, NodeId);

/// `consumer` samples or composites `source`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Edge {
    pub consumer: Unit,
    pub source: Unit,
}

/// Every edge whose consumer lies in `scene`.
#[must_use]
pub fn edges(scene: &Scene) -> Vec<Edge> {
    let unit = |n| (scene.id, n);
    let mut out = Vec::new();
    let mut stack = vec![(NodeId::ROOT, NodeId::ROOT)];
    while let Some((id, enclosing)) = stack.pop() {
        let Some(node) = scene.node(id) else {
            continue;
        };
        let consumer = unit(enclosing);
        if node.kind.is_target() && id != NodeId::ROOT {
            out.push(Edge {
                consumer,
                source: unit(id),
            });
        }
        push_node_ref_edges(&node.kind, scene.id, consumer, &mut out);
        let child_enclosing = if id == NodeId::ROOT || node.kind.is_target() {
            id
        } else {
            enclosing
        };
        for &child in node.children.iter().rev() {
            stack.push((child, child_enclosing));
        }
    }
    out
}

fn push_node_ref_edges(kind: &Kind, scene_id: SceneId, consumer: Unit, out: &mut Vec<Edge>) {
    match kind {
        Kind::Shader(s) => {
            for c in &s.channels {
                let source = match c {
                    Channel::Local(n) => (scene_id, *n),
                    Channel::Scene(r) => (r.scene, r.node),
                };
                out.push(Edge { consumer, source });
            }
        }
        Kind::Image(i) => {
            if let ImageSource::Scene(r) = i.source {
                out.push(Edge {
                    consumer,
                    source: (r.scene, r.node),
                });
            }
        }
        _ => {}
    }
}

/// A topological order of `units` under `edges` (sources first), or a cycle.
///
/// Deterministic: among ready units the smallest goes first.
///
/// # Errors
/// Returns a dependency cycle when the units cannot be ordered.
///
/// # Panics
/// Only if the internal consumer list contains a unit absent from the
/// pending counts. Both are built from the same filtered edges.
pub fn order(units: &BTreeSet<Unit>, edges: &[Edge]) -> Result<Vec<Unit>, Vec<Unit>> {
    let mut pending: BTreeMap<Unit, usize> = units.iter().map(|u| (*u, 0)).collect();
    let mut consumers: BTreeMap<Unit, Vec<Unit>> = BTreeMap::new();
    for e in edges
        .iter()
        .filter(|e| units.contains(&e.consumer) && units.contains(&e.source))
    {
        *pending.entry(e.consumer).or_default() += 1;
        consumers.entry(e.source).or_default().push(e.consumer);
    }
    let mut ready: BTreeSet<Unit> = pending
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(u, _)| *u)
        .collect();
    let mut out = Vec::with_capacity(units.len());
    while let Some(u) = ready.pop_first() {
        out.push(u);
        for c in consumers.get(&u).map(Vec::as_slice).unwrap_or_default() {
            let n = pending.get_mut(c).expect("consumer is a unit");
            *n -= 1;
            if *n == 0 {
                ready.insert(*c);
            }
        }
    }
    if out.len() == units.len() {
        return Ok(out);
    }
    let stuck = pending
        .into_iter()
        .filter_map(|(unit, count)| (count > 0).then_some(unit))
        .collect();
    Err(find_cycle(&stuck, edges))
}

/// A cycle among `stuck`, every one of which lies on or leads to a cycle.
fn find_cycle(stuck: &BTreeSet<Unit>, edges: &[Edge]) -> Vec<Unit> {
    let next = |u: Unit| {
        edges
            .iter()
            .filter(|e| e.consumer == u && stuck.contains(&e.source))
            .map(|e| e.source)
            .min()
    };
    let mut path = Vec::new();
    let mut at = stuck.first().copied();
    while let Some(u) = at {
        if let Some(i) = path.iter().position(|p| *p == u) {
            return path.split_off(i);
        }
        path.push(u);
        at = next(u);
    }
    path
}

/// The units of one scene: its root and its target groups.
#[must_use]
pub fn units(scene: &Scene) -> BTreeSet<Unit> {
    scene
        .nodes()
        .iter()
        .filter(|(id, n)| **id == NodeId::ROOT || n.kind.is_target())
        .map(|(id, _)| (scene.id, *id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{Diff, Op};
    use crate::motion::Policy;
    use crate::node::{Fit, ImageNode, NodeSpec, SceneRef, ShaderNode};

    #[test]
    fn edges_match_enclosing_target_across_nested_targets_and_refs() {
        let mut s = Scene::new(SceneId(1), 1);
        let target_a = NodeSpec::new(
            1,
            Kind::Group {
                flex: None,
                target: true,
            },
        )
        .child(
            NodeSpec::new(2, Kind::group()).child(
                NodeSpec::new(
                    3,
                    Kind::Group {
                        flex: None,
                        target: true,
                    },
                )
                .child(NodeSpec::new(
                    4,
                    Kind::Shader(ShaderNode {
                        channels: vec![
                            Channel::Local(NodeId(1)),
                            Channel::Scene(SceneRef {
                                scene: SceneId(2),
                                generation: 1,
                                node: NodeId::ROOT,
                            }),
                        ],
                        ..ShaderNode::default()
                    }),
                ))
                .child(NodeSpec::new(
                    5,
                    Kind::Image(ImageNode {
                        source: ImageSource::Scene(SceneRef {
                            scene: SceneId(3),
                            generation: 1,
                            node: NodeId(7),
                        }),
                        fit: Fit::Contain,
                    }),
                )),
            ),
        );
        s = s
            .apply(
                &Diff {
                    base: s.rev(),
                    ops: vec![Op::Insert {
                        parent: NodeId::ROOT,
                        index: 0,
                        node: target_a,
                    }],
                },
                Policy::On,
            )
            .expect("apply");
        let mut got = edges(&s);
        got.sort();
        let mut expected = vec![
            Edge {
                consumer: (SceneId(1), NodeId::ROOT),
                source: (SceneId(1), NodeId(1)),
            },
            Edge {
                consumer: (SceneId(1), NodeId(1)),
                source: (SceneId(1), NodeId(3)),
            },
            Edge {
                consumer: (SceneId(1), NodeId(3)),
                source: (SceneId(1), NodeId(1)),
            },
            Edge {
                consumer: (SceneId(1), NodeId(3)),
                source: (SceneId(2), NodeId::ROOT),
            },
            Edge {
                consumer: (SceneId(1), NodeId(3)),
                source: (SceneId(3), NodeId(7)),
            },
        ];
        expected.sort();
        assert_eq!(got, expected);
    }
}
