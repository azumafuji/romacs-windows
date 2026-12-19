//! gnulib diffseq.h `compareseq` as editfns.c configures it for
//! `replace-region-contents`: Myers' O(ND) difference with Eggert's
//! `TOO_EXPENSIVE` and big-snake heuristics, over character codes. The
//! partition choices are GNU's, so the edit script, and with it which
//! markers and properties survive a replacement, is GNU's.

/// diffseq.h `SNAKE_LIMIT`: snakes longer than this are "big".
const SNAKE_LIMIT: isize = 20;

/// The characters each sequence loses (A) and gains (B), or None when the
/// comparison passed DEADLINE or the diagonal tables could not be reserved.
pub(crate) fn compare(a: &[u32], b: &[u32], too_expensive: isize, deadline: Option<std::time::Instant>) -> Option<(Vec<bool>, Vec<bool>)> {
    let diags = a.len() + b.len() + 3;
    let mut forward = Vec::new();
    let mut backward = Vec::new();
    // editfns.c falls back to a plain replacement when this cannot be had.
    forward.try_reserve_exact(diags).ok()?;
    backward.try_reserve_exact(diags).ok()?;
    forward.resize(diags, 0);
    backward.resize(diags, 0);
    let end = Point { x: a.len().cast_signed(), y: b.len().cast_signed() };
    let frontier = |xs| Frontier { xs, zero: end.y + 1, low: 0, high: 0 };
    let mut cx = Context {
        a, b, forward: frontier(forward), backward: frontier(backward), too_expensive, deadline,
        quit: 0, aborted: false,
        deletions: vec![false; a.len()], insertions: vec![false; b.len()],
    };
    cx.compareseq(Region { start: Point { x: 0, y: 0 }, end, minimal: false })?;
    Some((cx.deletions, cx.insertions))
}

/// The change runs of an edit script, as editfns.c walks them: from the
/// end backwards, each (A-START, A-END, B-START, B-END), zero-based.
pub(crate) fn runs(deletions: &[bool], insertions: &[bool]) -> Vec<(usize, usize, usize, usize)> {
    let (mut i, mut j) = (deletions.len().cast_signed(), insertions.len().cast_signed());
    let set = |bits: &[bool], k: isize| k > 0 && bits[k.cast_unsigned() - 1];
    let mut out = Vec::new();
    while i >= 0 || j >= 0 {
        if set(deletions, i) || set(insertions, j) {
            let (end_a, end_b) = (i, j);
            while set(deletions, i) { i -= 1; }
            while set(insertions, j) { j -= 1; }
            out.push((i.cast_unsigned(), end_a.cast_unsigned(), j.cast_unsigned(), end_b.cast_unsigned()));
        }
        i -= 1;
        j -= 1;
    }
    out
}

struct Context<'a> {
    a: &'a [u32],
    b: &'a [u32],
    forward: Frontier,
    backward: Frontier,
    too_expensive: isize,
    deadline: Option<std::time::Instant>,
    /// `buffer_chars_equal`'s quit counter: the deadline is read when it wraps.
    quit: u16,
    aborted: bool,
    deletions: Vec<bool>,
    insertions: Vec<bool>,
}

/// An edit-graph vertex. X and Y index A and B respectively.
#[derive(Clone, Copy)]
struct Point { x: isize, y: isize }

impl Point {
    fn diagonal(self) -> isize { self.x - self.y }
    fn sum(self) -> isize { self.x + self.y }
    fn before(self, other: Self) -> bool { self.x < other.x && self.y < other.y }
}

#[derive(Clone, Copy)]
struct Region { start: Point, end: Point, minimal: bool }

/// A meeting proves both halves minimal. A heuristic commits just one.
#[derive(Clone, Copy)]
enum Minimal { Prefix, Suffix, Both }

impl Region {
    /// Recurse on the shorter half first, preferring the prefix on a tie.
    fn split(self, at: Point, minimal: Minimal) -> (Self, Self) {
        let prefix = Self { start: self.start, end: at, minimal: !matches!(minimal, Minimal::Suffix) };
        let suffix = Self { start: at, end: self.end, minimal: !matches!(minimal, Minimal::Prefix) };
        if self.end.sum() - at.sum() < at.sum() - self.start.sum() {
            (suffix, prefix)
        } else {
            (prefix, suffix)
        }
    }
}

/// Furthest X reached on each diagonal in one search direction. The table
/// is reused at every partition, with a sentinel outside each active edge.
struct Frontier {
    xs: Vec<isize>,
    zero: isize,
    low: isize,
    high: isize,
}

impl Frontier {
    fn start(&mut self, point: Point) {
        self.low = point.diagonal();
        self.high = self.low;
        self.set(self.low, point.x);
    }

    fn set(&mut self, diagonal: isize, x: isize) {
        self.xs[(diagonal + self.zero).cast_unsigned()] = x;
    }

    fn x(&self, diagonal: isize) -> isize {
        self.xs[(diagonal + self.zero).cast_unsigned()]
    }

    fn contains(&self, diagonal: isize) -> bool {
        self.low <= diagonal && diagonal <= self.high
    }

    fn expand(&mut self, region: Region, sentinel: isize) {
        if self.low > region.start.x - region.end.y {
            self.low -= 1;
            self.set(self.low - 1, sentinel);
        } else {
            self.low += 1;
        }
        if self.high < region.end.x - region.start.y {
            self.high += 1;
            self.set(self.high + 1, sentinel);
        } else {
            self.high -= 1;
        }
    }

    /// GNU visits every other diagonal in descending order. The first
    /// equal-cost candidate wins, so the order determines the edit script.
    fn diagonals(&self) -> impl Iterator<Item = isize> + use<> {
        let (low, mut next) = (self.low, self.high);
        std::iter::from_fn(move || {
            if next < low { return None; }
            let diagonal = next;
            next -= 2;
            Some(diagonal)
        })
    }
}

impl Context<'_> {
    fn early_abort(&self) -> bool {
        self.deadline.is_some_and(|d| d < crate::host::monotonic())
    }

    /// `buffer_chars_equal`: an abort found here unwinds the whole comparison,
    /// as GNU's longjmp does.
    fn equal(&mut self, x: isize, y: isize) -> bool {
        self.quit = self.quit.wrapping_add(1);
        if self.quit == 0 && self.early_abort() { self.aborted = true; }
        !self.aborted && self.a[x.cast_unsigned()] == self.b[y.cast_unsigned()]
    }

    fn skip_prefix(&mut self, mut start: Point, end: Point) -> Point {
        while start.before(end) && self.equal(start.x, start.y) {
            start.x += 1;
            start.y += 1;
        }
        start
    }

    fn skip_suffix(&mut self, start: Point, mut end: Point) -> Point {
        while start.before(end) && self.equal(end.x - 1, end.y - 1) {
            end.x -= 1;
            end.y -= 1;
        }
        end
    }

    /// diffseq.h `diag`: grow the two searches by one edit each. On an odd
    /// path length they can first meet in the forward pass, on an even
    /// length in the backward pass.
    fn diag(&mut self, region: Region) -> Option<(Region, Region)> {
        let odd = (region.start.diagonal() - region.end.diagonal()) & 1 != 0;
        self.forward.start(region.start);
        self.backward.start(region.end);
        let mut cost = 1;
        let halves = loop {
            let mut big_snake = false;
            if let Some(at) = self.advance_forward(region, odd, &mut big_snake)
                .or_else(|| self.advance_backward(region, !odd, &mut big_snake))
            {
                break region.split(at, Minimal::Both);
            }
            if self.aborted { return None; }
            if !region.minimal {
                if cost > 200 && big_snake {
                    if let Some(at) = self.forward_snake(region, cost) {
                        break region.split(at, Minimal::Prefix);
                    }
                    if let Some(at) = self.backward_snake(region, cost) {
                        break region.split(at, Minimal::Suffix);
                    }
                }
                if cost >= self.too_expensive {
                    break self.halfway(region);
                }
            }
            cost += 1;
        };
        (!self.aborted).then_some(halves)
    }

    fn advance_forward(&mut self, region: Region, check_overlap: bool, big_snake: &mut bool) -> Option<Point> {
        self.forward.expand(region, -1);
        for diagonal in self.forward.diagonals() {
            let left = self.forward.x(diagonal - 1);
            let right = self.forward.x(diagonal + 1);
            let x = if left < right { right } else { left + 1 };
            let at = self.skip_prefix(Point { x, y: x - diagonal }, region.end);
            *big_snake |= at.x - x > SNAKE_LIMIT;
            self.forward.set(diagonal, at.x);
            if check_overlap && self.backward.contains(diagonal) && self.backward.x(diagonal) <= at.x {
                return Some(at);
            }
        }
        None
    }

    fn advance_backward(&mut self, region: Region, check_overlap: bool, big_snake: &mut bool) -> Option<Point> {
        self.backward.expand(region, isize::MAX);
        for diagonal in self.backward.diagonals() {
            let left = self.backward.x(diagonal - 1);
            let right = self.backward.x(diagonal + 1);
            let x = if left < right { left } else { right - 1 };
            let at = self.skip_suffix(region.start, Point { x, y: x - diagonal });
            *big_snake |= x - at.x > SNAKE_LIMIT;
            self.backward.set(diagonal, at.x);
            if check_overlap && self.forward.contains(diagonal) && at.x <= self.forward.x(diagonal) {
                return Some(at);
            }
        }
        None
    }

    /// The forward diagonal with the most progress, ending in a big snake.
    fn forward_snake(&mut self, region: Region, cost: isize) -> Option<Point> {
        let (mut best, mut candidate) = (0, None);
        for diagonal in self.forward.diagonals() {
            let x = self.forward.x(diagonal);
            let at = Point { x, y: x - diagonal };
            let progress = at.sum() - region.start.sum();
            let drift = (diagonal - region.start.diagonal()).abs();
            if progress > 12 * (cost + drift) && progress > best
                && region.start.x + SNAKE_LIMIT <= x && region.start.y + SNAKE_LIMIT <= at.y
                && at.before(region.end)
                && (1..=SNAKE_LIMIT).all(|k| self.equal(x - k, at.y - k))
            {
                best = progress;
                candidate = Some(at);
            }
        }
        candidate
    }

    /// The backward diagonal with the most progress, starting a big snake.
    fn backward_snake(&mut self, region: Region, cost: isize) -> Option<Point> {
        let (mut best, mut candidate) = (0, None);
        for diagonal in self.backward.diagonals() {
            let x = self.backward.x(diagonal);
            let at = Point { x, y: x - diagonal };
            let progress = region.end.sum() - at.sum();
            let drift = (diagonal - region.end.diagonal()).abs();
            if progress > 12 * (cost + drift) && progress > best
                && region.start.before(at)
                && x <= region.end.x - SNAKE_LIMIT && at.y <= region.end.y - SNAKE_LIMIT
                && (0..SNAKE_LIMIT).all(|k| self.equal(x + k, at.y + k))
            {
                best = progress;
                candidate = Some(at);
            }
        }
        candidate
    }

    /// Past `TOO_EXPENSIVE`, clip each diagonal to the region and take
    /// the more advanced search. GNU prefers the backward search on a tie.
    fn halfway(&self, region: Region) -> (Region, Region) {
        let mut prefix = region.start;
        for diagonal in self.forward.diagonals() {
            let x = self.forward.x(diagonal).min(region.end.x).min(region.end.y + diagonal);
            let at = Point { x, y: x - diagonal };
            if prefix.sum() < at.sum() { prefix = at; }
        }
        let mut suffix = region.end;
        for diagonal in self.backward.diagonals() {
            let x = self.backward.x(diagonal).max(region.start.x).max(region.start.y + diagonal);
            let at = Point { x, y: x - diagonal };
            if at.sum() < suffix.sum() { suffix = at; }
        }
        if region.end.sum() - suffix.sum() < prefix.sum() - region.start.sum() {
            region.split(prefix, Minimal::Prefix)
        } else {
            region.split(suffix, Minimal::Suffix)
        }
    }

    /// diffseq.h `compareseq` recurses into the smaller half only, so its
    /// depth stays logarithmic. A deadline abort discards the entire script.
    fn compareseq(&mut self, mut region: Region) -> Option<()> {
        loop {
            region.start = self.skip_prefix(region.start, region.end);
            region.end = self.skip_suffix(region.start, region.end);
            if self.aborted { return None; }
            if region.start.x == region.end.x {
                for y in region.start.y..region.end.y {
                    self.insertions[y.cast_unsigned()] = true;
                    if self.early_abort() { return None; }
                }
                return Some(());
            }
            if region.start.y == region.end.y {
                for x in region.start.x..region.end.x {
                    self.deletions[x.cast_unsigned()] = true;
                    if self.early_abort() { return None; }
                }
                return Some(());
            }
            let (first, second) = self.diag(region)?;
            self.compareseq(first)?;
            region = second;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(a: &str, b: &str) -> Vec<(usize, usize, usize, usize)> {
        script_at_cost(a, b, 1_000_000)
    }

    fn script_at_cost(a: &str, b: &str, cost: isize) -> Vec<(usize, usize, usize, usize)> {
        let (a, b): (Vec<u32>, Vec<u32>) = (a.chars().map(u32::from).collect(), b.chars().map(u32::from).collect());
        let (deletions, insertions) = compare(&a, &b, cost, None).unwrap();
        runs(&deletions, &insertions)
    }

    #[test]
    fn runs_cover_exactly_the_differences_walking_backwards() {
        assert_eq!(script("abc", "abc"), vec![]);
        assert_eq!(script("abc", "abXc"), vec![(2, 2, 2, 3)]);
        assert_eq!(script("abXc", "abc"), vec![(2, 3, 2, 2)]);
        assert_eq!(script("abc", "aXbYc"), vec![(2, 2, 3, 4), (1, 1, 1, 2)]);
        assert_eq!(script("abc", ""), vec![(0, 3, 0, 0)]);
    }

    #[test]
    fn equal_cost_paths_keep_the_characters_selected_by_gnu() {
        // Label each source character with its position before calling
        // replace-region-contents. GNU keeps "ba" at different offsets in
        // the replacement when the first round reaches the cost limit.
        assert_eq!(script("abba", "baab"), vec![(4, 4, 2, 4), (0, 2, 0, 0)]);
        assert_eq!(script_at_cost("abba", "baab", 1), vec![(4, 4, 3, 4), (3, 3, 1, 2), (0, 2, 0, 0)]);
    }

    #[test]
    fn a_passed_deadline_abandons_the_comparison() {
        let a: Vec<u32> = (0..200_000).map(|i| i % 7).collect();
        let b: Vec<u32> = (0..200_000).map(|i| i % 11).collect();
        assert!(compare(&a, &b, 1_000_000, Some(crate::host::monotonic())).is_none());
    }
}
