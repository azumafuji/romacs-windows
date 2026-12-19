//! O(log N) lazy block-close index and negative lookahead cache for
//! [`super::scanner`].
#![forbid(unsafe_code)]

use rustc_hash::{FxHashMap, FxHashSet};

use super::elements::{
    IndexedBlockKind, headline_level, is_block_close, is_drawer_end, is_latex_env_close,
    line_bounds, parse_block_open, parse_drawer_open, parse_latex_env_open, skip_indent,
    starts_with_ignore_ascii_case, trim_end_ws,
};
use super::{OrgInterrupted, OrgPoll};

pub(super) const NO_DRAWER_END: u8 = 1 << 0;
const NO_DYNAMIC_END: u8 = 1 << 1;
const NO_ANY_BLOCK_END: u8 = 1 << 2;
const NO_ANY_LATEX_END: u8 = 1 << 3;

/// Max lines scanned directly before building the O(N) whole-slice block-end index.
const FAST_BLOCK_SCAN_LINES: usize = 32;

struct BlockEndIndex {
    headlines: Vec<usize>,
    dynamic_ends: Vec<(usize, usize)>,
    named_ends: FxHashMap<Vec<u8>, Vec<(usize, usize)>>,
}

impl BlockEndIndex {
    fn build(bytes: &[u8], poll: &mut OrgPoll<'_>) -> Result<Self, OrgInterrupted> {
        let mut headlines = Vec::new();
        let mut dynamic_ends = Vec::new();
        let mut named_ends: FxHashMap<Vec<u8>, Vec<(usize, usize)>> = FxHashMap::default();
        let mut cur = 0usize;
        while cur < bytes.len() {
            poll.tick()?;
            let (lend, lnext) = line_bounds(bytes, cur);
            let line = &bytes[cur..lend];
            if headline_level(line).is_some() {
                headlines.push(cur);
            } else {
                let trimmed = trim_end_ws(&line[skip_indent(line)..]);
                if trimmed.eq_ignore_ascii_case(b"#+end:") {
                    dynamic_ends.push((cur, lnext));
                } else if starts_with_ignore_ascii_case(trimmed, b"#+end_") {
                    named_ends.entry(trimmed[6..].to_ascii_lowercase()).or_default().push((cur, lnext));
                }
            }
            cur = lnext;
        }
        Ok(Self { headlines, dynamic_ends, named_ends })
    }

    fn find_close(
        &self,
        start: usize,
        end_limit: usize,
        kind: IndexedBlockKind,
        name: &[u8],
    ) -> Option<(usize, usize)> {
        let hl_idx = self.headlines.partition_point(|&h| h < start);
        let bound = self.headlines.get(hl_idx).copied().unwrap_or(end_limit).min(end_limit);
        let entries: &[(usize, usize)] = if kind == IndexedBlockKind::Dynamic {
            &self.dynamic_ends
        } else {
            self.named_ends.get(&name.to_ascii_lowercase())?.as_slice()
        };
        let pos_i = entries.partition_point(|&(p, _)| p < start);
        let &(close_pos, close_next) = entries.get(pos_i)?;
        (close_pos < bound).then_some((close_pos, close_next.min(end_limit)))
    }
}

/// Reusable scanner cache anchored to one root byte slice so deeply nested
/// blocks find their closing lines in O(log N) after a single O(N) pass.
#[derive(Default)]
pub(crate) struct ScanCache {
    pub(super) flags: u8,
    missing_blocks: FxHashSet<Vec<u8>>,
    missing_latex: FxHashSet<Vec<u8>>,
    block_ends: Option<BlockEndIndex>,
}

impl ScanCache {
    /// Reset per-section negative caches when crossing a headline; keeps
    /// `block_ends` intact because it indexes the whole root slice.
    pub(super) fn reset_section(&mut self) {
        self.flags = 0;
        self.missing_blocks.clear();
        self.missing_latex.clear();
    }

    #[inline]
    pub(super) fn has(&self, flag: u8) -> bool {
        (self.flags & flag) != 0
    }

    fn block_unclosed(&self, kind: IndexedBlockKind, name: &[u8]) -> bool {
        if kind == IndexedBlockKind::Dynamic {
            return self.has(NO_DYNAMIC_END);
        }
        self.has(NO_ANY_BLOCK_END)
            || (!self.missing_blocks.is_empty() && self.missing_blocks.contains(&name.to_ascii_lowercase()))
    }

    fn mark_block_unclosed(&mut self, kind: IndexedBlockKind, name: &[u8], saw_any: bool) {
        if kind == IndexedBlockKind::Dynamic {
            self.flags |= NO_DYNAMIC_END;
        } else if saw_any {
            self.missing_blocks.insert(name.to_ascii_lowercase());
        } else {
            self.flags |= NO_ANY_BLOCK_END;
        }
    }

    fn latex_unclosed(&self, env: &[u8]) -> bool {
        self.has(NO_ANY_LATEX_END) || (!self.missing_latex.is_empty() && self.missing_latex.contains(env))
    }

    fn mark_latex_unclosed(&mut self, env: &[u8], saw_any: bool) {
        if saw_any {
            self.missing_latex.insert(env.to_vec());
        } else {
            self.flags |= NO_ANY_LATEX_END;
        }
    }

    fn ensure_block_ends(
        &mut self,
        root_bytes: &[u8],
        poll: &mut OrgPoll<'_>,
    ) -> Result<&BlockEndIndex, OrgInterrupted> {
        if self.block_ends.is_none() {
            let built = BlockEndIndex::build(root_bytes, poll)?;
            return Ok(self.block_ends.insert(built));
        }
        if let Some(ref idx) = self.block_ends {
            return Ok(idx);
        }
        unreachable!("checked is_none above")
    }
}

pub(super) fn find_block_close(
    root_bytes: &[u8],
    start: usize,
    end_limit: usize,
    kind: IndexedBlockKind,
    name: &[u8],
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<(usize, usize)>, OrgInterrupted> {
    if let Some(ref idx) = cache.block_ends {
        poll.tick()?;
        return Ok(idx.find_close(start, end_limit, kind, name));
    }
    let whole_root = end_limit == root_bytes.len();
    if whole_root && cache.block_unclosed(kind, name) {
        return Ok(None);
    }
    let slice = &root_bytes[..end_limit];
    let (mut cur, mut saw_any_end, mut lines) = (start, false, 0usize);
    while cur < slice.len() && lines < FAST_BLOCK_SCAN_LINES {
        poll.tick()?;
        let (lend, lnext) = line_bounds(slice, cur);
        let line = &slice[cur..lend];
        if headline_level(line).is_some() {
            if whole_root {
                cache.mark_block_unclosed(kind, name, saw_any_end);
            }
            return Ok(None);
        }
        if is_block_close(line, kind, name) {
            return Ok(Some((cur, lnext)));
        }
        if !saw_any_end && starts_with_ignore_ascii_case(&line[skip_indent(line)..], b"#+end_") {
            saw_any_end = true;
        }
        cur = lnext;
        lines += 1;
    }
    if cur >= slice.len() {
        if whole_root {
            cache.mark_block_unclosed(kind, name, saw_any_end);
        }
        return Ok(None);
    }
    let idx = cache.ensure_block_ends(root_bytes, poll)?;
    Ok(idx.find_close(start, end_limit, kind, name))
}

pub(super) fn find_drawer_close(
    root_bytes: &[u8],
    start: usize,
    end_limit: usize,
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<usize>, OrgInterrupted> {
    let whole_root = end_limit == root_bytes.len();
    if whole_root && cache.has(NO_DRAWER_END) {
        return Ok(None);
    }
    let slice = &root_bytes[..end_limit];
    let mut cur = start;
    while cur < slice.len() {
        poll.tick()?;
        let (lend, lnext) = line_bounds(slice, cur);
        let line = &slice[cur..lend];
        if is_drawer_end(line) {
            return Ok(Some(lnext));
        }
        if headline_level(line).is_some() {
            break;
        }
        cur = lnext;
    }
    if whole_root {
        cache.flags |= NO_DRAWER_END;
    }
    Ok(None)
}

pub(super) fn find_latex_close(
    root_bytes: &[u8],
    start: usize,
    end_limit: usize,
    env: &[u8],
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<usize>, OrgInterrupted> {
    let whole_root = end_limit == root_bytes.len();
    if whole_root && cache.latex_unclosed(env) {
        return Ok(None);
    }
    let slice = &root_bytes[..end_limit];
    let (mut cur, mut saw_any_end) = (start, false);
    while cur < slice.len() {
        poll.tick()?;
        let (lend, lnext) = line_bounds(slice, cur);
        let line = &slice[cur..lend];
        if is_latex_env_close(line, env) {
            return Ok(Some(lnext));
        }
        if headline_level(line).is_some() {
            break;
        }
        if !saw_any_end && line[skip_indent(line)..].starts_with(b"\\end{") {
            saw_any_end = true;
        }
        cur = lnext;
    }
    if whole_root {
        cache.mark_latex_unclosed(env, saw_any_end);
    }
    Ok(None)
}

pub(super) fn skip_enclosed_block(
    root_bytes: &[u8],
    lnext: usize,
    end_limit: usize,
    line: &[u8],
    cache: &mut ScanCache,
    poll: &mut OrgPoll<'_>,
) -> Result<Option<usize>, OrgInterrupted> {
    if let Some((kind, name, _)) = parse_block_open(line) {
        return Ok(find_block_close(root_bytes, lnext, end_limit, kind, name, cache, poll)?.map(|(_, a)| a));
    }
    if parse_drawer_open(line).is_some() {
        return find_drawer_close(root_bytes, lnext, end_limit, cache, poll);
    }
    if let Some(env) = parse_latex_env_open(line) {
        return if is_latex_env_close(line, env) {
            Ok(Some(lnext))
        } else {
            find_latex_close(root_bytes, lnext, end_limit, env, cache, poll)
        };
    }
    Ok(None)
}
