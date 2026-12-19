// SPDX-License-Identifier: MIT
//
// Ported from fzf, https://github.com/junegunn/fzf, commit
// 26ff936df038b6a62ec42cf18db27b2ea2bb8ec3: src/algo/algo.go (FuzzyMatchV1,
// FuzzyMatchV2, ExactMatchNaive, ExactMatchBoundary, PrefixMatch,
// SuffixMatch, EqualMatch), src/pattern.go (parseTerms, extendedMatch) and
// src/result.go (the score/length/index order); the tests port
// src/algo/algo_test.go.
//
// Copyright (c) 2013-2026 Junegunn Choi
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

//! Scoring a single fzf term, including the reusable `FuzzyMatchV2` matrix.

use super::{
    BONUS_BOUNDARY, BONUS_BOUNDARY_WHITE, BONUS_CONSECUTIVE, BONUS_FIRST_CHAR_MULTIPLIER, Class,
    Found, INITIAL_CLASS, SCORE_GAP_EXTENSION, SCORE_GAP_START, SCORE_MATCH, SLAB_16, bonus,
    bonus_at, is_space,
};
use std::cmp::max;

fn found(start: usize, end: usize, score: i32) -> Found {
    Found {
        start,
        end,
        score,
        positions: None,
    }
}

/// The first and last possible matched characters, inclusive of
/// overlapping alignments. Keep the preceding class separately.
fn fuzzy_index(text: &[u32], pattern: &[u32]) -> Option<std::ops::Range<usize>> {
    let (&first, rest) = pattern.split_first()?;
    let start = text.iter().position(|&ch| ch == first)?;
    let mut end = start + 1;
    for &wanted in rest {
        end += text[end..].iter().position(|&ch| ch == wanted)? + 1;
    }
    let tail = *pattern.last()?;
    if let Some(extra) = text[end..].iter().rposition(|&ch| ch == tail) {
        end += extra + 1;
    }
    Some(start..end)
}

#[derive(Default)]
pub(super) struct Matrix {
    scores: Vec<i16>,
    // A streak cannot be longer than the pattern, at most 1,000 here.
    streaks: Vec<u16>,
    bonuses: Vec<i16>,
    first: Vec<usize>,
}

#[derive(Default)]
struct Best {
    score: i16,
    column: usize,
}

fn gap(extending: bool) -> i16 {
    if extending {
        SCORE_GAP_EXTENSION
    } else {
        SCORE_GAP_START
    }
}

pub(super) fn fuzzy_v2(
    matrix: &mut Matrix,
    text: &[u32],
    classes: &[Class],
    pattern: &[u32],
    with_pos: bool,
) -> Option<Found> {
    if pattern.is_empty() {
        return Some(Found {
            positions: with_pos.then(Vec::new),
            ..found(0, 0, 0)
        });
    }
    if pattern.len() > text.len() {
        return None;
    }
    if pattern.len() > 1000 || text.len() > SLAB_16 / pattern.len() {
        return fuzzy_v1(text, classes, pattern, with_pos);
    }
    let window = fuzzy_index(text, pattern)?;
    let start = window.start;
    let previous = start
        .checked_sub(1)
        .map_or(INITIAL_CLASS, |idx| classes[idx]);
    let codes = &text[window.clone()];
    let mut best = matrix.first_row(codes, &classes[window], previous, pattern);
    for (row, &wanted) in pattern.iter().enumerate().skip(1) {
        best = matrix.score_row(codes, row, wanted);
    }
    let positions = with_pos.then(|| matrix.positions(start, best.column));
    // The rank-only path never traces back. Its left edge is the first
    // occurrence, as in fzf, even when a later alignment scores higher.
    let first = if pattern.len() == 1 {
        start + best.column
    } else {
        start
    };
    Some(Found {
        start: positions
            .as_ref()
            .and_then(|v| v.last())
            .copied()
            .unwrap_or(first),
        end: start + best.column + 1,
        score: i32::from(best.score),
        positions,
    })
}

impl Matrix {
    /// Initialize the first row in place. The columns begin exactly
    /// at the first possible match, so no temporary row is needed.
    fn first_row(
        &mut self,
        text: &[u32],
        classes: &[Class],
        mut previous: Class,
        pattern: &[u32],
    ) -> Best {
        self.scores.clear();
        self.scores.resize(text.len() * pattern.len(), 0);
        self.streaks.clear();
        self.streaks.resize(self.scores.len(), 0);
        self.bonuses.clear();
        self.bonuses.reserve(text.len());
        self.first.clear();
        self.first.reserve(pattern.len());
        let mut best = Best::default();
        let mut in_gap = false;
        let mut score = 0;
        for (col, &ch) in text.iter().enumerate() {
            let extra = bonus(previous, classes[col]);
            self.bonuses.push(extra);
            previous = classes[col];
            if pattern.get(self.first.len()) == Some(&ch) {
                self.first.push(col);
            }
            if ch == pattern[0] {
                score = SCORE_MATCH + extra * BONUS_FIRST_CHAR_MULTIPLIER;
                self.scores[col] = score;
                self.streaks[col] = 1;
                if pattern.len() == 1 && score > best.score {
                    best = Best { score, column: col };
                    if extra >= BONUS_BOUNDARY {
                        break;
                    }
                }
                in_gap = false;
            } else {
                score = max(score + gap(in_gap), 0);
                self.scores[col] = score;
                in_gap = true;
            }
        }
        best
    }

    /// Compete a diagonal match against extending the gap on its left.
    fn diagonal(&self, before: usize, col: usize, left: i16) -> (i16, u16) {
        let base = self.scores[before] + SCORE_MATCH;
        let mut extra = self.bonuses[col];
        let mut streak = self.streaks[before] + 1;
        if streak > 1 {
            let first = self.bonuses[col + 1 - usize::from(streak)];
            if extra >= BONUS_BOUNDARY && extra > first {
                streak = 1;
            } else {
                extra = max(extra, max(BONUS_CONSECUTIVE, first));
            }
        }
        if base + extra < left {
            (base + self.bonuses[col], 0)
        } else {
            (base + extra, streak)
        }
    }

    fn score_row(&mut self, text: &[u32], row: usize, wanted: u32) -> Best {
        let mut best = Best::default();
        let mut in_gap = false;
        let start = row * text.len();
        for (col, &ch) in text.iter().enumerate().skip(self.first[row]) {
            let at = start + col;
            let left = self.scores[at - 1] + gap(in_gap);
            let (diagonal, streak) = if ch == wanted {
                self.diagonal(at - text.len() - 1, col, left)
            } else {
                (0, 0)
            };
            self.streaks[at] = streak;
            in_gap = diagonal < left;
            let score = max(max(diagonal, left), 0);
            if row + 1 == self.first.len() && score > best.score {
                best = Best { score, column: col };
            }
            self.scores[at] = score;
        }
        best
    }

    /// Trace the best alignment in reverse, retaining fzf's tie break.
    fn positions(&self, start: usize, mut col: usize) -> Vec<usize> {
        let mut positions = Vec::with_capacity(self.first.len());
        let mut row = self.first.len() - 1;
        let width = self.bonuses.len();
        let mut prefer_match = true;
        loop {
            let at = row * width + col;
            let score = self.scores[at];
            let diagonal = if row > 0 && col >= self.first[row] {
                self.scores[at - width - 1]
            } else {
                0
            };
            let left = if col > self.first[row] {
                self.scores[at - 1]
            } else {
                0
            };
            let next_row = row + 1;
            if score > diagonal && (score > left || score == left && prefer_match) {
                positions.push(col + start);
                if row == 0 {
                    break;
                }
                row -= 1;
            }
            prefer_match = self.streaks[at] > 1
                || next_row < self.first.len()
                    && col + 1 < width
                    && col + 1 >= self.first[next_row]
                    && self.streaks[at + width + 1] > 0;
            col -= 1;
        }
        positions
    }
}

/// calculateScore: the score of PATTERN matched in order within START..END.
fn calculate_score(
    text: &[u32],
    classes: &[Class],
    pattern: &[u32],
    start: usize,
    end: usize,
    with_pos: bool,
) -> (i32, Option<Vec<usize>>) {
    let (mut pidx, mut score, mut in_gap, mut consecutive, mut first_bonus) =
        (0, 0i32, false, 0, 0i16);
    let mut pos = with_pos.then(|| Vec::with_capacity(pattern.len()));
    let mut prev_class = if start > 0 {
        classes[start - 1]
    } else {
        INITIAL_CLASS
    };
    for idx in start..end {
        let class = classes[idx];
        if pidx < pattern.len() && text[idx] == pattern[pidx] {
            if let Some(pos) = pos.as_mut() {
                pos.push(idx);
            }
            score += i32::from(SCORE_MATCH);
            let mut b = bonus(prev_class, class);
            if consecutive == 0 {
                first_bonus = b;
            } else {
                if b >= BONUS_BOUNDARY && b > first_bonus {
                    first_bonus = b;
                }
                b = max(b, max(first_bonus, BONUS_CONSECUTIVE));
            }
            score += i32::from(if pidx == 0 {
                b * BONUS_FIRST_CHAR_MULTIPLIER
            } else {
                b
            });
            in_gap = false;
            consecutive += 1;
            pidx += 1;
        } else {
            score += i32::from(if in_gap {
                SCORE_GAP_EXTENSION
            } else {
                SCORE_GAP_START
            });
            in_gap = true;
            consecutive = 0;
            first_bonus = 0;
        }
        prev_class = class;
    }
    (score, pos)
}

/// `FuzzyMatchV1`: the first occurrence, shortened from its end.
pub(super) fn fuzzy_v1(
    text: &[u32],
    classes: &[Class],
    pattern: &[u32],
    with_pos: bool,
) -> Option<Found> {
    if pattern.is_empty() {
        return Some(found(0, 0, 0));
    }
    fuzzy_index(text, pattern)?;
    let (mut pidx, mut start, mut end) = (0, None, None);
    for (index, &ch) in text.iter().enumerate() {
        if ch == pattern[pidx] {
            start.get_or_insert(index);
            pidx += 1;
            if pidx == pattern.len() {
                end = Some(index + 1);
                break;
            }
        }
    }
    let (mut start, end) = (start?, end?);
    pidx -= 1;
    for index in (start..end).rev() {
        if text[index] == pattern[pidx] {
            if pidx == 0 {
                start = index;
                break;
            }
            pidx -= 1;
        }
    }
    let (score, positions) = calculate_score(text, classes, pattern, start, end, with_pos);
    Some(Found {
        start,
        end,
        score,
        positions,
    })
}

/// `ExactMatchNaive` and `ExactMatchBoundary` choose the occurrence
/// whose first character has the highest bonus. Keep the first on ties.
pub(super) fn exact(
    text: &[u32],
    classes: &[Class],
    pattern: &[u32],
    boundary: bool,
) -> Option<Found> {
    let Some((&first, rest)) = pattern.split_first() else {
        return Some(found(0, 0, 0));
    };
    if pattern.len() > text.len() {
        return None;
    }
    // Reject non-subsequences in one pass, even with a long repeated prefix.
    let window = fuzzy_index(text, pattern)?;
    let mut best = None;
    let mut best_bonus = -1;
    for start in window.start..window.end - rest.len() {
        if text[start] != first {
            continue;
        }
        let end = start + pattern.len();
        if &text[start + 1..end] != rest {
            continue;
        }
        let extra = bonus_at(classes, start);
        if boundary
            && (extra < BONUS_BOUNDARY
                || start > 0 && classes[start - 1] > Class::Delimiter
                || end < text.len() && classes[end] > Class::Delimiter)
        {
            continue;
        }
        if extra > best_bonus {
            best_bonus = extra;
            best = Some(start);
        }
        if extra >= BONUS_BOUNDARY {
            break;
        }
    }
    let start = best?;
    let end = start + pattern.len();
    let score = if boundary {
        boundary_score(text, start, end, best_bonus)
    } else {
        calculate_score(text, classes, pattern, start, end, false).0
    };
    Some(found(start, end, score))
}

// fzf accumulates term scores in a signed 32-bit word. Only the
// final rank clamps to 16 bits.
fn consecutive_score(count: usize) -> i32 {
    let [a, b, c, d, ..] = count.to_le_bytes();
    let count = i32::from_le_bytes([a, b, c, d]);
    (i32::from(SCORE_MATCH) + i32::from(BONUS_BOUNDARY_WHITE)) * count
}

fn boundary_score(text: &[u32], start: usize, end: usize, extra: i16) -> i32 {
    let mut score = i32::from(extra);
    let mut deduct = i32::from(extra - BONUS_BOUNDARY) + 1;
    if start > 0 && text[start - 1] == u32::from(b'_') {
        score -= deduct + 1;
        deduct = 1;
    }
    if end < text.len() && text[end] == u32::from(b'_') {
        score -= deduct;
    }
    score + consecutive_score(end - start) + i32::from(BONUS_BOUNDARY_WHITE)
}

pub(super) fn leading_spaces(text: &[u32]) -> usize {
    text.iter().take_while(|&&c| is_space(c)).count()
}

pub(super) fn trailing_spaces(text: &[u32]) -> usize {
    text.iter().rev().take_while(|&&c| is_space(c)).count()
}

/// `PrefixMatch`, after the text's leading white space unless PATTERN
/// starts with some.
pub(super) fn prefix(text: &[u32], classes: &[Class], pattern: &[u32]) -> Option<Found> {
    let Some(&first) = pattern.first() else {
        return Some(found(0, 0, 0));
    };
    let start = if is_space(first) {
        0
    } else {
        leading_spaces(text)
    };
    let end = start + pattern.len();
    if end > text.len() || text[start..end] != *pattern {
        return None;
    }
    Some(found(
        start,
        end,
        calculate_score(text, classes, pattern, start, end, false).0,
    ))
}

/// `SuffixMatch`, before the text's trailing white space unless PATTERN
/// ends with some.
pub(super) fn suffix(text: &[u32], classes: &[Class], pattern: &[u32]) -> Option<Found> {
    let trim = pattern.last().is_none_or(|&c| !is_space(c));
    let end = text.len() - if trim { trailing_spaces(text) } else { 0 };
    if pattern.is_empty() {
        return Some(found(end, end, 0));
    }
    let start = end.checked_sub(pattern.len())?;
    if text[start..end] != *pattern {
        return None;
    }
    Some(found(
        start,
        end,
        calculate_score(text, classes, pattern, start, end, false).0,
    ))
}

/// `EqualMatch`: the whole text but its surrounding white space.
pub(super) fn equal(text: &[u32], pattern: &[u32]) -> Option<Found> {
    let (&first, &last) = (pattern.first()?, pattern.last()?);
    let lead = if is_space(first) {
        0
    } else {
        leading_spaces(text)
    };
    let trail = if is_space(last) {
        0
    } else {
        trailing_spaces(text)
    };
    let end = text.len() - trail;
    if text.get(lead..end)? != pattern {
        return None;
    }
    let first_bonus = i32::from(BONUS_FIRST_CHAR_MULTIPLIER - 1) * i32::from(BONUS_BOUNDARY_WHITE);
    Some(found(
        lead,
        end,
        consecutive_score(pattern.len()) + first_bonus,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn consecutive_scores_use_the_signed_low_word() {
        assert_eq!(super::consecutive_score(usize::MAX), -26);
    }
}
