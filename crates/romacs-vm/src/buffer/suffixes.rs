//! Occupied `<N>` buffer-name suffix ranges, per base name, for O(log intervals)
//! `generate-new-buffer-name` lookup without walking live buffers.
use std::collections::BTreeMap;

use crate::NameMap;

/// Maximum byte length of a canonical `<N>` suffix (`"<18446744073709551615>"`).
const MAX_SUFFIX_LEN: usize = 22;

/// Merged, non-adjacent inclusive intervals `[start, end]` of occupied canonical
/// suffixes (`2 <= start <= end < u64::MAX`), keyed by base buffer name.
/// Empty families are removed so every map entry holds at least one interval.
#[derive(Default, romacs_snapshot::Snapshot)]
pub(crate) struct Suffixes {
    families: NameMap<String, BTreeMap<u64, u64>>,
}

impl Suffixes {
    /// Record whether the full model buffer name `name` (e.g. `"x<2>"`) is
    /// occupied. Idempotent; names without a canonical final `<N>` (`N >= 2`)
    /// and `u64::MAX` (unreachable as a gap in memory) are ignored safely.
    pub(crate) fn set(&mut self, name: &str, occupied: bool) {
        let Some((base, n)) = split_suffix(name) else {
            return;
        };
        if n == u64::MAX {
            return;
        }
        if occupied {
            if let Some(intervals) = self.families.get_mut(base) {
                insert_interval(intervals, n);
            } else {
                let mut intervals = BTreeMap::new();
                intervals.insert(n, n);
                self.families.insert(base.to_owned(), intervals);
            }
        } else if let Some(intervals) = self.families.get_mut(base) {
            remove_interval(intervals, n);
            if intervals.is_empty() {
                self.families.remove(base);
            }
        }
    }

    /// The smallest unoccupied suffix `>= 2` for `base`.
    pub(crate) fn first_free(&self, base: &str) -> u64 {
        match self.families.get(base).and_then(BTreeMap::first_key_value) {
            Some((&2, &end)) => end + 1,
            _ => 2,
        }
    }
}

/// Parse a standalone canonical `<N>` suffix with `N >= 2` (ASCII digits only,
/// no leading zeros, no sign or surrounding bytes).
pub(crate) fn parse_suffix(bytes: &[u8]) -> Option<u64> {
    let digits = bytes.strip_prefix(b"<")?.strip_suffix(b">")?;
    if digits.first().is_none_or(|&b| b == b'0') {
        return None;
    }
    let mut n: u64 = 0;
    for &b in digits {
        if !b.is_ascii_digit() {
            return None;
        }
        n = n.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    (n >= 2).then_some(n)
}

/// Split `name` into `(base, n)` when it ends with a canonical `<N>` (`N >= 2`).
fn split_suffix(name: &str) -> Option<(&str, u64)> {
    let bytes = name.as_bytes();
    if bytes.last() != Some(&b'>') {
        return None;
    }
    let tail_start = bytes.len().saturating_sub(MAX_SUFFIX_LEN);
    let rel = bytes[tail_start..].iter().rposition(|&b| b == b'<')?;
    let open = tail_start + rel;
    let n = parse_suffix(&bytes[open..])?;
    Some((&name[..open], n))
}

fn insert_interval(intervals: &mut BTreeMap<u64, u64>, n: u64) {
    let prev = intervals.range(..=n).next_back().map(|(&s, &e)| (s, e));
    let start = match prev {
        Some((_, pe)) if pe >= n => return,
        Some((ps, pe)) if pe + 1 == n => ps,
        _ => n,
    };
    let end = intervals.remove(&(n + 1)).unwrap_or(n);
    intervals.insert(start, end);
}

fn remove_interval(intervals: &mut BTreeMap<u64, u64>, n: u64) {
    let Some((start, end)) = intervals.range(..=n).next_back().map(|(&s, &e)| (s, e)) else {
        return;
    };
    if end < n {
        return;
    }
    if start == n {
        intervals.remove(&start);
    } else {
        intervals.insert(start, n - 1);
    }
    if n < end {
        intervals.insert(n + 1, end);
    }
}

#[cfg(test)]
mod tests {
    use super::{Suffixes, parse_suffix};

    #[test]
    fn only_a_final_canonical_number_occupies_a_suffix() {
        for bad in ["<1>", "<+2>", "<02>", "<2> ", "<18446744073709551616>"] {
            assert_eq!(parse_suffix(bad.as_bytes()), None);
        }
        let mut names = Suffixes::default();
        names.set("α<2><2>", true);
        names.set("α<2><02>", true);
        names.set("α<2><18446744073709551615>", true);
        assert_eq!(names.first_free("α"), 2);
        assert_eq!(names.first_free("α<2>"), 3);
    }

    #[test]
    fn merging_and_splitting_ranges_matches_a_linear_search() {
        let mut names = Suffixes::default();
        let mut used = [false; 32];
        for occupied in [true, false] {
            for i in (0..32).step_by(2).chain((1..32).step_by(2)) {
                let name = format!("x<{}>", i + 2);
                names.set(&name, occupied);
                names.set(&name, occupied);
                used[i] = occupied;
                let gap = used.iter().take_while(|&&present| present).count();
                assert_eq!(names.first_free("x"), gap as u64 + 2);
            }
            if occupied {
                assert_eq!(names.families["x"].len(), 1);
                names.set("x<16>", false);
                assert_eq!(names.first_free("x"), 16);
                names.set("x<16>", true);
                assert_eq!(names.first_free("x"), 34);
            }
        }
        assert!(names.families.is_empty());
    }
}
