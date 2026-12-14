//! Order-statistic relative-offset B-tree for sorted document positions.
//!
//! Each entry stores its gap from the preceding entry's position, so shifting
//! every entry after an edit point adjusts a single gap and its O(log N)
//! ancestor sums without scanning or cloning the sequence.
use std::cmp::Ordering;
use std::ops::Range;

const MIN_DEGREE: usize = 16;
const MAX_DEGREE: usize = 32;

/// Sorted non-decreasing positions with attached values, stored by relative
/// gaps in a height-balanced split/join B-tree.
#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
pub(super) struct OffsetTree<V> {
    root: Option<Node<V>>,
}

impl<V> Default for OffsetTree<V> {
    fn default() -> Self {
        Self { root: None }
    }
}

#[derive(Clone, Debug, romacs_snapshot::Snapshot)]
enum Node<V> {
    Leaf {
        sum: usize,
        gaps: Vec<usize>,
        vals: Vec<V>,
    },
    Internal {
        height: u8,
        count: usize,
        sum: usize,
        children: Vec<Node<V>>,
    },
}

impl<V> Node<V> {
    fn height(&self) -> u8 {
        match self {
            Self::Leaf { .. } => 0,
            Self::Internal { height, .. } => *height,
        }
    }

    fn count(&self) -> usize {
        match self {
            Self::Leaf { gaps, .. } => gaps.len(),
            Self::Internal { count, .. } => *count,
        }
    }

    fn sum(&self) -> usize {
        match self {
            Self::Leaf { sum, .. } | Self::Internal { sum, .. } => *sum,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Leaf { gaps, .. } => gaps.len(),
            Self::Internal { children, .. } => children.len(),
        }
    }

    fn leaf(gaps: Vec<usize>, vals: Vec<V>) -> Self {
        let sum = gaps.iter().sum();
        Self::Leaf { sum, gaps, vals }
    }

    fn internal(children: Vec<Self>) -> Self {
        let height = children.first().map_or(1, |c| c.height() + 1);
        let count = children.iter().map(Self::count).sum();
        let sum = children.iter().map(Self::sum).sum();
        Self::Internal { height, count, sum, children }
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

    fn set_first_gap(&mut self, new_gap: usize) -> usize {
        match self {
            Self::Leaf { sum, gaps, .. } => {
                let Some(first) = gaps.first_mut() else { return 0 };
                let old = *first;
                *first = new_gap;
                *sum = *sum - old + new_gap;
                old
            }
            Self::Internal { sum, children, .. } => {
                let Some(first) = children.first_mut() else { return 0 };
                let old = first.set_first_gap(new_gap);
                *sum = *sum - old + new_gap;
                old
            }
        }
    }

    fn adjust_gap(&mut self, mut idx: usize, sub: usize, add: usize) {
        match self {
            Self::Leaf { sum, gaps, .. } => {
                if let Some(g) = gaps.get_mut(idx) {
                    *g = *g - sub + add;
                    *sum = *sum - sub + add;
                }
            }
            Self::Internal { sum, children, .. } => {
                for child in children {
                    let c = child.count();
                    if idx < c {
                        child.adjust_gap(idx, sub, add);
                        *sum = *sum - sub + add;
                        return;
                    }
                    idx -= c;
                }
            }
        }
    }

    fn set_gap(&mut self, mut idx: usize, new_gap: usize) -> usize {
        match self {
            Self::Leaf { sum, gaps, .. } => {
                let Some(g) = gaps.get_mut(idx) else { return 0 };
                let old = *g;
                *g = new_gap;
                *sum = *sum - old + new_gap;
                old
            }
            Self::Internal { sum, children, .. } => {
                for child in children {
                    let c = child.count();
                    if idx < c {
                        let old = child.set_gap(idx, new_gap);
                        *sum = *sum - old + new_gap;
                        return old;
                    }
                    idx -= c;
                }
                0
            }
        }
    }

    fn replace_entry(&mut self, mut idx: usize, new_gap: usize, new_val: V) -> Option<(usize, V)> {
        match self {
            Self::Leaf { sum, gaps, vals } => {
                let g = gaps.get_mut(idx)?;
                let old_gap = *g;
                *g = new_gap;
                *sum = *sum - old_gap + new_gap;
                let old_val = std::mem::replace(&mut vals[idx], new_val);
                Some((old_gap, old_val))
            }
            Self::Internal { sum, children, .. } => {
                for child in children {
                    let c = child.count();
                    if idx < c {
                        let (old_gap, old_val) = child.replace_entry(idx, new_gap, new_val)?;
                        *sum = *sum - old_gap + new_gap;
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
            Self::Internal { children, .. } => {
                for child in children {
                    child.collect_vals(out);
                }
            }
        }
    }
}

impl<V> OffsetTree<V> {
    /// Build a balanced tree in O(N) from entries sorted non-decreasing by
    /// their absolute position.
    pub(super) fn from_sorted(items: impl IntoIterator<Item = (usize, V)>) -> Self {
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

    pub(super) fn len(&self) -> usize {
        self.root.as_ref().map_or(0, Node::count)
    }

    /// Absolute position of entry IDX, in O(log N).
    pub(super) fn get_pos(&self, mut idx: usize) -> Option<usize> {
        let mut cur = self.root.as_ref()?;
        if idx >= cur.count() {
            return None;
        }
        let mut acc = 0;
        loop {
            match cur {
                Node::Leaf { gaps, .. } => {
                    return Some(acc + gaps[..=idx].iter().sum::<usize>());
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

    /// Count of entries with position <= TARGET, in O(log N).
    pub(super) fn partition_point_le(&self, target: usize) -> usize {
        self.partition_point(target, true)
    }

    /// Count of entries with position < TARGET, in O(log N).
    pub(super) fn partition_point_lt(&self, target: usize) -> usize {
        self.partition_point(target, false)
    }

    fn partition_point(&self, target: usize, inclusive: bool) -> usize {
        let Some(mut cur) = self.root.as_ref() else { return 0 };
        let mut acc_sum = 0;
        let mut acc_count = 0;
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

    /// Remove entries with `start < pos <= end` and shift entries with
    /// `pos > end` by `inserted - (end - start)`.
    pub(super) fn edit_remove_and_shift(&mut self, start: usize, end: usize, inserted: usize) {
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
        let (mid, right) = match mid_right {
            Some(node) => split_at_index(node, hi - lo),
            None => (None, None),
        };
        let left_sum = left.as_ref().map_or(0, Node::sum);
        let mid_sum = mid.as_ref().map_or(0, Node::sum);
        let right = right.map(|mut r| {
            let old_pos_hi = left_sum + mid_sum + r.first_gap();
            let new_pos_hi = old_pos_hi - end + start + inserted;
            r.set_first_gap(new_pos_hi - left_sum);
            r
        });
        self.root = join_opt(left, right);
    }

    /// Clamp entries with `start < pos < end` to `start + inserted` and shift
    /// entries with `pos >= end` by `inserted - (end - start)`.
    pub(super) fn edit_clamp_and_shift(&mut self, start: usize, end: usize, inserted: usize) {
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
        let new_end = start + inserted;
        let prev_pos = lo.checked_sub(1).and_then(|i| self.get_pos(i)).unwrap_or(0);
        let old_pos_hi = self.get_pos(hi);
        let Some(root) = &mut self.root else { return };
        root.set_gap(lo, new_end - prev_pos);
        for i in (lo + 1)..hi {
            root.set_gap(i, 0);
        }
        if let Some(pos_hi) = old_pos_hi {
            root.set_gap(hi, pos_hi - end);
        }
    }

    /// Replace entries in index RANGE with `new_items` (given as ascending
    /// absolute positions), keeping every following entry at its existing
    /// absolute position, and return the removed values.
    pub(super) fn replace_range(&mut self, range: Range<usize>, new_items: Vec<(usize, V)>) -> Vec<V> {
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
        let (mid, right) = match mid_right {
            Some(node) => split_at_index(node, remove_len),
            None => (None, None),
        };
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
    pub(super) fn to_vec(&self) -> Vec<(usize, V)>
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
    pub(super) fn positions(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.len());
        let mut acc = 0;
        if let Some(root) = &self.root {
            collect_positions(root, &mut acc, &mut out);
        }
        out
    }
}

fn from_gaps<V>(items: Vec<(usize, V)>) -> Option<Node<V>> {
    if items.is_empty() {
        return None;
    }
    let mut nodes = build_leaves(items);
    while nodes.len() > 1 {
        nodes = build_internals(nodes);
    }
    nodes.pop()
}

fn build_leaves<V>(items: Vec<(usize, V)>) -> Vec<Node<V>> {
    let mut leaves = Vec::with_capacity(items.len().div_ceil(MAX_DEGREE));
    let mut iter = items.into_iter();
    loop {
        let mut gaps = Vec::with_capacity(MAX_DEGREE);
        let mut vals = Vec::with_capacity(MAX_DEGREE);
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

fn build_internals<V>(nodes: Vec<Node<V>>) -> Vec<Node<V>> {
    let mut parents = Vec::with_capacity(nodes.len().div_ceil(MAX_DEGREE));
    let mut iter = nodes.into_iter();
    loop {
        let children: Vec<Node<V>> = iter.by_ref().take(MAX_DEGREE).collect();
        if children.is_empty() {
            break;
        }
        parents.push(Node::internal(children));
    }
    rebalance_tail(&mut parents);
    parents
}

fn rebalance_tail<V>(nodes: &mut Vec<Node<V>>) {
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

fn join_opt<V>(left: Option<Node<V>>, right: Option<Node<V>>) -> Option<Node<V>> {
    match (left, right) {
        (Some(a), Some(b)) => Some(join(a, b)),
        (a, None) => a,
        (None, b) => b,
    }
}

fn join<V>(left: Node<V>, right: Node<V>) -> Node<V> {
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

fn push_right<V>(left: Node<V>, right: Node<V>) -> (Node<V>, Option<Node<V>>) {
    let Node::Internal { height, mut count, mut sum, mut children } = left else {
        return combine_same_height(left, right);
    };
    let Some(last) = children.pop() else {
        return (right, None);
    };
    count -= last.count();
    sum -= last.sum();
    let (a, extra) = if last.height() == right.height() {
        combine_same_height(last, right)
    } else {
        push_right(last, right)
    };
    count += a.count();
    sum += a.sum();
    children.push(a);
    if let Some(b) = extra {
        count += b.count();
        sum += b.sum();
        children.push(b);
    }
    split_if_overfull(height, count, sum, children)
}

fn push_left<V>(left: Node<V>, right: Node<V>) -> (Node<V>, Option<Node<V>>) {
    let Node::Internal { height, mut count, mut sum, mut children } = right else {
        return combine_same_height(left, right);
    };
    if children.is_empty() {
        return (left, None);
    }
    let first = children.remove(0);
    count -= first.count();
    sum -= first.sum();
    let (a, extra) = if first.height() == left.height() {
        combine_same_height(left, first)
    } else {
        push_left(left, first)
    };
    if let Some(b) = extra {
        count += b.count();
        sum += b.sum();
        children.insert(0, b);
    }
    count += a.count();
    sum += a.sum();
    children.insert(0, a);
    split_if_overfull(height, count, sum, children)
}

fn split_if_overfull<V>(
    height: u8,
    count: usize,
    sum: usize,
    mut children: Vec<Node<V>>,
) -> (Node<V>, Option<Node<V>>) {
    if children.len() <= MAX_DEGREE {
        return (Node::Internal { height, count, sum, children }, None);
    }
    let mid = children.len() / 2;
    let right_children = children.split_off(mid);
    let right_count: usize = right_children.iter().map(Node::count).sum();
    let right_sum: usize = right_children.iter().map(Node::sum).sum();
    let left = Node::Internal { height, count: count - right_count, sum: sum - right_sum, children };
    let right = Node::Internal { height, count: right_count, sum: right_sum, children: right_children };
    (left, Some(right))
}

fn combine_same_height<V>(left: Node<V>, right: Node<V>) -> (Node<V>, Option<Node<V>>) {
    match (left, right) {
        (
            Node::Leaf { sum: ls, gaps: lg, vals: lv },
            Node::Leaf { sum: rs, gaps: rg, vals: rv },
        ) => combine_leaves(ls, lg, lv, rs, rg, rv),
        (
            Node::Internal { height, count: lc, sum: ls, children: lch },
            Node::Internal { count: rc, sum: rs, children: rch, .. },
        ) => combine_internals(height, lc, ls, lch, rc, rs, rch),
        (a, b) => (a, Some(b)),
    }
}

fn combine_leaves<V>(
    mut ls: usize,
    mut lg: Vec<usize>,
    mut lv: Vec<V>,
    mut rs: usize,
    mut rg: Vec<usize>,
    mut rv: Vec<V>,
) -> (Node<V>, Option<Node<V>>) {
    let total = lg.len() + rg.len();
    if total <= MAX_DEGREE {
        lg.extend(rg);
        lv.extend(rv);
        return (Node::Leaf { sum: ls + rs, gaps: lg, vals: lv }, None);
    }
    let mid = total / 2;
    if lg.len() < mid {
        let take = mid - lg.len();
        let moved_sum: usize = rg[..take].iter().sum();
        lg.extend(rg.drain(..take));
        lv.extend(rv.drain(..take));
        ls += moved_sum;
        rs -= moved_sum;
    } else if lg.len() > mid {
        let mut mg = lg.split_off(mid);
        let mut mv = lv.split_off(mid);
        let moved_sum: usize = mg.iter().sum();
        mg.extend(rg);
        mv.extend(rv);
        rg = mg;
        rv = mv;
        ls -= moved_sum;
        rs += moved_sum;
    }
    (Node::Leaf { sum: ls, gaps: lg, vals: lv }, Some(Node::Leaf { sum: rs, gaps: rg, vals: rv }))
}

fn combine_internals<V>(
    height: u8,
    mut lc: usize,
    mut ls: usize,
    mut lch: Vec<Node<V>>,
    mut rc: usize,
    mut rs: usize,
    mut rch: Vec<Node<V>>,
) -> (Node<V>, Option<Node<V>>) {
    let total = lch.len() + rch.len();
    if total <= MAX_DEGREE {
        lch.extend(rch);
        return (Node::Internal { height, count: lc + rc, sum: ls + rs, children: lch }, None);
    }
    let mid = total / 2;
    if lch.len() < mid {
        let take = mid - lch.len();
        let moved_c: usize = rch[..take].iter().map(Node::count).sum();
        let moved_s: usize = rch[..take].iter().map(Node::sum).sum();
        lch.extend(rch.drain(..take));
        lc += moved_c;
        ls += moved_s;
        rc -= moved_c;
        rs -= moved_s;
    } else if lch.len() > mid {
        let mut moved = lch.split_off(mid);
        let moved_c: usize = moved.iter().map(Node::count).sum();
        let moved_s: usize = moved.iter().map(Node::sum).sum();
        moved.extend(rch);
        rch = moved;
        lc -= moved_c;
        ls -= moved_s;
        rc += moved_c;
        rs += moved_s;
    }
    (
        Node::Internal { height, count: lc, sum: ls, children: lch },
        Some(Node::Internal { height, count: rc, sum: rs, children: rch }),
    )
}

fn split_at_index<V>(node: Node<V>, mut idx: usize) -> (Option<Node<V>>, Option<Node<V>>) {
    if idx == 0 {
        return (None, Some(node));
    }
    if idx >= node.count() {
        return (Some(node), None);
    }
    match node {
        Node::Leaf { mut gaps, mut vals, .. } => {
            let rg = gaps.split_off(idx);
            let rv = vals.split_off(idx);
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

fn collapse_children<V>(mut children: Vec<Node<V>>) -> Option<Node<V>> {
    match children.len() {
        0 => None,
        1 => children.pop(),
        _ => Some(Node::internal(children)),
    }
}

#[cfg(test)]
fn collect_pairs<V: Clone>(node: &Node<V>, acc: &mut usize, out: &mut Vec<(usize, V)>) {
    match node {
        Node::Leaf { gaps, vals, .. } => {
            for (&g, v) in gaps.iter().zip(vals) {
                *acc += g;
                out.push((*acc, v.clone()));
            }
        }
        Node::Internal { children, .. } => {
            for child in children {
                collect_pairs(child, acc, out);
            }
        }
    }
}

#[cfg(test)]
fn collect_positions<V>(node: &Node<V>, acc: &mut usize, out: &mut Vec<usize>) {
    match node {
        Node::Leaf { gaps, .. } => {
            for &g in gaps {
                *acc += g;
                out.push(*acc);
            }
        }
        Node::Internal { children, .. } => {
            for child in children {
                collect_positions(child, acc, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_node<V>(node: &Node<V>, is_root: bool) -> (u8, usize, usize) {
        match node {
            Node::Leaf { sum, gaps, vals } => {
                assert_eq!(gaps.len(), vals.len());
                assert!(gaps.len() <= MAX_DEGREE);
                assert!(if is_root { !gaps.is_empty() } else { gaps.len() >= MIN_DEGREE });
                let actual_sum: usize = gaps.iter().sum();
                assert_eq!(*sum, actual_sum);
                (0, gaps.len(), actual_sum)
            }
            Node::Internal { height, count, sum, children } => {
                assert!(children.len() <= MAX_DEGREE);
                assert!(if is_root { children.len() >= 2 } else { children.len() >= MIN_DEGREE });
                let mut total_c = 0;
                let mut total_s = 0;
                for child in children {
                    let (ch, cc, cs) = check_node(child, false);
                    assert_eq!(ch + 1, *height);
                    total_c += cc;
                    total_s += cs;
                }
                assert_eq!(*count, total_c);
                assert_eq!(*sum, total_s);
                (*height, total_c, total_s)
            }
        }
    }

    fn assert_valid<V>(tree: &OffsetTree<V>) {
        if let Some(root) = &tree.root {
            check_node(root, true);
        }
    }

    #[test]
    fn randomized_starts_and_defs_match_vec_model() {
        let mut tree: OffsetTree<u32> = OffsetTree::from_sorted((0..2000u16).map(|i| (usize::from(i) * 10, u32::from(i))));
        let mut model: Vec<(usize, u32)> = (0..2000u16).map(|i| (usize::from(i) * 10, u32::from(i))).collect();
        assert_valid(&tree);
        assert_eq!(tree.to_vec(), model);

        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |m: usize| -> usize {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % (m.max(1) as u64)).unwrap_or(0)
        };

        let mut next_id: u32 = 10_000;
        for step in 0..800 {
            let max_pos = model.last().map_or(50, |(p, _)| *p + 50);
            match next(4) {
                0 => {
                    // edit_remove_and_shift
                    let start = next(max_pos + 1);
                    let end = start + next(200);
                    let inserted = next(200);
                    let new_end = start + inserted;
                    tree.edit_remove_and_shift(start, end, inserted);
                    model.retain(|(p, _)| *p <= start || *p > end);
                    for (p, _) in &mut model {
                        if *p > end {
                            *p = *p - end + new_end;
                        }
                    }
                }
                1 => {
                    // edit_clamp_and_shift, including pure insertions at exact entry offsets.
                    let start = if !model.is_empty() && next(3) == 0 {
                        model[next(model.len())].0
                    } else {
                        next(max_pos + 1)
                    };
                    let end = if next(3) == 0 { start } else { start + next(200) };
                    let inserted = next(200);
                    let new_end = start + inserted;
                    tree.edit_clamp_and_shift(start, end, inserted);
                    for (p, _) in &mut model {
                        if *p >= end {
                            *p = *p - end + new_end;
                        } else if *p > start {
                            *p = new_end;
                        }
                    }
                }
                2 => {
                    // replace_range
                    let n = model.len();
                    let lo = next(n + 1);
                    let hi = (lo + next(40)).min(n);
                    let prev_pos = lo.checked_sub(1).map_or(0, |i| model[i].0);
                    let upper = if hi < n { model[hi].0 } else { prev_pos + 500 };
                    let add_count = next(40);
                    let mut new_items = Vec::with_capacity(add_count);
                    let mut cur = prev_pos;
                    for _ in 0..add_count {
                        let span = upper.saturating_sub(cur);
                        let delta = if span == 0 { 0 } else { next((span / 4).max(1) + 1).min(span) };
                        cur += delta;
                        next_id += 1;
                        new_items.push((cur, next_id));
                    }
                    let got_removed = tree.replace_range(lo..hi, new_items.clone());
                    let exp_removed: Vec<u32> = model.splice(lo..hi, new_items).map(|(_, v)| v).collect();
                    assert_eq!(got_removed, exp_removed, "step {step}");
                }
                _ => {
                    // Query checks
                    let q = next(max_pos + 10);
                    assert_eq!(tree.partition_point_le(q), model.partition_point(|(p, _)| *p <= q), "le step {step}");
                    assert_eq!(tree.partition_point_lt(q), model.partition_point(|(p, _)| *p < q), "lt step {step}");
                    if !model.is_empty() {
                        let idx = next(model.len());
                        assert_eq!(tree.get_pos(idx), Some(model[idx].0), "get_pos step {step}");
                    }
                    assert_eq!(tree.get_pos(model.len()), None);
                }
            }
            assert_valid(&tree);
            assert_eq!(tree.len(), model.len(), "len step {step}");
            assert_eq!(tree.to_vec(), model, "to_vec step {step}");
        }
    }

    #[test]
    fn pure_insertion_at_exact_offsets_and_duplicates() {
        let mut tree = OffsetTree::from_sorted([(0, "a"), (10, "b"), (10, "c"), (25, "d")]);
        // Pure insert at pos == 0 shifts every entry.
        tree.edit_clamp_and_shift(0, 0, 5);
        assert_valid(&tree);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (15, "b"), (15, "c"), (30, "d")]);

        // Pure insert at duplicate middle offset (15) shifts both duplicates and later entries.
        tree.edit_clamp_and_shift(15, 15, 3);
        assert_valid(&tree);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (18, "b"), (18, "c"), (33, "d")]);

        // Pure insert at last entry offset (33) shifts only the last entry.
        tree.edit_clamp_and_shift(33, 33, 7);
        assert_valid(&tree);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (18, "b"), (18, "c"), (40, "d")]);

        // Zero-length no-op edit at exact entry leaves everything intact.
        tree.edit_clamp_and_shift(18, 18, 0);
        assert_valid(&tree);
        assert_eq!(tree.to_vec(), vec![(5, "a"), (18, "b"), (18, "c"), (40, "d")]);

        // Range edit with duplicates at start (18) and end (40): start stays, >start <end clamps, >=end shifts.
        let mut tree2 = OffsetTree::from_sorted([(18, "s1"), (18, "s2"), (22, "m1"), (22, "m2"), (40, "e1"), (40, "e2")]);
        tree2.edit_clamp_and_shift(18, 40, 4);
        assert_valid(&tree2);
        assert_eq!(
            tree2.to_vec(),
            vec![(18, "s1"), (18, "s2"), (22, "m1"), (22, "m2"), (22, "e1"), (22, "e2")]
        );
    }
}
