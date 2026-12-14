//! Backward list scans (`count < 0`) folded right-to-left over `SyntaxIndex`.
//!
//! Symmetric to [`super::forward`]: at each leaf's right boundary the scan
//! folds the largest B-tree node whose [`BwdExcursion`] or [`BwdExact`] summary
//! fits (and whose left [`BwdBoundary`] precondition holds at the node's start).
//! Otherwise it reads the leaf with [`Scanner::lists_backward_leaf`] and records
//! the resulting backward summary when the leaf was crossed cleanly.

use super::forward::{Look, READY, leaf_mut};
use super::{
    Context, Decline, Entry, Key, Node, ParseState, Scanner, Span, Stats, SyntaxIndex, Text,
    offset, position,
};
use crate::syntax_scan::{Halt, Scan, ScanAt, Stopped};
use crate::syntax_summary::lists::backward::{
    self as bwd_summary, BwdBoundary, BwdExact, BwdExcursion, BwdFlags, BwdKey, BwdLeafStep, BwdMode,
};

type Run = Result<Option<i64>, Stopped<Box<Scan>>>;

fn bwd_flags<T: Text>(scanner: &Scanner<'_, T>, sexpflag: bool) -> BwdFlags {
    BwdFlags {
        sexpflag,
        ignore_comments: scanner.options.ignore_comments,
        multibyte_symbol: scanner.options.multibyte_syntax_as_symbol,
        open_paren_defun: scanner.options.open_paren_in_column_0_is_defun_start,
        comment_ppss: scanner.options.comment_use_syntax_ppss,
    }
}

fn top_key() -> Key {
    Key::of(&ParseState::default())
}

/// Whether `node` (at `[start, start + node.chars)`) preserves top-level
/// `ParseState` (`TOP_KEY -> TOP_KEY`), computing and caching `Entry::Parse`
/// lazily via [`SyntaxIndex::span`] when safe to do so.
fn preserves_top<T: Text>(
    stats: &mut Stats,
    context: u8,
    scanner: &mut Scanner<'_, T>,
    (node, start): (&mut Node, usize),
    polled: &mut bool,
) -> bool {
    if *polled || node.raw || node.unchecked & (1 << context) != 0 {
        return false;
    }
    let end_pos = position(start + node.chars);
    if scanner.options.propertize_done.is_some_and(|done| done <= end_pos) {
        return false;
    }
    let key = top_key();
    match SyntaxIndex::span(stats, scanner, (node, start, context), key, None) {
        Ok(Span::Exact(summary)) => summary.exit() == key,
        Err(Halt::Poll) => {
            *polled = true;
            false
        }
        Ok(Span::Deep) | Err(_) => false,
    }
}

impl SyntaxIndex {
    /// Fold a backward list scan (`scan.count < 0`) over the index.
    pub(super) fn scan_lists_backward<T: Text>(
        &mut self,
        scanner: &mut Scanner<'_, T>,
        (chars, context): (usize, Context),
        scan: Scan,
        sexpflag: bool,
    ) -> Run {
        let mut folds = 0u64;
        let run = self.bwd_drive(scanner, (chars, context), scan, sexpflag, &mut folds);
        if matches!(run, Err(Stopped { halt: Halt::Poll, .. })) {
            self.stats.list_declined[Decline::Quit as usize] += 1;
        } else if folds > 0 {
            self.stats.list_served += 1;
        } else {
            self.stats.list_declined[Decline::Short as usize] += 1;
        }
        run
    }

    fn bwd_drive<T: Text>(
        &mut self,
        scanner: &mut Scanner<'_, T>,
        (chars, context): (usize, Context),
        mut scan: Scan,
        sexpflag: bool,
        folds: &mut u64,
    ) -> Run {
        let begv_off = offset(scanner.begv.char);
        let flags = bwd_flags(scanner, sexpflag);
        let mut slot = None;
        loop {
            let at = offset(scan.from.char);
            if at <= begv_off { return scanner.lists(scan, sexpflag); }
            let (leaf_start, leaf_chars, raw) = if self.root.is_some() { self.leaf_at(at - 1) } else { (0, chars, true) };
            let leaf_end = leaf_start + leaf_chars;
            let mut recordable = None;
            if scan.at == ScanAt::Top && (raw || (at == leaf_end && leaf_start >= begv_off)) {
                let Some(ctx) = slot else { slot = Some(self.prepare(chars, context.clone())); continue; };
                if self.ready_backward(scanner, ctx, (begv_off, leaf_start, at), raw) { continue; }
                recordable = (!raw && self.leaf_ready(ctx, leaf_start)).then_some(ctx);
                if !raw && at == leaf_end && leaf_start >= begv_off {
                    let (reached, polled) = self.fold_backward_from(scanner, ctx, &mut scan, (begv_off, at), flags, folds);
                    if polled { return Err(Stopped { halt: Halt::Poll, suspended: Some(Box::new(scan)) }); }
                    if reached < at { continue; }
                }
            }
            if leaf_start <= begv_off { return scanner.lists(scan, sexpflag); }
            let entry = recordable.filter(|_| scan.at == ScanAt::Top && at == leaf_end).map(|ctx| {
                (scan.low, scan.assigned) = (scan.depth, None);
                (ctx, scan)
            });
            match scanner.lists_backward_leaf(scan, sexpflag, position(leaf_start))? {
                BwdLeafStep::Done(res) => return Ok(res),
                BwdLeafStep::Reached { scan: next_scan, boundary } => {
                    if let Some((ctx, entry_scan)) = entry && let Some(bound) = boundary {
                        self.record_bwd_leaf(ctx, leaf_start, (&entry_scan, &next_scan), flags, bound);
                    }
                    if scanner.text.stop_uncounted() {
                        return Err(Stopped { halt: Halt::Poll, suspended: Some(Box::new(next_scan)) });
                    }
                    scan = next_scan;
                }
            }
        }
    }

    fn ready_backward<T: Text>(
        &mut self,
        scanner: &Scanner<'_, T>,
        ctx: u8,
        (begv_off, leaf_start, at): (usize, usize, usize),
        raw: bool,
    ) -> bool {
        let probe = if !raw && leaf_start > begv_off { leaf_start - 1 } else { at - 1 };
        if !(raw || self.pending(ctx, probe).is_some_and(|p| p.start < at)) {
            return false;
        }
        let base = if raw { at } else { leaf_start };
        let ready_from = base.saturating_sub(READY * self.leaf).max(begv_off);
        self.ready(scanner, ctx, (ready_from, at))
    }

    fn record_bwd_leaf(
        &mut self,
        context: u8,
        start: usize,
        (entry, exit): (&Scan, &Scan),
        flags: BwdFlags,
        boundary: BwdBoundary,
    ) {
        let Some((key, exact, excursion)) = bwd_summary::recorded(entry, exit, flags, boundary) else { return };
        let Self { root: Some(root), stats, has_bwd_top_level, .. } = self else { return };
        let leaf = leaf_mut(root, start);
        if leaf.raw || (leaf.unchecked | leaf.unsafe_ends) & (1 << context) != 0 {
            return;
        }
        if boundary.top_level { *has_bwd_top_level = true; }
        let look = Look { context };
        stats.leaf_scans += 1;
        Self::remember(stats, leaf, Entry::BwdExact(context, key, Some(exact)));
        if let Some(excursion) = excursion && Self::kept_bwd_excursion(look, leaf, key.mode).is_none() {
            Self::remember(stats, leaf, Entry::BwdExcursion(context, key.mode, Some(excursion)));
        }
    }

    fn fold_backward_from<T: Text>(
        &mut self,
        scanner: &mut Scanner<'_, T>,
        context: u8,
        scan: &mut Scan,
        range: (usize, usize),
        flags: BwdFlags,
        folds: &mut u64,
    ) -> (usize, bool) {
        let Self { root: Some(root), stats, has_bwd_top_level, .. } = self else { unreachable!("prepared") };
        let look = Look { context };
        let mut polled = false;
        let reached = if *has_bwd_top_level {
            Self::fold_bwd_top(stats, look, scanner, (root, 0), (range, range.0 == 0), (scan, flags), (folds, &mut polled))
        } else {
            Self::fold_backward(root, 0, range, &mut |node, start| {
                if polled { return false; }
                let folded = Self::fold_bwd_node(stats, look, scanner, (node, start), start == range.0, (scan, flags), &mut polled);
                if folded {
                    *folds += 1;
                    polled = polled || scanner.text.stop_uncounted();
                }
                folded
            })
        };
        (reached, polled)
    }

    fn fold_bwd_top<T: Text>(
        stats: &mut Stats,
        look: Look,
        scanner: &mut Scanner<'_, T>,
        (node, start): (&mut Node, usize),
        ((from, to), prefix_top): ((usize, usize), bool),
        (scan, flags): (&mut Scan, BwdFlags),
        (folds, polled): (&mut u64, &mut bool),
    ) -> usize {
        let end = start + node.chars;
        if from <= start && end <= to {
            if !*polled && Self::fold_bwd_node(stats, look, scanner, (node, start), prefix_top || start == from, (scan, flags), polled) {
                *folds += 1;
                *polled = *polled || scanner.text.stop_uncounted();
                return start;
            }
            if node.is_leaf() { return end; }
        }
        let mut left_ok = vec![false; node.children.len() + 1];
        left_ok[0] = prefix_top || start == from;
        let mut pos = start;
        for (idx, child) in node.children.iter_mut().enumerate() {
            let next_pos = pos + child.chars;
            left_ok[idx + 1] = next_pos == from
                || (left_ok[idx] && next_pos < to && preserves_top(stats, look.context, scanner, (child, pos), polled));
            pos = next_pos;
        }
        let mut at = end;
        for (idx, child) in node.children.iter_mut().enumerate().rev() {
            let child_start = at - child.chars;
            if from < at && child_start < to {
                let reached = Self::fold_bwd_top(stats, look, scanner, (child, child_start), ((from, to), left_ok[idx]), (scan, flags), (folds, polled));
                if reached > child_start.max(from) { return reached; }
            }
            at = child_start;
        }
        start.max(from)
    }

    fn fold_bwd_node<T: Text>(
        stats: &mut Stats,
        look: Look,
        scanner: &mut Scanner<'_, T>,
        (node, start): (&mut Node, usize),
        prefix_top: bool,
        (scan, flags): (&mut Scan, BwdFlags),
        polled: &mut bool,
    ) -> bool {
        if scan.at != ScanAt::Top || *polled { return false; }
        let mode = BwdMode::of(scan, flags);
        let key = BwdKey::of(scan, mode);
        let chars = node.chars;
        let start_pos = scanner.text.pos(position(start));
        let ok_bound = |scanner: &Scanner<'_, T>, b: BwdBoundary| {
            (!b.top_level || prefix_top) && scanner.satisfies_bwd_boundary(position(start), b.local, flags.multibyte_symbol)
        };
        if scan.depth >= 1
            && let Some(Some(span)) = Self::bwd_excursion(stats, look, scanner, (&mut *node, start), mode, polled)
            && span.fits(scan.depth)
            && ok_bound(scanner, span.boundary())
        {
            span.apply(scan, start_pos);
            stats.folds[0] += 1;
        } else if let Some(Some(span)) = Self::bwd_exact(stats, look, scanner, (&mut *node, start), key, polled)
            && span.fits(scan.count)
            && ok_bound(scanner, span.boundary())
        {
            span.apply(scan, start_pos);
            stats.folds[1] += 1;
        } else {
            return false;
        }
        stats.skipped += u64::try_from(chars).unwrap_or(u64::MAX);
        true
    }

    #[expect(clippy::option_option, reason = "outer None is cache miss, inner None is cached unsafe leaf")]
    fn bwd_excursion<T: Text>(
        stats: &mut Stats,
        look: Look,
        scanner: &mut Scanner<'_, T>,
        (node, start): (&mut Node, usize),
        mode: BwdMode,
        polled: &mut bool,
    ) -> Option<Option<BwdExcursion>> {
        let kept = node.spans.iter().position(|entry| {
            matches!(entry, Entry::BwdExcursion(owner, kept, _) if *owner == look.context && *kept == mode)
        });
        if let Some(at) = kept {
            let at = node.hit(at);
            let Entry::BwdExcursion(.., span) = &node.spans[at] else { unreachable!("a backward excursion") };
            return Some(*span);
        }
        if node.is_leaf() {
            if node.raw || node.unchecked & (1 << look.context) != 0 { return None; }
            return (node.unsafe_ends & (1 << look.context) != 0).then_some(None);
        }
        let (mut at, mut entry, mut whole) = (start + node.chars, mode, None::<BwdExcursion>);
        for child in node.children.iter_mut().rev() {
            let child_start = at - child.chars;
            let Some(next) = Self::bwd_excursion(stats, look, scanner, (child, child_start), entry, polled)? else {
                return Some(None);
            };
            if let Some(so_far) = whole {
                let bound = so_far.boundary();
                if !scanner.satisfies_bwd_boundary(position(at), bound.local, mode.flags.multibyte_symbol)
                    || (bound.top_level && !preserves_top(stats, look.context, scanner, (child, child_start), polled))
                {
                    return None;
                }
                stats.composed += 1;
                whole = Some(so_far.then(next));
            } else {
                whole = Some(next);
            }
            entry = next.exit_mode(entry);
            at = child_start;
        }
        Self::remember(stats, node, Entry::BwdExcursion(look.context, mode, whole));
        Some(whole)
    }

    #[expect(clippy::option_option, reason = "outer None is cache miss, inner None is cached unsafe leaf")]
    fn bwd_exact<T: Text>(
        stats: &mut Stats,
        look: Look,
        scanner: &mut Scanner<'_, T>,
        (node, start): (&mut Node, usize),
        key: BwdKey,
        polled: &mut bool,
    ) -> Option<Option<BwdExact>> {
        let kept = node.spans.iter().position(|entry| {
            matches!(entry, Entry::BwdExact(owner, kept, _) if *owner == look.context && *kept == key)
        });
        if let Some(at) = kept {
            let at = node.hit(at);
            let Entry::BwdExact(.., span) = &node.spans[at] else { unreachable!("a backward exact entry") };
            return Some(*span);
        }
        if let Some(Some(exc)) = Self::kept_bwd_excursion(look, node, key.mode)
            && let Some(span) = exc.at(key)
        {
            return Some(Some(span));
        }
        if node.is_leaf() {
            if node.raw || node.unchecked & (1 << look.context) != 0 { return None; }
            return (node.unsafe_ends & (1 << look.context) != 0).then_some(None);
        }
        let (mut at, mut entry, mut whole) = (start + node.chars, key, None::<BwdExact>);
        for child in node.children.iter_mut().rev() {
            let child_start = at - child.chars;
            let child_chars = child.chars;
            let Some(next) = Self::bwd_exact(stats, look, scanner, (child, child_start), entry, polled)? else {
                return Some(None);
            };
            whole = match whole {
                None => Some(next),
                Some(so_far) => {
                    let bound = so_far.boundary();
                    if !scanner.satisfies_bwd_boundary(position(at), bound.local, key.mode.flags.multibyte_symbol)
                        || (bound.top_level && !preserves_top(stats, look.context, scanner, (child, child_start), polled))
                    {
                        return None;
                    }
                    stats.composed += 1;
                    u32::try_from(child_chars).ok().and_then(|chars| so_far.then(next, chars))
                }
            };
            if whole.is_none() { return Some(None); }
            entry = next.exit();
            at = child_start;
        }
        Self::remember(stats, node, Entry::BwdExact(look.context, key, whole));
        Some(whole)
    }

    #[expect(clippy::option_option, reason = "outer None is cache miss, inner None is cached unsafe leaf")]
    fn kept_bwd_excursion(look: Look, node: &Node, mode: BwdMode) -> Option<Option<BwdExcursion>> {
        node.spans.iter().find_map(|entry| match entry {
            Entry::BwdExcursion(owner, kept, span) if *owner == look.context && *kept == mode => Some(*span),
            _ => None,
        })
    }
}
