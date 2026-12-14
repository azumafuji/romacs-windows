//! Backward list-scan spans, symmetric to forward [`super::Excursion`] and
//! [`super::Exact`] summaries.
//!
//! A backward list scan (`count < 0`) between tokens is always at `ScanAt::Top`:
//! its live state is `(depth, min_depth, mathexit, last_good, count)`.
//! A leaf read cleanly from its right boundary `end` down to `start` records:
//! - [`BwdExact`]: keyed by `(mode, depth, floor)`, tracking completed sexps
//!   (`events >= 0`) and where `last_good` was last assigned at `floor`;
//! - [`BwdExcursion`]: when `depth >= 1` throughout, keyed by [`BwdMode`] alone,
//!   recording `(exit_math, rise, fall)` for any scan that stays at depth >= 1.
//!
//! Each summary also carries its [`BwdBoundary`] precondition on `start - 1`
//! (always satisfied at `begv`), checked in O(1) when composing or folding.

use crate::syntax_scan::{Pos, Scan, ScanAt};

/// Outcome of reading backward `scan_lists` toward a leaf boundary.
pub(crate) enum BwdLeafStep {
    Done(Option<i64>),
    Reached { scan: Scan, boundary: Option<BwdBoundary> },
}

/// Local precondition on the character immediately before a backward span's
/// `start`.  Always satisfied when `start == begv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum LocalBoundary {
    /// `start - 1` is not escape/charquote/math and does not pair with `start`
    /// as a two-character comment ender.
    Safe,
    /// `Safe`, plus `start - 1` is unquoted and not a word/symbol/quote char.
    NoSymbol,
    /// `NoSymbol`, plus `char_at(start - 1) == '\n'`.
    Newline,
    /// `Safe`, plus `start - 1` is an unquoted `'\n'` with non-nested
    /// `SENDCOMMENT` of the given style and no two-character comment flags.
    SendCommentNewline(i32),
}

impl LocalBoundary {
    fn merge(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::Safe, x) | (x, Self::Safe) => Some(x),
            (Self::NoSymbol, Self::NoSymbol) => Some(Self::NoSymbol),
            (Self::NoSymbol, Self::Newline) | (Self::Newline, Self::NoSymbol | Self::Newline) => Some(Self::Newline),
            (Self::NoSymbol | Self::Newline, Self::SendCommentNewline(s))
            | (Self::SendCommentNewline(s), Self::NoSymbol | Self::Newline) => Some(Self::SendCommentNewline(s)),
            (Self::SendCommentNewline(a), Self::SendCommentNewline(b)) => {
                (a == b).then_some(Self::SendCommentNewline(a))
            }
        }
    }
}

/// Precondition on the left boundary `start` of a backward list span.
/// Always satisfied when `start == begv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct BwdBoundary {
    pub local: LocalBoundary,
    /// Also requires the forward `ParseState` at `start` to be top-level
    /// (`Key::of(&ParseState::default())`), used by non-nested block comments.
    pub top_level: bool,
}

impl BwdBoundary {
    pub(crate) const SAFE: Self = Self { local: LocalBoundary::Safe, top_level: false };
    pub(crate) const NO_SYMBOL: Self = Self { local: LocalBoundary::NoSymbol, top_level: false };
    pub(crate) const NEWLINE: Self = Self { local: LocalBoundary::Newline, top_level: false };
    pub(crate) const TOP_LEVEL: Self = Self { local: LocalBoundary::Safe, top_level: true };

    pub(crate) fn send_comment_newline(style: i32) -> Self {
        Self { local: LocalBoundary::SendCommentNewline(style), top_level: false }
    }

    pub(crate) fn with_top_level(self) -> Self {
        Self { top_level: true, ..self }
    }

    /// Combine two boundary preconditions required within the same leaf.
    pub(crate) fn merge(self, other: Self) -> Option<Self> {
        Some(Self {
            local: self.local.merge(other.local)?,
            top_level: self.top_level || other.top_level,
        })
    }
}

/// Option flags that affect a backward list scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
#[expect(clippy::struct_excessive_bools, reason = "five independent Emacs syntax-scan option flags")]
pub(crate) struct BwdFlags {
    pub sexpflag: bool,
    pub ignore_comments: bool,
    pub multibyte_symbol: bool,
    pub open_paren_defun: bool,
    pub comment_ppss: bool,
}

/// Lexical mode of a backward list scan at `ScanAt::Top`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct BwdMode {
    pub math: bool,
    pub flags: BwdFlags,
}

impl BwdMode {
    pub(crate) fn of(scan: &Scan, flags: BwdFlags) -> Self {
        Self { math: scan.mathexit, flags }
    }

    pub(crate) fn with_math(self, math: bool) -> Self {
        Self { math, ..self }
    }
}

/// Exact entry state for a backward list summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct BwdKey {
    pub mode: BwdMode,
    pub depth: i64,
    pub floor: i64,
}

impl BwdKey {
    pub(crate) fn of(scan: &Scan, mode: BwdMode) -> Self {
        Self { mode, depth: scan.depth, floor: scan.min_depth }
    }
}

/// Backward span summary when depth stays >= 1 throughout (zero count events,
/// zero `last_good` writes, zero symbol/string terminations).
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct BwdExcursion {
    exit_math: bool,
    rise: i64,
    fall: i64,
    boundary: BwdBoundary,
}

/// Backward span summary at an exact `(mode, depth, floor)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) struct BwdExact {
    exit: BwdKey,
    events: i64,
    last_good: Option<u32>,
    boundary: BwdBoundary,
}

/// Record backward summaries from a clean leaf read from `entry` (at leaf end)
/// down to `exit` (at leaf start), under `flags` and `boundary`.
pub(crate) fn recorded(
    entry: &Scan,
    exit: &Scan,
    flags: BwdFlags,
    boundary: BwdBoundary,
) -> Option<(BwdKey, BwdExact, Option<BwdExcursion>)> {
    let key = BwdKey::of(entry, BwdMode::of(entry, flags));
    let exit_mode = BwdMode::of(exit, flags);
    let last_good = match exit.assigned {
        None => None,
        Some(at) => Some(u32::try_from(at - exit.from.char).ok()?),
    };
    let events = exit.count.checked_sub(entry.count)?;
    let excursion = (key.depth >= 1 && exit.low >= 1).then(|| BwdExcursion {
        exit_math: exit.mathexit,
        rise: exit.depth - key.depth,
        fall: key.depth - exit.low,
        boundary,
    });
    let exact = BwdExact {
        exit: BwdKey::of(exit, exit_mode),
        events,
        last_good,
        boundary,
    };
    Some((key, exact, excursion))
}

impl BwdExcursion {
    pub(crate) fn exit_mode(self, entry: BwdMode) -> BwdMode {
        entry.with_math(self.exit_math)
    }

    pub(crate) fn boundary(self) -> BwdBoundary {
        self.boundary
    }

    pub(crate) fn fits(self, depth: i64) -> bool {
        depth >= 1 && depth - self.fall >= 1
    }

    /// Compose right-to-left: `self` (right span) then `next` (left span).
    pub(crate) fn then(self, next: Self) -> Self {
        let boundary = if self.boundary.top_level { next.boundary.with_top_level() } else { next.boundary };
        Self {
            exit_math: next.exit_math,
            rise: self.rise + next.rise,
            fall: self.fall.max(next.fall - self.rise),
            boundary,
        }
    }

    pub(crate) fn at(self, key: BwdKey) -> Option<BwdExact> {
        self.fits(key.depth).then_some(BwdExact {
            exit: BwdKey {
                mode: self.exit_mode(key.mode),
                depth: key.depth + self.rise,
                floor: key.floor,
            },
            events: 0,
            last_good: None,
            boundary: self.boundary,
        })
    }

    pub(crate) fn apply(self, scan: &mut Scan, start: Pos) {
        scan.at = ScanAt::Top;
        scan.from = start;
        scan.depth += self.rise;
        scan.mathexit = self.exit_math;
    }
}

impl BwdExact {
    pub(crate) fn exit(self) -> BwdKey {
        self.exit
    }

    pub(crate) fn boundary(self) -> BwdBoundary {
        self.boundary
    }

    pub(crate) fn fits(self, count: i64) -> bool {
        count < 0 && count.checked_add(self.events).is_some_and(|rem| rem < 0)
    }

    /// Compose right-to-left: `self` (right span `[mid, end)`) then `next`
    /// (left span `[start, mid)` of `left_chars` characters).
    pub(crate) fn then(self, next: Self, left_chars: u32) -> Option<Self> {
        let last_good = match next.last_good {
            Some(off) => Some(off),
            None => match self.last_good {
                Some(off) => Some(off.checked_add(left_chars)?),
                None => None,
            },
        };
        let boundary = if self.boundary.top_level { next.boundary.with_top_level() } else { next.boundary };
        Some(Self {
            exit: next.exit,
            events: self.events.checked_add(next.events)?,
            last_good,
            boundary,
        })
    }

    pub(crate) fn apply(self, scan: &mut Scan, start: Pos) {
        scan.at = ScanAt::Top;
        scan.from = start;
        scan.depth = self.exit.depth;
        scan.min_depth = self.exit.floor;
        scan.mathexit = self.exit.mode.math;
        scan.count += self.events;
        if let Some(off) = self.last_good {
            scan.last_good = start.char + i64::from(off);
        }
    }
}
