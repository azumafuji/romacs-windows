//! Streaming chunk line reader and deterministic anchor state machine for
//! [`super::index::Index`].
#![forbid(unsafe_code)]

use super::elements::{
    IndexedBlockKind, headline_level, is_block_close, is_drawer_end, is_latex_env_close,
    parse_block_open, parse_drawer_open, parse_footnote_def_start, parse_latex_env_open,
};
use super::index::{Anchor, ChunkReader};
use super::planning::Planning;

/// Find the byte offset of the line start at or before `pos`, bounded below by `floor`.
pub(super) fn find_line_start(floor: usize, pos: usize, for_each_chunk: &mut ChunkReader<'_>) -> usize {
    if pos <= floor {
        return floor;
    }
    let (mut step, mut hi) = (4096usize, pos);
    while hi > floor {
        let lo = hi.saturating_sub(step).max(floor);
        let (mut last_nl, mut cursor) = (None, lo);
        for_each_chunk(lo..hi, &mut |chunk| {
            if let Some(rel) = memchr::memrchr(b'\n', chunk) {
                last_nl = Some(cursor + rel);
            }
            cursor += chunk.len();
            true
        });
        if let Some(nl) = last_nl {
            return nl + 1;
        }
        hi = lo;
        step = step.saturating_mul(2);
    }
    floor
}

/// Stream lines from `start..len` via `for_each_chunk` without copying full text.
pub(super) fn stream_lines(
    start: usize,
    len: usize,
    for_each_chunk: &mut ChunkReader<'_>,
    mut on_line: impl FnMut(usize, &[u8], usize) -> bool,
) {
    if start >= len {
        return;
    }
    let mut carry: Vec<u8> = Vec::new();
    let (mut line_start, mut cursor, mut stopped) = (start, start, false);

    for_each_chunk(start..len, &mut |chunk| {
        if stopped || chunk.is_empty() {
            return !stopped;
        }
        let mut off = 0usize;
        while off < chunk.len() {
            if let Some(rel) = memchr::memchr(b'\n', &chunk[off..]) {
                let nl = off + rel;
                let next_start = cursor + nl + 1;
                let keep = if carry.is_empty() {
                    let raw = &chunk[off..nl];
                    let line = raw.strip_suffix(b"\r").unwrap_or(raw);
                    on_line(line_start, line, next_start)
                } else {
                    carry.extend_from_slice(&chunk[off..nl]);
                    let line = carry.strip_suffix(b"\r").unwrap_or(&carry);
                    let cont = on_line(line_start, line, next_start);
                    carry.clear();
                    cont
                };
                line_start = next_start;
                off = nl + 1;
                if !keep {
                    stopped = true;
                    return false;
                }
            } else {
                carry.extend_from_slice(&chunk[off..]);
                break;
            }
        }
        cursor += chunk.len();
        true
    });

    if !stopped && !carry.is_empty() {
        let line = carry.strip_suffix(b"\r").unwrap_or(&carry);
        let _ = on_line(line_start, line, len);
    }
}

enum OpenState {
    Normal,
    InBlock { open_pos: usize, kind: IndexedBlockKind, name: Vec<u8> },
    InDrawer { open_pos: usize, is_property: bool },
    InLatex { open_pos: usize, env: Vec<u8> },
}

pub(super) struct LineScanner {
    state: OpenState,
    pub(super) anchors: Vec<(usize, Anchor)>,
    pub(super) planning: Vec<(usize, Planning)>,
    cur_headline_idx: Option<usize>,
    pub(super) initial_section_unclosed: bool,
}

impl LineScanner {
    /// A headline ends even an unclosed block. Otherwise only a local
    /// repair in normal scanner state can stop before this line.
    pub(super) fn can_stop_before(&mut self, line: &[u8], full_section: bool) -> bool {
        if headline_level(line).is_some() {
            if !self.is_normal() {
                self.mark_unclosed();
            }
            true
        } else {
            !full_section && self.is_normal()
        }
    }

    pub(super) fn new() -> Self {
        Self {
            state: OpenState::Normal,
            anchors: Vec::new(),
            planning: Vec::new(),
            cur_headline_idx: None,
            initial_section_unclosed: false,
        }
    }

    #[inline]
    fn is_normal(&self) -> bool {
        matches!(self.state, OpenState::Normal)
    }

    fn mark_unclosed(&mut self) {
        if let Some(i) = self.cur_headline_idx {
            self.anchors[i].1 = self.anchors[i].1.with_unclosed(true);
        } else {
            self.initial_section_unclosed = true;
        }
    }

    pub(super) fn feed_line(&mut self, line_start: usize, line: &[u8], next_start: usize) {
        if let Some(level) = headline_level(line) {
            if !self.is_normal() {
                self.mark_unclosed();
                self.state = OpenState::Normal;
            }
            self.cur_headline_idx = Some(self.anchors.len());
            self.anchors.push((line_start, Anchor::headline(level, line.len())));
            return;
        }
        if let Some(plan) = Planning::parse(line) {
            self.planning.push((line_start, plan));
        }
        match &self.state {
            OpenState::Normal => self.feed_normal(line_start, line, next_start),
            OpenState::InBlock { open_pos, kind, name } => {
                if is_block_close(line, *kind, name) {
                    let (pos, k) = (*open_pos, *kind);
                    self.anchors.push((pos, Anchor::block_open(k, next_start - pos)));
                    self.state = OpenState::Normal;
                }
            }
            OpenState::InDrawer { open_pos, is_property } => {
                if is_drawer_end(line) {
                    let pos = *open_pos;
                    let k = if *is_property {
                        IndexedBlockKind::PropertyDrawer
                    } else {
                        IndexedBlockKind::Drawer
                    };
                    self.anchors.push((pos, Anchor::block_open(k, next_start - pos)));
                    self.state = OpenState::Normal;
                }
            }
            OpenState::InLatex { open_pos, env } => {
                if is_latex_env_close(line, env) {
                    let pos = *open_pos;
                    self.anchors
                        .push((pos, Anchor::block_open(IndexedBlockKind::LatexEnv, next_start - pos)));
                    self.state = OpenState::Normal;
                }
            }
        }
    }

    fn feed_normal(&mut self, line_start: usize, line: &[u8], next_start: usize) {
        let Some(&b0) = line.first() else { return };
        if b0 == b'[' {
            if parse_footnote_def_start(line).is_some() {
                self.anchors.push((
                    line_start,
                    Anchor::block_open(IndexedBlockKind::FootnoteDef, next_start - line_start),
                ));
            }
            return;
        }
        if matches!(b0, b' ' | b'\t' | b'#' | b':' | b'\\') {
            self.feed_indented_opener(line_start, line, next_start);
        }
    }

    fn feed_indented_opener(&mut self, line_start: usize, line: &[u8], next_start: usize) {
        let Some(&first_non_ws) = line.iter().find(|&&b| !matches!(b, b' ' | b'\t')) else {
            return;
        };
        match first_non_ws {
            b'#' => {
                if let Some((kind, name, _)) = parse_block_open(line) {
                    self.state = OpenState::InBlock { open_pos: line_start, kind, name: name.to_vec() };
                }
            }
            b':' => {
                if let Some((_, is_property)) = parse_drawer_open(line) {
                    self.state = OpenState::InDrawer { open_pos: line_start, is_property };
                }
            }
            b'\\' => {
                if let Some(env) = parse_latex_env_open(line) {
                    if is_latex_env_close(line, env) {
                        self.anchors.push((
                            line_start,
                            Anchor::block_open(IndexedBlockKind::LatexEnv, next_start - line_start),
                        ));
                    } else {
                        self.state = OpenState::InLatex { open_pos: line_start, env: env.to_vec() };
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn finish_eof(&mut self) {
        if !self.is_normal() {
            self.mark_unclosed();
            self.state = OpenState::Normal;
        }
    }
}
