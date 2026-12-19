//! Reply tree connectors (`FrameGlyph::Stretch`'s `tree`): a row's rails,
//! its branch from the parent, the stem to its replies and its node, as
//! antialiased SDF boxes and rings.
//!
//! Lanes and the row's middle sit on physical pixel centres, so a thin
//! rail lights one column fully. Each piece's box overshoots where it ends
//! and is cut there instead: a rail stops flat at its row's edges, and
//! rows above and below meet it with no seam.

use super::geometry::add_rounded_rect;
use super::super::vertex::RoundedRectVertex;
use super::WgpuRenderer;
use super::clip::{clip_geometry, clip_new_rounded_vertices};
use romacs_display_protocol::frame_glyphs::{FrameGlyph, FrameGlyphBuffer, TreeConnector, TreeNodeKind};
use romacs_display_protocol::types::{Color, Rect};

/// A rail's width, a lit one's, and the left inset keeping a lane-0 node
/// and its match halo clear of the stretch's left edge.
const RAIL: f32 = 1.25;
const LIT_RAIL: f32 = 1.75;
const LEFT_PAD: f32 = 3.0;

/// One shape: the SDF box BOUNDS with corners of RADIUS, filled, or a
/// ring RING wide, cut to CLIP.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Piece {
    pub(super) bounds: Rect,
    pub(super) radius: f32,
    pub(super) ring: Option<f32>,
    pub(super) color: Color,
    pub(super) clip: Rect,
}

/// One row's connector in its CELL, cut to CLIP, SCALE physical pixels to
/// a logical one.
struct Row<'t> {
    tree: &'t TreeConnector,
    cell: Rect,
    clip: Rect,
    scale: f32,
}

/// The pieces TREE draws in its stretch's CELL, cut to CLIP, at SCALE
/// physical pixels per logical one.
pub(super) fn pieces(tree: &TreeConnector, cell: Rect, clip: Option<Rect>, scale: f32) -> Vec<Piece> {
    let Some((x, y, width, height)) = clip_geometry(cell.x, cell.y, cell.width, cell.height, clip.as_ref()) else { return vec![] };
    let row = Row { tree, cell, clip: Rect::new(x, y, width, height), scale: scale.max(1.0) };
    let (top, bottom, mid, gap) = (cell.y, cell.bottom(), row.mid(), (row.node_radius() - 0.5).max(0.0));
    let mut out = Vec::new();
    for lane in (0..64).filter(|&k| TreeConnector::lit(tree.rails, k) && tree.parent != Some(k)) {
        out.extend(row.vertical(lane, (top, bottom), TreeConnector::lit(tree.active_rails, lane)));
    }
    match tree.parent {
        Some(parent) if parent < tree.lane => row.fork(parent, gap, &mut out),
        Some(_) => out.extend(row.vertical(tree.lane, (top, mid - gap), tree.active_branch)),
        None => {}
    }
    if tree.child {
        out.extend(row.vertical(tree.lane, (mid + gap, bottom), TreeConnector::lit(tree.active_rails, tree.lane)));
    }
    row.node(&mut out);
    out
}

impl Row<'_> {
    /// V on the nearest physical pixel's centre.
    fn snap(&self, v: f32) -> f32 {
        ((v * self.scale).floor() + 0.5) / self.scale
    }

    fn lane_x(&self, lane: u16) -> f32 {
        self.snap(self.cell.x + LEFT_PAD + (f32::from(lane) + 0.5) * f32::from(self.tree.step_px.max(1)))
    }

    fn mid(&self) -> f32 {
        self.snap(self.cell.y + self.cell.height * 0.5)
    }

    /// A rail's width and colour, lit when ACTIVE.
    fn ink(&self, active: bool) -> (f32, Color) {
        if active { (LIT_RAIL, self.tree.active_color) } else { (RAIL, self.tree.rail_color) }
    }

    /// AREA cut to the row's clip, as a piece's.
    fn cut(&self, area: Rect) -> Option<Rect> {
        clip_geometry(area.x, area.y, area.width, area.height, Some(&self.clip)).map(|(x, y, w, h)| Rect::new(x, y, w, h))
    }

    /// A filled box BOUNDS in COLOR, cut to AREA.
    fn fill(&self, bounds: Rect, color: Color, area: Rect) -> Option<Piece> {
        Some(Piece { bounds, radius: 0.0, ring: None, color, clip: self.cut(area)? })
    }

    /// The rail at LANE from Y0 to Y1.
    fn vertical(&self, lane: u16, (y0, y1): (f32, f32), active: bool) -> Option<Piece> {
        let ((w, color), x) = (self.ink(active), self.lane_x(lane));
        if y1 <= y0 { return None; }
        self.fill(Rect::new(x - w / 2.0, y0 - 1.0, w, y1 - y0 + 2.0), color, Rect::new(x - w, y0, 2.0 * w, y1 - y0))
    }

    /// The arm along the row's middle from X0 to X1.
    fn horizontal(&self, (x0, x1): (f32, f32), active: bool) -> Option<Piece> {
        let ((w, color), y) = (self.ink(active), self.mid());
        if x1 <= x0 { return None; }
        self.fill(Rect::new(x0 - 1.0, y - w / 2.0, x1 - x0 + 2.0, w), color, Rect::new(x0, y - w, x1 - x0, 2.0 * w))
    }

    /// The quarter turn of radius R from PARENT's rail into the arm: a
    /// rounded box's ring, cut to its lower left corner.
    fn elbow(&self, parent: u16, r: f32, active: bool) -> Option<Piece> {
        let ((w, color), x, y) = (self.ink(active), self.lane_x(parent), self.mid());
        let far = r + w / 2.0 + 8.0;
        let bounds = Rect::new(x - w / 2.0, y + w / 2.0 - far, far, far);
        Some(Piece { bounds, radius: r + w / 2.0, ring: Some(w), color, clip: self.cut(Rect::new(x - w, y - r, r + w, r + w))? })
    }

    /// The branch from PARENT's rail, a lower lane, into the node GAP
    /// from its centre: on down past it when more replies follow (`├'),
    /// else turning into the arm (`╰').
    fn fork(&self, parent: u16, gap: f32, out: &mut Vec<Piece>) {
        let tree = self.tree;
        let (top, bottom, mid) = (self.cell.y, self.cell.bottom(), self.mid());
        let through = TreeConnector::lit(tree.active_rails, parent);
        let upper = tree.active_branch || through;
        let (x0, x1) = (self.lane_x(parent), self.lane_x(tree.lane) - gap);
        let r = (x1 - x0).min(mid - top).min(f32::from(tree.step_px) * 0.5).max(0.0).floor();
        if tree.cont || r < 1.0 {
            out.extend(self.vertical(parent, (top, mid), upper));
            if tree.cont { out.extend(self.vertical(parent, (mid, bottom), through)); }
            let from = if tree.cont { x0 + self.ink(upper).0 / 2.0 } else { x0 - self.ink(upper).0 / 2.0 };
            out.extend(self.horizontal((from, x1), tree.active_branch));
        } else {
            out.extend(self.vertical(parent, (top, mid - r), upper));
            out.extend(self.elbow(parent, r, tree.active_branch));
            out.extend(self.horizontal((x0 + r, x1), tree.active_branch));
        }
    }

    /// The node's outer radius: none without a node.
    fn node_radius(&self) -> f32 {
        let step = f32::from(self.tree.step_px);
        match self.tree.node {
            TreeNodeKind::None => 0.0,
            TreeNodeKind::Filled => (step * 0.38).min(3.6),
            TreeNodeKind::Ring => (step * 0.40).min(4.0),
            TreeNodeKind::Match => (step * 0.40).min(3.6),
        }
    }

    /// The node at the row's middle in its lane: a dot, a ring, or a
    /// larger dot with a faint halo scaled to stay inside the cell.
    fn node(&self, out: &mut Vec<Piece>) {
        let (x, y, r) = (self.lane_x(self.tree.lane), self.mid(), self.node_radius());
        let Some(clip) = self.cut(self.cell) else { return };
        let color = self.tree.node_color;
        let circle = |r: f32, ring: Option<f32>, color: Color| Piece { bounds: Rect::new(x - r, y - r, 2.0 * r, 2.0 * r), radius: r, ring, color, clip };
        match self.tree.node {
            TreeNodeKind::None => {}
            TreeNodeKind::Filled => out.push(circle(r, None, color)),
            TreeNodeKind::Ring => out.push(circle(r, Some((r * 0.44).clamp(0.5, 1.75)), color)),
            TreeNodeKind::Match => {
                let halo = (f32::from(self.tree.step_px) * 0.20).clamp(0.75, 1.5);
                out.push(circle(r + halo, Some(1.0), Color { a: color.a * 0.45, ..color }));
                out.push(circle(r, None, color));
            }
        }
    }
}

impl WgpuRenderer {
    /// Add the vertices of every reply tree connector of FRAME's rows,
    /// chrome rows' when CHROME, moved by OFFSET, to VERTICES: the
    /// rounded-rect pipeline's solid style, a fill as a ring wider than its box.
    pub(super) fn append_tree_connectors(&self, vertices: &mut Vec<RoundedRectVertex>, frame: &FrameGlyphBuffer, chrome: bool, (dx, dy): (f32, f32)) {
        for glyph in frame.rows.glyphs_where(|flags| flags.marks) {
            let FrameGlyph::Stretch { x, y, width, height, row_role, clip_rect, tree: Some(tree), .. } = &*glyph else { continue };
            if row_role.is_chrome() != chrome { continue; }
            let cell = Rect::new(x + dx, y + dy, *width, *height);
            let clip = clip_rect.map(|c| Rect::new(c.x + dx, c.y + dy, c.width, c.height));
            for piece in pieces(tree, cell, clip, self.scale_factor) {
                let start = vertices.len();
                let b = piece.bounds;
                let ring = piece.ring.unwrap_or(b.width.max(b.height) + 1.0);
                add_rounded_rect(vertices, b.x, b.y, b.width, b.height, ring, piece.radius, &piece.color);
                clip_new_rounded_vertices(vertices, start, Some(&piece.clip));
            }
        }
    }

    /// Draw a frame's reply tree connectors of its text rows, or of its
    /// chrome rows when `want_overlay`, over their rows' backgrounds.
    pub(super) fn draw_tree_connectors(&mut self, ctx: &mut super::frame_pass::FramePassCtx<'_, '_>, want_overlay: bool) {
        let mut vertices = Vec::new();
        self.append_tree_connectors(&mut vertices, ctx.params.frame_glyphs, want_overlay, ctx.params.offset);
        if let Some(upload) = self.arenas.rounded.upload(&self.device, &self.queue, &vertices) {
            ctx.pass.set_pipeline(ctx.pipes.rounded_rect());
            ctx.pass.set_vertex_buffer(0, upload.buffer_slice());
            ctx.pass.draw(0..crate::vertex::draw_count(&vertices), 0..1);
        }
    }
}

#[cfg(test)]
#[path = "tree_connector_tests.rs"]
mod tests;
