//! Layout of one placement: taffy over the scene tree (§2.2).
//!
//! A flex `group` lays out its children with taffy; any other group places
//! its children at its own origin, where their transforms move them. Leaves
//! with an `Auto` size take their measured content: paths as their bounds,
//! images at their natural size through [`Measure`]. An anchored
//! node is placed at its anchor's box, which `romacs-layout` publishes per window.
//!
//! Boxes are relative to the parent's box. Layout reads properties, never
//! motion: a size motion moves the drawn box only (§2.3), so a running motion
//! costs no layout.

use std::collections::BTreeMap;

use kurbo::{Rect, Shape, Size};
use romacs_display_protocol::px;
use taffy::prelude::{
    Dimension, Display, FlexDirection, LengthPercentage, LengthPercentageAuto, Position,
    TaffyMaxContent, TaffyTree,
};
use taffy::style::{AlignItems, Style};

use crate::node::{
    Align, AnchorId, Dim, Direction, Font, ImageSource, Kind, Node, NodeId, TextNode,
};
use crate::scene::Scene;

/// Text measured at a width.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measured {
    pub size: Size,
}

/// Content measurement, supplied by the host.
///
/// Layout asks only for images: no node kind holds text or cells, so
/// `text` and `cell` are never called. They stay until the page scenes that
/// implement them drop them.
pub trait Measure {
    /// Shape `text`, wrapping at `max_width` when it wraps.
    fn text(&mut self, text: &TextNode, max_width: Option<f64>) -> Measured;
    /// The advance of one cell of a grid in `font`.
    fn cell(&mut self, font: &Font) -> Size;
    /// An image's natural size, when known.
    fn image(&mut self, source: &ImageSource) -> Option<Size>;
}

/// One placement's solved layout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Solved {
    pub size: Size,
    /// Parent-relative boxes. A node without one (an absent anchor, or below
    /// such a node) is not drawn.
    pub boxes: BTreeMap<NodeId, Rect>,
}

impl Solved {
    /// A node's box in scene coordinates, ignoring transforms.
    #[must_use]
    pub fn in_scene(&self, scene: &Scene, id: NodeId) -> Option<Rect> {
        let own = *self.boxes.get(&id)?;
        let offset = crate::scene::ancestors(scene.nodes(), id)
            .skip(1)
            .filter_map(|a| self.boxes.get(&a))
            .fold(kurbo::Vec2::ZERO, |acc, r| acc + r.origin().to_vec2());
        Some(own + offset)
    }
}

/// Lay out `scene` for a placement of `size` with the window's `anchors`.
pub fn solve(
    scene: &Scene,
    size: Size,
    anchors: &BTreeMap<AnchorId, Rect>,
    measure: &mut dyn Measure,
) -> Solved {
    let mut tree: TaffyTree<NodeId> = TaffyTree::new();
    tree.disable_rounding();
    let mut ids = BTreeMap::new();
    let root = build(&mut tree, scene, NodeId::ROOT, None, anchors, &mut ids);
    let _ = tree.set_style(
        root,
        Style {
            size: taffy::Size {
                width: Dimension::length(px::narrow(size.width)),
                height: Dimension::length(px::narrow(size.height)),
            },
            ..tree.style(root).cloned().unwrap_or_default()
        },
    );
    let _ =
        tree.compute_layout_with_measure(root, taffy::Size::MAX_CONTENT, |known, _, _, ctx, _| {
            let Some(id) = ctx.copied() else {
                return taffy::Size::ZERO;
            };
            let Some(node) = scene.node(id) else {
                return taffy::Size::ZERO;
            };
            let s = intrinsic(node, measure);
            taffy::Size {
                width: known.width.unwrap_or(px::narrow(s.width)),
                height: known.height.unwrap_or(px::narrow(s.height)),
            }
        });
    let mut solved = Solved {
        size,
        ..Solved::default()
    };
    collect(&tree, scene, NodeId::ROOT, &ids, &mut solved);
    solved
}

/// Record the boxes of a displayed subtree; a hidden node hides its subtree.
fn collect(
    tree: &TaffyTree<NodeId>,
    scene: &Scene,
    id: NodeId,
    ids: &BTreeMap<NodeId, taffy::NodeId>,
    solved: &mut Solved,
) {
    let (Some(t), Some(node)) = (ids.get(&id), scene.node(id)) else {
        return;
    };
    if tree.style(*t).is_ok_and(|s| s.display == Display::None) {
        return;
    }
    let Ok(layout) = tree.layout(*t) else { return };
    let r = Rect::from_origin_size(
        (f64::from(layout.location.x), f64::from(layout.location.y)),
        (f64::from(layout.size.width), f64::from(layout.size.height)),
    );
    solved.boxes.insert(id, r);
    for c in &node.children {
        collect(tree, scene, *c, ids, solved);
    }
}

fn build(
    tree: &mut TaffyTree<NodeId>,
    scene: &Scene,
    id: NodeId,
    parent_flex: Option<bool>,
    anchors: &BTreeMap<AnchorId, Rect>,
    ids: &mut BTreeMap<NodeId, taffy::NodeId>,
) -> taffy::NodeId {
    let node = &scene.nodes()[&id];
    let flex = node.kind.flex();
    let children: Vec<_> = node
        .children
        .iter()
        .map(|c| build(tree, scene, *c, Some(flex.is_some()), anchors, ids))
        .collect();
    let style = style(node, parent_flex, anchors);
    let t = if children.is_empty() && !node.kind.is_group() {
        tree.new_leaf_with_context(style, id)
    } else {
        tree.new_with_children(style, &children)
    }
    .expect("taffy node");
    ids.insert(id, t);
    t
}

fn style(node: &Node, parent_flex: Option<bool>, anchors: &BTreeMap<AnchorId, Rect>) -> Style {
    let c = &node.common;
    let dim = |d: Dim| match d {
        Dim::Auto => Dimension::auto(),
        Dim::Px(v) => Dimension::length(v),
        Dim::Fraction(v) => Dimension::percent(v),
    };
    let mut style = Style {
        display: Display::Flex,
        size: taffy::Size {
            width: dim(c.width),
            height: dim(c.height),
        },
        flex_grow: c.grow,
        flex_shrink: 0.0,
        ..Style::default()
    };
    if let Some(f) = node.kind.flex() {
        style.flex_direction = match f.direction {
            Direction::Row => FlexDirection::Row,
            Direction::Column => FlexDirection::Column,
        };
        style.gap = taffy::Size {
            width: LengthPercentage::length(f.gap),
            height: LengthPercentage::length(f.gap),
        };
        let [top, right, bottom, left] = f.padding.map(LengthPercentage::length);
        style.padding = taffy::Rect {
            left,
            right,
            top,
            bottom,
        };
        style.align_items = Some(match f.align {
            Align::Stretch => AlignItems::STRETCH,
            Align::Start => AlignItems::FLEX_START,
            Align::Center => AlignItems::CENTER,
            Align::End => AlignItems::FLEX_END,
        });
    }
    place(style, node, parent_flex, anchors)
}

fn place(
    mut style: Style,
    node: &Node,
    parent_flex: Option<bool>,
    anchors: &BTreeMap<AnchorId, Rect>,
) -> Style {
    let c = &node.common;
    let at = |x: f64, y: f64| taffy::Rect {
        left: LengthPercentageAuto::length(px::narrow(x)),
        top: LengthPercentageAuto::length(px::narrow(y)),
        right: LengthPercentageAuto::auto(),
        bottom: LengthPercentageAuto::auto(),
    };
    match (c.anchor, parent_flex) {
        (Some(a), _) => match anchors.get(&a) {
            Some(r) => {
                style.position = Position::Absolute;
                style.inset = at(r.x0, r.y0);
                if c.width == Dim::Auto {
                    style.size.width = Dimension::length(px::narrow(r.width()));
                }
                if c.height == Dim::Auto {
                    style.size.height = Dimension::length(px::narrow(r.height()));
                }
            }
            None => style.display = Display::None,
        },
        (None, Some(false)) => {
            style.position = Position::Absolute;
            style.inset = at(0.0, 0.0);
        }
        _ => {}
    }
    style
}

/// A leaf's content size.
fn intrinsic(node: &Node, measure: &mut dyn Measure) -> Size {
    match &node.kind {
        Kind::Path(p) => {
            let b = p.data.bounding_box();
            if p.data.elements().is_empty() {
                Size::ZERO
            } else {
                Size::new(b.x1.max(0.0), b.y1.max(0.0))
            }
        }
        Kind::Image(i) => measure.image(&i.source).unwrap_or(Size::ZERO),
        _ => Size::ZERO,
    }
}
