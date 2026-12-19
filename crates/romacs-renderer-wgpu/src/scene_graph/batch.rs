//! One target's geometry: vertex streams per pipeline and the ordered
//! commands that draw them. Adjacent commands with the same pipeline,
//! binding and scissor merge, so a page of cards is a handful of draws while
//! paint order is kept exactly.

use super::draw::Source;
use crate::vertex::{RectVertex, RoundedRectVertex, draw_count};
use std::ops::Range;

/// Device-pixel scissor `[x, y, width, height]`, never empty.
pub(super) type Scissor = [u32; 4];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Pipe {
    /// SDF rect terms from `rects`.
    Rect,
    /// A texture through the rect SDF, from `rects`.
    Sample(Source),
    /// Indexed path triangles from `fills`.
    Fill,
}

#[derive(Clone, Debug)]
pub(super) struct Cmd {
    pub pipe: Pipe,
    pub scissor: Scissor,
    /// Vertices (or indices, for `Fill`) of the pipe's stream.
    pub range: Range<u32>,
}

#[derive(Default)]
pub(super) struct Batch {
    pub rects: Vec<RoundedRectVertex>,
    pub fills: Vec<RectVertex>,
    pub fill_indices: Vec<u32>,
    pub cmds: Vec<Cmd>,
}

impl Batch {
    pub(crate) fn push_rects(
        &mut self,
        pipe: Pipe,
        scissor: Scissor,
        quads: Vec<RoundedRectVertex>,
    ) {
        let start = draw_count(&self.rects);
        self.rects.extend(quads);
        self.push(pipe, scissor, start..draw_count(&self.rects));
    }

    /// Record the indices appended to `fill_indices` since `start`.
    pub(crate) fn push_fill(&mut self, scissor: Scissor, start: u32) {
        self.push(Pipe::Fill, scissor, start..draw_count(&self.fill_indices));
    }

    fn push(&mut self, pipe: Pipe, scissor: Scissor, range: Range<u32>) {
        if range.is_empty() {
            return;
        }
        if let Some(last) = self.cmds.last_mut()
            && last.pipe == pipe
            && last.scissor == scissor
            && last.range.end == range.start
        {
            last.range.end = range.end;
            return;
        }
        self.cmds.push(Cmd {
            pipe,
            scissor,
            range,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_graph::draw::TargetId;

    fn quad() -> Vec<RoundedRectVertex> {
        vec![bytemuck::Zeroable::zeroed(); 6]
    }

    #[test]
    fn adjacent_draws_merge_but_paint_order_is_kept() {
        let full = [0, 0, 10, 10];
        let mut batch = Batch::default();
        batch.push_rects(Pipe::Rect, full, quad());
        batch.push_rects(Pipe::Rect, full, quad());
        batch.push_rects(Pipe::Sample(Source::Target(TargetId(3))), full, quad());
        batch.push_rects(Pipe::Rect, full, quad());
        batch.push_rects(Pipe::Rect, [0, 0, 5, 5], quad());
        let shape: Vec<_> = batch.cmds.iter().map(|c| c.range.clone()).collect();
        assert_eq!(shape, [0..12, 12..18, 18..24, 24..30]);
    }

    #[test]
    fn empty_ranges_record_nothing() {
        let mut batch = Batch::default();
        batch.push_rects(Pipe::Rect, [0, 0, 1, 1], Vec::new());
        batch.push_fill([0, 0, 1, 1], 0);
        assert!(batch.cmds.is_empty());
    }
}
