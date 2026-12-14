//! GNU sort.c's `tim_sort`, comparison for comparison, as a machine that
//! stops at each one: natural runs (`count_run`, a strictly descending one
//! reversed), short runs extended to minrun by binary insertion, the
//! powersort merge order, and `merge_lo`/`merge_hi` with galloping. A
//! predicate written in Lisp sees GNU's calls, with GNU's arguments, in
//! GNU's order: N - 1 calls on an ordered or a reversed input.
//!
//! Pure: each step reads and moves the elements of a slice it is handed,
//! the input in its first `n` and the merges' scratch after them, and asks
//! its caller to compare two of them by index. Between steps it holds only
//! integers, its registers (`save`, `load`) and the merge stack in its
//! caller's `Register`s, so nothing it keeps is a heap reference.

/// sort.c `GALLOP_WIN_MIN`: wins in a row before a merge gallops.
const GALLOP_WIN_MIN: usize = 7;

#[cfg(test)]
mod tests;

/// What the machine asks for next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Whether the element at the first index sorts before the one at the
    /// second: the predicate's answer goes to the next `resume`.
    Compare(usize, usize),
    Done,
}

/// The comparison a step stopped at, which the answer resumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// `count_run`'s first comparison, and its later ones.
    RunFirst,
    Run,
    /// `binarysort`'s bisection for the element at `i`.
    Insert,
    /// A gallop's comparison (`Gallop`), for `then`.
    Gallop,
    /// `merge_lo`'s and `merge_hi`'s one-at-a-time comparisons.
    Lo,
    Hi,
}
const ATS: [At; 6] = [At::RunFirst, At::Run, At::Insert, At::Gallop, At::Lo, At::Hi];

/// What a finished gallop goes on with: `merge_at`'s two trims, and the
/// two gallops of each merge's galloping mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then { TrimA, TrimB, LoA, LoB, HiA, HiB }
const THENS: [Then; 6] = [Then::TrimA, Then::TrimB, Then::LoA, Then::LoB, Then::HiA, Then::HiB];

/// A stretch on the merge stack: its start, length and powersort power.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Stretch { base: usize, len: usize, power: usize }

/// `gallop_left` (RIGHT false) or `gallop_right` for the element at KEY
/// in the LEN sorted elements from BASE, from HINT: the first offset k
/// where P(k) holds, P(k) being `!(a[k] < key)` for the left one and
/// `key < a[k]` for the right one. Its search goes up (P(hint) false) or
/// down from HINT by 1, 3, 7..., then bisects between LAST and OFS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Gallop { right: bool, key: usize, base: usize, len: usize, hint: usize, ofs: usize, last: usize, stage: Stage }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage { #[default] First, Up, Down, Bisect }
const STAGES: [Stage; 4] = [Stage::First, Stage::Up, Stage::Down, Stage::Bisect];

impl Gallop {
    fn new(right: bool, key: usize, (base, len): (usize, usize), hint: usize) -> Self {
        Self { right, key, base, len, hint, ofs: 1, last: 0, stage: Stage::First }
    }
    /// The comparison that tells P at offset K.
    fn ask(&self, k: usize) -> Need {
        let at = self.base + k;
        if self.right { Need::Compare(self.key, at) } else { Need::Compare(at, self.key) }
    }
    fn first(&self) -> Need {
        self.ask(self.hint)
    }
    /// Take the answer to the comparison asked: the next one, or the offset.
    fn answer(&mut self, answer: bool) -> Result<usize, Need> {
        let p = answer == self.right;
        match self.stage {
            Stage::First => self.stage = if p { Stage::Down } else { Stage::Up },
            Stage::Up if !p => (self.last, self.ofs) = (self.ofs, 2 * self.ofs + 1),
            Stage::Down if p => (self.last, self.ofs) = (self.ofs, 2 * self.ofs + 1),
            Stage::Up | Stage::Down => return self.bisect_from_bounds(),
            Stage::Bisect => {
                let m = self.last + ((self.ofs - self.last) >> 1);
                if p { self.ofs = m } else { self.last = m + 1 }
                return self.bisect();
            }
        }
        match self.stage {
            Stage::Up if self.ofs < self.len - self.hint => Err(self.ask(self.hint + self.ofs)),
            Stage::Down if self.ofs <= self.hint => Err(self.ask(self.hint - self.ofs)),
            _ => self.bisect_from_bounds(),
        }
    }
    /// The search's bounds made offsets from BASE: the bisection between.
    fn bisect_from_bounds(&mut self) -> Result<usize, Need> {
        let (last, ofs) = (self.last, self.ofs);
        (self.last, self.ofs) = if self.stage == Stage::Up {
            (self.hint + last + 1, self.hint + ofs.min(self.len - self.hint))
        } else {
            (self.hint + 1 - ofs.min(self.hint + 1), self.hint - last)
        };
        self.stage = Stage::Bisect;
        self.bisect()
    }
    fn bisect(&self) -> Result<usize, Need> {
        if self.last < self.ofs { Err(self.ask(self.last + ((self.ofs - self.last) >> 1))) } else { Ok(self.ofs) }
    }
}

/// `tim_sort` stopped at a comparison. N elements; the merges' scratch
/// starts at N.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimSort {
    n: usize,
    minrun: usize,
    min_gallop: usize,
    at: At,
    then: Then,
    /// The run being found: its start, length so far, whether descending,
    /// and its power once found.
    lo: usize,
    run: usize,
    descending: bool,
    power: usize,
    /// `binarysort`: the element inserted, the bisection's bounds, the
    /// end of the run it extends to.
    i: usize,
    l: usize,
    r: usize,
    hi: usize,
    /// A merge's two runs: their starts while `merge_at` trims them;
    /// `merge_lo`'s ends of A (in the scratch) and B; `merge_hi`'s starts
    /// of A and B (in the scratch). Their elements left, and the wins in a
    /// row of each.
    a: usize,
    b: usize,
    na: usize,
    nb: usize,
    acount: usize,
    bcount: usize,
    gallop: Gallop,
    /// The stretches on the merge stack (`Slices::stack`).
    depth: usize,
}

/// A merge stack register's type: a fixnum of the work vector, or a plain
/// integer under test.
pub trait Register: Copy {
    fn get(self) -> usize;
    fn of(value: usize) -> Self;
}

/// What a step works on: V, the elements, the input's N of them then the
/// merges' scratch; and the merge stack, three registers a stretch, as
/// many as `TimSort::stack` says.
pub struct Slices<'a, T, R> {
    pub v: &'a mut [T],
    pub stack: &'a mut [R],
}
impl<T, R: Register> Slices<'_, T, R> {
    fn stretch(&self, k: usize) -> Stretch {
        let s = &self.stack[3 * k..3 * k + 3];
        Stretch { base: s[0].get(), len: s[1].get(), power: s[2].get() }
    }
    fn set_stretch(&mut self, k: usize, s: Stretch) {
        self.stack[3 * k..3 * k + 3].copy_from_slice(&[R::of(s.base), R::of(s.len), R::of(s.power)]);
    }
}


impl TimSort {
    /// A sort of N elements, N > 1, and its first comparison.
    #[must_use]
    pub fn start(n: usize) -> (Self, Need) {
        let mut sort = Self {
            n, minrun: minrun(n), min_gallop: GALLOP_WIN_MIN, at: At::RunFirst, then: Then::TrimA,
            lo: 0, run: 0, descending: false, power: 0, i: 0, l: 0, r: 0, hi: 0,
            a: 0, b: 0, na: 0, nb: 0, acount: 0, bcount: 0, gallop: Gallop::default(), depth: 0,
        };
        let need = sort.ask(At::RunFirst, 1, 0);
        (sort, need)
    }
    /// Elements of scratch the merges need after the input's N.
    #[must_use]
    pub const fn scratch(n: usize) -> usize {
        n / 2 + 1
    }
    /// The merge stack's registers for a sort of N elements: it holds at
    /// most one stretch more than N has bits (powersort's bound, Munro and
    /// Wild), and one more while a run is pushed.
    #[must_use]
    pub const fn stack(n: usize) -> usize {
        3 * (usize::BITS - n.leading_zeros() + 2) as usize
    }

    /// Go on with the ANSWER to the comparison it stopped at, over M.
    pub fn resume<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, answer: bool) -> Need {
        match self.at {
            At::RunFirst => {
                self.descending = answer;
                self.i = self.lo + 2;
                self.count(m)
            }
            At::Run if answer == self.descending => {
                self.i += 1;
                self.count(m)
            }
            At::Run => {
                self.run = self.i - self.lo;
                self.extend(m)
            }
            At::Insert => self.insert(m, answer),
            At::Gallop => match self.gallop.answer(answer) {
                Ok(k) => self.galloped(m, k),
                Err(need) => need,
            },
            At::Lo => self.lo_won(m, answer),
            At::Hi => self.hi_won(m, answer),
        }
    }

    fn ask(&mut self, at: At, x: usize, y: usize) -> Need {
        self.at = at;
        Need::Compare(x, y)
    }
    fn gallop(&mut self, then: Then, gallop: Gallop) -> Need {
        (self.at, self.then, self.gallop) = (At::Gallop, then, gallop);
        self.gallop.first()
    }

    // The runs: `tim_sort`'s loop, `count_run`, `binarysort`, `found_new_run`.

    /// `count_run` from `lo`, or the merges once every run is found.
    fn next_run<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        if self.lo + 1 < self.n {
            let lo = self.lo;
            return self.ask(At::RunFirst, lo + 1, lo);
        }
        if self.lo < self.n {
            (self.run, self.descending) = (1, false);
            return self.found_run(m);
        }
        self.collapse(m)
    }
    fn count<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        if self.i < self.n {
            let i = self.i;
            return self.ask(At::Run, i, i - 1);
        }
        self.run = self.i - self.lo;
        self.extend(m)
    }
    /// The run found: reversed if descending, extended to minrun.
    fn extend<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        if self.descending {
            m.v[self.lo..self.lo + self.run].reverse();
        }
        if self.run < self.minrun {
            self.hi = self.lo + self.minrun.min(self.n - self.lo);
            self.i = self.lo + self.run;
            return self.insert_next(m);
        }
        self.found_run(m)
    }
    fn insert_next<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        if self.i < self.hi {
            (self.l, self.r) = (self.lo, self.i);
            return self.bisect();
        }
        self.run = self.hi - self.lo;
        self.found_run(m)
    }
    fn bisect(&mut self) -> Need {
        let (i, p) = (self.i, self.l + ((self.r - self.l) >> 1));
        self.ask(At::Insert, i, p)
    }
    fn insert<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, answer: bool) -> Need {
        let p = self.l + ((self.r - self.l) >> 1);
        if answer { self.r = p } else { self.l = p + 1 }
        if self.l < self.r {
            return self.bisect();
        }
        m.v[self.l..=self.i].rotate_right(1);
        self.i += 1;
        self.insert_next(m)
    }
    /// `found_new_run`: the stack's top gets the power the new run gives
    /// it, after the stretches below of greater power merge.
    fn found_run<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        if self.depth > 0 {
            let top = m.stretch(self.depth - 1);
            self.power = powerloop(top.base, top.len, self.run, self.n);
        }
        self.collapse(m)
    }

    // The merges: `found_new_run`'s, `merge_force_collapse`'s, `merge_at`.

    /// The next merge the stack wants, or, none left, the next run (its
    /// own pushed) or the end.
    fn collapse<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        let depth = self.depth;
        if self.lo < self.n {
            if depth > 1 && m.stretch(depth - 2).power > self.power {
                return self.merge_at(m, depth - 2);
            }
            if depth > 0 {
                let top = m.stretch(depth - 1);
                m.set_stretch(depth - 1, Stretch { power: self.power, ..top });
            }
            m.set_stretch(depth, Stretch { base: self.lo, len: self.run, power: 0 });
            self.depth += 1;
            self.lo += self.run;
            return self.next_run(m);
        }
        if depth > 1 {
            let mut at = depth - 2;
            if at > 0 && m.stretch(at - 1).len < m.stretch(at + 1).len {
                at -= 1;
            }
            return self.merge_at(m, at);
        }
        Need::Done
    }
    fn merge_at<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, i: usize) -> Need {
        let (left, right) = (m.stretch(i), m.stretch(i + 1));
        m.set_stretch(i, Stretch { len: left.len + right.len, ..left });
        if i + 3 == self.depth {
            let last = m.stretch(i + 2);
            m.set_stretch(i + 1, last);
        }
        self.depth -= 1;
        (self.a, self.na, self.b, self.nb) = (left.base, left.len, right.base, right.len);
        // Where B's first goes in A: A's elements before it stay.
        self.gallop(Then::TrimA, Gallop::new(true, right.base, (left.base, left.len), 0))
    }
    fn galloped<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, k: usize) -> Need {
        match self.then {
            Then::TrimA => {
                (self.a, self.na) = (self.a + k, self.na - k);
                if self.na == 0 {
                    return self.collapse(m);
                }
                // Where A's last goes in B: B's elements after it stay.
                let key = self.a + self.na - 1;
                self.gallop(Then::TrimB, Gallop::new(false, key, (self.b, self.nb), self.nb - 1))
            }
            Then::TrimB => {
                self.nb = k;
                match k {
                    0 => self.collapse(m),
                    _ if self.na <= self.nb => self.lo_start(m),
                    _ => self.hi_start(m),
                }
            }
            Then::LoA => self.lo_took_a(m, k),
            Then::LoB => self.lo_took_b(m, k),
            Then::HiA => self.hi_took_a(m, self.na - k),
            Then::HiB => self.hi_took_b(m, self.nb - k),
        }
    }
}

/// sort.c `merge_compute_minrun`.
fn minrun(mut n: usize) -> usize {
    let mut r = 0;
    while n >= 64 {
        r |= n & 1;
        n >>= 1;
    }
    n + r
}

/// sort.c powerloop: the depth in the merge tree of the boundary between
/// the runs of N1 at S1 and of N2 after it, of N in all.
fn powerloop(s1: usize, n1: usize, n2: usize, n: usize) -> usize {
    let mut a = 2 * s1 + n1;
    let mut b = a + n1 + n2;
    let mut power = 0;
    loop {
        power += 1;
        if a >= n {
            a -= n;
            b -= n;
        } else if b >= n {
            return power;
        }
        a <<= 1;
        b <<= 1;
    }
}

// merge_lo: A, the shorter, moved to the scratch, merged from the front. A
// is the NA elements before `a`, B the NB before `b`; the next one merged
// goes NA before B's first.
impl TimSort {
    fn lo_start<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        let (start, b) = (self.a, self.b);
        m.v.copy_within(start..start + self.na, self.n);
        (self.a, self.b) = (self.n + self.na, b + self.nb);
        m.v[start] = m.v[b];
        self.nb -= 1;
        if self.nb == 0 {
            return self.lo_end(m);
        }
        if self.na == 1 {
            return self.lo_copy_b(m);
        }
        self.lo_one_at_a_time()
    }
    fn lo_one_at_a_time(&mut self) -> Need {
        (self.acount, self.bcount) = (0, 0);
        self.lo_ask()
    }
    fn lo_ask(&mut self) -> Need {
        let (b, a) = (self.b - self.nb, self.a - self.na);
        self.ask(At::Lo, b, a)
    }
    /// The one merged next: B's first when it sorts before A's.
    fn lo_won<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, b_first: bool) -> Need {
        let dest = self.b - self.nb - self.na;
        if b_first {
            m.v[dest] = m.v[self.b - self.nb];
            (self.nb, self.bcount, self.acount) = (self.nb - 1, self.bcount + 1, 0);
            if self.nb == 0 {
                return self.lo_end(m);
            }
            if self.bcount >= self.min_gallop {
                return self.lo_gallop_mode();
            }
        } else {
            m.v[dest] = m.v[self.a - self.na];
            (self.na, self.acount, self.bcount) = (self.na - 1, self.acount + 1, 0);
            if self.na == 1 {
                return self.lo_copy_b(m);
            }
            if self.acount >= self.min_gallop {
                return self.lo_gallop_mode();
            }
        }
        self.lo_ask()
    }
    fn lo_gallop_mode(&mut self) -> Need {
        self.min_gallop += 1;
        self.lo_gallop_a()
    }
    /// Where B's first goes in A.
    fn lo_gallop_a(&mut self) -> Need {
        self.min_gallop -= usize::from(self.min_gallop > 1);
        let (key, a) = (self.b - self.nb, self.a - self.na);
        self.gallop(Then::LoA, Gallop::new(true, key, (a, self.na), 0))
    }
    /// A's first K go, then B's first; then where A's first goes in B.
    fn lo_took_a<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, k: usize) -> Need {
        self.acount = k;
        if k > 0 {
            let (a, dest) = (self.a - self.na, self.b - self.nb - self.na);
            m.v.copy_within(a..a + k, dest);
            self.na -= k;
            if self.na == 1 {
                return self.lo_copy_b(m);
            }
            // Only an inconsistent predicate empties A here.
            if self.na == 0 {
                return self.lo_end(m);
            }
        }
        let (dest, b) = (self.b - self.nb - self.na, self.b - self.nb);
        m.v[dest] = m.v[b];
        self.nb -= 1;
        if self.nb == 0 {
            return self.lo_end(m);
        }
        let (key, b) = (self.a - self.na, self.b - self.nb);
        self.gallop(Then::LoB, Gallop::new(false, key, (b, self.nb), 0))
    }
    /// B's first K go, then A's first; galloping goes on while it pays.
    fn lo_took_b<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, k: usize) -> Need {
        self.bcount = k;
        if k > 0 {
            let (b, dest) = (self.b - self.nb, self.b - self.nb - self.na);
            m.v.copy_within(b..b + k, dest);
            self.nb -= k;
            if self.nb == 0 {
                return self.lo_end(m);
            }
        }
        let (dest, a) = (self.b - self.nb - self.na, self.a - self.na);
        m.v[dest] = m.v[a];
        self.na -= 1;
        if self.na == 1 {
            return self.lo_copy_b(m);
        }
        if self.acount >= GALLOP_WIN_MIN || self.bcount >= GALLOP_WIN_MIN {
            return self.lo_gallop_a();
        }
        self.min_gallop += 1;
        self.lo_one_at_a_time()
    }
    /// Succeed: what is left of A goes after what was merged.
    fn lo_end<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        let (a, dest) = (self.a - self.na, self.b - self.nb - self.na);
        m.v.copy_within(a..a + self.na, dest);
        self.collapse(m)
    }
    /// `CopyB`: A's one left goes after the rest of B.
    fn lo_copy_b<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        let b = self.b - self.nb;
        m.v.copy_within(b..b + self.nb, b - 1);
        m.v[b - 1 + self.nb] = m.v[self.a - 1];
        self.collapse(m)
    }
}

// merge_hi: B, the shorter, moved to the scratch, merged from the back. A
// is the NA elements from `a`, B the NB from `b`; the next one merged goes
// at NA + NB - 1 from A's start.
impl TimSort {
    fn hi_start<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        m.v.copy_within(self.b..self.b + self.nb, self.n);
        self.b = self.n;
        m.v[self.a + self.na + self.nb - 1] = m.v[self.a + self.na - 1];
        self.na -= 1;
        if self.na == 0 {
            return self.hi_end(m);
        }
        if self.nb == 1 {
            return self.hi_copy_a(m);
        }
        self.hi_one_at_a_time()
    }
    fn hi_one_at_a_time(&mut self) -> Need {
        (self.acount, self.bcount) = (0, 0);
        self.hi_ask()
    }
    fn hi_ask(&mut self) -> Need {
        let (b, a) = (self.b + self.nb - 1, self.a + self.na - 1);
        self.ask(At::Hi, b, a)
    }
    /// The one merged next: A's last when B's sorts before it.
    fn hi_won<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, b_first: bool) -> Need {
        let dest = self.a + self.na + self.nb - 1;
        if b_first {
            m.v[dest] = m.v[self.a + self.na - 1];
            (self.na, self.acount, self.bcount) = (self.na - 1, self.acount + 1, 0);
            if self.na == 0 {
                return self.hi_end(m);
            }
            if self.acount >= self.min_gallop {
                return self.hi_gallop_mode();
            }
        } else {
            m.v[dest] = m.v[self.b + self.nb - 1];
            (self.nb, self.bcount, self.acount) = (self.nb - 1, self.bcount + 1, 0);
            if self.nb == 1 {
                return self.hi_copy_a(m);
            }
            if self.bcount >= self.min_gallop {
                return self.hi_gallop_mode();
            }
        }
        self.hi_ask()
    }
    fn hi_gallop_mode(&mut self) -> Need {
        self.min_gallop += 1;
        self.hi_gallop_a()
    }
    /// Where B's last goes in A.
    fn hi_gallop_a(&mut self) -> Need {
        self.min_gallop -= usize::from(self.min_gallop > 1);
        let key = self.b + self.nb - 1;
        self.gallop(Then::HiA, Gallop::new(true, key, (self.a, self.na), self.na - 1))
    }
    /// A's last K go, then B's last; then where A's last goes in B.
    fn hi_took_a<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, k: usize) -> Need {
        self.acount = k;
        if k > 0 {
            let (end, top) = (self.a + self.na, self.a + self.na + self.nb);
            m.v.copy_within(end - k..end, top - k);
            self.na -= k;
            if self.na == 0 {
                return self.hi_end(m);
            }
        }
        m.v[self.a + self.na + self.nb - 1] = m.v[self.b + self.nb - 1];
        self.nb -= 1;
        if self.nb == 1 {
            return self.hi_copy_a(m);
        }
        let key = self.a + self.na - 1;
        self.gallop(Then::HiB, Gallop::new(false, key, (self.b, self.nb), self.nb - 1))
    }
    /// B's last K go, then A's last; galloping goes on while it pays.
    fn hi_took_b<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>, k: usize) -> Need {
        self.bcount = k;
        if k > 0 {
            let (end, top) = (self.b + self.nb, self.a + self.na + self.nb);
            m.v.copy_within(end - k..end, top - k);
            self.nb -= k;
            if self.nb == 1 {
                return self.hi_copy_a(m);
            }
            // Only an inconsistent predicate empties B here.
            if self.nb == 0 {
                return self.hi_end(m);
            }
        }
        m.v[self.a + self.na + self.nb - 1] = m.v[self.a + self.na - 1];
        self.na -= 1;
        if self.na == 0 {
            return self.hi_end(m);
        }
        if self.acount >= GALLOP_WIN_MIN || self.bcount >= GALLOP_WIN_MIN {
            return self.hi_gallop_a();
        }
        self.min_gallop += 1;
        self.hi_one_at_a_time()
    }
    /// Succeed: what is left of B goes before what was merged.
    fn hi_end<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        m.v.copy_within(self.b..self.b + self.nb, self.a + self.na);
        self.collapse(m)
    }
    /// `CopyA`: the rest of A moves up one, B's one left goes before it.
    fn hi_copy_a<T: Copy, R: Register>(&mut self, m: &mut Slices<'_, T, R>) -> Need {
        m.v.copy_within(self.a..self.a + self.na, self.a + 1);
        m.v[self.a] = m.v[self.b];
        self.collapse(m)
    }
}

/// The registers `save` gives, the merge stack's aside.
pub const REGISTERS: usize = 28;

impl TimSort {
    /// Its registers: integers only.
    #[must_use]
    pub fn save(&self) -> [usize; REGISTERS] {
        let g = &self.gallop;
        [
            self.n, self.minrun, self.min_gallop, self.at as usize, self.then as usize,
            self.lo, self.run, usize::from(self.descending), self.power, self.i, self.l, self.r, self.hi,
            self.a, self.b, self.na, self.nb, self.acount, self.bcount,
            usize::from(g.right), g.key, g.base, g.len, g.hint, g.ofs, g.last, g.stage as usize, self.depth,
        ]
    }
    /// Restore the registers produced by `save`. Reject unknown states and
    /// a stack deeper than the input allows.
    #[expect(clippy::many_single_char_names, reason = "sort.c's names for its registers")]
    #[must_use]
    pub fn load(registers: &[usize; REGISTERS]) -> Option<Self> {
        let &[n, minrun, min_gallop, at, then, lo, run, descending, power, i, l, r, hi,
              a, b, na, nb, acount, bcount, right, key, base, len, hint, ofs, last, stage, depth] = registers;
        if depth > Self::stack(n) / 3 {
            return None;
        }
        let gallop = Gallop { right: right != 0, key, base, len, hint, ofs, last, stage: *STAGES.get(stage)? };
        Some(Self {
            n, minrun, min_gallop, at: *ATS.get(at)?, then: *THENS.get(then)?, lo, run, descending: descending != 0, power,
            i, l, r, hi, a, b, na, nb, acount, bcount, gallop, depth,
        })
    }
    /// The stretches on its merge stack.
    #[cfg(test)]
    fn depth(&self) -> usize {
        self.depth
    }
}
