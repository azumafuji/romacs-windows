//! Served parses (`parse-partial-sexp`) over the index: the summaries a
//! parse reads are made as it reaches them, a leaf's by its scan and an
//! inner node's from its children's. A quit poll (`Halt::Poll`) from any
//! of its scans stops the parse where it is: a node keeps a summary only
//! once it is whole, so what the leaves before the stop made stays, the
//! leaf being read keeps nothing, the caller's state is as it was, and the
//! parse run again goes on from the summaries kept.
use super::{locate, offset, position, resumable, safe_end, summary, Context, Decline, Entry, Key, Node, ParseState, Scanner, Slot,
            Span, Stats, Summary, SyntaxIndex, Text, R, WHOLE, WHOLE_LEAVES};

impl SyntaxIndex {
    /// NODE's summary entered in KEY, for a state with LEVELS levels open:
    /// the general one where it fits that count, else the one exact for
    /// it; with no count, the general one. A kept one first; a general one
    /// is made before an exact one, since it outlives an edit before NODE
    /// that changes the count. NODE starts at character offset START.
    pub(super) fn span<'a, T: Text>(counts: &mut Stats, scanner: &mut Scanner<'_, T>, (node, start, context): (&'a mut Node, usize, u8),
                         key: Key, levels: Option<u32>) -> R<&'a Span> {
        let wanted = |span: &Span| levels.is_none_or(|open| matches!(span, Span::Exact(summary) if summary.fits(open as usize)));
        let kept = |node: &Node, slot: Slot| node.spans.iter()
            .position(|entry| matches!(entry, Entry::Parse(owner, kept, _) if *owner == context && *kept == slot));
        let general = kept(node, (key, None));
        if let Some(at) = general.filter(|&at| wanted(node.parse_span(at))) {
            let at = node.hit(at);
            return Ok(node.parse_span(at));
        }
        if let Some(at) = levels.and_then(|_| kept(node, (key, levels))) {
            let at = node.hit(at);
            return Ok(node.parse_span(at));
        }
        if general.is_none() && wanted(Self::make(counts, scanner, (node, start, context), (key, None))?) {
            return Ok(node.parse_span(0));
        }
        Self::make(counts, scanner, (node, start, context), (key, levels))
    }

    /// NODE's summary for SLOT, made and kept first of those it keeps: a
    /// leaf's by its scan, an inner node's from its children's. A poll
    /// keeps nothing for NODE.
    fn make<'a, T: Text>(counts: &mut Stats, scanner: &mut Scanner<'_, T>, (node, start, context): (&'a mut Node, usize, u8),
                         slot: Slot) -> R<&'a Span> {
        let span = if node.is_leaf() && (node.raw || node.unsafe_ends & (1 << context) != 0) {
            Span::Deep
        } else if node.is_leaf() {
            counts.leaf_scans += 1;
            summary::summarize(scanner, scanner.text.pos(position(start)), position(start + node.chars), slot.0, slot.1)?
        } else {
            Self::composed(counts, scanner, (node, start, context), slot)?.map_or(Span::Deep, Span::Exact)
        };
        if let Some(kind) = node.remember(Entry::Parse(context, slot, span)) {
            counts.evictions[kind] += 1;
        }
        Ok(node.parse_span(0))
    }

    /// The summaries of NODE's children as one, the first child entered as
    /// SLOT says and each next one as the one before leaves it: exact for
    /// SLOT's count, which every child's was chosen for.
    fn composed<T: Text>(counts: &mut Stats, scanner: &mut Scanner<'_, T>, (node, start, context): (&mut Node, usize, u8),
                         slot: Slot) -> R<Option<Summary>> {
        let (mut at, mut entry, mut whole) = (start, slot, None::<Summary>);
        for child in &mut node.children {
            let chars = child.chars;
            let Span::Exact(next) = Self::span(counts, scanner, (child, at, context), entry.0, entry.1)? else { return Ok(None) };
            let Some((after, joined)) = Self::joined(counts, whole, next, entry, at - start) else { return Ok(None) };
            (entry, whole) = (after, Some(joined));
            at += chars;
        }
        Ok(whole.map(|whole| match slot.1 {
            Some(levels) => whole.exact_for(levels),
            None => whole,
        }))
    }

    /// WHOLE, the summary of a node's children before the one at OFFSET in
    /// it, joined with that child's, NEXT, entered in ENTRY: the slot the
    /// child after it is entered in, and the summary of them all.
    fn joined(counts: &mut Stats, whole: Option<Summary>, next: &Summary, entry: Slot, offset: usize) -> Option<(Slot, Summary)> {
        let after = (next.exit(), match entry.1 {
            Some(open) => Some(next.levels_after(open)?),
            None => None,
        });
        let whole = match whole {
            None => next.clone(),
            Some(so_far) => {
                counts.composed += 1;
                summary::compose(&so_far, next, u32::try_from(offset).ok()?)?
            }
        };
        Some((after, whole))
    }

    /// `parse-partial-sexp` from FROM to TO (character positions) or the
    /// first delimiter reaching TARGET, starting in STATE: what the scanner
    /// gives, reading the leaves FROM and TO are in, and those of a run of
    /// unsafe ends between. From a leaf whose scan leaves a state that is
    /// not `resumable` it scans to TO. False, with STATE as it was, where
    /// the summaries do not serve it: no leaf with a safe start and end
    /// lies between, or STATE or the state after FROM's leaf is not
    /// `resumable`. A poll stops it with STATE as it was.
    pub(crate) fn parse<T: Text>(&mut self, scanner: &mut Scanner<'_, T>, chars: usize, context: Context,
                                 (from, to, target): (i64, i64, i64), state: &mut ParseState) -> R<bool> {
        let context = self.prepare(chars, context);
        let bit = 1 << context;
        if target == i64::MIN {
            self.ready_parse(scanner, context, (chars, from, to))?;
        }
        let mut carried = state.clone();
        let mut at = offset(from);
        loop {
            let pending = if target == i64::MIN { None } else {
                self.ready_target(scanner, context, at, offset(to))?
            };
            let Self { root: Some(root), stats, .. } = self else { unreachable!("built above") };
            let limit = pending.unwrap_or_else(|| locate(root, offset((to - 1).max(from)), bit).0);
            if at == offset(from) {
                at = safe_end(root, at, bit).0;
                if limit <= at {
                    stats.declined[Decline::Short as usize] += 1;
                    return Ok(false);
                }
                // Only the first scan resumes as GNU does from Lisp's list.
                let resumed = resumable(state) && {
                    scanner.scan_sexps_forward(&mut carried, scanner.text.pos(from), position(at), target, false, 0)?;
                    resumable(&carried)
                };
                if !resumed {
                    stats.declined[Decline::Unresumable as usize] += 1;
                    return Ok(false);
                }
            }
            let Some(next) = Self::cross((root, stats), scanner, context, &mut carried, (at, limit), target)? else { break };
            if next < limit || pending.is_none() {
                summary::scan(scanner, &mut carried, position(next), to, target)?;
                break;
            }
            at = next;
        }
        *state = carried;
        self.stats.served += 1;
        Ok(true)
    }

    /// A depth stop might be right at FROM. Cut only a few leaves ahead
    /// on a cold scan, but use the entire checked range on a warm one.
    fn ready_target<T: Text>(&mut self, scanner: &Scanner<'_, T>, context: u8, from: usize, to: usize) -> R<Option<usize>> {
        if scanner.text.stop_uncounted() { return Err(super::scan::Halt::Poll); }
        self.ready(scanner, context, (from, to.min(from + super::forward::READY * self.leaf)));
        Ok(self.pending(context, from).map(|p| p.start).filter(|&start| start < to))
    }

    /// Cross checked leaves until the scanner reaches TARGET (None) or
    /// must continue from the returned offset. Only a scan supplies a
    /// final state, including location and the starts of the last levels.
    fn cross<T: Text>((root, stats): (&mut Node, &mut Stats), scanner: &mut Scanner<'_, T>, context: u8,
                      carried: &mut ParseState, (mut at, limit): (usize, usize), target: i64) -> R<Option<usize>> {
        loop {
            // At the entry depth there is no stop until a delimiter
            // returns to it. This also catches a stop exactly at a cut.
            if carried.depth == target && carried.mindepth != carried.maxdepth {
                return Ok(None);
            }
            at = Self::applied((root, stats), scanner, context, carried, (at, limit), target)?;
            if at == limit { return Ok(Some(at)); }
            // Scan a possible hit, or a run of unsafe cuts, directly.
            let (next, leaves) = safe_end(root, at, 1 << context);
            if next > limit { return Ok(Some(at)); }
            let mut across = carried.clone();
            summary::scan(scanner, &mut across, position(at), position(next), target)?;
            if !resumable(&across) { return Ok(Some(at)); }
            stats.plain_leaves += leaves;
            (*carried, at) = (across, next);
        }
    }

    /// CARRIED carried across the nodes from offset FROM to TO, each node's
    /// summary made where it has none: where it stopped, before a leaf with
    /// no summary that carries it.
    fn applied<T: Text>((root, stats): (&mut Node, &mut Stats), scanner: &mut Scanner<'_, T>, context: u8,
                        carried: &mut ParseState, (from, to): (usize, usize), target: i64) -> R<usize> {
        let mut polled = None;
        // After a poll the fold descends through what is left: it reads nothing.
        let at = Self::fold(root, 0, (from, to), &mut |node, start| {
            if polled.is_some() {
                return false;
            }
            // A list scan can leave every cut checked with no parse
            // summaries. Avoid building a whole subtree to find a stop
            // in its first leaf. Grow the lookahead with the range crossed.
            if target != i64::MIN && node.chars > (start - from).max(super::forward::READY * super::LEAF) {
                return false;
            }
            let levels = u32::try_from(carried.levelstarts.len()).ok();
            match Self::span(stats, scanner, (node, start, context), Key::of(carried), levels) {
                Ok(Span::Exact(span)) => !span.may_reach(carried.depth, target) && summary::apply(carried, span, position(start)),
                Ok(Span::Deep) => false,
                Err(halt) => {
                    polled = Some(halt);
                    false
                }
            }
        });
        polled.map_or(Ok(at), Err)
    }

    /// `parse`, and under `romacs-syntax-summaries-check` (CHECK) the
    /// scanner's parse too: their difference as an error. STATE changes
    /// only once both are done, so a poll in either leaves it as it was.
    pub(crate) fn parse_checked<T: Text>(&mut self, scanner: &mut Scanner<'_, T>, chars: usize, context: Context,
                                         (from, to, target): (i64, i64, i64), state: &mut ParseState, check: bool) -> R<Result<bool, String>> {
        let mut parsed = state.clone();
        let summarized = self.parse(scanner, chars, context, (from, to, target), &mut parsed)?;
        if summarized && check {
            let mut plain = state.clone();
            scanner.scan_sexps_forward(&mut plain, scanner.text.pos(from), to, target, false, 0)?;
            if plain != parsed {
                return Ok(Err(format!("romacs-syntax-summaries-check: {from}..{to} target {target}: summaries {parsed:?}, scanner {plain:?}")));
            }
        }
        *state = parsed;
        Ok(Ok(summarized))
    }

    /// Make the leaves a served parse of FROM..TO in a text of CHARS reads
    /// ready for context slot CONTEXT. Parses come back over the whole text
    /// (`syntax-ppss`, font-lock): a fresh tree is cut and checked whole, as
    /// the cost of the first one that reads a part of the text worth that,
    /// not leaf by leaf as later ones reach them. A cut tree checks a
    /// context's leaf ends over the parse's own range, as one of a small
    /// part of a fresh text does: a second context must not check every
    /// leaf, nor a short parse of 1 GB cut it all.
    fn ready_parse<T: Text>(&mut self, scanner: &Scanner<'_, T>, context: u8, (chars, from, to): (usize, i64, i64)) -> R<()> {
        let read = (offset(from), offset(to.max(from)));
        let whole = !self.cut_whole && chars <= (WHOLE * (read.1 - read.0)).max(WHOLE_LEAVES * self.leaf);
        if whole {
            self.cut_fresh(scanner, context)?;
        }
        self.ready(scanner, context, if whole { (0, chars) } else { read });
        self.cut_whole |= whole;
        Ok(())
    }
}
