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

use super::*;
use super::algorithm::fuzzy_v1;
use std::cmp::max;
use std::sync::atomic::Ordering;

fn codes(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

type Algo = fn(&[u32], &[Class], &[u32]) -> Option<Found>;

fn v2(t: &[u32], c: &[Class], p: &[u32]) -> Option<Found> {
    fuzzy_v2(&mut Matrix::default(), t, c, p, true)
}
fn v1(t: &[u32], c: &[Class], p: &[u32]) -> Option<Found> {
    fuzzy_v1(t, c, p, true)
}
fn naive(t: &[u32], c: &[Class], p: &[u32]) -> Option<Found> {
    exact(t, c, p, false)
}
fn equal_match(t: &[u32], _: &[Class], p: &[u32]) -> Option<Found> {
    equal(t, p)
}

/// `algo_test.go`'s assertMatch, forward: the range is the positions'
/// when the algorithm gives some, and (-1, -1, 0) is no match.
#[track_caller]
fn assert_match(algo: Algo, case_sensitive: bool, input: &str, pattern: &str, sidx: i64, eidx: i64, score: i32) {
    let pattern = if case_sensitive { pattern.to_string() } else { pattern.to_lowercase() };
    let original = codes(input);
    let classes: Vec<Class> = original.iter().map(|&c| class_of(c)).collect();
    let text = if case_sensitive { original.clone() } else { codes(&input.to_lowercase()) };
    let text_count = |i: usize| i64::try_from(i).expect("test index fits in a signed word");
    let got = algo(&text, &classes, &codes(&pattern)).map(|f| match f.positions {
        Some(mut p) if !p.is_empty() => {
            p.sort_unstable();
            (text_count(p[0]), text_count(p[p.len() - 1] + 1), f.score)
        }
        _ => (text_count(f.start), text_count(f.end), f.score),
    });
    assert_eq!(got.unwrap_or((-1, -1, 0)), (sidx, eidx, score), "{input:?} / {pattern:?}");
}

const M: i32 = SCORE_MATCH as i32;
const GS: i32 = SCORE_GAP_START as i32;
const GE: i32 = SCORE_GAP_EXTENSION as i32;
const B: i32 = BONUS_BOUNDARY as i32;
const BN: i32 = BONUS_NON_WORD as i32;
const BC: i32 = BONUS_CAMEL123 as i32;
const CONSEC: i32 = BONUS_CONSECUTIVE as i32;
const MULT: i32 = BONUS_FIRST_CHAR_MULTIPLIER as i32;
const BW: i32 = BONUS_BOUNDARY_WHITE as i32;
const BD: i32 = BONUS_BOUNDARY_DELIMITER as i32;

#[test]
fn fuzzy_match() {
    for algo in [v1 as Algo, v2] {
        assert_match(algo, false, "fooBarbaz1", "oBZ", 2, 9, M * 3 + BC + GS + GE * 3);
        assert_match(algo, false, "foo bar baz", "fbb", 0, 9, M * 3 + BW * MULT + BW * 2 + 2 * GS + 4 * GE);
        assert_match(algo, false, "/AutomatorDocument.icns", "rdoc", 9, 13, M * 4 + BC + CONSEC * 2);
        assert_match(algo, false, "/man1/zshcompctl.1", "zshc", 6, 10, M * 4 + BD * MULT + BD * 3);
        assert_match(algo, false, "/.oh-my-zsh/cache", "zshc", 8, 13, M * 4 + B * MULT + B * 2 + GS + BD);
        assert_match(algo, false, ".vimrc", ".vimrc", 0, 6, M * 6 + BW * (MULT + 5));
        assert_match(algo, false, "/.vimrc", ".vimrc", 1, 7, M * 6 + BD * (MULT + 5));
        assert_match(algo, false, "a.vimrc", ".vimrc", 1, 7, M * 6 + B * (MULT + 5));
        assert_match(algo, false, "ab0123 456", "12356", 3, 10, M * 5 + CONSEC * 3 + GS + GE);
        assert_match(algo, false, "abc123 456", "12356", 3, 10, M * 5 + BC * MULT + BC * 2 + CONSEC + GS + GE);
        assert_match(algo, false, "foo/bar/baz", "fbb", 0, 9, M * 3 + BW * MULT + BD * 2 + 2 * GS + 4 * GE);
        assert_match(algo, false, "fooBarBaz", "fbb", 0, 7, M * 3 + BW * MULT + BC * 2 + 2 * GS + 2 * GE);
        assert_match(algo, false, "foo barbaz", "fbb", 0, 8, M * 3 + BW * MULT + BW + GS * 2 + GE * 3);
        assert_match(algo, false, "fooBar Baz", "foob", 0, 4, M * 4 + BW * MULT + BW * 3);
        assert_match(algo, false, "xFoo-Bar Baz", "foo-b", 1, 6, M * 5 + BC * MULT + BC * 2 + BN + B);

        assert_match(algo, true, "fooBarbaz", "oBz", 2, 9, M * 3 + BC + GS + GE * 3);
        assert_match(algo, true, "Foo/Bar/Baz", "FBB", 0, 9, M * 3 + BW * MULT + BD * 2 + GS * 2 + GE * 4);
        assert_match(algo, true, "FooBarBaz", "FBB", 0, 7, M * 3 + BW * MULT + BC * 2 + GS * 2 + GE * 2);
        assert_match(algo, true, "FooBar Baz", "FooB", 0, 4, M * 4 + BW * MULT + BW * 2 + max(BC, BW));

        // Consecutive bonus updated
        assert_match(algo, true, "foo-bar", "o-ba", 2, 6, M * 4 + B * 3);

        // Non-match
        assert_match(algo, true, "fooBarbaz", "oBZ", -1, -1, 0);
        assert_match(algo, true, "Foo Bar Baz", "fbb", -1, -1, 0);
        assert_match(algo, true, "fooBarbaz", "fooBarbazz", -1, -1, 0);
    }
}

#[test]
fn exact_match_naive() {
    assert_match(naive, true, "fooBarbaz", "oBA", -1, -1, 0);
    assert_match(naive, true, "fooBarbaz", "fooBarbazz", -1, -1, 0);
    assert_match(naive, false, "fooBarbaz", "oBA", 2, 5, M * 3 + BC + CONSEC);
    assert_match(naive, false, "/AutomatorDocument.icns", "rdoc", 9, 13, M * 4 + BC + CONSEC * 2);
    assert_match(naive, false, "/man1/zshcompctl.1", "zshc", 6, 10, M * 4 + BD * (MULT + 3));
    assert_match(naive, false, "/.oh-my-zsh/cache", "zsh/c", 8, 13, M * 5 + B * (MULT + 3) + BD);
    // TestExactMatchNaiveBackward, forward half.
    assert_match(naive, false, "foobar foob", "oo", 1, 3, M * 2 + CONSEC);
}

#[test]
fn prefix_match() {
    let score = M * 3 + BW * MULT + BW * 2;
    let pre = |t: &[u32], c: &[Class], p: &[u32]| prefix(t, c, p);
    assert_match(pre, true, "fooBarbaz", "Foo", -1, -1, 0);
    assert_match(pre, false, "fooBarBaz", "baz", -1, -1, 0);
    assert_match(pre, false, "fooBarbaz", "Foo", 0, 3, score);
    assert_match(pre, false, "foOBarBaZ", "foo", 0, 3, score);
    assert_match(pre, false, "f-oBarbaz", "f-o", 0, 3, score);
    assert_match(pre, false, " fooBar", "foo", 1, 4, score);
    assert_match(pre, false, " fooBar", " fo", 0, 3, score);
    assert_match(pre, false, "     fo", "foo", -1, -1, 0);
}

#[test]
fn suffix_match() {
    let suf = |t: &[u32], c: &[Class], p: &[u32]| suffix(t, c, p);
    assert_match(suf, true, "fooBarbaz", "Baz", -1, -1, 0);
    assert_match(suf, false, "fooBarbaz", "Foo", -1, -1, 0);
    assert_match(suf, false, "fooBarbaz", "baz", 6, 9, M * 3 + CONSEC * 2);
    assert_match(suf, false, "fooBarBaZ", "baz", 6, 9, (M + BC) * 3 + BC * (MULT - 1));
    assert_match(suf, false, "fooBarbaz ", "baz", 6, 9, M * 3 + CONSEC * 2);
    assert_match(suf, false, "fooBarbaz ", "baz ", 6, 10, M * 4 + CONSEC * 2 + BW);
}

#[test]
fn empty_pattern() {
    let pre = |t: &[u32], c: &[Class], p: &[u32]| prefix(t, c, p);
    let suf = |t: &[u32], c: &[Class], p: &[u32]| suffix(t, c, p);
    assert_match(v1, true, "foobar", "", 0, 0, 0);
    assert_match(v2, true, "foobar", "", 0, 0, 0);
    assert_match(naive, true, "foobar", "", 0, 0, 0);
    assert_match(pre, true, "foobar", "", 0, 0, 0);
    assert_match(suf, true, "foobar", "", 6, 6, 0);
    assert_match(equal_match, true, "foobar", "", -1, -1, 0);
}

#[test]
fn long_string() {
    // TestLongString: past fzf's slab, V2 takes V1, with the same answer.
    let offset = usize::from(u16::MAX);
    let mut input = "x".repeat(offset * 2);
    input.replace_range(offset..=offset, "z");
    let at = i64::from(u16::MAX);
    assert_match(v2, true, &input, "zx", at, at + 2, M * 2 + CONSEC);
}

#[test]
fn ranking_and_highlighting_retain_distinct_start_positions() {
    let text = codes("xaa/aa");
    let pattern = codes("aa");
    let classes: Vec<_> = text.iter().copied().map(class_of).collect();
    let mut matrix = Matrix::default();
    let score = 2 * M + 3 * BD;
    // Ranking keeps the first possible start. Backtracking chooses the
    // later pair after the slash for its boundary bonus.
    assert_eq!(
        fuzzy_v2(&mut matrix, &text, &classes, &pattern, false),
        Some(Found { start: 1, end: 6, score, positions: None }),
    );
    assert_eq!(
        fuzzy_v2(&mut matrix, &text, &classes, &pattern, true),
        Some(Found { start: 4, end: 6, score, positions: Some(vec![5, 4]) }),
    );
}

#[test]
fn positions_are_the_best_alignment() {
    // TestResultPositionsWithReusedSlab: a dirty scratch changes nothing.
    let (target, dirty) = (codes("core_color/view/server.txt"), codes("completion/keybinding/client/handler/writer_index.txt"));
    let classes = |t: &[u32]| t.iter().map(|&c| class_of(c)).collect::<Vec<_>>();
    let fresh = fuzzy_v2(&mut Matrix::default(), &target, &classes(&target), &codes("co/"), true);
    let mut s = Matrix::default();
    fuzzy_v2(&mut s, &dirty, &classes(&dirty), &codes("co/"), true);
    assert_eq!(fuzzy_v2(&mut s, &target, &classes(&target), &codes("co/"), true), fresh);
}

fn smart_case(token: &[u32]) -> bool {
    token.iter().any(|&c| char::from_u32(c).is_some_and(char::is_uppercase))
}

fn query(q: &str) -> Query {
    parse(&codes(q), Mode::Fuzzy, &smart_case)
}

fn term(kind: Kind, inverse: bool, text: &str) -> Term {
    Term { kind, inverse, text: codes(text), sensitive: text.chars().any(char::is_uppercase) }
}

#[test]
fn parses_the_extended_syntax() {
    use Kind::*;
    // pattern_test.go TestParseTermsExtended, fuzzy mode.
    let q = query("aaa 'bbb ^ccc ddd$ !eee !'fff !^ggg !hhh$ | ^iii$ ^xxx | 'yyy | zzz$ | !ZZZ |");
    assert_eq!(q.sets, vec![
        vec![term(Fuzzy, false, "aaa")],
        vec![term(Exact, false, "bbb")],
        vec![term(Prefix, false, "ccc")],
        vec![term(Suffix, false, "ddd")],
        vec![term(Exact, true, "eee")],
        vec![term(Fuzzy, true, "fff")],
        vec![term(Prefix, true, "ggg")],
        vec![term(Suffix, true, "hhh"), term(Equal, false, "iii")],
        vec![term(Prefix, false, "xxx"), term(Exact, false, "yyy"), term(Suffix, false, "zzz"), term(Exact, true, "ZZZ")],
    ]);
    assert!(q.sortable);
    assert_eq!(query("'abc'").sets, vec![vec![term(ExactBoundary, false, "abc")]]);
    assert_eq!(query("a\\ b  ").sets, vec![vec![term(Fuzzy, false, "a b")]]);
    assert_eq!(query("| a").sets, vec![vec![term(Fuzzy, false, "|")], vec![term(Fuzzy, false, "a")]]);
    assert!(query("").sets.is_empty() && !query("").sortable);
    assert!(!query("!a !b").sortable);
    // TestParseTermsEmpty.
    assert!(query("' ^ !' !^").sets.is_empty());
}

#[test]
fn exact_mode_selects_only_independent_ascii_words() {
    let exact = |text: &str| parse(&codes(text), Mode::Exact, &smart_case);
    let words = exact("foo Bar").ascii_words().unwrap();
    assert!(words[0].occurs_in(b"FOOD"));
    assert!(words[1].occurs_in(b"FooBar") && !words[1].occurs_in(b"bar"));
    for text in ["'foo", "!foo", "^foo", "a | b", r"a\ b", "é"] {
        assert!(exact(text).ascii_words().is_none(), "{text}");
    }
}

#[test]
fn exact_and_equal_terms() {
    // TestExact and TestEqual.
    let text = codes("aabbcc abc");
    let classes: Vec<Class> = text.iter().map(|&c| class_of(c)).collect();
    let q = query("'abc");
    let hit = exact(&text, &classes, &q.sets[0][0].text, false).unwrap();
    assert_eq!((hit.start, hit.end, hit.positions), (7, 10, None));
    let q = query("^AbC$");
    assert_eq!(q.sets[0][0].kind, Kind::Equal);
    for (s, range) in [("ABC", None), ("AbC", Some((0, 3))), ("AbC  ", Some((0, 3))), (" AbC ", Some((1, 4))),
                       ("  AbC", Some((2, 5)))] {
        assert_eq!(equal(&codes(s), &q.sets[0][0].text).map(|f| (f.start, f.end)), range, "{s:?}");
    }
}

fn corpus(items: &[&str], fold: bool) -> Corpus {
    let mut c = Corpus::default();
    for item in items {
        c.original.extend(codes(item));
        if fold {
            c.folded.extend(codes(&item.to_lowercase()));
        }
        c.end();
    }
    c
}

fn ranked(q: &str, items: &[&str]) -> Vec<String> {
    let c = corpus(items, true);
    rank(&query(q), &c, None, &|| false).unwrap().into_iter().map(|i| items[i].to_string()).collect()
}

#[test]
fn ranks_by_score_then_length_then_input() {
    // "ff": the word boundary beats a run, and a gap of 8 cancels it.
    assert_eq!(ranked("ff", &["fuzzyfinder", "fuzzy-finder"]), ["fuzzy-finder", "fuzzyfinder"]);
    assert_eq!(ranked("foob", &["foo-bar", "foobar"]), ["foobar", "foo-bar"]);
    assert_eq!(ranked("ab", &["xab-long", "xab", "zab", "nomatch"]), ["xab", "zab", "xab-long"]);
    assert_eq!(ranked("!x", &["bb", "a", "xc"]), ["bb", "a"]);
    assert_eq!(ranked("^fi | txt$ !old", &["file.org", "old.txt", "a.txt", "notes"]), ["a.txt", "file.org"]);
    assert_eq!(ranked("'abc'", &["xabc", "x abc y", "abc_d"]), ["x abc y", "abc_d"]);
    assert_eq!(ranked("^abc$", &[" abc ", "abcd"]), [" abc "]);
    // Smart case: an upper-case term respects case.
    assert_eq!(ranked("Fo", &["foo", "Foo"]), ["Foo"]);
}

#[test]
fn highlights_every_term() {
    let c = corpus(&["foo/bar.txt"], true);
    let hit = match_item(&mut Scratch::default(), &query("fb 'txt !zzz"), c.item(0), true).unwrap();
    assert_eq!(hit.1, vec![4, 0, 8, 9, 10]);
}

/// The synthetic corpus of fzf's `TestFuzzyMatchV2TwoEquivalence`.
fn synthetic(count: usize) -> Vec<String> {
    let words = ["src", "main", "core", "config", "parser", "render", "server", "client", "index", "handler",
                 "util", "list", "cache", "reader"];
    let exts = [".go", ".rb", ".py", ".md", ".c", ".txt"];
    let mut seed = 12345u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % n
    };
    (0..count).map(|_| {
        let depth = 2 + next(4);
        let mut s = String::new();
        for d in 0..depth {
            if d > 0 {
                s.push('/');
            }
            s.push_str(words[next(words.len())]);
            if next(5) == 0 {
                s.push('_');
                s.push_str(words[next(words.len())]);
            }
        }
        s + exts[next(exts.len())]
    }).collect()
}

#[test]
fn parallel_equals_serial() {
    let items = synthetic(20_000);
    let refs: Vec<&str> = items.iter().map(String::as_str).collect();
    let c = corpus(&refs, true);
    for q in ["co", "sr", "cfg", "s/c", "'core ^src !txt", "re | ma .go$", "Co", "", "!py"] {
        let q = query(q);
        let serial = rank(&q, &c, None, &|| false).unwrap();
        assert_eq!(rank(&q, &c, Some(1), &|| false).unwrap(), serial);
        assert_eq!(rank(&q, &c, Some(2048), &|| false).unwrap(), serial);
    }
}

#[test]
fn a_pass_superseded_in_its_last_chunk_returns_no_results() {
    let q = query("co");
    let c = corpus(&["config", "core"], true);
    for parallel in [None, Some(1)] {
        let scored = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(rank(&q, &c, parallel, &|| scored.swap(true, Ordering::Relaxed)), None);
    }
}

#[test]
fn an_empty_pass_can_be_stale() {
    assert_eq!(rank(&query("co"), &Corpus::default(), None, &|| true), None);
}

#[test]
fn a_stale_pass_stops() {
    let items = synthetic(10_000);
    let refs: Vec<&str> = items.iter().map(String::as_str).collect();
    let c = corpus(&refs, true);
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let stale = || checks.fetch_add(1, Ordering::Relaxed) >= 3;
    assert_eq!(rank(&query("co"), &c, None, &stale), None);
    assert!(checks.load(Ordering::Relaxed) <= 4, "stopped at the first stale check");
    checks.store(0, Ordering::Relaxed);
    assert_eq!(rank(&query("co"), &c, Some(1), &stale), None);
    checks.store(0, Ordering::Relaxed);
    let fresh = || { checks.fetch_add(1, Ordering::Relaxed); false };
    assert!(rank(&query("co"), &c, None, &fresh).is_some());
    assert_eq!(checks.load(Ordering::Relaxed), items.len().div_ceil(CANCEL_STRIDE) + 1);
}

#[test]
fn successive_queries_only_rescore_proven_survivors() {
    let mut names = vec!["other"; CANCEL_STRIDE * 4];
    names.extend(["config", "config", "CO", "core", "αcore"]);
    let reference = corpus(&names, true);
    let mut c = corpus(&names, true);
    c.classify();
    let mut search = Search::new(c);
    for text in ["c", "co", "cor", "c", "co | o", "co", "Co", "co$", "!co", "core", ""] {
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let fresh = || { checks.fetch_add(1, Ordering::Relaxed); false };
        let expected = rank(&query(text), &reference, None, &fresh).unwrap();
        checks.store(0, Ordering::Relaxed);
        if text == "cor" {
            assert!(search.rank(query("config"), None, &|| true).is_none());
        }
        assert_eq!(search.rank(query(text), Some(1), &fresh).unwrap(), expected);
        if text == "cor" { assert_eq!(checks.load(Ordering::Relaxed), 2); }
    }
}
