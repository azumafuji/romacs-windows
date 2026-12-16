//! A text's spelling state across its edits: the misspelled words found,
//! the parts already checked, and the job out on the checking thread.
//! Positions are character offsets into the text. An edit drops the marks
//! and the checked status it touches, shifts what follows, and drops any
//! span of the job out that it touches, so a landing never paints a word
//! the job did not see.

use std::ops::Range;

fn to_stored(r: Range<usize>) -> Range<isize> {
    isize::try_from(r.start).unwrap_or(isize::MAX)..isize::try_from(r.end).unwrap_or(isize::MAX)
}

fn delta_isize(start: usize, end: usize, inserted: usize) -> isize {
    isize::try_from(inserted).unwrap_or(isize::MAX)
        - isize::try_from(end.saturating_sub(start)).unwrap_or(isize::MAX)
}

fn shift_range(r: &Range<usize>, shift: isize) -> Range<usize> {
    let apply = |p: usize| usize::try_from(isize::try_from(p).unwrap_or(isize::MAX) + shift).unwrap_or(0);
    apply(r.start)..apply(r.end)
}

/// Sorted, disjoint, non-empty ranges with a gap-shifted offset split:
/// entries `0..split` hold exact logical positions, while `split..` hold
/// stored positions shifted by `delta` (`logical = stored + delta`).
#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
struct ShiftedRanges {
    items: Vec<Range<isize>>,
    split: usize,
    delta: isize,
}

impl PartialEq for ShiftedRanges {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && (0..self.len()).all(|i| self.get(i) == other.get(i))
    }
}

impl Eq for ShiftedRanges {}

impl ShiftedRanges {
    fn len(&self) -> usize {
        self.items.len()
    }

    fn get(&self, idx: usize) -> Range<usize> {
        let r = &self.items[idx];
        let d = if idx >= self.split { self.delta } else { 0 };
        usize::try_from(r.start + d).unwrap_or(0)..usize::try_from(r.end + d).unwrap_or(0)
    }

    fn partition_point(&self, mut pred: impl FnMut(Range<usize>) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.items.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if pred(self.get(mid)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn move_split_to(&mut self, target: usize) {
        if self.delta == 0 {
            self.split = target;
            return;
        }
        if target > self.split {
            for r in &mut self.items[self.split..target] {
                r.start += self.delta;
                r.end += self.delta;
            }
        } else if target < self.split {
            for r in &mut self.items[target..self.split] {
                r.start -= self.delta;
                r.end -= self.delta;
            }
        }
        self.split = target;
        if self.split == self.items.len() {
            self.delta = 0;
        }
    }

    fn splice_logical<I: IntoIterator<Item = Range<usize>>>(
        &mut self,
        range: Range<usize>,
        replacement: I,
    ) {
        self.move_split_to(range.end);
        let tail = self.items.len() - range.end;
        self.items.splice(range, replacement.into_iter().map(to_stored));
        self.split = self.items.len() - tail;
        if self.split == self.items.len() {
            self.delta = 0;
        }
    }

    fn shift_from(&mut self, index: usize, shift: isize) {
        if shift == 0 || index == self.items.len() {
            return;
        }
        self.move_split_to(index);
        self.delta += shift;
        if self.delta == 0 {
            self.split = self.items.len();
        }
    }

    #[cfg(test)]
    fn to_vec(&self) -> Vec<Range<usize>> {
        (0..self.len()).map(|i| self.get(i)).collect()
    }
}

/// Ascending, disjoint, non-empty ranges, merged where they touch.
#[derive(Clone, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub struct RangeSet(ShiftedRanges);

impl RangeSet {
    /// Add R, merging it with the ranges it touches.
    pub fn insert(&mut self, r: Range<usize>) {
        if r.is_empty() { return; }
        let first = self.0.partition_point(|x| x.end < r.start);
        let last = self.0.partition_point(|x| x.start <= r.end);
        let merged = (first..last).fold(r, |m, i| {
            let x = self.0.get(i);
            m.start.min(x.start)..m.end.max(x.end)
        });
        self.0.splice_logical(first..last, [merged]);
    }

    /// Remove R.
    pub fn remove(&mut self, r: Range<usize>) {
        if r.is_empty() { return; }
        let first = self.0.partition_point(|x| x.end <= r.start);
        let last = self.0.partition_point(|x| x.start < r.end);
        if first == last { return; }
        let left = self.0.get(first);
        let right = self.0.get(last - 1);
        let kept = [
            (left.start < r.start).then_some(left.start..r.start),
            (r.end < right.end).then_some(r.end..right.end),
        ];
        self.0.splice_logical(first..last, kept.into_iter().flatten());
    }

    /// The parts of R not in the set.
    #[must_use]
    pub fn gaps(&self, r: Range<usize>) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut at = r.start;
        let first = self.0.partition_point(|x| x.end <= r.start);
        for i in first..self.0.len() {
            let x = self.0.get(i);
            if x.start >= r.end { break; }
            if x.start > at { out.push(at..x.start); }
            at = at.max(x.end);
        }
        if at < r.end { out.push(at..r.end); }
        out
    }

    /// START..END was replaced by INSERTED characters: drop what it covered
    /// and shift what follows.
    fn edit(&mut self, start: usize, end: usize, inserted: usize) {
        if start == end && inserted == 0 { return; }
        if start < end {
            self.remove(start..end);
        } else {
            // A range around an insertion keeps both sides of it, not the inserted text.
            let idx = self.0.partition_point(|x| x.end <= start);
            if idx < self.0.len() {
                let x = self.0.get(idx);
                if x.start < start && start < x.end {
                    self.0.splice_logical(idx..idx + 1, [x.start..start, start..x.end]);
                }
            }
        }
        let after = self.0.partition_point(|x| x.end <= start);
        self.0.shift_from(after, delta_isize(start, end, inserted));
        if inserted == 0 && after > 0 && after < self.0.len() {
            let prev = self.0.get(after - 1);
            let next = self.0.get(after);
            if prev.end == next.start {
                self.0.splice_logical(after - 1..after + 1, std::iter::once(prev.start..next.end));
            }
        }
    }
}

/// The job out on the thread: its spans as edits since have moved them,
/// none for a span an edit touched.
#[derive(Clone, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
struct Pending {
    id: u64,
    spans: Vec<Option<Range<usize>>>,
}

/// One text's marks.
#[derive(Clone, Debug, Default, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub struct Marks {
    errors: ShiftedRanges,
    checked: RangeSet,
    pending: Option<Pending>,
    jobs: u64,
}

/// Whether edit START..END touches R, adjacency included: a word grown at
/// either end is a different word.
fn touches(r: &Range<usize>, start: usize, end: usize) -> bool {
    r.start <= end && start <= r.end
}

impl Marks {
    /// START..END of the text was replaced by INSERTED characters.
    pub fn edit(&mut self, start: usize, end: usize, inserted: usize) {
        let shift = delta_isize(start, end, inserted);
        // Errors are sorted and disjoint: those touching the edit are a run.
        let first = self.errors.partition_point(|r| r.end < start);
        let last = self.errors.partition_point(|r| r.start <= end);
        if first < last {
            self.errors.splice_logical(first..last, std::iter::empty());
        }
        self.errors.shift_from(first, shift);
        self.checked.edit(start, end, inserted);
        // The words either side of the edit are other words now.
        self.checked.remove(start.saturating_sub(1)..start + inserted + 1);
        if let Some(p) = &mut self.pending {
            for span in &mut p.spans {
                *span = span
                    .take()
                    .filter(|r| !touches(r, start, end))
                    .map(|r| if r.start > end { shift_range(&r, shift) } else { r });
            }
        }
    }

    /// The parts of R not yet checked.
    #[must_use]
    pub fn unchecked(&self, r: Range<usize>) -> Vec<Range<usize>> {
        self.checked.gaps(r)
    }

    /// A job checking SPANS goes out: its id.
    pub fn begin(&mut self, spans: &[Range<usize>]) -> u64 {
        self.jobs += 1;
        self.pending = Some(Pending { id: self.jobs, spans: spans.iter().cloned().map(Some).collect() });
        self.jobs
    }

    #[cfg(test)]
    pub fn land(&mut self, id: u64, errors: &[Vec<Range<usize>>]) -> bool {
        self.land_matching(id, errors, |_| true)
    }

    /// Land every error of job ID on the spans no edit touched. Report a
    /// changed span if it replaced old marks or any new mark matches, in
    /// the text's current character coordinates.
    pub fn land_matching(&mut self, id: u64, errors: &[Vec<Range<usize>>], mut matches: impl FnMut(Range<usize>) -> bool) -> bool {
        let Some(p) = self.pending.take_if(|p| p.id == id) else { return false };
        let mut changed = false;
        for (span, found) in p.spans.iter().zip(errors) {
            let Some(span) = span else { continue };
            self.checked.insert(span.clone());
            let first = self.errors.partition_point(|r| r.end <= span.start);
            let last = self.errors.partition_point(|r| r.start < span.end);
            let same = (last - first) == found.len()
                && (first..last).zip(found).all(|(i, r)| {
                    self.errors.get(i) == (span.start + r.start..span.start + r.end)
                });
            if !same {
                let new = found.iter().map(|r| span.start + r.start..span.start + r.end);
                changed = changed || first != last || new.clone().any(&mut matches);
                self.errors.splice_logical(first..last, new);
            }
        }
        changed
    }

    /// Ordered marks starting with the one covering AT or the next after it.
    pub(crate) fn errors_from(&self, at: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let first = if at == 0 { 0 } else { self.errors.partition_point(|x| x.end <= at) };
        (first..self.errors.len()).map(|i| self.errors.get(i))
    }

    /// The misspelled ranges overlapping R.
    #[must_use]
    pub fn errors_in(&self, r: Range<usize>) -> Vec<Range<usize>> {
        self.errors_from(r.start).take_while(|x| x.start < r.end).collect()
    }

    /// Forget everything, including the job out. Return whether any marks went away.
    pub fn reset(&mut self) -> bool {
        let changed = self.errors.len() != 0;
        *self = Marks { jobs: self.jobs, ..Marks::default() };
        changed
    }
}

#[cfg(test)]
#[expect(clippy::single_range_in_vec_init, reason = "one span or one error is a case")]
mod tests {
    use super::*;

    fn set(rs: &[Range<usize>]) -> RangeSet {
        let mut s = RangeSet::default();
        rs.iter().cloned().for_each(|r| s.insert(r));
        s
    }

    #[test]
    fn range_set_merges_removes_and_finds_gaps() {
        let mut s = set(&[0..3, 5..8, 3..4]);
        assert_eq!(s.0.to_vec(), [0..4, 5..8]);
        s.remove(2..6);
        assert_eq!(s.0.to_vec(), [0..2, 6..8]);
        assert_eq!(s.gaps(1..10), [2..6, 8..10]);
        assert_eq!(set(&[]).gaps(0..4), [0..4]);
    }

    #[test]
    fn range_set_edit_drops_the_edit_and_shifts_the_rest() {
        let mut s = set(&[0..10, 20..30]);
        s.edit(5, 7, 0);
        assert_eq!(s.0.to_vec(), [0..8, 18..28]);
        s.edit(2, 2, 3);
        assert_eq!(s.0.to_vec(), [0..2, 5..11, 21..31]);
    }

    fn landed(spans: &[Range<usize>], errors: &[Vec<Range<usize>>]) -> Marks {
        let mut m = Marks::default();
        let id = m.begin(spans);
        assert!(m.land(id, errors));
        m
    }

    #[test]
    fn land_marks_errors_and_checked_spans() {
        let m = landed(&[10..30], &[vec![2..5, 8..9]]);
        assert_eq!(m.errors_in(0..100), [12..15, 18..19]);
        assert_eq!(m.unchecked(0..40), [0..10, 30..40]);
        assert!(m.pending.is_none());
    }

    #[test]
    fn edits_drop_touched_errors_and_shift_later_ones() {
        let mut m = landed(&[0..40], &[vec![2..5, 10..14, 20..24]]);
        // Typing right after the second error changes that word.
        m.edit(14, 14, 2);
        assert_eq!(m.errors_in(0..100), [2..5, 22..26]);
        assert_eq!(m.unchecked(0..42), [13..17]);
        m.edit(0, 1, 0);
        assert_eq!(m.errors_in(0..100), [1..4, 21..25]);
    }

    #[test]
    fn a_span_edited_while_out_stays_unchecked() {
        let mut m = Marks::default();
        let id = m.begin(&[0..10, 20..30]);
        m.edit(5, 5, 1);
        m.edit(0, 0, 2);
        m.land(id, &[vec![1..3], vec![0..4]]);
        assert_eq!(m.errors_in(0..100), [23..27]);
        assert_eq!(m.unchecked(0..33), [0..23]);
    }

    #[test]
    fn stale_jobs_are_ignored_after_reset() {
        let mut m = Marks::default();
        let id = m.begin(&[0..10]);
        m.reset();
        assert!(!m.land(id, &[vec![0..2]]));
        let again = m.begin(&[0..10]);
        assert_ne!(id, again);
    }

    #[test]
    fn rechecking_a_span_replaces_its_errors() {
        let mut m = landed(&[0..20], &[vec![0..3, 10..13]]);
        let id = m.begin(&[0..20]);
        assert!(m.land(id, &[vec![10..13]]));
        assert_eq!(m.errors_in(0..20), [10..13]);
        let id = m.begin(&[0..20]);
        assert!(!m.land(id, &[vec![10..13]]));
    }

    #[test]
    fn a_recheck_removing_an_old_mark_counts_even_when_new_marks_do_not_match() {
        let mut m = landed(&[10..30], &[vec![0..3]]);
        let id = m.begin(&[10..30]);
        assert!(m.land_matching(id, &[vec![]], |_| false));
        assert!(m.errors_in(0..30).is_empty());
        assert!(!m.reset());
        let id = m.begin(&[10..30]);
        assert!(!m.land_matching(id, &[vec![0..3]], |_| false));
        assert_eq!(m.errors_in(0..30), [10..13]);
        assert!(m.reset());
    }

    #[derive(Default)]
    struct RefRangeSet(Vec<Range<usize>>);
    impl RefRangeSet {
        fn insert(&mut self, r: Range<usize>) {
            if r.is_empty() { return; }
            let first = self.0.partition_point(|x| x.end < r.start);
            let last = self.0.partition_point(|x| x.start <= r.end);
            let merged = self.0[first..last].iter().fold(r, |m, x| m.start.min(x.start)..m.end.max(x.end));
            self.0.splice(first..last, [merged]);
        }
        fn remove(&mut self, r: Range<usize>) {
            if r.is_empty() { return; }
            let first = self.0.partition_point(|x| x.end <= r.start);
            let last = self.0.partition_point(|x| x.start < r.end);
            let kept: Vec<Range<usize>> = self.0[first..last].iter()
                .flat_map(|x| [x.start..r.start.max(x.start).min(x.end), r.end.min(x.end).max(x.start)..x.end])
                .filter(|x| !x.is_empty())
                .collect();
            self.0.splice(first..last, kept);
        }
        fn gaps(&self, r: Range<usize>) -> Vec<Range<usize>> {
            let mut out = Vec::new();
            let mut at = r.start;
            let first = self.0.partition_point(|x| x.end <= r.start);
            for x in self.0[first..].iter().take_while(|x| x.start < r.end) {
                if x.start > at { out.push(at..x.start); }
                at = at.max(x.end);
            }
            if at < r.end { out.push(at..r.end); }
            out
        }
        fn edit(&mut self, start: usize, end: usize, inserted: usize) {
            if start == end && inserted == 0 { return; }
            self.remove(start..end);
            let delta = |p: usize| p + inserted - (end - start);
            let after = self.0.partition_point(|x| x.end <= start);
            let rest: Vec<Range<usize>> = self.0.drain(after..).collect();
            let moved = rest.into_iter().flat_map(|x| {
                if x.start >= end { [delta(x.start)..delta(x.end), 0..0] } else { [x.start..start, delta(end)..delta(x.end)] }
            });
            moved.filter(|x| !x.is_empty()).collect::<Vec<_>>().into_iter().for_each(|x| self.insert(x));
        }
    }

    #[test]
    fn shifted_marks_match_naive_oracle_across_random_edits_and_jumps() {
        let mut fast = Marks::default();
        let mut ref_checked = RefRangeSet::default();
        let mut len = 500usize;
        // Seed initial checked ranges and errors across the buffer.
        let init_errs: Vec<Range<usize>> = (0..50).map(|k| k * 10 + 1..k * 10 + 4).collect();
        let id = fast.begin(&[0..len]);
        fast.land(id, std::slice::from_ref(&init_errs));
        ref_checked.insert(0..len);
        let mut ref_errors = init_errs;

        let mut seed = 0x5EED_CAFE_1234_5678u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed & 0x7fff_ffff).unwrap_or(0)
        };

        for step in 0..400 {
            if step % 25 == 0 {
                let s = next() % (len.max(1));
                let e = (s + 1 + next() % 40).min(len.max(s + 1));
                let mut rel = Vec::new();
                if e - s >= 6 {
                    rel.push(1..3);
                }
                let job = fast.begin(&[s..e]);
                fast.land(job, std::slice::from_ref(&rel));
                ref_checked.insert(s..e);
                let first = ref_errors.partition_point(|r| r.end <= s);
                let last = ref_errors.partition_point(|r| r.start < e);
                ref_errors.splice(first..last, rel.iter().map(|r| s + r.start..s + r.end));
            } else {
                let start = next() % (len + 1);
                let del = (next() % 12).min(len - start);
                let end = start + del;
                let inserted = next() % 10;
                fast.edit(start, end, inserted);
                let first = ref_errors.partition_point(|r| r.end < start);
                let last = first + ref_errors[first..].partition_point(|r| r.start <= end);
                ref_errors.drain(first..last);
                for r in &mut ref_errors[first..] {
                    *r = r.start + inserted - (end - start)..r.end + inserted - (end - start);
                }
                ref_checked.edit(start, end, inserted);
                ref_checked.remove(start.saturating_sub(1)..start + inserted + 1);
                len = len + inserted - del;
            }
            assert_eq!(fast.errors_in(0..len + 50), ref_errors, "errors mismatch at step {step}");
            assert_eq!(fast.unchecked(0..len + 50), ref_checked.gaps(0..len + 50), "unchecked mismatch at step {step}");
            let q_start = next() % (len + 1);
            let q_end = q_start + next() % 50;
            let f = ref_errors.partition_point(|x| x.end <= q_start);
            let l = ref_errors.partition_point(|x| x.start < q_end);
            assert_eq!(fast.errors_in(q_start..q_end), &ref_errors[f..l.max(f)]);
        }

        // Logical PartialEq holds even when one instance has a non-zero split delta.
        let mut copy = Marks::default();
        let id = copy.begin(&[0..100]);
        copy.land(id, &[vec![5..8, 30..34]]);
        copy.edit(10, 10, 5);
        let mut fresh = Marks::default();
        let id2 = fresh.begin(&[0..9, 16..105]);
        fresh.land(id2, &[vec![5..8], vec![19..23]]);
        assert_eq!(copy.errors_in(0..200), fresh.errors_in(0..200));
        assert_eq!(copy.unchecked(0..200), fresh.unchecked(0..200));
        assert_eq!(copy.errors, fresh.errors);
        assert_eq!(copy.checked, fresh.checked);
    }
}
