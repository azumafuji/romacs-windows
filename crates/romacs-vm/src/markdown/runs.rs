//! Spans flattened into runs: maximal stretches covered by the same
//! kinds, each run's kinds innermost first, as a face list orders them.
use super::{Kind, Span};
use std::ops::Range;

/// KINDS over START..END (bytes), innermost first, none repeated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub start: usize,
    pub end: usize,
    pub kinds: Vec<Kind>,
}

/// Flattened runs held in two contiguous vectors to avoid per-run heap
/// allocations on the fontification path.
#[derive(Debug, Default)]
pub(crate) struct RunSet {
    entries: Vec<(usize, usize, usize, usize)>,
    kinds: Vec<Kind>,
}

impl RunSet {
    pub(crate) fn get(&self, index: usize) -> Option<(usize, usize, &[Kind])> {
        let &(start, end, k0, k1) = self.entries.get(index)?;
        Some((start, end, &self.kinds[k0..k1]))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, usize, &[Kind])> {
        self.entries.iter().map(|&(start, end, k0, k1)| (start, end, &self.kinds[k0..k1]))
    }

    fn push(&mut self, start: usize, end: usize, kinds: &[Kind]) {
        if let Some(last) = self.entries.last_mut()
            && last.1 == start
            && &self.kinds[last.2..last.3] == kinds
        {
            last.1 = end;
            return;
        }
        let k0 = self.kinds.len();
        self.kinds.extend_from_slice(kinds);
        let k1 = self.kinds.len();
        self.entries.push((start, end, k0, k1));
    }
}

/// SPANS as runs, ascending and disjoint. Text no span covers is in no
/// run. Costs O(n log n) in the spans and their nesting depth per run.
pub(crate) fn runs(spans: &[Span]) -> Vec<Run> {
    let mut edges: Vec<(usize, bool, usize)> = Vec::with_capacity(spans.len() * 2);
    for (i, span) in spans.iter().enumerate().filter(|(_, s)| s.start < s.end) {
        edges.push((span.start, true, i));
        edges.push((span.end, false, i));
    }
    let mut out: Vec<Run> = Vec::new();
    sweep_edges(spans, &mut edges, |start, end, kinds| push_run(&mut out, start, end, kinds));
    out
}

/// SPANS clipped to RANGE as flat runs, ascending and disjoint.
pub(crate) fn runs_in(spans: &[Span], range: Range<usize>) -> RunSet {
    let mut out = RunSet::default();
    if range.start >= range.end {
        return out;
    }
    let cap = if range.start == 0 { spans.len() * 2 } else { 0 };
    let mut edges: Vec<(usize, bool, usize)> = Vec::with_capacity(cap);
    for (i, span) in spans.iter().enumerate() {
        let start = span.start.max(range.start);
        let end = span.end.min(range.end);
        if start < end {
            edges.push((start, true, i));
            edges.push((end, false, i));
        }
    }
    sweep_edges(spans, &mut edges, |start, end, kinds| out.push(start, end, kinds));
    out
}

/// Sweep EDGES in ascending position order, emitting maximal active stretches.
fn sweep_edges(spans: &[Span], edges: &mut [(usize, bool, usize)], mut emit: impl FnMut(usize, usize, &[Kind])) {
    // At one position, closes before opens.
    edges.sort_unstable_by_key(|&(at, opens, i)| (at, opens, i));
    let mut active: Vec<usize> = Vec::new();
    let mut by_depth: Vec<(u32, Kind)> = Vec::new();
    let mut kinds_buf: Vec<Kind> = Vec::new();
    let mut at = 0;
    for &(position, opens, i) in edges.iter() {
        if position > at && !active.is_empty() {
            if let &[only] = active.as_slice() {
                emit(at, position, &[spans[only].kind]);
            } else {
                collect_kinds(spans, &active, &mut by_depth, &mut kinds_buf);
                emit(at, position, &kinds_buf);
            }
        }
        at = position;
        if opens {
            active.push(i);
        } else if let Some(k) = active.iter().position(|&a| a == i) {
            active.swap_remove(k);
        }
    }
}

/// Fill KINDS with ACTIVE spans' kinds, deepest first, each once.
fn collect_kinds(spans: &[Span], active: &[usize], by_depth: &mut Vec<(u32, Kind)>, kinds: &mut Vec<Kind>) {
    by_depth.clear();
    by_depth.extend(active.iter().map(|&i| (spans[i].depth, spans[i].kind)));
    by_depth.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    kinds.clear();
    for &(_, kind) in by_depth.iter() {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
}

/// Add a run, joining it to the last when they meet with the same kinds.
fn push_run(out: &mut Vec<Run>, start: usize, end: usize, kinds: &[Kind]) {
    match out.last_mut() {
        Some(last) if last.end == start && last.kinds.as_slice() == kinds => last.end = end,
        _ => out.push(Run { start, end, kinds: kinds.to_vec() }),
    }
}
