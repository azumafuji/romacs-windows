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

//! fzf's matching for the `fzf` completion style (lisp/romacs/completion/romacs-fzf.el).
//!
//! Texts are character codes.  A term that ignores case is matched
//! against the candidate's case-folded codes, the caller having folded
//! the term too; character classes, and so bonuses, always come from the
//! original codes.  What Romacs leaves out of fzf: the backward
//! (`--tac`) direction, `--scheme` other than `default`, and the Latin
//! normalisation of `--literal`'s absence.  fzf's single- and
//! two-character fast paths are not ported: fzf's own tests hold them
//! equal to the general algorithm.

use std::cmp::Reverse;

const SCORE_MATCH: i16 = 16;
const SCORE_GAP_START: i16 = -3;
const SCORE_GAP_EXTENSION: i16 = -1;
const BONUS_BOUNDARY: i16 = SCORE_MATCH / 2;
const BONUS_NON_WORD: i16 = SCORE_MATCH / 2;
const BONUS_CAMEL123: i16 = BONUS_BOUNDARY + SCORE_GAP_EXTENSION;
const BONUS_CONSECUTIVE: i16 = -(SCORE_GAP_START + SCORE_GAP_EXTENSION);
const BONUS_FIRST_CHAR_MULTIPLIER: i16 = 2;
const BONUS_BOUNDARY_WHITE: i16 = BONUS_BOUNDARY + 2;
const BONUS_BOUNDARY_DELIMITER: i16 = BONUS_BOUNDARY + 1;
/// fzf's slab of 16-bit cells: a longer score matrix takes `FuzzyMatchV1`.
const SLAB_16: usize = 100 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    White,
    NonWord,
    Delimiter,
    Lower,
    Upper,
    Letter,
    Number,
}

const INITIAL_CLASS: Class = Class::White;
const DELIMITERS: &[u32] = &['/' as u32, ',' as u32, ':' as u32, ';' as u32, '|' as u32];

fn class_of(code: u32) -> Class {
    if let Ok(c @ 0..=127) = u8::try_from(code) {
        return match c {
            b'a'..=b'z' => Class::Lower,
            b'A'..=b'Z' => Class::Upper,
            b'0'..=b'9' => Class::Number,
            b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r' => Class::White,
            _ if DELIMITERS.contains(&code) => Class::Delimiter,
            _ => Class::NonWord,
        };
    }
    match char::from_u32(code) {
        Some(c) if c.is_lowercase() => Class::Lower,
        Some(c) if c.is_uppercase() => Class::Upper,
        Some(c) if c.is_numeric() => Class::Number,
        Some(c) if c.is_alphabetic() => Class::Letter,
        Some(c) if c.is_whitespace() => Class::White,
        _ => Class::NonWord,
    }
}

const fn bonus_for(prev: Class, class: Class) -> i16 {
    if class as u8 >= Class::NonWord as u8 {
        match prev {
            Class::White => return BONUS_BOUNDARY_WHITE,
            Class::Delimiter => return BONUS_BOUNDARY_DELIMITER,
            Class::NonWord => return BONUS_BOUNDARY,
            _ => {}
        }
    }
    let camel = matches!((prev, class), (Class::Lower, Class::Upper));
    let digit = !matches!(prev, Class::Number) && matches!(class, Class::Number);
    if camel || digit {
        return BONUS_CAMEL123;
    }
    match class {
        Class::NonWord | Class::Delimiter => BONUS_NON_WORD,
        Class::White => BONUS_BOUNDARY_WHITE,
        _ => 0,
    }
}

const CLASSES: [Class; 7] =
    [Class::White, Class::NonWord, Class::Delimiter, Class::Lower, Class::Upper, Class::Letter, Class::Number];

const BONUS: [[i16; 7]; 7] = {
    let mut matrix = [[0; 7]; 7];
    let mut i = 0;
    while i < 7 {
        let mut j = 0;
        while j < 7 {
            matrix[i][j] = bonus_for(CLASSES[i], CLASSES[j]);
            j += 1;
        }
        i += 1;
    }
    matrix
};

fn bonus(prev: Class, class: Class) -> i16 {
    BONUS[prev as usize][class as usize]
}

fn bonus_at(classes: &[Class], at: usize) -> i16 {
    if at == 0 { BONUS_BOUNDARY_WHITE } else { bonus(classes[at - 1], classes[at]) }
}

fn is_space(code: u32) -> bool {
    char::from_u32(code).is_some_and(char::is_whitespace)
}

/// A term's match: its character range, score, and, when asked for, the
/// positions of the fuzzy algorithms' matched characters.
#[derive(Debug, PartialEq, Eq)]
struct Found {
    start: usize,
    end: usize,
    score: i32,
    positions: Option<Vec<usize>>,
}

mod algorithm;

use algorithm::{Matrix, equal, exact, fuzzy_v2, leading_spaces, prefix, suffix, trailing_spaces};

/// Reuse both the decoded classes and scoring matrix across candidates.
#[derive(Default)]
pub struct Scratch {
    matrix: Matrix,
    classes: Vec<Class>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Fuzzy,
    Exact,
    ExactBoundary,
    Prefix,
    Suffix,
    Equal,
}

/// One term of the extended syntax.  TEXT is folded by the caller when
/// the term ignores case.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Term {
    kind: Kind,
    inverse: bool,
    text: Vec<u32>,
    sensitive: bool,
}

/// A query: every set must match, a set when any of its terms does.
#[derive(Debug, PartialEq, Eq)]
pub struct Query {
    sets: Vec<Vec<Term>>,
    /// Whether matches rank by score: fzf keeps the input order when
    /// every term is inverse.
    sortable: bool,
}

const SPACE: u32 = ' ' as u32;
const BACKSLASH: u32 = '\\' as u32;

/// The tokens fzf splits QUERY into: on runs of spaces, `\ ' standing for
/// a space inside a token.  (fzf marks `\ ' with a tab, so a typed tab
/// becomes a space there; here it stays a tab.)
fn tokens(query: &[u32]) -> Vec<Vec<u32>> {
    let (mut out, mut token, mut i) = (vec![], vec![], 0);
    while i < query.len() {
        match query[i] {
            BACKSLASH if query.get(i + 1) == Some(&SPACE) => {
                token.push(SPACE);
                i += 1;
            }
            SPACE => {
                if !token.is_empty() {
                    out.push(std::mem::take(&mut token));
                }
            }
            c => token.push(c),
        }
        i += 1;
    }
    if !token.is_empty() {
        out.push(token);
    }
    out
}

/// The meaning of an unquoted positive term. A leading quote reverses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Fuzzy,
    Exact,
}

/// Parse fzf's extended syntax. SENSITIVE decides case per token.
#[must_use]
pub fn parse(query: &[u32], mode: Mode, sensitive: &dyn Fn(&[u32]) -> bool) -> Query {
    let (mut sets, mut set): (Vec<Vec<Term>>, Vec<Term>) = (vec![], vec![]);
    let (mut switch_set, mut after_bar) = (false, false);
    let default = if mode == Mode::Fuzzy { Kind::Fuzzy } else { Kind::Exact };
    for token in tokens(query) {
        let case = sensitive(&token);
        if !set.is_empty() && !after_bar && token == ['|' as u32] {
            (switch_set, after_bar) = (false, true);
            continue;
        }
        after_bar = false;
        let (mut kind, mut inverse, mut text) = (default, false, &token[..]);
        if text.first() == Some(&('!' as u32)) {
            (inverse, kind, text) = (true, Kind::Exact, &text[1..]);
        }
        if text != ['$' as u32] && text.last() == Some(&('$' as u32)) {
            (kind, text) = (Kind::Suffix, &text[..text.len() - 1]);
        }
        let quote = '\'' as u32;
        if text.len() > 2 && text[0] == quote && text[text.len() - 1] == quote {
            (kind, text) = (Kind::ExactBoundary, &text[1..text.len() - 1]);
        } else if text.first() == Some(&quote) {
            kind = if inverse || mode == Mode::Exact { Kind::Fuzzy } else { Kind::Exact };
            text = &text[1..];
        } else if text.first() == Some(&('^' as u32)) {
            kind = if kind == Kind::Suffix { Kind::Equal } else { Kind::Prefix };
            text = &text[1..];
        }
        if !text.is_empty() {
            if switch_set {
                sets.push(std::mem::take(&mut set));
            }
            set.push(Term { kind, inverse, text: text.to_vec(), sensitive: case });
            switch_set = true;
        }
    }
    if !set.is_empty() {
        sets.push(set);
    }
    let sortable = sets.iter().flatten().any(|t| !t.inverse);
    Query { sets, sortable }
}

impl Query {
    /// The caller folds these characters with the candidate's case table.
    pub fn folding_codes(&mut self) -> impl Iterator<Item = &mut u32> {
        self.sets.iter_mut().flatten().filter(|term| !term.sensitive).flat_map(|term| &mut term.text)
    }

    /// Words that must each occur in an ASCII cell under ordinary case
    /// folding. None if the query needs the complete row.
    #[must_use]
    pub fn ascii_words(&self) -> Option<Vec<Word>> {
        self.sets.iter().map(|set| {
            let [term] = &set[..] else { return None };
            if term.kind != Kind::Exact || term.inverse || term.text.contains(&u32::from(b' ')) {
                return None;
            }
            let bytes = term.text.iter().map(|&c| u8::try_from(c).ok().filter(u8::is_ascii)).collect::<Option<_>>()?;
            Some(Word { bytes, sensitive: term.sensitive })
        }).collect()
    }
}

/// One literal word in an ASCII row query.
pub struct Word {
    bytes: Vec<u8>,
    sensitive: bool,
}

impl Word {
    /// Whether this word occurs in the ASCII cell TEXT.
    #[must_use]
    pub fn occurs_in(&self, text: &[u8]) -> bool {
        let word = &self.bytes;
        let Some(&first) = word.first() else { return true };
        let here = |at: usize| text.get(at..at + word.len())
            .is_some_and(|text| if self.sensitive { text == word } else { text.eq_ignore_ascii_case(word) });
        if self.sensitive {
            memchr::memchr_iter(first, text).any(here)
        } else {
            memchr::memchr2_iter(first.to_ascii_lowercase(), first.to_ascii_uppercase(), text).any(here)
        }
    }
}

/// A candidate's codes as each term matches them.
#[derive(Clone, Copy)]
pub struct Item<'a> {
    original: &'a [u32],
    folded: &'a [u32],
    classes: Option<&'a [Class]>,
}

fn run(s: &mut Matrix, term: &Term, item: Item<'_>, classes: &[Class], with_pos: bool) -> Option<Found> {
    let text = if term.sensitive { item.original } else { item.folded };
    let p = &term.text[..];
    match term.kind {
        Kind::Fuzzy => fuzzy_v2(s, text, classes, p, with_pos),
        Kind::Exact => exact(text, classes, p, false),
        Kind::ExactBoundary => exact(text, classes, p, true),
        Kind::Prefix => prefix(text, classes, p),
        Kind::Suffix => suffix(text, classes, p),
        Kind::Equal => equal(text, p),
    }
}

/// extendedMatch: ITEM's total score under QUERY, and when `WITH_POS` the
/// positions to highlight; None when a set does not match.
#[must_use]
pub fn match_item(s: &mut Scratch, query: &Query, item: Item<'_>, with_pos: bool) -> Option<(i32, Vec<usize>)> {
    let classes = item.classes.unwrap_or_else(|| {
        s.classes.clear();
        s.classes.extend(item.original.iter().map(|&c| class_of(c)));
        &s.classes
    });
    let (mut total, mut positions) = (0, vec![]);
    for set in &query.sets {
        let mut score = None;
        for term in set {
            match run(&mut s.matrix, term, item, classes, with_pos) {
                Some(hit) if !term.inverse => {
                    score = Some(hit.score);
                    if with_pos {
                        if let Some(alignment) = hit.positions {
                            positions.extend(alignment);
                        } else {
                            positions.extend(hit.start..hit.end);
                        }
                    }
                    break;
                }
                None if term.inverse => score = Some(0),
                _ => {}
            }
        }
        total += score?;
    }
    Some((total, positions))
}

/// Decoded candidates: plain buffers that no Lisp value
/// reaches, so scoring may run on other threads.  One-off passes compute classes there.
#[derive(Default)]
pub struct Corpus {
    pub original: Vec<u32>,
    /// Folded codes, parallel to ORIGINAL; empty when no term folds.
    pub folded: Vec<u32>,
    bounds: Vec<(usize, usize)>,
    classes: Vec<Class>,
}

impl Corpus {
    /// Finish the candidate just appended to the code buffers.
    pub fn end(&mut self) {
        let start = self.bounds.last().map_or(0, |&(_, end)| end);
        self.bounds.push((start, self.original.len()));
    }

    /// Keep character classes across queries. Call after appending each
    /// candidate to spread this work over the caller's cancellation points.
    pub fn classify(&mut self) {
        self.classes.extend(self.original[self.classes.len()..].iter().map(|&c| class_of(c)));
    }

    /// Reuse the buffers for a new pass.
    pub fn clear(&mut self) {
        self.original.clear();
        self.folded.clear();
        self.bounds.clear();
        self.classes.clear();
    }

    /// Borrow a candidate by its input index.
    ///
    /// # Panics
    /// If this index was never finished with [`Self::end`] or either code
    /// buffer is too short for the recorded bounds.
    #[must_use]
    pub fn item(&self, i: usize) -> Item<'_> {
        let (a, b) = self.bounds[i];
        let folded = if self.folded.is_empty() { &self.original[a..b] } else { &self.folded[a..b] };
        Item { original: &self.original[a..b], folded, classes: self.classes.get(a..b) }
    }
}

/// fzf's rank of a match: higher score, then shorter trimmed text, then
/// the input order.  Scores and lengths saturate at 16 bits as fzf's do.
fn rank_key(score: i32, item: Item<'_>, index: usize) -> (Reverse<u16>, u16, usize) {
    let text = item.original;
    let lead = leading_spaces(text);
    let len = if lead == text.len() { 0 } else { text.len() - lead - trailing_spaces(text) };
    let score = u16::try_from(score.max(0)).unwrap_or(u16::MAX);
    let len = u16::try_from(len).unwrap_or(u16::MAX);
    (Reverse(score), len, index)
}

/// How often a pass looks at its generation, in candidates.
pub const CANCEL_STRIDE: usize = 256;

/// The last completed ranking of one immutable corpus.
pub struct Search {
    corpus: Corpus,
    last: Option<(Query, Vec<usize>)>,
}

impl Search {
    #[must_use]
    pub fn new(corpus: Corpus) -> Self {
        Self { corpus, last: None }
    }

    /// A positive fuzzy term can only lose matches as characters are
    /// appended. Rescore survivors using their original indexes for ties.
    /// A stale pass does not replace the previous ranking.
    pub fn rank(&mut self, query: Query, parallel: Option<usize>, stale: &(dyn Fn() -> bool + Sync))
        -> Option<&[usize]> {
        let subset = self.last.as_ref().and_then(|(previous, hits)| {
            let old = fuzzy_term(previous)?;
            let new = fuzzy_term(&query)?;
            (old.sensitive == new.sensitive && new.text.starts_with(&old.text)).then_some(hits.as_slice())
        });
        let hits = rank_subset(&query, &self.corpus, subset, parallel, stale)?;
        Some(&self.last.insert((query, hits)).1)
    }
}

fn fuzzy_term(query: &Query) -> Option<&Term> {
    let [set] = &query.sets[..] else { return None };
    let [term] = &set[..] else { return None };
    (term.kind == Kind::Fuzzy && !term.inverse).then_some(term)
}

fn score_range(query: &Query, corpus: &Corpus, subset: Option<&[usize]>, range: std::ops::Range<usize>, stale: &(dyn Fn() -> bool + Sync))
    -> Option<Vec<(usize, i32)>> {
    let mut s = Scratch::default();
    let mut out = vec![];
    for i in range {
        if i % CANCEL_STRIDE == 0 && stale() {
            return None;
        }
        let i = subset.map_or(i, |hits| hits[i]);
        if let Some((score, _)) = match_item(&mut s, query, corpus.item(i), false) {
            out.push((i, score));
        }
    }
    Some(out)
}

/// The indexes of CORPUS's candidates QUERY matches, in fzf's rank order
/// (input order when QUERY is not sortable).  At PARALLEL candidates or
/// more the scoring is split across threads; the order is the same.
/// None when STALE says a newer pass superseded this one.
#[must_use]
pub fn rank(query: &Query, corpus: &Corpus, parallel: Option<usize>, stale: &(dyn Fn() -> bool + Sync))
    -> Option<Vec<usize>> {
    rank_subset(query, corpus, None, parallel, stale)
}

fn rank_subset(query: &Query, corpus: &Corpus, subset: Option<&[usize]>, parallel: Option<usize>,
               stale: &(dyn Fn() -> bool + Sync)) -> Option<Vec<usize>> {
    let n = subset.map_or(corpus.bounds.len(), <[usize]>::len);
    let mut scored = if parallel.is_some_and(|at| n >= at.max(1)) {
        use rayon::prelude::*;
        let chunk = n.div_ceil(rayon::current_num_threads() * 4).max(CANCEL_STRIDE);
        let starts: Vec<usize> = (0..n).step_by(chunk).collect();
        let parts: Vec<Option<Vec<(usize, i32)>>> = starts.par_iter()
            .map(|&a| score_range(query, corpus, subset, a..(a + chunk).min(n), stale))
            .collect();
        parts.into_iter().collect::<Option<Vec<_>>>()?.concat()
    } else {
        score_range(query, corpus, subset, 0..n, stale)?
    };
    if query.sortable {
        scored.sort_unstable_by_key(|&(i, score)| rank_key(score, corpus.item(i), i));
    }
    let order = scored.into_iter().map(|(i, _)| i).collect();
    (!stale()).then_some(order)
}

#[cfg(test)]
mod tests;
