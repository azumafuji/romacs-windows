//! Tests for backward search accelerations (`engine/search_backward.rs`,
//! `engine/linear_backward.rs`, and `re_search_bounded`): BOL/buffer anchors,
//! reverse syntax-lead, linear backward Pike VM fallback, and bounded stop.

use crate::engine::compile::regex_compile;
use crate::engine::matcher::re_match;
use crate::engine::matcher::route::{
    RegexEngineOverride, matcher_entry_count, with_regex_engine_override,
};
use crate::engine::search::{
    re_search, re_search_bounded, with_fastmap_disabled,
};
use crate::engine::syntax::DefaultSyntaxLookup;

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
