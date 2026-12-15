//! Midline rules (`FrameGlyph::Stretch`'s `rule`): the horizontal lines a
//! `(space ... :rule STYLE)` draws across its stretch, in its face's
//! foreground, as plain rects whose edges sit on physical pixel edges, so a
//! hairline lights whole device rows at any scale.
//!
//! A dash pattern counts from the frame's left edge, so rules in stretches
//! side by side meet as one.  A rail is instead a vertical bar at the
//! stretch's left edge, the cell's full height with each edge rounded on
//! its own, so rails on rows one under another meet as one.

use super::geometry::add_rect;
use super::super::vertex::RectVertex;
use super::WgpuRenderer;
use super::clip::clip_geometry;
use romacs_display_protocol::frame_glyphs::{FrameGlyph, FrameGlyphBuffer, RuleStyle};
use romacs_display_protocol::types::Rect;

/// A hairline's thickness, an accent's, the gap between a double rule's
/// lines, and a dash and the gap after it, in logical pixels.
const HAIRLINE: f32 = 1.0;
const ACCENT: f32 = 2.0;
const DOUBLE_GAP: f32 = 3.0;
const DASH: f32 = 4.0;
const DASH_GAP: f32 = 3.0;
/// A rail's width, in logical pixels.
const RAIL: f32 = 3.0;

/// V logical pixels as whole physical ones at SCALE, at least one.
fn device(v: f32, scale: f32) -> f32 {
    (v * scale).round().max(1.0)
}

/// The rects STYLE draws across CELL, cut to CLIP, at SCALE physical pixels
/// per logical one: each a whole number of physical rows tall, the lines
/// centred on the cell's middle row.
pub(super) fn rule_rects(style: RuleStyle, cell: Rect, clip: Option<Rect>, scale: f32) -> Vec<Rect> {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let (left, right) = ((cell.x * scale).round(), (cell.right() * scale).round());
    if right <= left {
        return vec![];
    }
    if style == RuleStyle::Rail {
        return rail_rect(cell, clip, scale).into_iter().collect();
    }
    let mid = ((cell.y + cell.height * 0.5) * scale).floor();
    let line = |thick: f32| device(thick, scale);
    // Each line as (top row, rows), in physical pixels.
    let lines: Vec<(f32, f32)> = match style {
        RuleStyle::Hairline | RuleStyle::Dashed | RuleStyle::Rail => vec![(mid, line(HAIRLINE))],
        RuleStyle::Accent => {
            let t = line(ACCENT);
            vec![(mid - (t / 2.0).floor(), t)]
        }
        RuleStyle::Double => {
            let (t, gap) = (line(HAIRLINE), device(DOUBLE_GAP, scale));
            let top = mid - (t + gap / 2.0).floor();
            vec![(top, t), (top + t + gap, t)]
        }
    };
    let spans = if style == RuleStyle::Dashed { dashes(left, right, scale) } else { vec![(left, right)] };
    let mut out = Vec::with_capacity(lines.len() * spans.len());
    for &(top, rows) in &lines {
        for &(x0, x1) in &spans {
            let r = Rect::new(x0 / scale, top / scale, (x1 - x0) / scale, rows / scale);
            if let Some((x, y, w, h)) = clip_geometry(r.x, r.y, r.width, r.height, clip.as_ref()) {
                out.push(Rect::new(x, y, w, h));
            }
        }
    }
    out
}

/// A rail down CELL's left edge, RAIL wide but no wider than CELL, its
/// top and bottom on the device rows nearest the cell's, cut to CLIP.
fn rail_rect(cell: Rect, clip: Option<Rect>, scale: f32) -> Option<Rect> {
    let left = (cell.x * scale).round();
    let right = (left + device(RAIL, scale)).min((cell.right() * scale).round().max(left + 1.0));
    let (top, bottom) = ((cell.y * scale).round(), (cell.bottom() * scale).round());
    if bottom <= top {
        return None;
    }
    let r = Rect::new(left / scale, top / scale, (right - left) / scale, (bottom - top) / scale);
    clip_geometry(r.x, r.y, r.width, r.height, clip.as_ref()).map(|(x, y, w, h)| Rect::new(x, y, w, h))
}

/// The dashes from LEFT to RIGHT (physical pixels), the pattern counted
/// from the frame's left edge.
fn dashes(left: f32, right: f32, scale: f32) -> Vec<(f32, f32)> {
    let (dash, period) = (device(DASH, scale), device(DASH, scale) + device(DASH_GAP, scale));
    let mut start = (left / period).floor() * period;
    let mut out = vec![];
    while start < right {
        let (x0, x1) = (start.max(left), (start + dash).min(right));
        if x1 > x0 {
            out.push((x0, x1));
        }
        start += period;
    }
    out
}

impl WgpuRenderer {
    /// Add the rules of FRAME's stretches, those of chrome rows when CHROME
    /// is `Some(true)`, of text rows when `Some(false)`, of every row when
    /// None, moved by OFFSET, to RECTS.
    pub(super) fn append_rules(&self, rects: &mut Vec<RectVertex>, frame: &FrameGlyphBuffer, chrome: Option<bool>, (dx, dy): (f32, f32)) {
        for glyph in frame.rows.glyphs_where(|flags| flags.marks) {
            let FrameGlyph::Stretch { x, y, width, height, row_role, clip_rect, face_id, rule: Some(style), .. } = &*glyph else { continue };
            if chrome.is_some_and(|chrome| row_role.is_chrome() != chrome) {
                continue;
            }
            let color = frame.resolved_face(*face_id).fg;
            let cell = Rect::new(x + dx, y + dy, *width, *height);
            let clip = clip_rect.map(|c| Rect::new(c.x + dx, c.y + dy, c.width, c.height));
            for r in rule_rects(*style, cell, clip, self.scale_factor) {
                add_rect(rects, r.x, r.y, r.width, r.height, &color);
            }
        }
    }

    /// Draw a frame's stretch vectors of its text rows, or of its chrome
    /// rows when `want_overlay`: tree connectors and midline rules, over
    /// their rows' backgrounds.
    pub(super) fn draw_stretch_vectors(&mut self, ctx: &mut super::frame_pass::FramePassCtx<'_, '_>, want_overlay: bool) {
        self.draw_tree_connectors(ctx, want_overlay);
        let mut rects = Vec::new();
        self.append_rules(&mut rects, ctx.params.frame_glyphs, Some(want_overlay), ctx.params.offset);
        self.draw_rect_vertex_layer(&mut ctx.pass, ctx.pipes.rect(), &rects);
    }
}

#[cfg(test)]
#[path = "rule_tests.rs"]
mod tests;
