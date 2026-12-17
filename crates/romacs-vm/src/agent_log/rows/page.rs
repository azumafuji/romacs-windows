//! Partial selection for `read_candidates` pages.

use std::cmp::Ordering;

fn cmp_desc(a: &(String, f64), b: &(String, f64)) -> Ordering { b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)) }

/// Partition `visible` with `select_nth_unstable_by` and sort only `[start, end)`.
pub(super) fn select(mut visible: Vec<(String, f64)>, offset: usize, limit: usize, attention_len: usize) -> (Vec<(String, f64)>, usize) {
    let len = visible.len();
    let start = offset.min(len);
    let span = if offset == 0 { limit.saturating_add(attention_len) } else { limit };
    let end = start.saturating_add(span).min(len);
    let more = len - end;
    if start == end { return (Vec::new(), more); }
    if end < len { visible.select_nth_unstable_by(end, cmp_desc); }
    visible.truncate(end);
    if start > 0 { visible.select_nth_unstable_by(start, cmp_desc); }
    let mut recent = visible.split_off(start);
    recent.sort_unstable_by(cmp_desc);
    (recent, more)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(p: &[(String, f64)]) -> Vec<(&str, u64)> { p.iter().map(|(id, t)| (id.as_str(), t.to_bits())).collect() }

    #[test]
    fn select_matches_full_sort_for_ties_attention_and_edge_pages() {
        let cases: [Vec<(String, f64)>; 3] = [
            Vec::new(),
            vec![("only".to_owned(), 100.0)],
            [
                ("t1-b", 10.0), ("neg0", -0.0), ("t2-c", 20.0), ("t1-a", 10.0), ("nan", f64::NAN), ("t2-a", 20.0),
                ("pos0-b", 0.0), ("t1-c", 10.0), ("ninf", f64::NEG_INFINITY), ("pos0-a", 0.0), ("pinf", f64::INFINITY), ("t2-b", 20.0),
            ].into_iter().map(|(id, t)| (id.to_owned(), t)).collect(),
        ];
        for visible in cases {
            let len = visible.len();
            let mut full = visible.clone();
            full.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
            for offset in [0, 1, 2, len.saturating_sub(1), len, len + 3, usize::MAX] {
                for limit in [0, 1, 2, 4, len, len + 3, usize::MAX] {
                    for attn in [0, 1, 3, usize::MAX] {
                        let (got, more) = select(visible.clone(), offset, limit, attn);
                        let start = offset.min(len);
                        let end = start.saturating_add(if offset == 0 { limit.saturating_add(attn) } else { limit }).min(len);
                        assert_eq!((bits(&got), more), (bits(&full[start..end]), len - end));
                    }
                }
            }
        }
    }
}
