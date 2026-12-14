//! `timsort::TimSort` driven natively, its registers saved and loaded at
//! every comparison as the primitive's continuation does.
use super::{Need, Register, Slices, TimSort};

impl Register for usize {
    fn get(self) -> usize {
        self
    }
    fn of(value: usize) -> Self {
        value
    }
}

/// V sorted by LESS, its machine reloaded at each stop: the comparisons.
fn sort_by(v: &mut Vec<(usize, usize)>, mut less: impl FnMut((usize, usize), (usize, usize)) -> bool) -> usize {
    let n = v.len();
    if n < 2 {
        return 0;
    }
    v.resize(n + TimSort::scratch(n), (0, usize::MAX));
    let mut stack = vec![0; TimSort::stack(n)];
    let (mut sort, mut need) = TimSort::start(n);
    let mut calls = 0;
    while let Need::Compare(x, y) = need {
        calls += 1;
        assert!(sort.depth() <= (usize::BITS - n.leading_zeros()) as usize + 1, "{n} elements, {} stretches", sort.depth());
        assert_eq!(TimSort::load(&sort.save()), Some(sort), "its own registers");
        let answer = less(v[x], v[y]);
        need = sort.resume(&mut Slices { v, stack: &mut stack }, answer);
    }
    v.truncate(n);
    calls
}

/// `tests/leaf_sequences.rs`'s lists, in the order Lisp's `push` leaves
/// them: KIND's N keys.
fn lcg(kind: &str, n: usize) -> Vec<(usize, usize)> {
    let mut s: usize = 7;
    let mut keys: Vec<usize> = (0..n).map(|i| {
        s = (s * 75 + 74) % 65537;
        match kind { "ordered" => n - i, "reversed" => i, _ => s % 1000 }
    }).collect();
    keys.reverse();
    keys.into_iter().enumerate().map(|(i, k)| (k, i)).collect()
}

/// A named input: the key of element I, given a random number.
type Shape = (&'static str, fn(usize, usize) -> usize);

fn assert_sorted_stably(v: &[(usize, usize)], what: &str) {
    for pair in v.windows(2) {
        assert!(pair[0].0 < pair[1].0 || (pair[0].0 == pair[1].0 && pair[0].1 < pair[1].1), "{what}: {pair:?}");
    }
}

/// Pinned GNU's predicate calls on those lists (`sort` with a counting
/// lambda): N - 1 on ordered and reversed ones.
#[test]
fn it_compares_as_often_as_pinned_gnu() {
    for (kind, gnu) in [("ordered", [99, 999, 9999]), ("reversed", [99, 999, 9999]), ("random", [534, 8645, 119_825])] {
        for (n, gnu) in [100, 1000, 10_000].into_iter().zip(gnu) {
            let mut v = lcg(kind, n);
            let calls = sort_by(&mut v, |a, b| a.0 < b.0);
            assert_eq!(calls, gnu, "{kind} {n}");
            assert_sorted_stably(&v, kind);
        }
    }
}

/// Every size around minrun's edges, and inputs that gallop both ways:
/// sorted blocks, a sawtooth, few distinct keys, long equal runs.
#[test]
fn it_sorts_stably() {
    let mut seed = 12345_u64;
    let mut random = move |below: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        usize::try_from((seed >> 33) % below).unwrap_or(0)
    };
    let shapes: [Shape; 5] = [
        ("random", |_, r| r),
        ("blocks", |i, _| (i % 97) * 3 + i / 97),
        ("sawtooth", |i, _| i % 50),
        ("few", |_, r| r % 3),
        ("descending blocks", |i, _| (1000 - i / 40) * 100 + i % 40),
    ];
    for n in (0..200).chain([255, 256, 257, 1000, 4097, 20_000]) {
        for (name, shape) in shapes {
            let mut v: Vec<(usize, usize)> = (0..n).map(|i| (shape(i, random(1000)), i)).collect();
            sort_by(&mut v, |a, b| a.0 < b.0);
            assert_eq!(v.len(), n);
            assert_sorted_stably(&v, &format!("{name} {n}"));
        }
    }
}

/// A predicate that answers anything: no panic, and the input permuted,
/// nothing lost or duplicated, as sort.c promises.
#[test]
fn an_inconsistent_predicate_permutes() {
    let mut seed = 99_u64;
    for (n, mode) in [(5, 0), (64, 1), (300, 2), (5000, 2), (5000, 0), (777, 1)] {
        let mut v: Vec<(usize, usize)> = (0..n).map(|i| (i % 13, i)).collect();
        sort_by(&mut v, |_, _| match mode {
            0 => true,
            1 => false,
            _ => {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                seed >> 63 == 1
            }
        });
        let mut order: Vec<usize> = v.iter().map(|e| e.1).collect();
        order.sort_unstable();
        assert_eq!(order, (0..n).collect::<Vec<_>>(), "{n} {mode}");
    }
}

#[test]
fn foreign_registers_load_as_none() {
    let (sort, _) = TimSort::start(10);
    let mut registers = sort.save();
    assert!(TimSort::load(&registers).is_some());
    registers[3] = 99;
    assert!(TimSort::load(&registers).is_none());
    registers[3] = 0;
    // A stack deeper than its registers hold.
    registers[27] = 7;
    assert!(TimSort::load(&registers).is_none());
}
