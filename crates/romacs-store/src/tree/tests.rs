use super::*;

#[derive(Clone, Debug, PartialEq)]
struct Span(usize, char);
impl Summarized for Span {
    type Summary = usize;
    fn item_len(&self) -> usize {
        self.0
    }
}
impl Item for Span {
    fn summary(&self) -> usize {
        self.0
    }
    fn fix_summary(&self, dst: &mut usize, left: Option<Branch<'_, Self>>, right: Option<Branch<'_, Self>>) {
        *dst = left.map_or(0, |n| *n.summary()) + self.0 + right.map_or(0, |n| *n.summary());
    }
    fn split(&self, at: usize) -> (Self, Self) {
        (Span(at, self.1), Span(self.0 - at, self.1))
    }
}

fn spans(t: &Tree<Span>) -> Vec<(usize, char)> {
    t.items().map(|s| (s.0, s.1)).collect()
}

#[test]
fn split_inside_an_item_cuts_it() {
    let mut t = Tree::from_items([Span(3, 'a'), Span(4, 'b'), Span(2, 'c')]);
    let rest = t.split_off(5);
    assert_eq!(spans(&t), vec![(3, 'a'), (2, 'b')]);
    assert_eq!(spans(&rest), vec![(2, 'b'), (2, 'c')]);
    t.append(rest);
    assert_eq!((t.len(), t.count()), (9, 4));
}

#[test]
fn a_clone_keeps_its_items_across_writes() {
    let mut t = Tree::from_items((0..100).map(|i| Span(i % 7 + 1, 'x')));
    let snapshot = t.clone();
    let before = spans(&t);
    t.update_at(50, |s| s.0 += 10);
    let _ = t.split_off(30);
    assert_eq!(spans(&snapshot), before);
    assert_eq!(t.len(), 30);
}

#[test]
fn seek_and_iterate_from_an_offset() {
    let t = Tree::from_items([Span(3, 'a'), Span(4, 'b'), Span(2, 'c')]);
    assert_eq!(t.seek(0).map(|(s, at)| (s.1, at)), Some(('a', 0)));
    assert_eq!(t.seek(3).map(|(s, at)| (s.1, at)), Some(('b', 3)));
    assert_eq!(t.seek(9).map(|(s, at)| (s.1, at)), Some(('c', 7)));
    let from: Vec<_> = t.iter_from(4).map(|(s, at)| (s.1, at)).collect();
    assert_eq!(from, vec![('b', 3), ('c', 7)]);
}

#[test]
fn linear_build_keeps_order_and_shallow_depth() {
    let items: Vec<_> = (0..10_000).map(|i| Span(i % 5 + 1, 'a')).collect();
    let expected: Vec<_> = items.iter().map(|s| (s.0, s.1)).collect();
    let t = Tree::from_items(items);
    assert_eq!(spans(&t), expected);
    assert!(t.depth() < 60, "depth {}", t.depth());
}
