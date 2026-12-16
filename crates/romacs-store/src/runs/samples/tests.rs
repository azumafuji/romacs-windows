use super::{Part, Samples};
use crate::props::{FaceKey, key_bit, tests::V};
use crate::{Dir, Key, PropSet, Runs, Typed};
use std::ops::Range;

const FACE: Key = Key(1);
const FONT: Key = Key(2);
const TAG: Key = Key(37);
const KEYS: [Key; 2] = [FACE, FONT];

fn striped(n: u32) -> Runs<PropSet<V>> {
    Runs::from_coalesced((0..n).map(|i| {
        let face = (FACE, V::N(i % 2), Typed::Face(FaceKey(i)));
        (128, PropSet::from_pairs(&[face, (TAG, V::N(i), Typed::None)]))
    }))
}

fn pair(set: &PropSet<V>) -> [Option<&V>; 2] {
    KEYS.map(|k| set.get(k).map(|p| &p.value))
}

#[track_caller]
fn check(cache: &mut Samples<V>, runs: &Runs<PropSet<V>>, range: Range<usize>) {
    let mut expected = Vec::new();
    for (_, set) in runs.iter(range.clone()) {
        if !expected.contains(&pair(set)) {
            expected.push(pair(set));
        }
    }
    let samples = cache.in_range(runs, range, KEYS, &mut 100_000);
    if expected.len() > 16 {
        assert!(samples.is_none());
        return;
    }
    let samples = samples.expect("a proof for up to sixteen distinct pairs");
    assert_eq!(samples.len(), expected.len());
    for set in samples {
        let idx = expected.iter().position(|&p| p == pair(&set)).expect("each pair once");
        expected.swap_remove(idx);
    }
}

#[test]
fn cold_range_ignores_unique_tags_and_overflow_outside_it() {
    let mut cache = Samples::default();
    let mut runs = striped(4096);
    let end = runs.len();
    check(&mut cache, &runs, 17..end - 17);
    let mut parts = 0;
    runs.tree.cover(17..end - 17, |_| {
        parts += 1;
        Some(())
    }).expect("range covered");
    assert!(parts <= 4 * runs.tree.depth());
    let outside = || Runs::from_runs((0..24).map(|i| {
        (1, PropSet::default().put(FONT, &V::N(i), &Typed::None))
    }));
    runs.insert_runs(0, outside());
    runs.join(outside());
    check(&mut cache, &runs, 0..runs.len());
    check(&mut cache, &runs, 24..end + 24);
    check(&mut cache, &runs, 22..end + 27);
    assert!(cache.in_range(&runs, 24..end, [FACE, TAG], &mut 512).is_none());
}

#[test]
fn explicit_nil_and_absence_are_distinct_and_overflow_can_recover() {
    let mut cache = Samples::default();
    let mut runs = Runs::new(17, PropSet::default());
    for (i, n) in (0..15).enumerate() {
        runs.put_props(i..i + 1, &[(FONT, V::N(n), Typed::None)]);
    }
    check(&mut cache, &runs, 0..17);
    runs.put_props(15..16, &[(FACE, V::Nil, Typed::None)]);
    check(&mut cache, &runs, 0..17);
    check(&mut cache, &runs, 1..17);
    runs.remove_props(0..1, &[FONT]);
    check(&mut cache, &runs, 0..17);
}

#[test]
fn interior_puts_splices_and_length_changes_keep_each_version_exact() {
    let mut cache = Samples::default();
    let mut runs = striped(96);
    check(&mut cache, &runs, 0..runs.len());
    let original = runs.clone();
    for i in 0..48 {
        let start = 128 * (i * 13 % 96) + 32;
        runs.put_props(start..start + 8, &[(FONT, V::Nil, Typed::None)]);
        check(&mut cache, &runs, 0..runs.len());
        check(&mut cache, &runs, start - 5..start + 9);
    }
    let part = runs.remove(129..8001);
    check(&mut cache, &part, 0..part.len());
    check(&mut cache, &runs, 0..runs.len());
    runs.insert_runs(127, part);
    let first = runs.at(0).expect("first run").0.clone();
    runs.insert(0, 27, first);
    check(&mut cache, &runs, 0..runs.len());
    check(&mut cache, &original, 0..original.len());
}

#[test]
fn distant_edits_and_replacing_the_first_representative_repair_local_paths() {
    let mut cache = Samples::default();
    let mut runs = striped(32_768);
    let len = runs.len();
    let mut budget = 1024;
    assert!(cache.in_range(&runs, 0..len, KEYS, &mut budget).is_none());
    assert_eq!(budget, 0);
    let warm = (0..64).any(|_| cache.in_range(&runs, 0..len, KEYS, &mut 1024).is_some());
    assert!(warm);
    assert_eq!(cache.in_range(&runs, 0..len, KEYS, &mut 0).unwrap().len(), 2);

    for i in 0..16 {
        for at in [0, len / 2, len - 15] {
            runs.put_props(at..at + 7, &[(FACE, V::N(2 + i % 2), Typed::None)]);
        }
        assert_eq!(runs.len(), len);
        let samples = cache.in_range(&runs, 0..len, KEYS, &mut 256).unwrap();
        assert_eq!(samples.len(), 3);
        check(&mut cache, &runs, 0..len);
    }
}

#[test]
fn shared_readers_can_fill_the_same_proof_during_a_copy_on_write() {
    use std::sync::Barrier;
    let mut cache = Samples::default();
    let mut runs = striped(4096);
    check(&mut cache, &runs, 0..runs.len());
    let unchanged = runs.clone();
    let mut copy = cache.clone();
    assert!(copy.in_range(&unchanged, 0..runs.len(), KEYS, &mut 0).is_none());
    check(&mut copy, &unchanged, 0..runs.len());
    let len = runs.len();
    let ready = Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                ready.wait();
                let mut other = Samples::default();
                let sample = other.in_range(&unchanged, 0..len, KEYS, &mut 8192).unwrap();
                assert_eq!(sample.len(), 2);
            });
        }
        ready.wait();
        runs.put_props(len / 2..len / 2 + 1, &[(FONT, V::Nil, Typed::None)]);
        check(&mut cache, &runs, 0..len);
    });
    assert_eq!(copy.in_range(&unchanged, 0..len, KEYS, &mut 0).unwrap().len(), 2);
    assert_eq!(cache.in_range(&runs, 0..len, KEYS, &mut 0).unwrap().len(), 3);
}

#[test]
fn typing_inside_a_warm_run_grows_that_run_only() {
    let mut runs = striped(96);
    let mut cache = Samples::default();
    let len = runs.len();
    check(&mut cache, &runs, 0..len);
    let at = 128 * 31 + 1;
    let value = runs.at(at).unwrap().0.clone();
    runs.insert(at, 11, value);
    assert_eq!(runs.len(), len + 11);
    assert_eq!(runs.at(at).unwrap().1, 128 * 31..128 * 32 + 11);
    assert_eq!(runs.at(128 * 32 + 11).unwrap().0.get(TAG).unwrap().value, V::N(32));
    check(&mut cache, &runs, 0..len + 11);
}

#[test]
fn changing_an_edge_with_a_warm_reader_moves_the_right_boundary() {
    let face = |i| PropSet::default().put(FACE, &V::N(i), &Typed::None);
    for (range, value) in [(0..7, 2), (128..137, 0), (111..128, 1), (256..384, 3)] {
        let mut runs = Runs::from_coalesced((0..96).map(|i| (128, face(i % 2))));
        let mut cache = Samples::default();
        check(&mut cache, &runs, 0..runs.len());
        assert!(runs.put_props(range.clone(), &[(FACE, V::N(value), Typed::None)]));
        assert_eq!(runs.len(), 96 * 128);
        for at in 0..96 * 128 {
            let want = if range.contains(&at) { value } else { u32::from(at & 128 != 0) };
            assert_eq!(runs.at(at).unwrap().0.get(FACE).unwrap().value, V::N(want), "byte {at}");
        }
        check(&mut cache, &runs, 0..runs.len());
    }
}

#[test]
fn cached_nodes_expire_even_while_the_returned_sets_are_live() {
    let runs = striped(96);
    let mut reader = Samples::default();
    let sets = reader.in_range(&runs, 0..runs.len(), KEYS, &mut 128).unwrap();
    let entries = reader.0.as_ref().unwrap();
    assert!(entries.values().any(|entry| entry.nodes.len() == 2));
    drop(runs);
    for entry in entries.values() {
        assert!(entry.branch.visit(|_| Some(())).is_none());
        assert!(entry.nodes.iter().all(|node| node.visit(|_| Some(())).is_none()));
    }
    assert_eq!(sets.filter(|set| set.get(FACE).is_some()).count(), 2);
}

#[test]
fn a_reader_knows_the_shared_version_but_not_its_replacement() {
    let face = |i| PropSet::default().put(FACE, &V::N(i), &Typed::None);
    let mut runs = Runs::from_coalesced((0..96).map(|i| (128, face(i % 2))));
    let mut reader = Samples::default();
    let len = runs.len();
    check(&mut reader, &runs, 0..len);
    let snap = runs.clone();
    runs.put_props(128..137, &[(FACE, V::N(0), Typed::None)]);
    assert_eq!(runs.len(), len);
    assert_eq!(runs.at(0).unwrap().1, 0..137);
    for (i, (r, set)) in snap.iter(0..len).enumerate() {
        assert_eq!(r, i * 128..(i + 1) * 128);
        assert_eq!(set, &face(u32::from(i & 1 != 0)));
    }
    assert_eq!(reader.in_range(&snap, 0..len, KEYS, &mut 0).unwrap().len(), 2);
    assert!(reader.in_range(&runs, 0..len, KEYS, &mut 0).is_none());
    drop((runs, snap));
    let fresh = striped(96);
    assert!(reader.in_range(&fresh, 0..len, KEYS, &mut 0).is_none());
}

fn check_branch(
    runs: &Runs<PropSet<V>>,
    node: &Part<'_, V>,
    rows: &[(Range<usize>, &PropSet<V>)],
) {
    let root = rows.iter().position(|(_, set)| std::ptr::eq(*set, &raw const node.item().value))
        .expect("branch root in the in-order walk");
    let span = rows[0].0.start..rows[rows.len() - 1].0.end;
    assert_eq!(node.summary().len, span.len());
    let mut present = 0;
    let mut changed = 0;
    for key in [FACE, FONT, TAG] {
        let value = |i: usize| rows[i].1.get(key).map(|p| &p.value);
        if (0..rows.len()).any(|i| value(i).is_some()) { present |= key_bit(key); }
        if (1..rows.len()).any(|i| value(i - 1) != value(i)) {
            changed |= key_bit(key);
        }
        let differs = |&i: &usize| value(i) != value(root);
        let first = (0..rows.len()).find(differs).map(|i| rows[i].0.start);
        let last = (0..rows.len()).rfind(differs).map(|i| rows[i].0.end);
        for (dir, want) in [(Dir::Forward, first), (Dir::Backward, last)] {
            let got = runs.prop_unlike_by(dir, span.clone(), key, |p| p.map(|x| &x.value) == value(root));
            assert_eq!(got, want, "{dir:?} {key:?} {span:?}");
        }
    }
    assert_eq!(node.summary().mask, present, "{span:?}");
    assert_eq!(node.summary().changed_mask, changed, "{span:?}");
    let mut children = node.children();
    for side in [&rows[..root], &rows[root + 1..]] {
        if !side.is_empty() {
            check_branch(runs, &children.next().expect("nonempty side"), side);
        }
    }
    assert!(children.next().is_none());
}

fn check_masks(runs: &Runs<PropSet<V>>) {
    let rows = runs.iter(0..runs.len()).collect::<Vec<_>>();
    check_branch(runs, &runs.tree.branch().expect("nonempty fixture"), &rows);
}

#[test]
fn uneven_left_child_keeps_internal_and_boundary_changes() {
    // Order singleton priorities so the left child's root precedes its last run.
    let mut nodes = [8; 3].map(|len| Runs::new(len, PropSet::default()));
    nodes.sort_by_key(|r| r.tree.branch().expect("singleton").id());
    let [mut last, mut left, mut root] = nodes;
    left.put_props(0..8, &[(FACE, V::N(1), Typed::None), (FONT, V::Nil, Typed::None)]);
    last.put_props(0..8, &[(FACE, V::N(2), Typed::None), (FONT, V::Nil, Typed::None)]);
    root.put_props(0..8, &[(FACE, V::N(1), Typed::None)]);
    left.join(last);
    left.join(root);
    let top = left.tree.branch().expect("three runs");
    let child = top.children().next().expect("left subtree");
    assert_eq!(child.count(), 2);
    assert_eq!(pair(&child.item().value), [Some(&V::N(1)), Some(&V::Nil)]);
    check_masks(&left);
}

#[test]
fn random_edits_and_snapshots_match_adjacent_masks_and_linear_search() {
    let mut seed = 55_u64;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        usize::try_from(seed >> 40).expect("24 bits") % n
    };
    let mut runs = Runs::new(2048, PropSet::default().put(FACE, &V::N(0), &Typed::None));
    for step in 0..96 {
        let snapshot = runs.clone();
        let before: Vec<_> = runs.runs().map(|(n, set)| (n, set.clone())).collect();
        let start = 1 + pick(runs.len() - 33);
        let range = start..start + 1 + pick(32);
        let key = [FACE, FONT, TAG][pick(3)];
        match step % 4 {
            0 => { runs.put_props(range, &[(key, V::Nil, Typed::None)]); }
            1 => {
                let set = PropSet::default().put(key, &V::N(step), &Typed::None);
                runs.splice(range, Runs::new(1 + pick(48), set));
            }
            2 => { runs.remove_props(range, &[key]); }
            _ => check_masks(&runs.remove(range)),
        }
        check_masks(&runs);
        check_masks(&snapshot);
        assert!(snapshot.runs().eq(before.iter().map(|(n, set)| (*n, set))));
    }
}

#[test]
fn interior_splits_propagate_the_changed_key_through_ancestors() {
    let mut runs = striped(96);
    for i in 0..96_u32 {
        let start = i as usize * 128 + 3;
        runs.put_props(start..start + 2, &[(FONT, V::N(i), Typed::None)]);
        check_masks(&runs);
    }
}

#[test]
fn a_smaller_version_with_a_retained_snapshot_is_cached_after_one_read() {
    let mut runs = striped(96);
    let mut reader = Samples::default();
    let len = runs.len();
    check(&mut reader, &runs, 0..len);
    let snapshot = runs.clone();
    // Delete at the end opposite the root item, keeping its priority.
    let root = runs.tree.branch().unwrap();
    let at_front = std::ptr::eq(&raw const root.item().value, runs.at(0).unwrap().0);
    let id = root.id();
    drop(runs.remove(if at_front { len - 128..len } else { 0..128 }));
    assert_eq!(runs.tree.branch().unwrap().id(), id);
    check(&mut reader, &runs, 0..runs.len());
    assert_eq!(reader.in_range(&runs, 0..runs.len(), KEYS, &mut 0).unwrap().len(), 2);
    assert_eq!(snapshot.len(), len);
}
