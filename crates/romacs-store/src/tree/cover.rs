//! Decompose an interval into its two boundary paths and entire
//! subtrees inside it. The caller chooses how to reduce each subtree.

use std::sync::{Arc, Weak};
use super::{Node, Summarized, Summary, Tree, item_len, total};

/// One part of a range, represented by a whole subtree where possible.
pub(crate) enum Cover<'a, T: Summarized> {
    Whole(Branch<'a, T>),
    Item(Branch<'a, T>),
}

/// A borrowed subtree for summaries and queries. A memo may keep its identity, never
/// a strong reference to an old value or to either of its children.
pub(crate) struct Branch<'a, T: Summarized>(pub(super) &'a Arc<Node<T>>);

/// A writer must either copy the node or disassociate all weak references
/// before changing it. The allocation address is unique while this lives.
#[derive(Clone)]
pub(crate) struct WeakBranch<T: Summarized>(Weak<Node<T>>);

impl<T: Summarized> WeakBranch<T> {
    pub(crate) fn priority_and_count(&self) -> Option<(u32, usize)> {
        self.0.upgrade().map(|n| (n.prio, n.count))
    }

    pub(crate) fn matches(&self, branch: &Branch<'_, T>) -> bool {
        std::ptr::eq(self.0.as_ptr(), Arc::as_ptr(branch.0))
    }

    pub(crate) fn visit(&self, visit: impl FnOnce(Branch<'_, T>) -> Option<()>) -> Option<()> {
        visit(Branch(&self.0.upgrade()?))
    }
}

impl<'a, T: Summarized> Branch<'a, T> {
    pub(crate) fn weak(&self) -> WeakBranch<T> { WeakBranch(Arc::downgrade(self.0)) }

    pub(crate) fn id(&self) -> u32 { self.0.prio }

    pub(crate) fn count(&self) -> usize { self.0.count }

    pub(crate) fn summary(&self) -> &'a T::Summary { &self.0.summary }

    pub(crate) fn item(&self) -> &'a T { &self.0.item }

    pub(crate) fn children(&self) -> impl Iterator<Item = Self> + use<'a, T> {
        self.0.left.iter().chain(&self.0.right).map(Self)
    }
}

impl<T: Summarized> Tree<T> {
    /// Visit the maximal subtrees and remaining items covering a nonempty
    /// range. Only the two boundary paths require descent.
    pub(crate) fn cover<'a>(
        &'a self,
        range: std::ops::Range<usize>,
        mut visit: impl FnMut(Cover<'a, T>) -> Option<()>,
    ) -> Option<()> {
        fn walk<'a, T: Summarized>(
            node: Option<&'a Arc<Node<T>>>,
            start: usize,
            end: usize,
            visit: &mut impl FnMut(Cover<'a, T>) -> Option<()>,
        ) -> Option<()> {
            let n = node?;
            if start == 0 && end == n.summary.len() {
                return visit(Cover::Whole(Branch(n)));
            }
            let before = total(n.left.as_ref());
            let after = before + item_len(n);
            if start < before {
                walk(n.left.as_ref(), start, end.min(before), visit)?;
            }
            if start < after && before < end {
                visit(Cover::Item(Branch(n)))?;
            }
            if end > after {
                walk(n.right.as_ref(), start.saturating_sub(after), end - after, visit)?;
            }
            Some(())
        }
        walk(self.root.as_ref(), range.start, range.end, &mut visit)
    }
}
