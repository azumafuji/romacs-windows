use super::{AnchorId, Anchors, Bias};
use std::cell::Cell;

thread_local! {
    /// Nodes visited by `next_after` and `prev_before` on this thread.
    pub(crate) static VISITS: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn visit() {
    VISITS.with(|v| v.set(v.get() + 1));
}

fn id(serial: u32) -> AnchorId {
    AnchorId { origin: 0, serial }
}

#[test]
fn insertion_types_and_insert_before_markers() {
    let mut t = Anchors::default();
    t.create(id(1), 5, Bias::Left);
    t.create(id(2), 5, Bias::Right);
    t.create(id(3), 9, Bias::Left);
    t.insert(5, 3, false);
    assert_eq!(
        (t.resolve(id(1)), t.resolve(id(2)), t.resolve(id(3))),
        (Some(5), Some(8), Some(12))
    );
    t.insert(5, 1, true);
    assert_eq!((t.resolve(id(1)), t.resolve(id(2))), (Some(6), Some(9)));
}

#[test]
fn deletion_collapses_and_later_insertions_split_by_bias() {
    let mut t = Anchors::default();
    t.create(id(1), 2, Bias::Right);
    t.create(id(2), 4, Bias::Left);
    t.create(id(3), 10, Bias::Left);
    t.delete(1, 6);
    assert_eq!(
        (t.resolve(id(1)), t.resolve(id(2)), t.resolve(id(3))),
        (Some(1), Some(1), Some(5))
    );
    t.insert(1, 2, false);
    assert_eq!((t.resolve(id(1)), t.resolve(id(2))), (Some(3), Some(1)));
    let at: Vec<_> = t
        .between(0, 3)
        .into_iter()
        .map(|(i, p, _)| (i.serial, p))
        .collect();
    assert_eq!(at, vec![(2, 1), (1, 3)]);
}

#[test]
fn ids_survive_removal_and_reuse_of_slots() {
    let mut t = Anchors::default();
    t.create(id(1), 1, Bias::Left);
    assert!(t.remove(id(1)));
    t.create(id(2), 7, Bias::Left);
    assert_eq!(t.resolve(id(1)), None);
    assert_eq!(t.resolve(id(2)), Some(7));
    assert!(t.birth(id(2)) > Some(0));
    assert!(!t.any_between(0, 6));
    assert!(t.any_between(7, 7));
    assert!(t.any_between(0, 10));
    assert!(!t.any_between(8, 10));
}

/// A plain model: every anchor's position and bias, edited by walking.
#[derive(Default)]
struct Model(Vec<(AnchorId, usize, Bias)>);

impl Model {
    fn insert(&mut self, pos: usize, len: usize, before_markers: bool) {
        for (_, p, b) in &mut self.0 {
            if *p > pos || (*p == pos && (before_markers || *b == Bias::Right)) {
                *p += len;
            }
        }
    }
    fn delete(&mut self, a: usize, b: usize) {
        for (_, p, _) in &mut self.0 {
            if *p > b {
                *p -= b - a;
            } else if *p > a {
                *p = a;
            }
        }
    }
    fn sorted(&self) -> Vec<(AnchorId, usize, Bias)> {
        let mut v = self.0.clone();
        v.sort_by_key(|&(i, p, b)| (p, b, i));
        v
    }
}

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap_or(0) % n.max(1)
    }
}

fn step(t: &mut Anchors, m: &mut Model, r: &mut Lcg, next: &mut u32, len: &mut usize) {
    let bias = if r.below(2) == 0 {
        Bias::Left
    } else {
        Bias::Right
    };
    match r.below(6) {
        0 | 1 => {
            let (new, pos) = (id(*next), r.below(*len + 1));
            *next += 1;
            t.create(new, pos, bias);
            m.0.push((new, pos, bias));
        }
        2 if !m.0.is_empty() => {
            let which = r.below(m.0.len());
            let (moved, pos) = (m.0[which].0, r.below(*len + 1));
            assert!(t.set(moved, pos, bias));
            m.0[which] = (moved, pos, bias);
        }
        3 if !m.0.is_empty() => {
            let (gone, ..) = m.0.swap_remove(r.below(m.0.len()));
            assert!(t.remove(gone));
        }
        4 => {
            let (pos, n, before) = (r.below(*len + 1), 1 + r.below(5), r.below(4) == 0);
            t.insert(pos, n, before);
            m.insert(pos, n, before);
            *len += n;
        }
        _ => {
            let from = r.below(*len + 1);
            let to = from + r.below(*len - from + 1);
            t.delete(from, to);
            m.delete(from, to);
            *len -= to - from;
        }
    }
}

#[test]
fn random_edits_agree_with_a_plain_model() {
    for seed in 1..40 {
        let (mut t, mut m, mut r) = (Anchors::default(), Model::default(), Lcg(seed));
        let (mut next, mut len) = (0, 50);
        for _ in 0..400 {
            step(&mut t, &mut m, &mut r, &mut next, &mut len);
            for &(i, p, b) in &m.0 {
                assert_eq!((t.resolve(i), t.bias(i)), (Some(p), Some(b)), "seed {seed}");
            }
            let mut got = t.between(0, len);
            got.sort_by_key(|&(i, p, b)| (p, b, i));
            assert_eq!(got, m.sorted(), "seed {seed}");
            let order: Vec<_> = t.between(0, len).iter().map(|&(_, p, b)| (p, b)).collect();
            assert!(order.is_sorted(), "seed {seed}");
            let probe = r.below(len + 2);
            for bias in [Bias::Left, Bias::Right] {
                let present = m.0.iter().any(|&(_, p, b)| p == probe && b == bias);
                assert_eq!(t.has_at(probe, bias), present, "seed {seed} at({probe}, {bias:?})");
            }
            let exp_next = m.0.iter().map(|&(_, p, _)| p).filter(|&p| p > probe).min();
            let exp_prev = m.0.iter().map(|&(_, p, _)| p).filter(|&p| p < probe).max();
            assert_eq!(t.next_after(probe), exp_next, "seed {seed} next({probe})");
            assert_eq!(t.prev_before(probe), exp_prev, "seed {seed} prev({probe})");
        }
    }
}

/// Nodes the first edit after a snapshot copied, for M anchors.
fn copied(m: u32, edit: impl Fn(&mut Anchors)) -> usize {
    let mut t = Anchors::default();
    for i in 0..m {
        let bias = if i % 3 == 0 { Bias::Right } else { Bias::Left };
        t.create(id(i), i as usize * 4, bias);
    }
    let snap = t.clone();
    edit(&mut t);
    for i in (0..m).step_by(97) {
        assert_eq!(
            snap.resolve(id(i)),
            Some(i as usize * 4),
            "the snapshot moved"
        );
    }
    t.index.unshared(&snap.index)
}

#[test]
fn the_first_edit_after_a_snapshot_copies_a_path() {
    // The arena has m / 512 chunks; an edit copies O(log m) of them.
    for m in [1_000_u32, 10_000, 100_000] {
        let log = m.ilog2() as usize;
        let mid = m as usize * 2;
        let insert = copied(m, |t| t.insert(mid, 3, false));
        let delete = copied(m, |t| t.delete(mid / 2, mid + mid / 2));
        let set = copied(m, |t| assert!(t.set(id(7), mid, Bias::Left)));
        for n in [insert, delete, set] {
            assert!(n <= 10 * log, "{m} anchors: {n} nodes copied");
        }
    }
}

#[test]
fn in_range_gives_creation_order() {
    let mut t = Anchors::default();
    for (serial, pos, bias) in [
        (1, 9, Bias::Left),
        (2, 3, Bias::Right),
        (3, 6, Bias::Left),
        (4, 3, Bias::Left),
    ] {
        t.create(id(serial), pos, bias);
    }
    let serials = |v: Vec<AnchorId>| v.into_iter().map(|i| i.serial).collect::<Vec<_>>();
    assert_eq!(serials(t.in_range(3, 9)), vec![1, 2, 3, 4]);
    assert_eq!(serials(t.in_range(3, 6)), vec![2, 3, 4]);
}

#[test]
fn moving_on_delete_excludes_stationary_boundary_anchors() {
    let mut t = Anchors::default();
    t.create(id(1), 5, Bias::Left);   // at a, stays -> excluded
    t.create(id(2), 5, Bias::Right);  // at a, advances on reinsert -> included
    t.create(id(3), 7, Bias::Left);   // strictly inside -> included
    t.create(id(4), 7, Bias::Right);  // strictly inside -> included
    t.create(id(5), 10, Bias::Left);  // at b, collapses -> included
    t.create(id(6), 10, Bias::Right); // at b, advances back -> excluded
    t.create(id(7), 4, Bias::Right);  // before a -> excluded
    t.create(id(8), 11, Bias::Left);  // after b -> excluded
    // Also exercise lazy tags via an insert before querying.
    t.insert(0, 2, true); // shifts all by +2: range becomes 7..12
    let mut got: Vec<_> = t
        .moving_on_delete(7, 12)
        .into_iter()
        .map(|(aid, pos, bias, birth)| (aid.serial, pos, bias, birth))
        .collect();
    got.sort_by_key(|x| x.0);
    assert_eq!(
        got,
        vec![
            (2, 7, Bias::Right, 1),
            (3, 9, Bias::Left, 2),
            (4, 9, Bias::Right, 3),
            (5, 12, Bias::Left, 4),
        ]
    );
    assert!(t.moving_on_delete(7, 7).is_empty());
    assert!(t.moving_on_delete(12, 7).is_empty());
    // Pure boundary query with no moving markers returns empty.
    let mut b = Anchors::default();
    for i in 0..200 {
        b.create(id(i), 10, Bias::Left);
        b.create(id(200 + i), 20, Bias::Right);
    }
    assert!(b.moving_on_delete(10, 20).is_empty());
}

#[test]
fn detached_deep_marker_resolves_pending_edits_and_keeps_birth_on_move() {
    // Decreasing priorities down one right spine put the last marker
    // beyond the short path kept on the stack when detaching.
    let mut slots: Vec<_> = (0..130).collect();
    slots.sort_by_key(|&slot| std::cmp::Reverse(crate::tree::slot_priority(slot)));
    let mut t = Anchors::default();
    for serial in 0..130 {
        let rank = slots.iter().position(|&slot| slot == serial).expect("slot");
        t.create(id(serial), rank, Bias::Left);
    }
    let deep = id(slots[129]);
    t.insert(0, 7, true);
    let snap = t.clone();
    assert_eq!(t.remove_with_pos(deep), Some(136));
    assert_eq!(snap.resolve(deep), Some(136));
    let moved = id(slots[128]);
    t.create(moved, 3, Bias::Right);
    assert_eq!(t.birth(moved), snap.birth(moved));
    assert_eq!(t.resolve(moved), Some(3));
    assert_eq!(snap.resolve(moved), Some(135));
    assert_eq!(snap.bias(moved), Some(Bias::Left));
    t.create(deep, 7, Bias::Left);
    assert_eq!(t.birth(deep), Some(130));
}

#[test]
fn collapsed_markers_at_the_byte_limit_split_by_bias() {
    let end = crate::buffer::MAX_LEN;
    let mut t = Anchors::default();
    for i in 0..96 {
        let bias = if i % 2 == 0 { Bias::Left } else { Bias::Right };
        t.create(id(i), end - i as usize, bias);
    }
    t.delete(end - 96, end);
    t.insert(end - 96, 96, false);
    for i in 0..96 {
        let pos = if i % 2 == 0 { end - 96 } else { end };
        assert_eq!(t.resolve(id(i)), Some(pos));
    }
}
