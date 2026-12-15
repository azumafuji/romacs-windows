//! Order-statistic relative-offset B-tree for sorted document positions,
//! augmented with a monoid [`Summary`] for O(log N) structural queries.
//!
//! Each entry stores its gap from the preceding entry's position, so shifting
//! every entry after an edit point adjusts a single gap and its O(log N)
//! ancestor sums without scanning or cloning the sequence.
#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::ops::Range;

const MIN_DEGREE: usize = 16;
const MAX_DEGREE: usize = 32;

/// Associative monoid summary over tree values `V`.
///
/// The default `()` incurs zero storage and zero runtime work for callers
/// that only need position-based indexing.
pub(crate) trait Summary<V>: Copy + Default {
    fn leaf(val: &V) -> Self;
    fn combine(a: Self, b: Self) -> Self;
}

impl<V> Summary<V> for () {
    #[inline]
    fn leaf(_val: &V) -> Self {}
    #[inline]
    fn combine((): Self, (): Self) -> Self {}
}

/// Sorted non-decreasing positions with attached values, stored by relative
/// gaps in a height-balanced split/join B-tree with monoid summaries `M`.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub(crate) struct OffsetTree<V, M = ()> {
    root: Option<Node<V, M>>,
}

impl<V, M> Default for OffsetTree<V, M> {
    fn default() -> Self { Self { root: None } }
}

#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
enum Node<V, M> {
    Leaf { sum: usize, summary: M, gaps: Vec<usize>, vals: Vec<V> },
    Internal { height: u8, count: usize, sum: usize, summary: M, children: Vec<Node<V, M>> },
}

#[inline]
fn fold_vals<V, M: Summary<V>>(vals: &[V]) -> M {
    vals.iter().fold(M::default(), |acc, v| M::combine(acc, M::leaf(v)))
}

#[inline]
fn fold_nodes<V, M: Summary<V>>(children: &[Node<V, M>]) -> M {
    children.iter().fold(M::default(), |acc, c| M::combine(acc, c.summary()))
}

impl<V, M: Summary<V>> Node<V, M> {
    fn height(&self) -> u8 {
        match self { Self::Leaf { .. } => 0, Self::Internal { height, .. } => *height }
    }
    fn count(&self) -> usize {
        match self { Self::Leaf { gaps, .. } => gaps.len(), Self::Internal { count, .. } => *count }
    }
    fn sum(&self) -> usize {
        match self { Self::Leaf { sum, .. } | Self::Internal { sum, .. } => *sum }
    }
    fn summary(&self) -> M {
        match self { Self::Leaf { summary, .. } | Self::Internal { summary, .. } => *summary }
    }
    fn len(&self) -> usize {
        match self { Self::Leaf { gaps, .. } => gaps.len(), Self::Internal { children, .. } => children.len() }
    }

    fn leaf(gaps: Vec<usize>, vals: Vec<V>) -> Self {
        let sum = gaps.iter().sum();
        let summary = fold_vals(&vals);
        Self::Leaf { sum, summary, gaps, vals }
    }

    fn internal(children: Vec<Self>) -> Self {
        let height = children.first().map_or(1, |c| c.height() + 1);
        let count = children.iter().map(Self::count).sum();
        let sum = children.iter().map(Self::sum).sum();
        let summary = fold_nodes(&children);
        Self::Internal { height, count, sum, summary, children }
    }

    fn first_gap(&self) -> usize {
        let mut cur = self;
        loop {
            match cur {
                Self::Leaf { gaps, .. } => return gaps.first().copied().unwrap_or(0),
                Self::Internal { children, .. } => {
                    let Some(first) = children.first() else { return 0 };
                    cur = first;
                }
            }
        }
    }

    fn mutate_gap(&mut self, mut idx: usize, f: impl FnOnce(usize) -> usize) -> Option<(usize, usize)> {
        match self {
            Self::Leaf { sum, gaps, .. } => {
                let g = gaps.get_mut(idx)?;
                let old = *g;
                let new = f(old);
                *g = new;
                *sum = *sum - old + new;
                Some((old, new))
            }
            Self::Internal { sum, children, .. } => {
                for child in children {
                    let c = child.count();
                    if idx < c {
                        let (old, new) = child.mutate_gap(idx, f)?;
                        *sum = *sum - old + new;
                        return Some((old, new));
                    }
                    idx -= c;
                }
                None
            }
        }
    }

    fn set_first_gap(&mut self, new_gap: usize) {
        let _ = self.mutate_gap(0, |_| new_gap);
    }

    fn adjust_gap(&mut self, idx: usize, sub: usize, add: usize) {
        let _ = self.mutate_gap(idx, |old| old - sub + add);
    }

    fn set_gap(&mut self, idx: usize, new_gap: usize) {
        let _ = self.mutate_gap(idx, |_| new_gap);
    }

    fn replace_entry(&mut self, mut idx: usize, new_gap: usize, new_val: V) -> Option<(usize, V)> {
        match self {
            Self::Leaf { sum, summary, gaps, vals } => {
                let g = gaps.get_mut(idx)?;
                let old_gap = *g;
                *g = new_gap;
                *sum = *sum - old_gap + new_gap;
                let old_val = std::mem::replace(&mut vals[idx], new_val);
                *summary = fold_vals(vals);
                Some((old_gap, old_val))
            }
            Self::Internal { sum, summary, children, .. } => {
                for child in children.iter_mut() {
                    let c = child.count();
                    if idx < c {
                        let (old_gap, old_val) = child.replace_entry(idx, new_gap, new_val)?;
                        *sum = *sum - old_gap + new_gap;
                        *summary = fold_nodes(children);
                        return Some((old_gap, old_val));
                    }
                    idx -= c;
                }
                None
            }
        }
    }

    fn collect_vals(self, out: &mut Vec<V>) {
        match self {
            Self::Leaf { vals, .. } => out.extend(vals),
            Self::Internal { children, .. } => children.into_iter().for_each(|c| c.collect_vals(out)),
        }
    }

    fn find_prev_where<'a>(
        &'a self,
        base_idx: usize,
        base_pos: usize,
        before_idx: usize,
        pred: &impl Fn(M) -> bool,
        leaf_pred: &impl Fn(&V) -> bool,
    ) -> Option<(usize, usize, &'a V)> {
        if before_idx <= base_idx || !pred(self.summary()) {
            return None;
        }
        match self {
            Self::Leaf { gaps, vals, .. } => {
                let limit = (before_idx - base_idx).min(vals.len());
                for i in (0..limit).rev() {
                    if leaf_pred(&vals[i]) {
                        let pos = base_pos + gaps[..=i].iter().sum::<usize>();
                        return Some((base_idx + i, pos, &vals[i]));
                    }
                }
                None
            }
            Self::Internal { children, .. } => {
                let (mut end, mut acc_idx, mut acc_pos) = (0, base_idx, base_pos);
                for child in children {
                    if acc_idx >= before_idx {
                        break;
                    }
                    acc_idx += child.count();
                    acc_pos += child.sum();
                    end += 1;
                }
                for child in children[..end].iter().rev() {
                    acc_idx -= child.count();
                    acc_pos -= child.sum();
                    if pred(child.summary())
                        && let Some(hit) = child.find_prev_where(acc_idx, acc_pos, before_idx, pred, leaf_pred)
                    {
                        return Some(hit);
                    }
                }
                None
            }
        }
    }

    fn find_next_where<'a>(
        &'a self,
        base_idx: usize,
        base_pos: usize,
        min_idx: usize,
        pred: &impl Fn(M) -> bool,
        leaf_pred: &impl Fn(&V) -> bool,
    ) -> Option<(usize, usize, &'a V)> {
        if min_idx >= base_idx + self.count() || !pred(self.summary()) {
            return None;
        }
        match self {
            Self::Leaf { gaps, vals, .. } => {
                let start = min_idx.saturating_sub(base_idx);
                let mut pos = base_pos + gaps[..start].iter().sum::<usize>();
                for (offset, (&g, v)) in gaps[start..].iter().zip(&vals[start..]).enumerate() {
                    pos += g;
                    if leaf_pred(v) {
                        return Some((base_idx + start + offset, pos, v));
                    }
                }
                None
            }
            Self::Internal { children, .. } => {
                let (mut cur_idx, mut cur_pos) = (base_idx, base_pos);
                for child in children {
                    let next_idx = cur_idx + child.count();
                    if next_idx > min_idx
                        && pred(child.summary())
                        && let Some(hit) = child.find_next_where(cur_idx, cur_pos, min_idx, pred, leaf_pred)
                    {
                        return Some(hit);
                    }
                    cur_idx = next_idx;
                    cur_pos += child.sum();
                }
                None
            }
        }
    }

    fn for_each_in_range(
        &self,
        base_idx: usize,
        base_pos: usize,
        start_pos: usize,
        end_pos: usize,
        f: &mut impl FnMut(usize, usize, &V) -> bool,
    ) -> bool {
        if base_pos >= end_pos {
            return false;
        }
        if base_pos + self.sum() < start_pos {
            return true;
        }
        match self {
            Self::Leaf { gaps, vals, .. } => {
                let mut pos = base_pos;
                for (i, (&g, v)) in gaps.iter().zip(vals).enumerate() {
                    pos += g;
                    if pos >= end_pos {
                        return false;
                    }
                    if pos >= start_pos && !f(base_idx + i, pos, v) {
                        return false;
                    }
                }
                true
            }
            Self::Internal { children, .. } => {
                let (mut cur_idx, mut cur_pos) = (base_idx, base_pos);
                for child in children {
                    if cur_pos >= end_pos {
                        return false;
                    }
                    let next_pos = cur_pos + child.sum();
                    if next_pos >= start_pos
                        && !child.for_each_in_range(cur_idx, cur_pos, start_pos, end_pos, f)
                    {
                        return false;
                    }
                    cur_idx += child.count();
                    cur_pos = next_pos;
                }
                true
            }
        }
    }
}

impl<V, M: Summary<V>> OffsetTree<V, M> {
    /// Build a balanced tree in O(N) from entries sorted non-decreasing by
    /// their absolute position.
    pub(crate) fn from_sorted(items: impl IntoIterator<Item = (usize, V)>) -> Self {
        let mut prev = 0;
        let gaps: Vec<(usize, V)> = items
            .into_iter()
            .map(|(pos, val)| {
                let gap = pos - prev;
                prev = pos;
                (gap, val)
            })
            .collect();
        Self { root: from_gaps(gaps) }
    }

    pub(crate) fn len(&self) -> usize {
        self.root.as_ref().map_or(0, Node::count)
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool { self.root.is_none() }

    #[cfg(test)]
    pub(crate) fn summary(&self) -> M { self.root.as_ref().map_or_else(M::default, Node::summary) }

    /// Absolute position of entry `idx`, in O(log N).
    pub(crate) fn get_pos(&self, idx: usize) -> Option<usize> {
        self.get(idx).map(|(pos, _)| pos)
    }

    /// Absolute position and value reference of entry `idx`, in O(log N).
    pub(crate) fn get(&self, mut idx: usize) -> Option<(usize, &V)> {
        let mut cur = self.root.as_ref()?;
        if idx >= cur.count() {
            return None;
        }
        let mut acc = 0;
        loop {
            match cur {
                Node::Leaf { gaps, vals, .. } => {
                    return Some((acc + gaps[..=idx].iter().sum::<usize>(), &vals[idx]));
                }
                Node::Internal { children, .. } => {
                    let mut next = None;
                    for child in children {
                        let c = child.count();
                        if idx < c {
                            next = Some(child);
                            break;
                        }
                        idx -= c;
                        acc += child.sum();
                    }
                    cur = next?;
                }
            }
        }
    }

    /// Count of entries with position <= `target`, in O(log N).
    pub(crate) fn partition_point_le(&self, target: usize) -> usize {
        self.partition_point(target, true)
    }

    /// Count of entries with position < `target`, in O(log N).
    pub(crate) fn partition_point_lt(&self, target: usize) -> usize {
        self.partition_point(target, false)
    }

    fn partition_point(&self, target: usize, inclusive: bool) -> usize {
        let Some(mut cur) = self.root.as_ref() else { return 0 };
        let (mut acc_sum, mut acc_count) = (0, 0);
        loop {
            match cur {
                Node::Leaf { gaps, .. } => {
                    for &g in gaps {
                        acc_sum += g;
                        if (inclusive && acc_sum <= target) || (!inclusive && acc_sum < target) {
                            acc_count += 1;
                        } else {
                            break;
                        }
                    }
                    return acc_count;
                }
                Node::Internal { children, .. } => {
                    let mut next = None;
                    for child in children {
                        let next_sum = acc_sum + child.sum();
                        if (inclusive && next_sum <= target) || (!inclusive && next_sum < target) {
                            acc_sum = next_sum;
                            acc_count += child.count();
                        } else {
                            next = Some(child);
                            break;
                        }
                    }
                    let Some(child) = next else { return acc_count };
                    cur = child;
                }
            }
        }
    }

    /// Find the last entry with index `< before_idx` satisfying `leaf_pred`,
    /// pruning subtrees where `pred(summary)` is false, in O(log N).
    pub(crate) fn find_prev_where(
        &self,
        before_idx: usize,
        pred: impl Fn(M) -> bool,
        leaf_pred: impl Fn(&V) -> bool,
    ) -> Option<(usize, usize, &V)> {
        self.root.as_ref()?.find_prev_where(0, 0, before_idx, &pred, &leaf_pred)
    }

    /// Find the first entry with index `> after_idx` satisfying `leaf_pred`,
    /// pruning subtrees where `pred(summary)` is false, in O(log N).
    pub(crate) fn find_next_where(
        &self,
        after_idx: usize,
        pred: impl Fn(M) -> bool,
        leaf_pred: impl Fn(&V) -> bool,
    ) -> Option<(usize, usize, &V)> {
        let min_idx = after_idx.checked_add(1)?;
        self.root.as_ref()?.find_next_where(0, 0, min_idx, &pred, &leaf_pred)
    }

    /// Visit entries with `start_pos <= pos < end_pos` in ascending order in
    /// O(log N + k), stopping early if `f` returns `false`.
    pub(crate) fn for_each_in_range(
        &self,
        start_pos: usize,
        end_pos: usize,
        mut f: impl FnMut(usize, usize, &V) -> bool,
    ) {
        if start_pos < end_pos
            && let Some(root) = self.root.as_ref()
        {
            let _ = root.for_each_in_range(0, 0, start_pos, end_pos, &mut f);
        }
    }

    /// Remove entries with `start < pos <= end` and shift entries with
    /// `pos > end` by `inserted - (end - start)`.
    pub(crate) fn edit_remove_and_shift(&mut self, start: usize, end: usize, inserted: usize) {
        let lo = self.partition_point_le(start);
        let hi = self.partition_point_le(end);
        if lo == hi {
            if let Some(root) = &mut self.root
                && lo < root.count()
            {
                root.adjust_gap(lo, end - start, inserted);
            }
            return;
        }
        let Some(root) = self.root.take() else { return };
        let (left, mid_right) = split_at_index(root, lo);
        let (mid, right) = mid_right.map_or((None, None), |n| split_at_index(n, hi - lo));
        let left_sum = left.as_ref().map_or(0, Node::sum);
        let mid_sum = mid.as_ref().map_or(0, Node::sum);
        let right = right.map(|mut r| {
            let new_pos_hi = left_sum + mid_sum + r.first_gap() - end + start + inserted;
            r.set_first_gap(new_pos_hi - left_sum);
            r
        });
        self.root = join_opt(left, right);
    }

    /// Clamp entries with `start < pos < end` to `start + inserted` and shift
    /// entries with `pos >= end` by `inserted - (end - start)`.
    pub(crate) fn edit_clamp_and_shift(&mut self, start: usize, end: usize, inserted: usize) {
        if start >= end {
            if inserted > 0 {
                let idx = self.partition_point_lt(start);
                if let Some(root) = &mut self.root
                    && idx < root.count()
                {
                    root.adjust_gap(idx, 0, inserted);
                }
            }
            return;
        }
        let lo = self.partition_point_le(start);
        let hi = self.partition_point_lt(end);
        if lo == hi {
            if let Some(root) = &mut self.root
                && lo < root.count()
            {
                root.adjust_gap(lo, end - start, inserted);
            }
            return;
        }
        let prev_pos = lo.checked_sub(1).and_then(|i| self.get_pos(i)).unwrap_or(0);
        let old_pos_hi = self.get_pos(hi);
        let Some(root) = &mut self.root else { return };
        root.set_gap(lo, start + inserted - prev_pos);
        for i in (lo + 1)..hi {
            root.set_gap(i, 0);
        }
        if let Some(pos_hi) = old_pos_hi {
            root.set_gap(hi, pos_hi - end);
        }
    }

    /// Replace entries in index `range` with `new_items` (ascending absolute
    /// positions), keeping every following entry at its existing position.
    pub(crate) fn replace_range(&mut self, range: Range<usize>, new_items: Vec<(usize, V)>) -> Vec<V> {
        let remove_len = range.end.saturating_sub(range.start);
        if remove_len == 0 && new_items.is_empty() {
            return Vec::new();
        }
        if remove_len == new_items.len() && remove_len <= 8 {
            return self.replace_in_place(range, new_items);
        }
        let Some(root) = self.root.take() else {
            self.root = Self::from_sorted(new_items).root;
            return Vec::new();
        };
        let (left, mid_right) = split_at_index(root, range.start);
        let (mid, right) = mid_right.map_or((None, None), |n| split_at_index(n, remove_len));
        let left_sum = left.as_ref().map_or(0, Node::sum);
        let mid_sum = mid.as_ref().map_or(0, Node::sum);
        let mut removed = Vec::with_capacity(remove_len);
        if let Some(m) = mid {
            m.collect_vals(&mut removed);
        }
        let mut prev = left_sum;
        let new_gaps: Vec<(usize, V)> = new_items
            .into_iter()
            .map(|(pos, val)| {
                let gap = pos - prev;
                prev = pos;
                (gap, val)
            })
            .collect();
        let new_mid = from_gaps(new_gaps);
        let right = right.map(|mut r| {
            let old_pos_hi = left_sum + mid_sum + r.first_gap();
            r.set_first_gap(old_pos_hi - prev);
            r
        });
        self.root = join_opt(join_opt(left, new_mid), right);
        removed
    }

    fn replace_in_place(&mut self, range: Range<usize>, new_items: Vec<(usize, V)>) -> Vec<V> {
        let prev_pos = range.start.checked_sub(1).and_then(|i| self.get_pos(i)).unwrap_or(0);
        let old_pos_after = self.get_pos(range.end);
        let Some(root) = &mut self.root else { return Vec::new() };
        let mut removed = Vec::with_capacity(new_items.len());
        let mut prev = prev_pos;
        for (offset, (pos, val)) in new_items.into_iter().enumerate() {
            if let Some((_, old_val)) = root.replace_entry(range.start + offset, pos - prev, val) {
                removed.push(old_val);
            }
            prev = pos;
        }
        if let Some(pos_after) = old_pos_after {
            root.set_gap(range.end, pos_after - prev);
        }
        removed
    }

    #[cfg(test)]
    pub(crate) fn to_vec(&self) -> Vec<(usize, V)>
    where
        V: Clone,
    {
        let mut out = Vec::with_capacity(self.len());
        let mut acc = 0;
        if let Some(root) = &self.root {
            collect_pairs(root, &mut acc, &mut out);
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn positions(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.len());
        let mut acc = 0;
        if let Some(root) = &self.root {
            collect_positions(root, &mut acc, &mut out);
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn assert_invariants(&self)
    where
        M: PartialEq + std::fmt::Debug,
    {
        if let Some(root) = &self.root {
            check_node(root, true);
        }
    }
}

fn from_gaps<V, M: Summary<V>>(items: Vec<(usize, V)>) -> Option<Node<V, M>> {
    if items.is_empty() {
        return None;
    }
    let mut nodes = build_leaves(items);
    while nodes.len() > 1 {
        nodes = build_internals(nodes);
    }
    nodes.pop()
}

fn build_leaves<V, M: Summary<V>>(items: Vec<(usize, V)>) -> Vec<Node<V, M>> {
    let mut leaves = Vec::with_capacity(items.len().div_ceil(MAX_DEGREE));
    let mut iter = items.into_iter();
    loop {
        let (mut gaps, mut vals) = (Vec::with_capacity(MAX_DEGREE), Vec::with_capacity(MAX_DEGREE));
        for (g, v) in iter.by_ref().take(MAX_DEGREE) {
            gaps.push(g);
            vals.push(v);
        }
        if gaps.is_empty() {
            break;
        }
        leaves.push(Node::leaf(gaps, vals));
    }
    rebalance_tail(&mut leaves);
    leaves
}

fn build_internals<V, M: Summary<V>>(nodes: Vec<Node<V, M>>) -> Vec<Node<V, M>> {
    let mut parents = Vec::with_capacity(nodes.len().div_ceil(MAX_DEGREE));
    let mut iter = nodes.into_iter();
    loop {
        let children: Vec<Node<V, M>> = iter.by_ref().take(MAX_DEGREE).collect();
        if children.is_empty() {
            break;
        }
        parents.push(Node::internal(children));
    }
    rebalance_tail(&mut parents);
    parents
}

fn rebalance_tail<V, M: Summary<V>>(nodes: &mut Vec<Node<V, M>>) {
    if nodes.len() >= 2
        && nodes.last().is_some_and(|n| n.len() < MIN_DEGREE)
        && let (Some(right), Some(left)) = (nodes.pop(), nodes.pop())
    {
        let (a, extra) = combine_same_height(left, right);
        nodes.push(a);
        if let Some(b) = extra {
            nodes.push(b);
        }
    }
}

fn join_opt<V, M: Summary<V>>(left: Option<Node<V, M>>, right: Option<Node<V, M>>) -> Option<Node<V, M>> {
    match (left, right) {
        (Some(a), Some(b)) => Some(join(a, b)),
        (a, None) => a,
        (None, b) => b,
    }
}

fn join<V, M: Summary<V>>(left: Node<V, M>, right: Node<V, M>) -> Node<V, M> {
    let (a, extra) = match left.height().cmp(&right.height()) {
        Ordering::Equal => combine_same_height(left, right),
        Ordering::Greater => push_right(left, right),
        Ordering::Less => push_left(left, right),
    };
    match extra {
        Some(b) => Node::internal(vec![a, b]),
        None => a,
    }
}

fn push_right<V, M: Summary<V>>(left: Node<V, M>, right: Node<V, M>) -> (Node<V, M>, Option<Node<V, M>>) {
    let Node::Internal { mut children, .. } = left else { return combine_same_height(left, right) };
    let Some(last) = children.pop() else { return (right, None) };
    let (a, extra) = if last.height() == right.height() {
        combine_same_height(last, right)
    } else {
        push_right(last, right)
    };
    children.push(a);
    if let Some(b) = extra {
        children.push(b);
    }
    split_if_overfull(children)
}

fn push_left<V, M: Summary<V>>(left: Node<V, M>, right: Node<V, M>) -> (Node<V, M>, Option<Node<V, M>>) {
    let Node::Internal { mut children, .. } = right else { return combine_same_height(left, right) };
    if children.is_empty() {
        return (left, None);
    }
    let first = children.remove(0);
    let (a, extra) = if first.height() == left.height() {
        combine_same_height(left, first)
    } else {
        push_left(left, first)
    };
    if let Some(b) = extra {
        children.insert(0, b);
    }
    children.insert(0, a);
    split_if_overfull(children)
}

fn split_if_overfull<V, M: Summary<V>>(mut children: Vec<Node<V, M>>) -> (Node<V, M>, Option<Node<V, M>>) {
    if children.len() <= MAX_DEGREE {
        return (Node::internal(children), None);
    }
    let right_children = children.split_off(children.len() / 2);
    (Node::internal(children), Some(Node::internal(right_children)))
}

fn combine_same_height<V, M: Summary<V>>(left: Node<V, M>, right: Node<V, M>) -> (Node<V, M>, Option<Node<V, M>>) {
    match (left, right) {
        (Node::Leaf { gaps: mut lg, vals: mut lv, .. }, Node::Leaf { gaps: mut rg, vals: mut rv, .. }) => {
            let total = lg.len() + rg.len();
            if total <= MAX_DEGREE {
                lg.extend(rg);
                lv.extend(rv);
                return (Node::leaf(lg, lv), None);
            }
            let mid = total / 2;
            if lg.len() < mid {
                let take = mid - lg.len();
                lg.extend(rg.drain(..take));
                lv.extend(rv.drain(..take));
            } else if lg.len() > mid {
                let (mut mg, mut mv) = (lg.split_off(mid), lv.split_off(mid));
                mg.extend(rg);
                mv.extend(rv);
                (rg, rv) = (mg, mv);
            }
            (Node::leaf(lg, lv), Some(Node::leaf(rg, rv)))
        }
        (Node::Internal { children: mut lch, .. }, Node::Internal { children: mut rch, .. }) => {
            let total = lch.len() + rch.len();
            if total <= MAX_DEGREE {
                lch.extend(rch);
                return (Node::internal(lch), None);
            }
            let mid = total / 2;
            if lch.len() < mid {
                let take = mid - lch.len();
                lch.extend(rch.drain(..take));
            } else if lch.len() > mid {
                let mut moved = lch.split_off(mid);
                moved.extend(rch);
                rch = moved;
            }
            (Node::internal(lch), Some(Node::internal(rch)))
        }
        (a, b) => (a, Some(b)),
    }
}

type SplitPair<V, M> = (Option<Node<V, M>>, Option<Node<V, M>>);

fn split_at_index<V, M: Summary<V>>(node: Node<V, M>, mut idx: usize) -> SplitPair<V, M> {
    if idx == 0 {
        return (None, Some(node));
    }
    if idx >= node.count() {
        return (Some(node), None);
    }
    match node {
        Node::Leaf { mut gaps, mut vals, .. } => {
            let (rg, rv) = (gaps.split_off(idx), vals.split_off(idx));
            (Some(Node::leaf(gaps, vals)), Some(Node::leaf(rg, rv)))
        }
        Node::Internal { mut children, .. } => {
            let mut pos = 0;
            for (i, child) in children.iter().enumerate() {
                let c = child.count();
                if idx < c {
                    pos = i;
                    break;
                }
                idx -= c;
            }
            let right_children = children.split_off(pos + 1);
            let Some(mid) = children.pop() else {
                return (None, collapse_children(right_children));
            };
            let (mid_l, mid_r) = split_at_index(mid, idx);
            (join_opt(collapse_children(children), mid_l), join_opt(mid_r, collapse_children(right_children)))
        }
    }
}

fn collapse_children<V, M: Summary<V>>(mut children: Vec<Node<V, M>>) -> Option<Node<V, M>> {
    match children.len() {
        0 => None,
        1 => children.pop(),
        _ => Some(Node::internal(children)),
    }
}

#[cfg(test)]
fn collect_pairs<V: Clone, M>(node: &Node<V, M>, acc: &mut usize, out: &mut Vec<(usize, V)>) {
    match node {
        Node::Leaf { gaps, vals, .. } => {
            for (&g, v) in gaps.iter().zip(vals) {
                *acc += g;
                out.push((*acc, v.clone()));
            }
        }
        Node::Internal { children, .. } => children.iter().for_each(|c| collect_pairs(c, acc, out)),
    }
}

#[cfg(test)]
fn collect_positions<V, M>(node: &Node<V, M>, acc: &mut usize, out: &mut Vec<usize>) {
    match node {
        Node::Leaf { gaps, .. } => {
            for &g in gaps {
                *acc += g;
                out.push(*acc);
            }
        }
        Node::Internal { children, .. } => children.iter().for_each(|c| collect_positions(c, acc, out)),
    }
}

#[cfg(test)]
fn check_node<V, M: Summary<V> + PartialEq + std::fmt::Debug>(node: &Node<V, M>, is_root: bool) -> (u8, usize, usize, M) {
    match node {
        Node::Leaf { sum, summary, gaps, vals } => {
            assert_eq!(gaps.len(), vals.len());
            assert!(gaps.len() <= MAX_DEGREE);
            assert!(if is_root { !gaps.is_empty() } else { gaps.len() >= MIN_DEGREE });
            let actual_sum: usize = gaps.iter().sum();
            let actual_summary = fold_vals(vals);
            assert_eq!(*sum, actual_sum);
            assert_eq!(*summary, actual_summary);
            (0, gaps.len(), actual_sum, actual_summary)
        }
        Node::Internal { height, count, sum, summary, children } => {
            assert!(children.len() <= MAX_DEGREE);
            assert!(if is_root { children.len() >= 2 } else { children.len() >= MIN_DEGREE });
            let (mut total_c, mut total_s, mut total_m) = (0, 0, M::default());
            for child in children {
                let (ch, cc, cs, cm) = check_node(child, false);
                assert_eq!(ch + 1, *height);
                total_c += cc;
                total_s += cs;
                total_m = M::combine(total_m, cm);
            }
            assert_eq!(*count, total_c);
            assert_eq!(*sum, total_s);
            assert_eq!(*summary, total_m);
            (*height, total_c, total_s, total_m)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn randomized_starts_and_defs_match_vec_model() {
        let mut tree: OffsetTree<u32> = OffsetTree::from_sorted((0..2000u16).map(|i| (usize::from(i) * 10, u32::from(i))));
        let mut model: Vec<(usize, u32)> = (0..2000u16).map(|i| (usize::from(i) * 10, u32::from(i))).collect();
        tree.assert_invariants();
        assert_eq!(tree.to_vec(), model);
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |m: usize| -> usize {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % (m.max(1) as u64)).unwrap_or(0)
        };
        let mut next_id: u32 = 10_000;
        for step in 0..600 {
            let max_pos = model.last().map_or(50, |(p, _)| *p + 50);
            match next(4) {
                0 => {
                    let (start, inserted) = (next(max_pos + 1), next(200));
                    let end = start + next(200);
                    tree.edit_remove_and_shift(start, end, inserted);
                    model.retain(|(p, _)| *p <= start || *p > end);
                    for (p, _) in &mut model { if *p > end { *p = *p - end + start + inserted; } }
                }
                1 => {
                    let start = if !model.is_empty() && next(3) == 0 { model[next(model.len())].0 } else { next(max_pos + 1) };
                    let (end, inserted) = (if next(3) == 0 { start } else { start + next(200) }, next(200));
                    tree.edit_clamp_and_shift(start, end, inserted);
                    for (p, _) in &mut model {
                        if *p >= end { *p = *p - end + start + inserted; } else if *p > start { *p = start + inserted; }
                    }
                }
                2 => {
                    let n = model.len();
                    let lo = next(n + 1);
                    let hi = (lo + next(40)).min(n);
                    let prev_pos = lo.checked_sub(1).map_or(0, |i| model[i].0);
                    let upper = if hi < n { model[hi].0 } else { prev_pos + 500 };
                    let (mut cur, mut new_items) = (prev_pos, Vec::new());
                    for _ in 0..next(40) {
                        let span = upper.saturating_sub(cur);
                        cur += if span == 0 { 0 } else { next((span / 4).max(1) + 1).min(span) };
                        next_id += 1;
                        new_items.push((cur, next_id));
                    }
                    let got = tree.replace_range(lo..hi, new_items.clone());
                    let exp: Vec<u32> = model.splice(lo..hi, new_items).map(|(_, v)| v).collect();
                    assert_eq!(got, exp, "step {step}");
                }
                _ => {
                    let q = next(max_pos + 10);
                    assert_eq!(tree.partition_point_le(q), model.partition_point(|(p, _)| *p <= q));
                    assert_eq!(tree.partition_point_lt(q), model.partition_point(|(p, _)| *p < q));
                    if !model.is_empty() {
                        let idx = next(model.len());
                        assert_eq!(tree.get(idx), Some((model[idx].0, &model[idx].1)));
                    }
                    assert_eq!(tree.get_pos(model.len()), None);
                }
            }
            tree.assert_invariants();
            assert_eq!(tree.to_vec(), model, "step {step}");
        }
    }

    #[test]
    fn pure_insertion_at_exact_offsets_and_duplicates() {
        let mut tree: OffsetTree<&str> = OffsetTree::from_sorted([(0, "a"), (10, "b"), (10, "c"), (25, "d")]);
        tree.edit_clamp_and_shift(0, 0, 5);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (15, "b"), (15, "c"), (30, "d")]);
        tree.edit_clamp_and_shift(15, 15, 3);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (18, "b"), (18, "c"), (33, "d")]);
        tree.edit_clamp_and_shift(33, 33, 7);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (18, "b"), (18, "c"), (40, "d")]);
        tree.edit_clamp_and_shift(18, 18, 0);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (18, "b"), (18, "c"), (40, "d")]);
        let mut tree2: OffsetTree<&str> = OffsetTree::from_sorted([(18, "s1"), (18, "s2"), (22, "m1"), (22, "m2"), (40, "e1"), (40, "e2")]);
        tree2.edit_clamp_and_shift(18, 40, 4);
        tree2.assert_invariants();
        assert_eq!(tree2.to_vec(), vec![(18, "s1"), (18, "s2"), (22, "m1"), (22, "m2"), (22, "e1"), (22, "e2")]);
    }
}
