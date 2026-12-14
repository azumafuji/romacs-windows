//! One scene: its tree, its running motions and its document clock.
//!
//! [`Scene::apply`] is transactional by construction: it applies every op to
//! a copy (the maps are `Arc`s, copied on first write) and returns the copy
//! only when every op and the final-state checks passed. The caller swaps it
//! in; a rejection leaves the original untouched because nothing wrote to it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;

use crate::diff::{Diff, Op, Reason, Reject, Rev};
use crate::motion::{Animate, MediaClock, Policy, Repeat, Track};
use crate::node::{Channel, Kind, Node, NodeId, NodeSpec, SceneId};
use crate::prop::{self, Prop, PropError, Value};

/// At most this many nodes per scene (§2.7).
pub const MAX_NODES: usize = 65_536;
/// At most this deep a tree: every walk over it recurses.
pub const MAX_DEPTH: usize = 256;

/// Cached per-node tree invariants for incremental `check_final` validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NodeMeta {
    depth: u16,
    in_flex: bool,
}

#[derive(Default)]
struct DirtyCheck {
    maybe_too_deep: bool,
    check_all_shaders: bool,
    dirty_shaders: Vec<NodeId>,
    maybe_anchor_in_flex: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub id: SceneId,
    pub generation: u32,
    rev: Rev,
    nodes: Arc<BTreeMap<NodeId, Node>>,
    tracks: Arc<BTreeMap<(NodeId, Prop), Track>>,
    clock: MediaClock,
    meta: Arc<BTreeMap<NodeId, NodeMeta>>,
    shaders: Arc<BTreeSet<NodeId>>,
    anchored: Arc<BTreeSet<NodeId>>,
}

impl Scene {
    /// An empty scene: a root group with no children, at revision 0.
    #[must_use]
    pub fn new(id: SceneId, generation: u32) -> Self {
        let root = Node {
            kind: Kind::group(),
            common: crate::node::Common::default(),
            parent: None,
            children: Vec::new(),
            revision: 0,
        };
        let root_meta = NodeMeta {
            depth: 0,
            in_flex: false,
        };
        Self {
            id,
            generation,
            rev: Rev(0),
            nodes: Arc::new(BTreeMap::from([(NodeId::ROOT, root)])),
            tracks: Arc::default(),
            clock: MediaClock::default(),
            meta: Arc::new(BTreeMap::from([(NodeId::ROOT, root_meta)])),
            shaders: Arc::default(),
            anchored: Arc::default(),
        }
    }

    #[must_use]
    pub const fn rev(&self) -> Rev {
        self.rev
    }

    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    #[must_use]
    pub fn nodes(&self) -> &BTreeMap<NodeId, Node> {
        &self.nodes
    }

    #[must_use]
    pub const fn now(&self) -> Duration {
        self.clock.now()
    }

    /// The value presented now: a running track's sample, else the property.
    #[must_use]
    pub fn value(&self, id: NodeId, prop: Prop) -> Option<Value> {
        match self.tracks.get(&(id, prop)) {
            Some(track) => Some(track.sample(self.now())),
            None => prop::get(self.nodes.get(&id)?, prop),
        }
    }

    /// The running motions of one node, for lowering.
    pub fn tracks_of(&self, id: NodeId) -> impl Iterator<Item = (Prop, &Track)> {
        self.tracks
            .range((id, Prop::X)..)
            .take_while(move |((n, _), _)| *n == id)
            .map(|((_, p), t)| (*p, t))
    }

    /// Whether any motion is running: the scene has frame demand.
    #[must_use]
    pub fn animating(&self) -> bool {
        !self.tracks.is_empty()
    }

    /// The scene after a presented frame at host time `wall`: the clock moves
    /// if visible, and settled tracks drop. A settled track ends on the value
    /// the node holds, so settling changes no property and no layout.
    #[must_use]
    pub fn tick(&self, wall: Duration, visible: bool) -> Self {
        let clock = self.clock.tick(wall, visible);
        let now = clock.now();
        let mut next = Self {
            clock,
            ..self.clone()
        };
        if self.tracks.values().any(|t| t.settled(now)) {
            Arc::make_mut(&mut next.tracks).retain(|_, t| !t.settled(now));
        }
        next
    }

    /// Under `reduced` or `nil`, running motion snaps: a tween to its
    /// target, which the node already holds; a drive holds its presented
    /// value.
    #[must_use]
    pub fn retime(&self, policy: Policy) -> Self {
        if policy == Policy::On || self.tracks.is_empty() {
            return self.clone();
        }
        let mut next = self.clone();
        let nodes = Arc::make_mut(&mut next.nodes);
        for ((id, prop), track) in self.tracks.iter().filter(|(_, t)| t.is_drive()) {
            if let Some(node) = nodes.get_mut(id) {
                let _ = prop::set(node, *prop, track.sample(self.now()));
            }
        }
        next.tracks = Arc::default();
        next
    }

    /// Apply a diff, or say why not. `self` is never modified.
    ///
    /// # Errors
    /// Rejects stale diffs, invalid operations and inconsistent resulting scenes.
    pub fn apply(&self, diff: &Diff, policy: Policy) -> Result<Self, Reject> {
        if diff.base != self.rev {
            return Err(Reject::new(Reason::Stale { current: self.rev }));
        }
        let mut next = self.clone();
        next.rev = Rev(self.rev.0 + 1);
        let mut dirty = DirtyCheck::default();
        for (index, op) in diff.ops.iter().enumerate() {
            next.apply_op(op, policy, &mut dirty)
                .map_err(|r| r.at(index))?;
        }
        next.check_final(&dirty)?;
        Ok(next)
    }

    fn apply_op(
        &mut self,
        op: &Op,
        policy: Policy,
        dirty: &mut DirtyCheck,
    ) -> Result<(), Reject> {
        match op {
            Op::Insert {
                parent,
                index,
                node,
            } => self.insert(*parent, *index, node, dirty),
            Op::Remove { id } => self.remove(*id, dirty),
            Op::Move { id, parent, index } => self.relocate(*id, *parent, *index, dirty),
            Op::Set {
                id,
                prop,
                value,
                animate,
            } => self.set(*id, *prop, value.clone(), *animate, policy, dirty),
        }
    }

    fn group(&self, id: NodeId) -> Result<&Node, Reject> {
        let node = self
            .nodes
            .get(&id)
            .ok_or(Reject::on(Reason::UnknownNode, id))?;
        node.kind
            .is_group()
            .then_some(node)
            .ok_or(Reject::on(Reason::NotAGroup, id))
    }

    fn insert(
        &mut self,
        parent: NodeId,
        index: u32,
        spec: &NodeSpec,
        dirty: &mut DirtyCheck,
    ) -> Result<(), Reject> {
        let parent_node = self.group(parent)?;
        if index as usize > parent_node.children.len() {
            return Err(Reject::on(Reason::IndexOutOfRange, parent));
        }
        let parent_meta = self.meta[&parent];
        let child_meta = NodeMeta {
            depth: parent_meta.depth.saturating_add(1),
            in_flex: parent_meta.in_flex || parent_node.kind.flex().is_some(),
        };
        let rev = self.rev.0;
        let mut built = Vec::with_capacity(spec.count());
        flatten(spec, parent, rev, child_meta, &mut built)?;
        let mut seen = BTreeSet::new();
        if let Some((id, _, _)) = built
            .iter()
            .find(|(id, _, _)| self.nodes.contains_key(id) || !seen.insert(*id))
        {
            return Err(Reject::on(Reason::DuplicateId, *id));
        }
        self.commit_inserted(parent, index as usize, spec.id, built, dirty);
        Ok(())
    }

    fn commit_inserted(
        &mut self,
        parent: NodeId,
        index: usize,
        root_id: NodeId,
        built: Vec<(NodeId, Node, NodeMeta)>,
        dirty: &mut DirtyCheck,
    ) {
        let nodes = Arc::make_mut(&mut self.nodes);
        let meta = Arc::make_mut(&mut self.meta);
        for (id, node, m) in built {
            if m.depth as usize > MAX_DEPTH {
                dirty.maybe_too_deep = true;
            }
            if matches!(node.kind, Kind::Shader(_)) {
                Arc::make_mut(&mut self.shaders).insert(id);
                dirty.dirty_shaders.push(id);
            }
            if node.common.anchor.is_some() {
                Arc::make_mut(&mut self.anchored).insert(id);
                if m.in_flex {
                    dirty.maybe_anchor_in_flex = true;
                }
            }
            meta.insert(id, m);
            nodes.insert(id, node);
        }
        attach(nodes, parent, index, root_id);
    }

    fn remove(&mut self, id: NodeId, dirty: &mut DirtyCheck) -> Result<(), Reject> {
        if id == NodeId::ROOT {
            return Err(Reject::on(Reason::RootFixed, id));
        }
        let parent = self
            .nodes
            .get(&id)
            .ok_or(Reject::on(Reason::UnknownNode, id))?
            .parent;
        let doomed = subtree(&self.nodes, id);
        let nodes = Arc::make_mut(&mut self.nodes);
        let meta = Arc::make_mut(&mut self.meta);
        if let Some(parent) = parent.and_then(|p| nodes.get_mut(&p)) {
            parent.children.retain(|c| *c != id);
        }
        let mut removed_target = false;
        for &n in &doomed {
            meta.remove(&n);
            if let Some(node) = nodes.remove(&n) {
                removed_target |= node.kind.is_target();
                if matches!(node.kind, Kind::Shader(_)) {
                    Arc::make_mut(&mut self.shaders).remove(&n);
                }
                if node.common.anchor.is_some() {
                    Arc::make_mut(&mut self.anchored).remove(&n);
                }
            }
        }
        if removed_target && !self.shaders.is_empty() {
            dirty.check_all_shaders = true;
        }
        drop_tracks_for(&mut self.tracks, &doomed);
        Ok(())
    }

    fn relocate(
        &mut self,
        id: NodeId,
        parent: NodeId,
        index: u32,
        dirty: &mut DirtyCheck,
    ) -> Result<(), Reject> {
        if id == NodeId::ROOT {
            return Err(Reject::on(Reason::RootFixed, id));
        }
        let old = self
            .nodes
            .get(&id)
            .ok_or(Reject::on(Reason::UnknownNode, id))?
            .parent;
        self.group(parent)?;
        if ancestors(&self.nodes, parent).any(|a| a == id) {
            return Err(Reject::on(Reason::MoveIntoSelf, id));
        }
        let nodes = Arc::make_mut(&mut self.nodes);
        if let Some(old) = old.and_then(|p| nodes.get_mut(&p)) {
            old.children.retain(|c| *c != id);
        }
        if index as usize > nodes[&parent].children.len() {
            return Err(Reject::on(Reason::IndexOutOfRange, parent));
        }
        attach(nodes, parent, index as usize, id);
        self.refresh_subtree_meta(id, dirty);
        Ok(())
    }

    fn refresh_subtree_meta(&mut self, root_id: NodeId, dirty: &mut DirtyCheck) {
        let Some(parent) = self.nodes.get(&root_id).and_then(|n| n.parent) else {
            return;
        };
        let parent_meta = self.meta[&parent];
        let start_meta = NodeMeta {
            depth: parent_meta.depth.saturating_add(1),
            in_flex: parent_meta.in_flex || self.nodes[&parent].kind.flex().is_some(),
        };
        let meta = Arc::make_mut(&mut self.meta);
        let mut stack = vec![(root_id, start_meta)];
        while let Some((n, m)) = stack.pop() {
            meta.insert(n, m);
            if m.depth as usize > MAX_DEPTH {
                dirty.maybe_too_deep = true;
            }
            let node = &self.nodes[&n];
            if node.common.anchor.is_some() && m.in_flex {
                dirty.maybe_anchor_in_flex = true;
            }
            let child_meta = NodeMeta {
                depth: m.depth.saturating_add(1),
                in_flex: m.in_flex || node.kind.flex().is_some(),
            };
            for &c in &node.children {
                stack.push((c, child_meta));
            }
        }
    }

    fn set(
        &mut self,
        id: NodeId,
        p: Prop,
        value: Option<Value>,
        animate: Option<Animate>,
        policy: Policy,
        dirty: &mut DirtyCheck,
    ) -> Result<(), Reject> {
        let reject = |reason| Reject::on(reason, id);
        let from = self.value(id, p).ok_or_else(|| {
            reject(if self.nodes.contains_key(&id) {
                Reason::PropNotOnKind(p)
            } else {
                Reason::UnknownNode
            })
        })?;
        let to = match (value, animate) {
            (Some(v), _) => v,
            (None, Some(Animate::Drive { .. })) => from.clone(),
            (None, _) => return Err(reject(Reason::MissingValue(p))),
        };
        validate_animate(p, &from, &to, animate).map_err(reject)?;
        let old_flex = matches!(p, Prop::Flex)
            && self.nodes.get(&id).is_some_and(|n| n.kind.flex().is_some());
        let old_target = matches!(p, Prop::Target)
            && self.nodes.get(&id).is_some_and(|n| n.kind.is_target());
        let rev = self.rev.0;
        let node = Arc::make_mut(&mut self.nodes)
            .get_mut(&id)
            .ok_or(reject(Reason::UnknownNode))?;
        prop::set(node, p, to.clone()).map_err(|e| reject(prop_reason(p, e)))?;
        node.revision = rev;
        self.record_set_effects(id, p, old_flex, old_target, dirty);
        let now = self.now();
        let new_track = animate.and_then(|a| Track::start(p, from, to, a, now, policy));
        if new_track.is_some() || self.tracks.contains_key(&(id, p)) {
            let tracks = Arc::make_mut(&mut self.tracks);
            match new_track {
                Some(track) => {
                    tracks.insert((id, p), track);
                }
                None => {
                    tracks.remove(&(id, p));
                }
            }
        }
        Ok(())
    }

    fn record_set_effects(
        &mut self,
        id: NodeId,
        p: Prop,
        old_flex: bool,
        old_target: bool,
        dirty: &mut DirtyCheck,
    ) {
        match p {
            Prop::Target => {
                if old_target && !self.nodes[&id].kind.is_target() && !self.shaders.is_empty() {
                    dirty.check_all_shaders = true;
                }
            }
            Prop::Channels => dirty.dirty_shaders.push(id),
            Prop::Anchor => {
                if self.nodes[&id].common.anchor.is_some() {
                    Arc::make_mut(&mut self.anchored).insert(id);
                    if self.anchor_hits_flex(id) {
                        dirty.maybe_anchor_in_flex = true;
                    }
                } else if self.anchored.contains(&id) {
                    Arc::make_mut(&mut self.anchored).remove(&id);
                }
            }
            Prop::Flex => {
                let new_flex = self.nodes[&id].kind.flex().is_some();
                if old_flex != new_flex {
                    if id == NodeId::ROOT && new_flex && self.nodes[&id].common.anchor.is_some() {
                        dirty.maybe_anchor_in_flex = true;
                    }
                    self.propagate_flex(id, dirty);
                }
            }
            _ => {}
        }
    }

    fn propagate_flex(&mut self, id: NodeId, dirty: &mut DirtyCheck) {
        let child_in_flex = self.meta[&id].in_flex || self.nodes[&id].kind.flex().is_some();
        let mut stack: Vec<NodeId> = self.nodes[&id].children.clone();
        if stack.is_empty() {
            return;
        }
        let meta = Arc::make_mut(&mut self.meta);
        while let Some(n) = stack.pop() {
            let Some(entry) = meta.get_mut(&n) else {
                continue;
            };
            if entry.in_flex == child_in_flex {
                continue;
            }
            entry.in_flex = child_in_flex;
            let node = &self.nodes[&n];
            if child_in_flex && node.common.anchor.is_some() {
                dirty.maybe_anchor_in_flex = true;
            }
            if node.kind.flex().is_none() {
                stack.extend_from_slice(&node.children);
            }
        }
    }

    fn anchor_hits_flex(&self, id: NodeId) -> bool {
        self.meta.get(&id).is_some_and(|m| m.in_flex)
            || (id == NodeId::ROOT && self.nodes[&NodeId::ROOT].kind.flex().is_some())
    }

    fn shader_has_bad_ref(&self, id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&id) else {
            return false;
        };
        let Kind::Shader(s) = &node.kind else {
            return false;
        };
        s.channels.iter().any(|c| {
            matches!(c, Channel::Local(n) if *n == id || !self.nodes
                .get(n)
                .is_some_and(|t| t.kind.is_target() || *n == NodeId::ROOT))
        })
    }

    fn first_bad_shader(&self, dirty: &DirtyCheck) -> Option<NodeId> {
        if dirty.check_all_shaders {
            return self
                .shaders
                .iter()
                .copied()
                .find(|&id| self.shader_has_bad_ref(id));
        }
        if dirty.dirty_shaders.is_empty() {
            return None;
        }
        dirty
            .dirty_shaders
            .iter()
            .copied()
            .filter(|&id| self.shader_has_bad_ref(id))
            .min()
    }

    fn first_bad_anchor(&self, dirty: &DirtyCheck) -> Option<NodeId> {
        if !dirty.maybe_anchor_in_flex {
            return None;
        }
        self.anchored
            .iter()
            .copied()
            .find(|&id| self.anchor_hits_flex(id))
    }

    /// Checks that hold of the resulting tree, whatever order the ops ran in.
    fn check_final(&self, dirty: &DirtyCheck) -> Result<(), Reject> {
        if self.nodes.len() > MAX_NODES {
            return Err(Reject::new(Reason::TooManyNodes { limit: MAX_NODES }));
        }
        if dirty.maybe_too_deep
            && let Some(id) = too_deep(&self.nodes)
        {
            return Err(Reject::on(Reason::TooDeep { limit: MAX_DEPTH }, id));
        }
        let bad_shader = self.first_bad_shader(dirty);
        let bad_anchor = self.first_bad_anchor(dirty);
        match (bad_shader, bad_anchor) {
            (Some(s), Some(a)) if a < s => Err(Reject::on(Reason::AnchorInFlex, a)),
            (Some(s), _) => Err(Reject::on(Reason::BadReference, s)),
            (None, Some(a)) => Err(Reject::on(Reason::AnchorInFlex, a)),
            (None, None) => Ok(()),
        }
    }
}

fn validate_animate(
    p: Prop,
    from: &Value,
    to: &Value,
    animate: Option<Animate>,
) -> Result<(), Reason> {
    match animate {
        Some(Animate::Motion { spec, repeat }) => {
            if repeat != Repeat::Once
                && !matches!(
                    spec,
                    romacs_display_protocol::motion_spec::MotionSpec::Tween(_)
                )
            {
                return Err(Reason::RepeatNeedsTween(p));
            }
            if !spec.is_instant() && !Value::interpolates(p, from, to) {
                return Err(Reason::NotAnimatable(p));
            }
        }
        Some(Animate::Drive { rate })
            if !rate.is_finite() || !Value::interpolates(p, &Value::Num(0.0), to) =>
        {
            return Err(Reason::NotAnimatable(p));
        }
        Some(Animate::Drive { .. }) | None => {}
    }
    Ok(())
}

fn drop_tracks_for(tracks: &mut Arc<BTreeMap<(NodeId, Prop), Track>>, doomed: &[NodeId]) {
    if tracks.is_empty() {
        return;
    }
    if doomed.len().saturating_mul(8) <= tracks.len() {
        let mut keys = Vec::new();
        for &n in doomed {
            for (k, _) in tracks
                .range((n, Prop::X)..)
                .take_while(|((id, _), _)| *id == n)
            {
                keys.push(*k);
            }
        }
        if !keys.is_empty() {
            let map = Arc::make_mut(tracks);
            for k in keys {
                map.remove(&k);
            }
        }
    } else {
        let doomed_set: HashSet<NodeId> = doomed.iter().copied().collect();
        if tracks.keys().any(|(n, _)| doomed_set.contains(n)) {
            Arc::make_mut(tracks).retain(|(n, _), _| !doomed_set.contains(n));
        }
    }
}

/// The reason for a property error.
#[must_use]
pub const fn prop_reason(p: Prop, e: PropError) -> Reason {
    match e {
        PropError::NotOnKind => Reason::PropNotOnKind(p),
        PropError::WrongType => Reason::WrongType(p),
        PropError::OutOfRange => Reason::OutOfRange(p),
    }
}

/// Build the nodes of an inserted subtree, checking each one.
fn flatten(
    spec: &NodeSpec,
    parent: NodeId,
    rev: u64,
    meta: NodeMeta,
    out: &mut Vec<(NodeId, Node, NodeMeta)>,
) -> Result<(), Reject> {
    if !spec.children.is_empty() && !spec.kind.is_group() {
        return Err(Reject::on(Reason::NotAGroup, spec.id));
    }
    if spec.id == NodeId::ROOT {
        return Err(Reject::on(Reason::DuplicateId, spec.id));
    }
    let child_meta = NodeMeta {
        depth: meta.depth.saturating_add(1),
        in_flex: meta.in_flex || spec.kind.flex().is_some(),
    };
    let node = Node {
        kind: spec.kind.clone(),
        common: spec.common.clone(),
        parent: Some(parent),
        children: spec.children.iter().map(|c| c.id).collect(),
        revision: rev,
    };
    prop::check_node(&node).map_err(|(p, e)| Reject::on(prop_reason(p, e), spec.id))?;
    out.push((spec.id, node, meta));
    spec.children
        .iter()
        .try_for_each(|c| flatten(c, spec.id, rev, child_meta, out))
}

fn attach(nodes: &mut BTreeMap<NodeId, Node>, parent: NodeId, index: usize, id: NodeId) {
    if let Some(p) = nodes.get_mut(&parent) {
        p.children.insert(index, id);
    }
    if let Some(n) = nodes.get_mut(&id) {
        n.parent = Some(parent);
    }
}

/// The first node deeper than [`MAX_DEPTH`], breadth first from the root.
fn too_deep(nodes: &BTreeMap<NodeId, Node>) -> Option<NodeId> {
    let mut curr = vec![NodeId::ROOT];
    let mut next = Vec::new();
    for _ in 0..=MAX_DEPTH {
        next.clear();
        for n in &curr {
            if let Some(node) = nodes.get(n) {
                next.extend_from_slice(&node.children);
            }
        }
        if next.is_empty() {
            return None;
        }
        std::mem::swap(&mut curr, &mut next);
    }
    curr.first().copied()
}

/// `id` and every node below it.
#[must_use]
pub fn subtree(nodes: &BTreeMap<NodeId, Node>, id: NodeId) -> Vec<NodeId> {
    let mut out = vec![id];
    let mut i = 0;
    while let Some(n) = out.get(i).copied() {
        out.extend(
            nodes
                .get(&n)
                .map(|n| n.children.as_slice())
                .unwrap_or_default(),
        );
        i += 1;
    }
    out
}

/// `id` and its ancestors up to the root.
pub fn ancestors(nodes: &BTreeMap<NodeId, Node>, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(Some(id), |n| nodes.get(n).and_then(|n| n.parent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{AnchorId, Flex, RectNode, ShaderNode};

    fn apply_ops(scene: &Scene, ops: Vec<Op>) -> Result<Scene, Reject> {
        scene.apply(&Diff { base: scene.rev(), ops }, Policy::On)
    }

    fn ins(parent: u32, index: u32, node: NodeSpec) -> Op {
        Op::Insert { parent: NodeId(parent), index, node }
    }

    fn set_op(id: u32, prop: Prop, value: Value) -> Op {
        Op::Set { id: NodeId(id), prop, value: Some(value), animate: None }
    }

    fn flex_group(id: u32) -> NodeSpec {
        NodeSpec::new(id, Kind::Group { flex: Some(Flex::default()), target: false })
    }

    fn target_group(id: u32) -> NodeSpec {
        NodeSpec::new(id, Kind::Group { flex: None, target: true })
    }

    fn rect(id: u32) -> NodeSpec {
        NodeSpec::new(id, Kind::Rect(RectNode::default()))
    }

    #[test]
    fn incremental_validation_handles_cancellation_flex_and_targets() {
        let s = Scene::new(SceneId(1), 1);
        let anchored = rect(2).with(|c| c.anchor = Some(AnchorId(1)));
        // Insert anchored under flex, then move to ROOT in same diff: valid.
        let s = apply_ops(
            &s,
            vec![
                ins(0, 0, flex_group(1).child(anchored)),
                Op::Move { id: NodeId(2), parent: NodeId::ROOT, index: 1 },
            ],
        )
        .expect("moved out of flex in same diff");
        assert!(!s.meta[&NodeId(2)].in_flex);

        // Moving back under flex or enabling flex on ROOT rejects with AnchorInFlex.
        let err = apply_ops(&s, vec![Op::Move { id: NodeId(2), parent: NodeId(1), index: 0 }])
            .expect_err("anchor in flex");
        assert_eq!((err.reason, err.node), (Reason::AnchorInFlex, Some(NodeId(2))));
        let err = apply_ops(&s, vec![set_op(0, Prop::Flex, Value::Flex(Some(Flex::default())))])
            .expect_err("root flex hits anchored child");
        assert_eq!(err.reason, Reason::AnchorInFlex);

        // Nested flex keeps descendants in_flex when outer flex is cleared.
        let s = apply_ops(
            &s,
            vec![
                ins(1, 0, flex_group(3).child(rect(4))),
                set_op(1, Prop::Flex, Value::Flex(None)),
            ],
        )
        .expect("clear outer flex");
        assert!(!s.meta[&NodeId(3)].in_flex && s.meta[&NodeId(4)].in_flex);

        // Target removal with simultaneous shader removal succeeds; untargeting alone fails.
        let shader = NodeSpec::new(
            11,
            Kind::Shader(ShaderNode { channels: vec![Channel::Local(NodeId(10))], ..ShaderNode::default() }),
        );
        let s = apply_ops(&s, vec![ins(0, 0, target_group(10)), ins(0, 1, shader)]).expect("seed");
        assert!(apply_ops(&s, vec![Op::Remove { id: NodeId(10) }, Op::Remove { id: NodeId(11) }]).is_ok());
        let err = apply_ops(&s, vec![set_op(10, Prop::Target, Value::Bool(false))])
            .expect_err("dangling shader target");
        assert_eq!((err.reason, err.node), (Reason::BadReference, Some(NodeId(11))));
    }

    #[test]
    fn remove_drops_only_doomed_tracks() {
        let drive = |id: u32, rate: f32| Op::Set {
            id: NodeId(id),
            prop: Prop::X,
            value: Some(Value::Num(10.0)),
            animate: Some(Animate::Drive { rate }),
        };
        let group_a = NodeSpec::new(1, Kind::group()).child(rect(2)).child(rect(3));
        let s = apply_ops(
            &Scene::new(SceneId(1), 1),
            vec![ins(0, 0, group_a), ins(0, 1, rect(4)), drive(2, 1.0), drive(4, 2.0)],
        )
        .expect("seed tracks");
        let after = apply_ops(&s, vec![Op::Remove { id: NodeId(1) }]).expect("remove group");
        assert_eq!(after.tracks_of(NodeId(2)).count(), 0);
        assert_eq!(after.tracks_of(NodeId(4)).count(), 1);
    }
}
