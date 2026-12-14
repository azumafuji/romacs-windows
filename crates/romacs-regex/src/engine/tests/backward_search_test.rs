//! Tests for backward search accelerations (`engine/search_backward.rs`,
//! `engine/linear_backward.rs`, and `re_search_bounded`): BOL/buffer anchors,
//! reverse syntax-lead, linear backward Pike VM fallback, and bounded stop.

#![expect(clippy::cast_possible_wrap, reason = "small test buffers fit in isize and i64")]

use crate::engine::compile::regex_compile;
use crate::engine::matcher::re_match;
use crate::engine::matcher::route::{
    RegexEngineOverride, matcher_entry_count, with_regex_engine_override,
};
use crate::engine::search::{
    re_search, re_search_bounded, with_fastmap_disabled,
};
use crate::engine::syntax::{DefaultSyntaxLookup, SyntaxLookup};
use crate::syntax_class::SyntaxClass;

#[test]
fn backward_bol_and_syntax_lead_skip_non_candidates() {
    let mut text = String::from("(defun root ()\n");
    for _ in 0..500 {
        text.push_str("  (let ((x 1) (y 2)) (+ x y))\n");
    }
    let bytes = text.as_bytes();
    let pat = regex_compile("^\\s(", false, false).unwrap();
    let before = matcher_entry_count();
    let found = re_search(&pat, bytes, bytes.len(), -(bytes.len() as isize), &DefaultSyntaxLookup, bytes.len());
    let entries = matcher_entry_count() - before;
    assert_eq!(found.map(|(p, r)| (p, r.start[0], r.end[0])), Some((0, 0, 1)));
    assert!(entries <= 4, "expected BOL + syntax-lead skip, got {entries} matcher entries");
}

#[test]
fn backward_buf_anchor_only_checks_position_zero() {
    let text = b"alpha\nbeta\ngamma\nalpha\n";
    let pat = regex_compile("\\`alpha", false, false).unwrap();
    let before = matcher_entry_count();
    let found = re_search(&pat, text, text.len(), -(text.len() as isize), &DefaultSyntaxLookup, text.len());
    let entries = matcher_entry_count() - before;
    assert_eq!(found.map(|(p, r)| (p, r.start[0], r.end[0])), Some((0, 0, 5)));
    assert!(entries <= 1, "expected <= 1 matcher entry for \\`, got {entries}");
    assert_eq!(re_search(&pat, text, text.len(), -((text.len() - 1) as isize), &DefaultSyntaxLookup, text.len()), None);
}

#[test]
fn backward_linear_search_agrees_with_backtracker() {
    let cases = [
        (".*needle", "aaaaaaa\nbbbbb needle cccc\ndddddd\n"),
        ("\\(a+\\)b\\(c*\\)", "xxaaabccyyabz"),
        ("[ \t]+bar", "   \t  foo    bar   \t  "),
        ("^\\s([a-z]+", "(first\n  (indented\n(second\n"),
        ("\\<word\\>", "sword wordy word! word"),
        ("\\(ab\\|a\\)*c", "ababacabab"),
    ];
    for (src, text) in cases {
        let pat = regex_compile(src, false, false).unwrap();
        let bytes = text.as_bytes();
        for start in 0..=bytes.len() {
            for len in [0, 3, start] {
                let range = -(len.min(start) as isize);
                let oracle = with_fastmap_disabled(|| {
                    with_regex_engine_override(RegexEngineOverride::Backtracker, || {
                        re_search(&pat, bytes, start, range, &DefaultSyntaxLookup, start)
                    })
                });
                let prod = re_search(&pat, bytes, start, range, &DefaultSyntaxLookup, start);
                let linear = with_regex_engine_override(RegexEngineOverride::LinearSearch, || {
                    re_search(&pat, bytes, start, range, &DefaultSyntaxLookup, start)
                });
                assert_eq!(prod, oracle, "prod mismatch for {src:?} start={start} range={range}");
                assert_eq!(linear, oracle, "linear mismatch for {src:?} start={start} range={range}");
            }
        }
    }
}

#[test]
fn re_search_bounded_agrees_with_exhaustive_re_match() {
    let patterns = ["foobar", "^\\s(", "a+b", ".*foo", "\\bbar\\b", "\\`xx"];
    let text = b"xx\n  (foo) foobar aaab\n(bar baz) foobar\n";
    for src in patterns {
        for fold in [false, true] {
            let pat = regex_compile(src, false, fold).unwrap();
            for stop in [0, 12, 24, text.len()] {
                for start in [0, stop / 2, stop] {
                    for lo in [0, start / 2, start] {
                        let range = -((start - lo) as isize);
                        let expected = (lo..=start).rev().find_map(|c| {
                            re_match(&pat, text, c, stop, &DefaultSyntaxLookup, stop).map(|(_, r)| (c, r))
                        });
                        let actual = re_search_bounded(&pat, text, start, range, stop, &DefaultSyntaxLookup, stop);
                        assert_eq!(actual, expected, "{src:?} fold={fold} lo={lo} start={start} stop={stop}");
                    }
                }
            }
        }
    }
}

struct OverrideAt {
    pos: usize,
    class: SyntaxClass,
}

impl SyntaxLookup for OverrideAt {
    fn char_syntax(&self, c: char) -> SyntaxClass {
        DefaultSyntaxLookup.char_syntax(c)
    }
    fn char_syntax_at(&self, c: char, input_pos: usize) -> SyntaxClass {
        if input_pos == self.pos { self.class } else { DefaultSyntaxLookup.char_syntax(c) }
    }
    fn char_has_category(&self, c: char, cat: u8) -> bool {
        DefaultSyntaxLookup.char_has_category(c, cat)
    }
    fn position_dependent(&self) -> bool {
        true
    }
    fn plain_syntax_until(&self, pos: usize) -> usize {
        if pos <= self.pos { self.pos } else { usize::MAX }
    }
}

#[test]
fn backward_syntax_lead_honors_property_right_at_start() {
    let mut text = String::new();
    for _ in 0..80 {
        text.push_str("    \n");
    }
    let start = text.len();
    text.push_str(" tail\n");
    let bytes = text.as_bytes();
    let lookup = OverrideAt { pos: start, class: SyntaxClass::Word };
    for src in ["\\sw", "^\\sw"] {
        let pat = regex_compile(src, false, false).unwrap();
        let found = re_search_bounded(&pat, bytes, start, -(start as isize), bytes.len(), &lookup, bytes.len());
        assert_eq!(found.map(|(p, r)| (p, r.start[0], r.end[0])), Some((start, start as i64, (start + 1) as i64)), "{src}");
    }
}

#[test]
fn backward_linear_preserves_gnu_fail_stack_overflow_over_converged_threads() {
    use crate::engine::matcher::fail::{clear_matcher_overflow, take_matcher_overflow};
    let mut text = String::from("z");
    for _ in 0..9 {
        text.push('x');
        text.extend(std::iter::repeat_n('a', 5999));
    }
    text.extend(std::iter::repeat_n('x', 150));
    text.extend(std::iter::repeat_n('a', 8300));
    let bytes = text.as_bytes();
    let pat = regex_compile("x\\(\\(\\(\\(\\([ax]\\)\\)\\)\\)\\)*b\\|z", false, false).unwrap();
    clear_matcher_overflow();
    let found = re_search_bounded(
        &pat,
        bytes,
        bytes.len(),
        -(bytes.len() as isize),
        bytes.len(),
        &DefaultSyntaxLookup,
        bytes.len(),
    );
    assert!(take_matcher_overflow(), "converged earlier candidate must still trigger GNU overflow parity");
    assert!(found.is_none(), "overflow must not return false match at z: {found:?}");
}
