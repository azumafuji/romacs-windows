//! The forward syntax summaries of a text (`crate::syntax_summary`), kept in
//! a tree beside it: leaves of about a leaf's characters ([`LEAF`]) under
//! a B-tree, each node holding its span's summary for the keys it was
//! entered in, and for the level counts where the span closes past the
//! bottom level or reaches GNU's cap. A parse over many leaves scans only
//! its two partial ends and applies O(log n) summaries between. An edit
//! changes the leaves it touches and the nodes above them, nothing else:
//! every position a summary holds is relative to its node, and a split or
//! a removal stays inside the edited path. A forward list scan folds the
//! same tree at leaf boundaries (`forward`).
//!
//! Summaries read the text, the syntax table and `comment-end-can-be-escaped'
//! and nothing else (scan_sexps_forward's inputs), so each is valid for one
//! [`Context`]. The index keeps up to [`CONTEXTS`] of them, the one least
//! recently used replaced first, and each entry names its context: a switch
//! to a known one forgets nothing. A context's char-table write count is
//! decided in one place, `prepare`; when it moved, that context's entries
//! go. Where `syntax-table' properties are honoured, summaries read them as
//! the scanner does, and a change of the property drops the summaries of
//! the leaves it touches (`TextBody::sync_syntax_properties`).
//!
//! One partition of leaves serves every context, cut where scans reach
//! (`partition`): a new tree is one raw leaf, and a scan cuts the leaves it
//! reads from it. A leaf prefers to end where both scanners can stop and
//! resume exactly, which each context checks with its own table when a
//! scan reaches the leaf: a summary under a context needs that context's
//! check. An edit or a property change leaves an end unchecked by all; the
//! first check moves a cut after a possible split token at most a leaf's
//! length on, and only a cut no context has checked moves. A cut with no
//! such place stays unsafe for that context.
//!
//! It holds no Lisp value: a derived cache, neither a root nor visited by
//! the collector, and a copy of a text starts without one.
use crate::syntax_scan::{self as scan, ParseState, R, Scanner, Text};
use crate::syntax_summary::{self as summary, Key, Span, Summary};
use crate::syntax_summary::lists::{self as list_summary, Exact, Excursion, Mode};
use crate::syntax_summary::lists::backward::{BwdExact, BwdExcursion, BwdKey, BwdMode};

/// Identities shared by every buffer's syntax scanner. A switch of buffers
/// must neither revive an old defun start nor join an unrelated leaf read.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct ScanIds {
    defun_epoch: u64,
    last_suspension: u64,
}

impl ScanIds {
    pub(crate) fn defun_start(&self, cached: Option<(u64, scan::DefunStart)>) -> Option<scan::DefunStart> {
        cached.filter(|&(owner, _)| owner == self.defun_epoch).map(|(_, start)| start)
    }

    pub(crate) fn stamp_defun(&mut self, start: scan::DefunStart) -> (u64, scan::DefunStart) {
        self.defun_epoch += 1;
        (self.defun_epoch, start)
    }

    /// The next id is reserved only if this run stores a new leaf read.
    pub(crate) fn suspension(&self, saved: Option<i64>, max_id: u64) -> Suspension {
        Suspension {
            resumed: saved.and_then(|id| u64::try_from(id).ok()),
            fresh: self.last_suspension.checked_add(1).filter(|&id| id <= max_id),
            stored: false,
        }
    }

    pub(crate) fn settle(&mut self, suspension: Suspension) {
        if let Some(id) = suspension.fresh.filter(|_| suspension.stored) {
            self.last_suspension = id;
        }
    }
}

/// A parse without a depth stop covering at least one part in this many
/// of a fresh text cuts it into leaves.
const WHOLE: usize = 16;
/// Without a depth stop even a short served parse cuts all of a text of
/// this many leaves or fewer (1 MB), about 1.1 instructions a character.
const WHOLE_LEAVES: usize = 1024;

/// Characters in a leaf the index cuts; a leaf grown past twice this splits.
pub(crate) const LEAF: usize = 1024;
/// Children a node holds before it splits.
const FANOUT: usize = 16;
/// Slots for the entries a node keeps, of every context and kind, the
/// least recently used given up first. A parse key whose span closes past
/// the bottom level can take two, general and exact.
const KEYS: usize = 8;
/// Contexts an index keeps entries for, and their slots.
pub(crate) const CONTEXTS: usize = 4;
const SLOTS: [u8; CONTEXTS] = [0, 1, 2, 3];
/// A bit for each context slot.
const EVERY: u8 = (1 << CONTEXTS) - 1;
/// What a node keeps a summary under: the key its span is entered in, and
/// the count of open levels the summary is exact for, or none for the
/// general one.
type Slot = (Key, Option<u32>);

/// What a node keeps, under the context slot it was made in: a parse
/// summary, or a forward list span's excursion or exact summary, none
/// where the span has none (`forward`).
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
enum Entry {
    Parse(u8, Slot, Span),
    Excursion(u8, Mode, Option<Excursion>),
    Exact(u8, list_summary::Key, Option<Exact>),
    BwdExcursion(u8, BwdMode, Option<BwdExcursion>),
    BwdExact(u8, BwdKey, Option<BwdExact>),
}
impl Entry {
    fn context(&self) -> u8 {
        match self {
            Self::Parse(context, ..)
            | Self::Excursion(context, ..)
            | Self::Exact(context, ..)
            | Self::BwdExcursion(context, ..)
            | Self::BwdExact(context, ..) => *context,
        }
    }
    /// Its kind, as `Stats::evictions` counts them.
    fn kind(&self) -> usize {
        match self {
            Self::Parse(..) => 0,
            Self::Exact(..) | Self::BwdExact(..) => 1,
            Self::Excursion(..) | Self::BwdExcursion(..) => 2,
        }
    }
}

/// What summaries depend on besides the text: the syntax table, by its
/// serial (`Vm::char_table_serial`) and its and its parents' versions
/// (`Vm::char_table_versions`: a write to any of them renews it),
/// `comment-end-can-be-escaped', and whether `syntax-table' properties are
/// honoured. All but the writes name it; the writes say whether what was
/// kept under it still holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct Context {
    pub table: u64,
    pub writes: u64,
    /// Changing a descriptor through an alias leaves the table version unchanged.
    pub descriptor_writes: u64,
    /// Independent `(char_table_writes, syntax_cons_writes)` when `properties` is true.
    pub prop_writes: (u64, u64),
    pub escaped_ends: bool,
    pub properties: bool,
}

/// A leaf (no children) or an inner node of the tree.
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
struct Node {
    chars: usize,
    /// Its entries, the one used last first.
    spans: Vec<Entry>,
    /// The context slots that have not checked the end of a leaf below (a
    /// leaf: its own), a bit each.
    unchecked: u8,
    /// A leaf's: the context slots that found no safe cut close enough to
    /// move its end to.
    unsafe_ends: u8,
    /// A leaf not cut yet (`partition`): it serves no scan and no context
    /// checks it, until a scan that reaches it cuts it.
    raw: bool,
    children: Vec<Node>,
}

impl Node {
    fn leaf(chars: usize) -> Self {
        Self { chars, unchecked: EVERY, ..Self::default() }
    }
    fn raw(chars: usize) -> Self {
        Self { chars, unchecked: EVERY, unsafe_ends: EVERY, raw: true, ..Self::default() }
    }
    /// A leaf's ends as an edit or a property change leaves them: unchecked
    /// by every context, unsafe while it is raw.
    fn unchecked_again(&mut self) {
        (self.unchecked, self.unsafe_ends) = (EVERY, if self.raw { EVERY } else { 0 });
    }
    fn parse_span(&self, at: usize) -> &Span {
        let Entry::Parse(_, _, span) = &self.spans[at] else { unreachable!("a parse entry") };
        span
    }
    /// The entry at AT, used now: it moves first, where it is then.
    fn hit(&mut self, at: usize) -> usize {
        self.spans[..=at].rotate_right(1);
        0
    }
    /// Keep ENTRY first, giving up the least recently used where every
    /// slot is taken: the kind of the one given up.
    fn remember(&mut self, entry: Entry) -> Option<usize> {
        let evicted = (self.spans.len() >= KEYS).then(|| self.spans.pop().map(|old| old.kind())).flatten();
        self.spans.insert(0, entry);
        evicted
    }
    /// Drop the entries of context slot CONTEXT.
    fn drop_entries(&mut self, context: u8) {
        self.spans.retain(|entry| entry.context() != context);
    }
    /// Drop only backward list summaries on this node.
    fn drop_backward_entries(&mut self) {
        self.spans.retain(|entry| !matches!(entry, Entry::BwdExcursion(..) | Entry::BwdExact(..)));
    }

    fn reset_context(&mut self, slot: u8) {
        self.drop_entries(slot);
        if self.is_leaf() {
            self.unchecked |= 1 << slot;
            if !self.raw { self.unsafe_ends &= !(1 << slot); }
        } else {
            for child in &mut self.children { child.reset_context(slot); }
            self.sum();
        }
    }

    fn is_leaf(&self) -> bool {
        self.children.is_empty()
    }
    /// Recount an inner node's CHARS and UNCHECKED from its children: none
    /// left, it is empty, and its parent drops it.
    fn sum(&mut self) {
        self.chars = self.children.iter().map(|child| child.chars).sum();
        self.unchecked = self.children.iter().fold(0, |mask, child| mask | child.unchecked);
    }
    /// Nodes of at most FANOUT of NODES each, recounted.
    fn group(nodes: Vec<Node>) -> Vec<Node> {
        let mut nodes = nodes.into_iter().peekable();
        let mut groups = Vec::new();
        while nodes.peek().is_some() {
            let mut node = Node { children: nodes.by_ref().take(FANOUT).collect(), ..Node::default() };
            node.sum();
            groups.push(node);
        }
        groups
    }
}

/// Counts of what the index did, for `romacs-syntax-summaries-stats`.
#[derive(Clone, Copy, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Stats {
    /// Parses served, and parses the plain scanner took, by reason.
    pub served: u64,
    pub declined: [u64; Decline::PARSE.len()],
    /// Forward list scan segments (a scan stopped for Lisp counts again when
    /// it goes on) that folded a span, and those that did not, by reason.
    pub list_served: u64,
    pub list_declined: [u64; Decline::COUNT],
    /// Leaf summaries made (a parse's leaf scans, and the leaves a forward
    /// list scan's read recorded), leaves scanned into a state with no
    /// summary applied, summaries composed.
    pub leaf_scans: u64,
    pub plain_leaves: u64,
    pub composed: u64,
    /// Leaf reads a forward list scan's rerun went on with across a stop
    /// for Lisp.
    pub joins: u64,
    /// Spans a forward list scan folded instead of reading them, by kind
    /// (positive excursion, exact entry), and the characters they held.
    pub folds: [u64; 2],
    pub skipped: u64,
    /// Entries given up for a slot, by kind: parse, exact, excursion.
    pub evictions: [u64; 3],
    /// Scans in another context than the last; contexts given up for a new
    /// one; contexts whose char-table write count moved, their entries gone.
    pub switches: u64,
    pub context_evictions: u64,
    pub context_invalidations: u64,
    /// Takes of the property change log that found it a hull.
    pub log_overflows: u64,
}

/// Why a scan took the plain scanner.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Decline {
    /// `romacs-inhibit-syntax-summaries`.
    Inhibited,
    /// STOPBEFORE or COMMENTSTOP.
    Arguments,
    /// Too few leaves between FROM and TO to pay.
    Short,
    /// `syntax-table` properties honoured but not yet propertized past TO;
    /// for a list scan, a leaf it reached that the frontier lies inside.
    Properties,
    /// A state no key resumes as the scan that made it would continue: an
    /// OLDSTATE both in a string and in a comment, or a nested comment an
    /// escaped end used up (`forw_comment` then never ends it).
    Unresumable,
    /// A quit poll stopped the list scan.
    Quit,
}
impl Decline {
    const COUNT: usize = 6;
    pub(crate) const PARSE: [Self; 5] = [Self::Inhibited, Self::Arguments, Self::Short, Self::Properties, Self::Unresumable];
    /// A list scan's: Short, it reached no leaf it could fold.
    pub(crate) const LISTS: [Self; 4] = [Self::Inhibited, Self::Short, Self::Properties, Self::Quit];
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Inhibited => "inhibited",
            Self::Arguments => "arguments",
            Self::Short => "short",
            Self::Properties => "properties",
            Self::Unresumable => "unresumable",
            Self::Quit => "quit",
        }
    }
}

/// Whether a state at a leaf's end is one a key resumes: the scan that
/// made it reads on as one in its key's control state would. Not a
/// `spent` comment, nor a Lisp state both in a comment and in a string,
/// whose stale string GNU's resume keeps.
fn resumable(state: &ParseState) -> bool {
    let spent = state.continuation.is_some_and(|c| c.spent);
    !spent && (state.incomment == 0 || state.instring < 0)
}

/// The character position of character offset AT.
fn position(at: usize) -> i64 {
    crate::coordinates::CharOffset(at).position()
}
/// The character offset of position AT (at least 1).
fn offset(at: i64) -> usize {
    crate::coordinates::CharOffset::from_position(at).expect("a position in the text").0
}

/// A text's summaries: a B-tree over its leaves, absent until a parse
/// needs it.
#[derive(romacs_snapshot::Snapshot)]
pub(crate) struct SyntaxIndex {
    /// Characters in a leaf it cuts.
    leaf: usize,
    root: Option<Node>,
    /// The contexts its entries name, by slot, each with when it was last
    /// used; the slot used last.
    contexts: [Option<(Context, u64)>; CONTEXTS],
    tick: u64,
    current: Option<u8>,
    /// Whether a served parse has cut the whole tree since it was made.
    cut_whole: bool,
    /// A forward list scan's leaf read a stop for Lisp cut, kept for the
    /// scan's rerun (`forward`).
    joining: Option<forward::Joining>,
    /// Whether any leaf has recorded a backward summary needing top-level parse state.
    has_bwd_top_level: bool,
    /// `TextBody::syntax_prop_gen` last watched for mutable `syntax-table` cons properties.
    #[snapshot(fresh)]
    pub(crate) watched_prop_gen: u64,
    pub(crate) stats: Stats,
}
impl Default for SyntaxIndex {
    fn default() -> Self {
        Self { leaf: LEAF, root: None, contexts: Default::default(), tick: 0, current: None,
               cut_whole: false, joining: None, has_bwd_top_level: false, watched_prop_gen: 0, stats: Stats::default() }
    }
}
#[cfg(test)]
impl SyntaxIndex {
    /// A copy with its summaries, which `Clone` does not keep.
    pub(crate) fn clone_for_test(&self) -> Self {
        Self { leaf: self.leaf, root: self.root.clone(), contexts: self.contexts.clone(), tick: self.tick, current: self.current,
               cut_whole: self.cut_whole, joining: self.joining.clone(), has_bwd_top_level: self.has_bwd_top_level,
               watched_prop_gen: self.watched_prop_gen, stats: self.stats }
    }
}
impl Clone for SyntaxIndex {
    /// A copy of a text starts without summaries, as a cache does.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl SyntaxIndex {
    /// Whether a parse of CHARS characters is long enough to serve.
    pub(crate) fn pays(chars: i64) -> bool {
        usize::try_from(chars).is_ok_and(|chars| chars >= 4 * LEAF)
    }

    /// The slot of CONTEXT, and a tree over CHARS characters: the one place
    /// that decides what kept entries hold. A context whose write count moved loses its entries; a
    /// new one takes a free slot or the least recently used one's.
    fn prepare(&mut self, chars: usize, context: Context) -> u8 {
        let same = |kept: &Context| kept.table == context.table && kept.escaped_ends == context.escaped_ends
            && kept.properties == context.properties;
        let kept = |slot: u8| self.contexts[usize::from(slot)].as_ref();
        let found = SLOTS.into_iter().find(|&slot| kept(slot).is_some_and(|(kept, _)| same(kept)));
        let slot = match found {
            Some(slot) if kept(slot).is_some_and(|(kept, _)| kept == &context) => slot,
            Some(slot) => {
                self.stats.context_invalidations += 1;
                self.reset_context(slot);
                slot
            }
            None => {
                let slot = SLOTS.into_iter().min_by_key(|&slot| kept(slot).map_or(0, |(_, used)| *used + 1)).unwrap_or(0);
                if kept(slot).is_some() {
                    self.stats.context_evictions += 1;
                    self.reset_context(slot);
                }
                slot
            }
        };
        self.tick += 1;
        self.contexts[usize::from(slot)] = Some((context, self.tick));
        if self.current.is_some_and(|current| current != slot) {
            self.stats.switches += 1;
        }
        self.current = Some(slot);
        if self.root.as_ref().is_none_or(|root| root.chars != chars) {
            // Cut where scans reach (`partition`), not all at once.
            self.root = Some(Node::raw(chars));
            self.cut_whole = false;
        }
        slot
    }

    /// Context slot SLOT keeps nothing: its entries go, and every leaf end
    /// is unchecked for it.
    fn reset_context(&mut self, slot: u8) {
        self.joining = None;
        if let Some(root) = &mut self.root {
            root.reset_context(slot);
        }
    }

    /// Leaves of up to LEAF characters over CHARS.
    fn cut(leaf: usize, chars: usize) -> Vec<Node> {
        (0..chars).step_by(leaf).map(|at| Node::leaf(leaf.min(chars - at))).collect()
    }
    /// A tree over LEAVES.
    fn build(mut level: Vec<Node>) -> Node {
        if level.is_empty() {
            return Node::leaf(0);
        }
        while level.len() > 1 {
            level = Node::group(level);
        }
        level.pop().expect("a root")
    }

    /// The text's characters START..END (offsets) became INSERTED
    /// characters.
    pub(crate) fn edit(&mut self, start: usize, end: usize, inserted: usize) {
        self.joining = None;
        let Some(root) = &mut self.root else { return };
        if end > root.chars || start > end {
            // A text the index does not describe: the next parse cuts it anew.
            self.root = None;
            return;
        }
        let total = root.chars;
        let leaf = self.leaf;
        let was_leaf = root.is_leaf();
        edit_node(root, 0, &Edit { start, end, inserted, at_end: start == total }, leaf);
        if root.children.len() > FANOUT {
            let children = std::mem::take(&mut root.children);
            *root = Self::build(Node::group(children));
        } else if !was_leaf && root.is_leaf() {
            // Every leaf went with the text.
            *root = Node::leaf(0);
        } else if root.is_leaf() && !root.raw && root.chars > 2 * leaf {
            *root = Self::build(Self::cut(leaf, root.chars));
        }
        self.uncheck_before(start);
        self.invalidate_after(start + inserted);
    }

    /// The `syntax-table` property of the characters START..END changed:
    /// the leaves holding them lose their summaries.
    pub(crate) fn touch(&mut self, start: usize, end: usize) {
        if self.joining.as_ref().is_some_and(|joining| joining.touched_by((start, end))) {
            self.joining = None;
        }
        let Some(root) = &mut self.root else { return };
        if start < end && end <= root.chars {
            touch_node(root, 0, start, end);
        }
        self.uncheck_before(start);
        self.invalidate_after(end);
    }

    /// Drop backward summaries on the leaf immediately following offset AT
    /// (and any leaf starting within two characters of AT), leaving forward
    /// parse and forward list summaries untouched.
    fn invalidate_after(&mut self, at: usize) {
        let Some(root) = &mut self.root else { return };
        if at < root.chars {
            drop_backward_path(root, at);
        }
        if at + 2 < root.chars {
            let (start, chars, _) = locate(root, at, 0);
            let next = start + chars;
            if next < root.chars && at + 2 >= next {
                drop_backward_path(root, next);
            }
        }
    }

    /// The leaf ending at START, whose end pairs its last character with
    /// the one at START, checks its end again.
    fn uncheck_before(&mut self, start: usize) {
        if let Some(root) = &mut self.root && start > 0 && start <= root.chars {
            update(root, start - 1, false, &mut |leaf| leaf.unchecked = EVERY);
        }
    }

    /// Every summary goes and every leaf end is checked again.
    /// Drop the leaf read kept for a list scan's rerun, if any: whether
    /// there was one.
    pub(crate) fn forget_kept_read(&mut self) -> bool {
        self.joining.take().is_some()
    }

    pub(crate) fn forget(&mut self) {
        self.joining = None;
        self.has_bwd_top_level = false;
        if let Some(root) = &mut self.root {
            forget(root);
        }
    }

    /// Visit nodes in order, descending where the caller cannot cross
    /// under that node. Stop at the first leaf it cannot cross.
    fn fold(node: &mut Node, start: usize, (from, to): (usize, usize),
            visit: &mut impl FnMut(&mut Node, usize) -> bool) -> usize {
        let end = start + node.chars;
        if from <= start && end <= to {
            if visit(node, start) {
                return end;
            }
            if node.is_leaf() {
                return start;
            }
        }
        let mut at = start;
        for child in &mut node.children {
            let child_end = at + child.chars;
            if from < child_end && at < to {
                let reached = Self::fold(child, at, (from, to), visit);
                if reached < child_end.min(to) {
                    return reached;
                }
            }
            at = child_end;
        }
        end.min(to)
    }

    /// Visit nodes in reverse order over `from..to`, descending where the
    /// caller cannot cross under that node. Stop at the first leaf it cannot cross.
    fn fold_backward(node: &mut Node, start: usize, (from, to): (usize, usize),
                     visit: &mut impl FnMut(&mut Node, usize) -> bool) -> usize {
        let end = start + node.chars;
        if from <= start && end <= to {
            if visit(node, start) { return start; }
            if node.is_leaf() { return end; }
        }
        let mut at = end;
        for child in node.children.iter_mut().rev() {
            let child_start = at - child.chars;
            if from < at && child_start < to {
                let reached = Self::fold_backward(child, child_start, (from, to), visit);
                if reached > child_start.max(from) { return reached; }
            }
            at = child_start;
        }
        start.max(from)
    }

    /// Bytes the index holds, for memory accounting.
    pub(crate) fn storage_bytes(&self) -> usize {
        fn bytes(node: &Node) -> usize {
            size_of::<Node>()
                + node.spans.capacity() * size_of::<Entry>()
                + node.spans.iter().map(|entry| if let Entry::Parse(_, _, Span::Exact(summary)) = entry { summary.opened_bytes() } else { 0 }).sum::<usize>()
                + node.children.iter().map(bytes).sum::<usize>()
                + (node.children.capacity() - node.children.len()) * size_of::<Node>()
        }
        self.root.as_ref().map_or(0, bytes)
    }
    /// For each context slot, the leaves whose end it found unsafe; none
    /// for a slot no context holds.
    pub(crate) fn unsafe_cuts(&self) -> [Option<u64>; CONTEXTS] {
        fn count(node: &Node, bit: u8) -> u64 {
            if node.is_leaf() { u64::from(node.unsafe_ends & bit != 0) } else { node.children.iter().map(|child| count(child, bit)).sum() }
        }
        std::array::from_fn(|slot| self.contexts[slot].as_ref()
            .map(|_| self.root.as_ref().map_or(0, |root| count(root, 1 << slot))))
    }
    /// How many leaves it has cut the text into.
    pub(crate) fn leaves(&self) -> usize {
        fn leaves(node: &Node) -> usize {
            if node.is_leaf() { 1 } else { node.children.iter().map(leaves).sum() }
        }
        self.root.as_ref().map_or(0, leaves)
    }
}

/// An edit of a text: START..END became INSERTED characters, inserted in
/// the leaf holding START, or the last leaf when `AT_END`.
#[derive(Clone, Copy)]
struct Edit {
    start: usize,
    end: usize,
    inserted: usize,
    at_end: bool,
}

/// EDIT applied under NODE, which starts at START: leaves it touches keep
/// what lies outside it, the one at its start gains what it inserted, and
/// each is unchecked and loses its summaries, as does every node above it.
/// Empty leaves go; leaves past twice LEAF and nodes past FANOUT split.
fn edit_node(node: &mut Node, start: usize, edit: &Edit, leaf: usize) {
    let end = start + node.chars;
    if node.is_leaf() {
        let before = edit.start.clamp(start, end) - start;
        let after = end - edit.end.clamp(start, end);
        let receives = (start <= edit.start && edit.start < end) || edit.at_end;
        node.chars = before + after + if receives { edit.inserted } else { 0 };
        node.spans.clear();
        node.unchecked_again();
        return;
    }
    let mut at = start;
    let count = node.children.len();
    let mut touched = false;
    for (i, child) in node.children.iter_mut().enumerate() {
        let child_end = at + child.chars;
        let holds_start = (at <= edit.start && edit.start < child_end) || (edit.at_end && i + 1 == count);
        if holds_start || (at < edit.end && edit.start < child_end) {
            let at_end = edit.at_end && i + 1 == count;
            edit_node(child, at, &Edit { at_end, ..*edit }, leaf);
            touched = true;
        }
        at = child_end;
    }
    if !touched {
        return;
    }
    node.spans.clear();
    // Most edits leave every child as it was in shape: the path is
    // recounted in place, and only one that emptied or outgrew a child
    // rebuilds the list.
    let reshaped = |child: &Node| child.chars == 0 || child.children.len() > FANOUT
        || (child.is_leaf() && !child.raw && child.chars > 2 * leaf);
    if node.children.iter().any(reshaped) {
        reshape(node, leaf);
    }
    node.sum();
}

/// NODE's children with every empty one gone, every grown leaf cut and
/// every grown node split.
fn reshape(node: &mut Node, leaf: usize) {
    let children = std::mem::take(&mut node.children);
    node.children = children.into_iter().filter(|child| child.chars > 0).flat_map(|child| {
        if child.is_leaf() && !child.raw && child.chars > 2 * leaf {
            SyntaxIndex::cut(leaf, child.chars)
        } else if child.children.len() > FANOUT {
            Node::group(child.children)
        } else {
            vec![child]
        }
    }).collect();
}

/// Drop backward list summaries along the path to offset AT under NODE.
fn drop_backward_path(node: &mut Node, at: usize) {
    node.drop_backward_entries();
    if node.is_leaf() {
        return;
    }
    let (last, mut start, mut i) = (node.children.len() - 1, 0, 0);
    while i < last && at >= start + node.children[i].chars {
        start += node.children[i].chars;
        i += 1;
    }
    drop_backward_path(&mut node.children[i], at - start);
}

/// Apply F to the leaf holding offset AT under NODE, then recount the
/// path, dropping its summaries when CLEAR, and remove the leaf if F
/// emptied it (and any node that loses its last child).
fn update(node: &mut Node, at: usize, clear: bool, f: &mut impl FnMut(&mut Node)) {
    if clear {
        node.spans.clear();
    }
    if node.is_leaf() {
        f(node);
        return;
    }
    let (last, mut start, mut i) = (node.children.len() - 1, 0, 0);
    while i < last && at >= start + node.children[i].chars {
        start += node.children[i].chars;
        i += 1;
    }
    update(&mut node.children[i], at - start, clear, f);
    if node.children[i].chars == 0 {
        node.children.remove(i);
    }
    node.sum();
}

/// The leaves holding the characters START..END under NODE (at `NODE_START`)
/// lose their summaries and their checked ends, and so do their ancestors.
fn touch_node(node: &mut Node, node_start: usize, start: usize, end: usize) {
    node.spans.clear();
    if node.is_leaf() {
        node.unchecked_again();
        return;
    }
    let mut at = node_start;
    for child in &mut node.children {
        if at < end && start < at + child.chars {
            touch_node(child, at, start, end);
        }
        at += child.chars;
    }
    node.sum();
}

/// The end of the first leaf at or after the one holding offset AT under
/// ROOT whose end is safe for the context of BIT, and how many leaves that
/// is.
fn safe_end(root: &Node, at: usize, bit: u8) -> (usize, u64) {
    let (mut end, mut leaves) = (at, 0);
    loop {
        let (start, chars, unsafe_end) = locate(root, end, bit);
        (end, leaves) = (start + chars, leaves + 1);
        if !unsafe_end || end >= root.chars {
            return (end, leaves);
        }
    }
}

/// The leaf holding offset AT under ROOT (the last, past the end): its
/// start, characters and whether its end is unsafe for the context of BIT.
fn locate(root: &Node, at: usize, bit: u8) -> (usize, usize, bool) {
    let (mut node, mut start) = (root, 0);
    while !node.is_leaf() {
        let last = node.children.len() - 1;
        let mut i = 0;
        while i < last && at >= start + node.children[i].chars {
            start += node.children[i].chars;
            i += 1;
        }
        node = &node.children[i];
    }
    (start, node.chars, node.unsafe_ends & bit != 0)
}

/// Drop every summary under NODE and uncheck every leaf end.
fn forget(node: &mut Node) {
    node.spans.clear();
    if node.is_leaf() {
        node.unchecked_again();
    } else {
        node.children.iter_mut().for_each(forget);
        node.sum();
    }
}

mod backward;
mod forward;
pub(crate) use forward::Suspension;
mod parse;
mod partition;

#[cfg(test)]
mod parse_tests;
#[cfg(test)]
mod forward_tests;
#[cfg(test)]
mod list_tests;
