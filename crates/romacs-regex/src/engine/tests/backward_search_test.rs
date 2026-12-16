//! Tests for backward search accelerations (`engine/search_backward.rs`,
//! `engine/linear_backward.rs`, and `re_search_bounded`): BOL/buffer anchors,
//! reverse syntax-lead, linear backward Pike VM fallback, and bounded stop.

use crate::engine::compile::{regex_compile, regex_compile_lisp_with_translation};
use crate::engine::dfa::filter::{DfaMode, dfa_stats, reset_dfa_stats, with_dfa_mode};
use crate::engine::linear::{SearchOutcome, run_search_backward};
use crate::engine::matcher::fail::FAIL_STACK_ENTRY_LIMIT;
use crate::engine::matcher::re_match;
use crate::engine::matcher::route::{
    RegexEngineOverride, matcher_entry_count, with_regex_engine_override,
};
use crate::engine::matcher::step::Subject;
use crate::engine::pattern::{CompiledPattern, register_position};
use crate::engine::search::{
    build_search_optimizations, re_search, re_search_bounded, with_fastmap_disabled,
};
use crate::engine::syntax::{DefaultSyntaxLookup, SyntaxLookup};
use crate::syntax_class::SyntaxClass;
use crate::{CaseTable, CaseTranslation, EmacsStr};

const COMMENT_END: &str = "\\(?:[ \t]*\\(\\s>\\|\n\\)\\)\\=";

#[test]
fn backward_point_limit_requires_an_unavoidable_anchor_and_safe_stack() {
    let pattern = regex_compile(COMMENT_END, false, false).unwrap();
    let unexpected = || panic!("short search requested a text bound");
    for point in [130_000, 140_000] {
        assert_eq!(
            pattern.backward_point_limit(point, 0, point, unexpected),
            Some(point - 10)
        );
        assert_eq!(
            pattern.backward_point_limit(point, point - 1, point, unexpected),
            None
        );
        assert_eq!(
            pattern.backward_point_limit(point - 1, 0, point, unexpected),
            None
        );
        assert_eq!(
            pattern.backward_point_limit(point, 0, usize::MAX, unexpected),
            None
        );
    }
    let depth = FAIL_STACK_ENTRY_LIMIT;
    assert_eq!(pattern.backward_point_limit(depth, 0, depth, || None), None);
    for source in [
        r"a\|b\=",
        r"x\=?",
        r"x\=y",
        r"\(a*\)b\=",
        r"^a*b\=",
        r"a+b\=",
        r"a*b*c\=",
        r"\(x\)\1\=",
        r"x\{1,2\}\=",
        "x\x1e", // An AtDot byte in a literal operand.
    ] {
        let pattern = regex_compile(source, false, false).unwrap();
        assert_eq!(
            pattern.backward_point_limit(100, 0, 100, unexpected),
            None,
            "{source:?}"
        );
    }
}

#[test]
fn backward_point_limit_bounds_only_rewind_iterations() {
    let point = FAIL_STACK_ENTRY_LIMIT * 2;
    let keep = regex_compile(r"a*b\=", false, false).unwrap();
    let unexpected = || panic!("keep-string loops need only one failure point");
    assert_eq!(
        keep.backward_point_limit(point, 0, point, unexpected),
        Some(point - 5)
    );

    for source in [COMMENT_END, r" *\s>\="] {
        let pattern = regex_compile(source, false, true).unwrap();
        assert_eq!(pattern.backward_point_limit(point, 0, point, || None), None);
        let low = |bound| pattern.backward_point_limit(point, 0, point, || Some(bound));
        let budget = FAIL_STACK_ENTRY_LIMIT - (pattern.buffer.len() - 2);
        assert!(low(budget - 1).is_some());
        assert_eq!(low(budget), None);
        assert_eq!(low(usize::MAX), None);
    }

    for source in [
        r"[ !]*\s>\=",
        r"[ ~]*\s>\=",
        "[ \x7f]*\\s>\\=",
        r"[ α]*\s>\=",
        r"α*\s>\=",
        "[ \u{2003}]*\\s>\\=",
        r"a*a\=",
        r".*\s>\=",
        r"\s-*\s>\=",
        r"[[:space:]]*\s>\=",
        r"[^a]*\s>\=",
        r"[ ]*a*a\=",
        r"[ ]*\|a\=",
    ] {
        let pattern = regex_compile(source, false, false).unwrap();
        assert_eq!(
            pattern.backward_point_limit(point, 0, point, || Some(0)),
            None,
            "{source:?}"
        );
    }
}

#[test]
fn backward_point_limit_preserves_syntax_and_captures_on_long_text() {
    let mut text = vec![b'x'; FAIL_STACK_ENTRY_LIMIT + 1];
    text.extend_from_slice(b" \t!");
    let point = text.len();
    let syntax = OverrideAt {
        pos: point - 1,
        class: SyntaxClass::EndComment,
    };
    for multibyte in [false, true] {
        let mut pattern = regex_compile(COMMENT_END, false, true).unwrap();
        pattern.set_target_multibyte(multibyte);
        let low = pattern
            .backward_point_limit(point, 0, point, || Some(2))
            .unwrap();
        assert_eq!(low, point - if multibyte { 10 } else { 2 });
        let search = |start: usize| {
            let range = -(point - start).cast_signed();
            re_search(&pattern, &text, point, range, &syntax, point)
        };
        let found = search(low);
        assert_eq!(found, search(0));
        let (start, regs) = found.unwrap();
        assert_eq!(start, point - 1);
        assert_eq!(regs.start[1], register_position(start));
        assert_eq!(regs.end[1], register_position(point));
    }
}

#[derive(Debug)]
struct FoldTildeToSpace;

impl CaseTable for FoldTildeToSpace {
    fn translate(&self, c: u32) -> u32 {
        if c == u32::from(b'~') {
            u32::from(b' ')
        } else {
            c
        }
    }

    fn write_tick(&self) -> u64 {
        0
    }

    fn folds_into_ascii(&self, _: u64, _: bool) -> Option<bool> {
        Some(false)
    }
}

#[test]
fn backward_point_limit_must_preserve_an_earlier_overflow_after_a_miss() {
    let table = CaseTranslation::from_case_table(std::sync::Arc::new(FoldTildeToSpace));
    let source = EmacsStr::multibyte(COMMENT_END.as_bytes());
    let pattern = regex_compile_lisp_with_translation(&source, false, Some(table)).unwrap();
    let text = vec![b'~'; FAIL_STACK_ENTRY_LIMIT + 1];
    let point = text.len();
    assert_eq!(
        pattern.backward_point_limit(point, 0, point, || Some(0)),
        None
    );
    let attempt = |at| re_match(&pattern, &text, at, point, &DefaultSyntaxLookup, point);
    assert!(attempt(point - 10).is_none());
    assert!(!crate::take_matcher_overflow());
    assert!(attempt(0).is_none());
    assert!(crate::take_matcher_overflow());
}

#[test]
fn backward_point_limit_keeps_the_rightmost_match_and_captures() {
    let cases: &[(&str, &[u8])] = &[
        (COMMENT_END, b"a"),
        (COMMENT_END, b"   "),
        (COMMENT_END, b"\t  \n"),
        (r"a*\(a\|Aa\)\=", b"aaaA"),
        (r"x*\(é\)\=", "xxxé".as_bytes()),
        (r"\(.\)\=", b"\xf8\x88\x80\x80\x80"),
        (r"\(.\)?\=", b""),
        (r" *\b\(a\)\=", b"     a"),
        (r"\=", b""),
    ];
    for &(source, tail) in cases {
        let mut text = vec![b'x'; 80];
        text.extend_from_slice(tail);
        let point = text.len();
        for (posix, fold, multibyte) in [
            (false, false, true),
            (true, true, true),
            (false, true, false),
        ] {
            let mut pattern = regex_compile(source, posix, fold).unwrap();
            pattern.set_target_multibyte(multibyte);
            let low = pattern
                .backward_point_limit(point, 0, point, || None)
                .unwrap();
            let search = |start: usize| {
                let range = -(point - start).cast_signed();
                re_search(&pattern, &text, point, range, &DefaultSyntaxLookup, point)
            };
            assert_eq!(search(low), search(0), "{source:?} on {tail:?}");
        }
    }
}

#[test]
fn backward_bol_and_syntax_lead_skip_non_candidates() {
    let mut text = String::from("(defun root ()\n");
    for _ in 0..500 {
        text.push_str("  (let ((x 1) (y 2)) (+ x y))\n");
    }
    let bytes = text.as_bytes();
    let pat = regex_compile("^\\s(", false, false).unwrap();
    let before = matcher_entry_count();
    let found = re_search(
        &pat,
        bytes,
        bytes.len(),
        -bytes.len().cast_signed(),
        &DefaultSyntaxLookup,
        bytes.len(),
    );
    let entries = matcher_entry_count() - before;
    assert_eq!(
        found.map(|(p, r)| (p, r.start[0], r.end[0])),
        Some((0, 0, 1))
    );
    assert!(
        entries <= 4,
        "expected BOL + syntax-lead skip, got {entries} matcher entries"
    );
}

#[test]
fn backward_buf_anchor_only_checks_position_zero() {
    let text = b"alpha\nbeta\ngamma\nalpha\n";
    let pat = regex_compile("\\`alpha", false, false).unwrap();
    let before = matcher_entry_count();
    let found = re_search(
        &pat,
        text,
        text.len(),
        -text.len().cast_signed(),
        &DefaultSyntaxLookup,
        text.len(),
    );
    let entries = matcher_entry_count() - before;
    assert_eq!(
        found.map(|(p, r)| (p, r.start[0], r.end[0])),
        Some((0, 0, 5))
    );
    assert!(
        entries <= 1,
        "expected <= 1 matcher entry for \\`, got {entries}"
    );
    assert_eq!(
        re_search(
            &pat,
            text,
            text.len(),
            -(text.len() - 1).cast_signed(),
            &DefaultSyntaxLookup,
            text.len()
        ),
        None
    );
}

#[test]
fn backward_linear_search_agrees_with_backtracker() {
    let cases = [
        ("\\(a*\\)*", "aba"),
        ("\\(a*\\)*b", "xxaabaaa"),
        ("\\(aba\\|ab\\)*c", "aababacabab"),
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
                let range = -len.min(start).cast_signed();
                let oracle = with_fastmap_disabled(|| {
                    with_regex_engine_override(RegexEngineOverride::Backtracker, || {
                        re_search(&pat, bytes, start, range, &DefaultSyntaxLookup, start)
                    })
                });
                let prod = re_search(&pat, bytes, start, range, &DefaultSyntaxLookup, start);
                let linear = with_regex_engine_override(RegexEngineOverride::LinearSearch, || {
                    re_search(&pat, bytes, start, range, &DefaultSyntaxLookup, start)
                });
                assert_eq!(
                    prod, oracle,
                    "prod mismatch for {src:?} start={start} range={range}"
                );
                assert_eq!(
                    linear, oracle,
                    "linear mismatch for {src:?} start={start} range={range}"
                );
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
                        let range = -(start - lo).cast_signed();
                        let expected = (lo..=start).rev().find_map(|c| {
                            re_match(&pat, text, c, stop, &DefaultSyntaxLookup, stop)
                                .map(|(_, r)| (c, r))
                        });
                        let search = || {
                            re_search_bounded(
                                &pat,
                                text,
                                start,
                                range,
                                stop,
                                &DefaultSyntaxLookup,
                                stop,
                            )
                        };
                        for engine in [
                            RegexEngineOverride::Production,
                            RegexEngineOverride::LinearSearch,
                        ] {
                            let actual = with_regex_engine_override(engine, search);
                            assert_eq!(
                                actual, expected,
                                "{src:?} {engine:?} fold={fold} lo={lo} start={start} stop={stop}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn bounded_literal_extends_past_last_candidate() {
    let pat = regex_compile("foobar", false, false).unwrap();
    build_search_optimizations(&pat);
    let text = b"xxfoobar";
    // Exercise both the cached required byte and the literal scanners.
    for (start, range) in [(1, 1), (2, -2), (2, 0)] {
        let search =
            |stop| re_search_bounded(&pat, text, start, range, stop, &DefaultSyntaxLookup, stop);
        assert_eq!(search(7), None);
        let found = search(8).map(|(pos, regs)| (pos, regs.end[0]));
        assert_eq!(found, Some((2, 8)), "start={start} range={range}");
    }
}

#[test]
fn backward_failing_scan_does_linear_anchored_work() {
    let pat = regex_compile("a*a*a*b", false, false).unwrap();
    let text = format!("b!{}", "a".repeat(20_000));
    let end = text.len();
    reset_dfa_stats();
    let before = matcher_entry_count();
    let found = with_dfa_mode(DfaMode::On, || {
        re_search(
            &pat,
            text.as_bytes(),
            end,
            -end.cast_signed(),
            &DefaultSyntaxLookup,
            end,
        )
    });
    let entries = matcher_entry_count() - before;
    let bytes = dfa_stats().bytes;
    assert_eq!(found.map(|(pos, regs)| (pos, regs.end[0])), Some((0, 1)));
    assert!(
        bytes + entries < 16 * end as u64,
        "{bytes} DFA bytes + {entries} matcher entries"
    );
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
        if input_pos == self.pos {
            self.class
        } else {
            DefaultSyntaxLookup.char_syntax(c)
        }
    }
    fn char_has_category(&self, c: char, cat: u8) -> bool {
        DefaultSyntaxLookup.char_has_category(c, cat)
    }
    fn position_dependent(&self) -> bool {
        true
    }
    fn plain_syntax_until(&self, pos: usize) -> usize {
        if pos <= self.pos {
            self.pos
        } else {
            usize::MAX
        }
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
    let lookup = OverrideAt {
        pos: start,
        class: SyntaxClass::Word,
    };
    for src in ["\\sw", "^\\sw"] {
        let pat = regex_compile(src, false, false).unwrap();
        let found = re_search_bounded(
            &pat,
            bytes,
            start,
            -start.cast_signed(),
            bytes.len(),
            &lookup,
            bytes.len(),
        );
        assert_eq!(
            found.map(|(p, r)| (p, r.start[0], r.end[0])),
            Some((
                start,
                register_position(start),
                register_position(start + 1)
            )),
            "{src}"
        );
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
        -bytes.len().cast_signed(),
        bytes.len(),
        &DefaultSyntaxLookup,
        bytes.len(),
    );
    assert!(
        take_matcher_overflow(),
        "converged earlier candidate must still trigger GNU overflow parity"
    );
    assert!(
        found.is_none(),
        "overflow must not return false match at z: {found:?}"
    );
}

fn overflow_probe(pattern: &CompiledPattern, text: &[u8], span: usize) -> SearchOutcome {
    let subject = Subject {
        pattern,
        text,
        stop: text.len(),
        syntax: &DefaultSyntaxLookup,
        point: text.len(),
    };
    run_search_backward(subject, 0, text.len(), Some(&pattern.fastmap), span, false)
}

#[test]
fn backward_overflow_defers_the_rightmost_eligible_start() {
    // All x candidates consume the remaining text before failing at b.
    // Small synthetic bounds let us check each gap and both loop kinds.
    let text = b"zxaaxaaaaaxaa";
    for source in ["x[ax]*b\\|z", "x\\([ax]*\\)*b\\|z"] {
        let pattern = regex_compile(source, false, false).unwrap();
        for span in 1..=text.len() {
            let expected = text[..=text.len() - span]
                .iter()
                .rposition(|&b| b == b'x')
                .unwrap_or(0);
            let SearchOutcome::Defer(actual) = overflow_probe(&pattern, text, span) else {
                panic!("expected an anchored recheck for {source:?} at span {span}");
            };
            assert_eq!(actual, expected, "{source:?} at span {span}");
        }
    }
}

#[test]
fn backward_overflow_polls_for_quit_in_a_sparse_gap() {
    use crate::host::{rearm_quit_poll, set_quit_probe};

    let pattern = regex_compile("x[ax]*b", false, false).unwrap();
    let text = format!("{}xxaa", "a".repeat(8192));
    let previous = set_quit_probe(Some(|| true));
    rearm_quit_poll();
    let result = overflow_probe(&pattern, text.as_bytes(), 2);
    let _ = set_quit_probe(previous);
    rearm_quit_poll();
    assert!(matches!(result, SearchOutcome::Quit));
}
