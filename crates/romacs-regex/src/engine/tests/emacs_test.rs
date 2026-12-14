use crate::SyntaxClass;
use crate::case_table::EmacsStr;
use crate::engine::compile::{regex_compile, regex_compile_lisp};
use crate::engine::dfa;
use crate::engine::fastmap::recompute_fastmap;
use crate::engine::matcher::re_match;
use crate::engine::matcher::route::{
    RegexEngineOverride, force_backtrack, force_pike, matcher_entry_count, pike_fallback_count,
    with_regex_engine_override,
};
use crate::engine::opcode::RegexOp;
use crate::engine::optimize::pattern_max_match_chars;
use crate::engine::pattern::{CompiledPattern, PREFILTER_MIN_BUILD_SPAN, RewindView};
use crate::engine::search::{fastmap_force_disabled, re_search, with_fastmap_disabled};
use crate::engine::syntax::{DefaultSyntaxLookup, SyntaxLookup};
use smallvec::SmallVec;

type MatchSnapshot = Option<(usize, SmallVec<[i64; 8]>, SmallVec<[i64; 8]>)>;
type BoundaryOracle = fn(bool, bool, bool) -> bool;
type CharPredicate = fn(char) -> bool;

struct MatchCase(&'static str, &'static str, usize, Option<&'static [(i64, i64)]>);
struct FastmapCase(&'static str, bool, &'static [&'static [u8]]);
struct SpanCase(&'static str, &'static str, Option<(usize, i64)>);

fn char_positions(text: &str) -> Vec<usize> {
    text.char_indices().map(|(pos, _)| pos).chain(std::iter::once(text.len())).collect()
}

fn search_snapshot(compiled: &CompiledPattern, text: &[u8], start: usize, range: isize, point: usize) -> MatchSnapshot {
    re_search(compiled, text, start, range, &DefaultSyntaxLookup, point).map(|(p, r)| (p, r.start, r.end))
}

fn match_snapshot(compiled: &CompiledPattern, text: &[u8], pos: usize, stop: usize, point: usize) -> MatchSnapshot {
    re_match(compiled, text, pos, stop, &DefaultSyntaxLookup, point).map(|(e, r)| (e, r.start, r.end))
}

fn search_span(pattern: &str, text: &str) -> Option<(usize, i64)> {
    let compiled = regex_compile(pattern, false, false).unwrap_or_else(|e| panic!("compile {pattern:?}: {e:?}"));
    re_search(&compiled, text.as_bytes(), 0, text.len().cast_signed(), &DefaultSyntaxLookup, 0)
        .map(|(pos, regs)| (pos, regs.end[0]))
}

fn search_emacs_multibyte(pattern: &[u8], text: &[u8]) -> Option<usize> {
    let compiled = regex_compile_lisp(&EmacsStr::multibyte(pattern), false, false).unwrap();
    re_search(&compiled, text, 0, text.len().cast_signed(), &DefaultSyntaxLookup, 0).map(|(at, _)| at)
}

fn snapshot_from_groups(groups: &[(i64, i64)]) -> (usize, SmallVec<[i64; 8]>, SmallVec<[i64; 8]>) {
    let start = usize::try_from(groups[0].0).expect("non-negative match start");
    (start, groups.iter().map(|&(s, _)| s).collect(), groups.iter().map(|&(_, e)| e).collect())
}

#[test]
fn sparse_fastmap_search_agrees_with_exhaustive_candidates() {
    crate::test_utils::init_test_tracing();
    let patterns = [
        "a", "[ab]", "[abc]", "[abcd]", "[^ab]", "é", "[aé]", ".", "\\(a\\|b\\|c\\)",
        "\\(a\\|b\\|c\\|d\\)", "[abc]$", "[ab]?", "[ab]*c", "\\(a\\)\\1", "[ab]\\{1,2\\}",
        "\\b[abc]", "^a", "", "\0", "\u{7f}",
    ];
    let texts = ["", "a", "zzz", "abca\nd", " éaB中c", "\0a\u{7f}b"];
    for pattern in patterns {
        for case_fold in [false, true] {
            for posix in [false, true] {
                let compiled = regex_compile(pattern, posix, case_fold).expect("compile");
                for text in texts {
                    let positions = char_positions(text);
                    for &start in &positions {
                        for &limit in &positions {
                            let range = limit.cast_signed() - start.cast_signed();
                            let run = || search_snapshot(&compiled, text.as_bytes(), start, range, start);
                            assert_eq!(
                                run(),
                                with_fastmap_disabled(run),
                                "{pattern:?}, {text:?}, {start} -> {limit}, fold={case_fold}, posix={posix}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn sparse_fastmap_rebuild_does_not_reuse_an_old_skip_byte() {
    crate::test_utils::init_test_tracing();
    let syntax = DefaultSyntaxLookup;
    let mut compiled = regex_compile("a", false, false).expect("compile");
    let search = |pattern: &CompiledPattern, text: &[u8]| {
        re_search(pattern, text, 0, text.len().cast_signed(), &syntax, 0).map(|(p, r)| (p, r.end[0]))
    };
    assert_eq!(search(&compiled, b"xa"), Some((1, 2)));
    let original = compiled.clone();
    // Mutating the literal operand leaves bytecode boundaries intact, so a
    // stale cached skip byte would miss the new target after recomputation.
    assert_eq!(&compiled.buffer[..3], &[RegexOp::Exactn as u8, 1, b'a']);
    compiled.buffer[2] = b'b';
    recompute_fastmap(&mut compiled, &syntax);
    assert_eq!(search(&compiled, b"xb"), Some((1, 2)));
    assert_eq!(search(&compiled, b"xa"), None);
    assert_eq!(search(&original, b"xa"), Some((1, 2)));
    assert_eq!(search(&original, b"xb"), None);
}

#[test]
fn bounded_search_view_one_character_context_agrees_with_full_text() {
    crate::test_utils::init_test_tracing();
    let texts = ["", "aaTAIL", "aa TAIL", "a_a\nTAIL", "a\n\nz\n", "é中日\nZ"];
    let patterns = [
        "", "a", "a$", "a\\'", "\\`", "\\'", "^", "$", "\\b", "\\B", "\\<", "\\>", "\\_<", "\\_>",
        "a.*", "a.*?", "a?", ".*a$", "\\(a\\)\\1", "\\(a\\|aa\\)", "\\(.*\\)$", "中\\b",
        "[[:word:]]+",
    ];
    for text in texts {
        let positions = char_positions(text);
        for pattern in patterns {
            for case_fold in [false, true] {
                for posix in [false, true] {
                    let compiled = regex_compile(pattern, posix, case_fold).expect("compile");
                    for &start in &positions {
                        for &end in positions.iter().filter(|&&end| end >= start) {
                            let ctx = positions.iter().copied().find(|&p| p > end).unwrap_or(text.len());
                            let range = (end - start).cast_signed();
                            assert_eq!(
                                search_snapshot(&compiled, &text.as_bytes()[..ctx], start, range, start),
                                search_snapshot(&compiled, text.as_bytes(), start, range, start),
                                "{pattern:?} in {text:?}, {start}..={end}, fold={case_fold}, posix={posix}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn core_matching_constructs_report_exact_spans_and_groups() {
    crate::test_utils::init_test_tracing();
    let cases = [
        MatchCase("hello", "say hello world", 0, Some(&[(4, 9)])),
        MatchCase("h.llo", "say hello world", 0, Some(&[(4, 9)])),
        MatchCase("h.llo", "h\nllo", 0, None),
        MatchCase("^hello", "hello world", 0, Some(&[(0, 5)])),
        MatchCase("^hello", "say\nhello", 1, Some(&[(4, 9)])),
        MatchCase("^hello", "say hello", 4, None),
        MatchCase("world$", "hello world\nnext", 0, Some(&[(6, 11)])),
        MatchCase("\\(hel\\)lo", "hello", 0, Some(&[(0, 5), (0, 3)])),
        MatchCase("\\bhello\\b", "say hello world", 0, Some(&[(4, 9)])),
        MatchCase("\\bhello\\b", "say helloworld", 0, None),
        MatchCase("hel*o", "heo", 0, Some(&[(0, 3)])),
        MatchCase("hel*o", "hello", 0, Some(&[(0, 5)])),
        MatchCase("hel*o", "hellllo", 0, Some(&[(0, 7)])),
        MatchCase("[abc]", "xbz", 0, Some(&[(1, 2)])),
        MatchCase("[abc]", "xyz", 0, None),
        MatchCase("[0-9]+", "foo 123 bar", 0, Some(&[(4, 7)])),
        MatchCase("\\sw+", "hello world", 0, Some(&[(0, 5)])),
        MatchCase("\\sw+", "hello_world", 0, Some(&[(0, 5)])),
        MatchCase("\\(a\\)\\1", "aa", 0, Some(&[(0, 2), (0, 1)])),
        MatchCase("\\(a\\)\\1", "ab", 0, None),
        MatchCase("\\(ab\\)\\1", "xabab", 0, Some(&[(1, 5), (1, 3)])),
        MatchCase("\\(foo\\|bar\\)", "test bar baz", 0, Some(&[(5, 8), (5, 8)])),
    ];
    for MatchCase(pattern, text, start, groups) in cases {
        let compiled = regex_compile(pattern, false, false).expect("compile");
        let want = groups.map(snapshot_from_groups);
        let range = (text.len() - start).cast_signed();
        let got = search_snapshot(&compiled, text.as_bytes(), start, range, start);
        assert_eq!(got, want, "{pattern:?} in {text:?} from {start}");
        if compiled.pike_eligible {
            for engine in [RegexEngineOverride::Backtracker, RegexEngineOverride::PikeVm] {
                let actual = with_regex_engine_override(engine, || {
                    search_snapshot(&compiled, text.as_bytes(), start, range, start)
                });
                assert_eq!(actual, want, "{engine:?} {pattern:?} in {text:?} from {start}");
            }
        }
    }
}

#[test]
fn test_nongreedy_optional_prefers_zero() {
    crate::test_utils::init_test_tracing();
    // Behavioral law for `P??Q` (no shared captures): try `Q` first; only if
    // `Q` fails at `pos`, backtrack into `PQ`.
    for (body, tail) in [("a", ""), (".", ""), ("a", "b"), ("a", "a"), ("[a-z]", "b")] {
        let lazy = regex_compile(&format!("{body}??{tail}"), false, false).expect("compile");
        let skip = regex_compile(tail, false, false).expect("compile");
        let take = regex_compile(&format!("{body}{tail}"), false, false).expect("compile");
        for text in ["", "a", "aa", "aaa", "ab", "b", "xy", "ba"] {
            for pos in char_positions(text) {
                let bytes = text.as_bytes();
                let expected = match_snapshot(&skip, bytes, pos, bytes.len(), 0)
                    .or_else(|| match_snapshot(&take, bytes, pos, bytes.len(), 0));
                assert_eq!(
                    match_snapshot(&lazy, bytes, pos, bytes.len(), 0),
                    expected,
                    "{body}??{tail} in {text:?} at {pos}"
                );
            }
        }
    }
    assert_eq!(search_span("x*a??", "xxaa"), Some((0, 2)));
    let captured = regex_compile("\\(a??\\)b", false, false).expect("compile");
    assert_eq!(search_snapshot(&captured, b"ab", 0, 2, 0), Some(snapshot_from_groups(&[(0, 2), (0, 1)])));
    assert_eq!(search_snapshot(&captured, b"b", 0, 1, 0), Some(snapshot_from_groups(&[(0, 1), (0, 0)])));
}

#[test]
fn test_word_boundary_at_string_edges() {
    crate::test_utils::init_test_tracing();
    let syn = DefaultSyntaxLookup;
    let is_word = |c: Option<char>| c.is_some_and(|ch| syn.char_syntax(ch) == SyntaxClass::Word);
    let specs: [(&str, BoundaryOracle); 4] = [
        ("\\b", |edge, prev, next| edge || (prev != next)),
        ("\\B", |edge, prev, next| !edge && (prev == next)),
        ("\\<", |_edge, prev, next| next && !prev),
        ("\\>", |_edge, prev, next| prev && !next),
    ];
    for (pattern, oracle) in specs {
        let compiled = regex_compile(pattern, false, false).expect("compile");
        for engine in [RegexEngineOverride::Backtracker, RegexEngineOverride::PikeVm] {
            for text in ["", ".", "a", "ab", ".)_aA", "a,b", "é.", "中文 "] {
                let mut first_expected = None;
                for pos in char_positions(text) {
                    let prev = is_word(text[..pos].chars().next_back());
                    let next = is_word(text[pos..].chars().next());
                    let want = oracle(pos == 0 || pos == text.len(), prev, next);
                    first_expected = first_expected.or(want.then_some(pos));
                    let matched = with_regex_engine_override(engine, || {
                        re_match(&compiled, text.as_bytes(), pos, text.len(), &syn, 0).is_some()
                    });
                    assert_eq!(matched, want, "{engine:?} {pattern:?} in {text:?} at {pos}");
                }
                let found = with_regex_engine_override(engine, || {
                    re_search(&compiled, text.as_bytes(), 0, text.len().cast_signed(), &syn, 0).map(|(p, _)| p)
                });
                assert_eq!(found, first_expected, "{engine:?} search {pattern:?} in {text:?}");
            }
        }
    }
    assert_eq!(search_span("\\W\\b", ","), Some((0, 1)));
}

#[test]
fn test_explicit_group_number_collision_and_re_nsub() {
    crate::test_utils::init_test_tracing();
    for bad in ["\\(\\(?1:\\)\\)", "\\(\\(\\(?2:\\)\\)\\)", "\\(?0:a\\)", "\\(?1a\\)"] {
        let err = regex_compile(bad, false, false).err().unwrap_or_else(|| panic!("{bad:?} must fail"));
        assert_eq!(err.message, "Invalid regular expression", "{bad:?}");
    }
    // Sequential reuse and non-colliding nesting are legal, and a following
    // auto-numbered group takes `++re_nsub` rather than colliding with group 2.
    let cases = [
        MatchCase("\\(?1:\\)\\(?1:\\)", "", 0, Some(&[(0, 0), (0, 0)])),
        MatchCase("\\(\\)\\(?1:\\)", "", 0, Some(&[(0, 0), (0, 0)])),
        MatchCase("\\(\\(?2:\\)\\)", "", 0, Some(&[(0, 0), (0, 0), (0, 0)])),
        MatchCase("\\(?1:a\\)\\(?1:b\\)", "ab", 0, Some(&[(0, 2), (1, 2)])),
        MatchCase("\\(a\\)\\(?1:b\\)", "ab", 0, Some(&[(0, 2), (1, 2)])),
        MatchCase("\\(a\\(?2:b\\)\\)", "ab", 0, Some(&[(0, 2), (0, 2), (1, 2)])),
        MatchCase("\\(?2:\\(?1:x\\)\\)\\(y\\)", "xy", 0, Some(&[(0, 2), (0, 1), (0, 1), (1, 2)])),
    ];
    for MatchCase(pattern, text, _, groups) in cases {
        let compiled = regex_compile(pattern, false, false).expect("compile");
        assert_eq!(
            search_snapshot(&compiled, text.as_bytes(), 0, text.len().cast_signed(), 0),
            groups.map(snapshot_from_groups),
            "{pattern:?} on {text:?}"
        );
    }
}

#[test]
fn default_syntax_lookup_uses_gnu_standard_classes() {
    crate::test_utils::init_test_tracing();
    let syn = DefaultSyntaxLookup;
    for (ch, expected) in [
        ('a', SyntaxClass::Word),
        ('$', SyntaxClass::Word),
        ('\u{4e2d}', SyntaxClass::Word),
        ('_', SyntaxClass::Symbol),
        ('-', SyntaxClass::Symbol),
        (' ', SyntaxClass::Whitespace),
        ('\t', SyntaxClass::Whitespace),
        ('\n', SyntaxClass::Whitespace),
        ('\r', SyntaxClass::Whitespace),
        ('\u{0c}', SyntaxClass::Whitespace),
    ] {
        assert_eq!(syn.char_syntax(ch), expected, "{ch:?}");
    }
}

#[test]
fn test_compile_errors_report_gnu_messages() {
    crate::test_utils::init_test_tracing();
    for (pattern, expected) in [
        ("\\([^ \t\n]+ \\1\\)", "Invalid back reference"),
        ("\\(a\\)\\2", "Invalid back reference"),
        ("[invalid", "Unmatched [ or [^"),
        ("[^", "Unmatched [ or [^"),
        ("[a-", "Premature end of regular expression"),
        ("[[:bogus:]]", "Invalid character class name"),
        ("a\\", "Trailing backslash"),
        ("\\)", "Unmatched ) or \\)"),
        ("\\(a", "Unmatched ( or \\("),
    ] {
        let err = regex_compile(pattern, false, false).err().unwrap_or_else(|| panic!("{pattern:?} must fail"));
        assert_eq!(err.message, expected, "{pattern:?}");
    }
}

#[test]
fn test_fastmap_matches_direct_oracle_and_skips_positions() {
    crate::test_utils::init_test_tracing();
    let cases = [
        FastmapCase("hello", false, &[b"ello"]),
        FastmapCase("Hello", true, &[b"ello"]),
        FastmapCase("[abc]", false, &[b""]),
        FastmapCase("[^abc]", false, &[b""]),
        FastmapCase(".", false, &[b""]),
        FastmapCase("^hello", false, &[b"ello"]),
        FastmapCase("\\(foo\\|bar\\)", false, &[b"oo", b"ar"]),
        FastmapCase("[0-9]\\{3\\}", false, &[b"00"]),
    ];
    for FastmapCase(pattern, case_fold, suffixes) in cases {
        let compiled = regex_compile(pattern, false, case_fold).expect("compile");
        assert!(compiled.fastmap_accurate && !compiled.can_be_null, "{pattern:?}");
        for byte in 0u8..128 {
            let oracle = suffixes.iter().any(|suffix| {
                let probe = [&[byte][..], suffix].concat();
                re_match(&compiled, &probe, 0, probe.len(), &DefaultSyntaxLookup, 0).is_some()
            });
            assert_eq!(compiled.fastmap[usize::from(byte)], oracle, "{pattern:?} fold={case_fold} byte={byte:#04x}");
        }
    }
    // Prove fastmap skips non-candidate bytes instead of entering the matcher.
    let compiled = regex_compile("zing", false, false).expect("compile");
    let text = b"aaaaaaaaaazing";
    let range = text.len().cast_signed();
    dfa::filter::with_dfa_mode(dfa::filter::DfaMode::Off, || {
        let b0 = matcher_entry_count();
        let fast = search_snapshot(&compiled, text, 0, range, 0);
        let fast_entries = matcher_entry_count() - b0;
        let b1 = matcher_entry_count();
        let slow = with_fastmap_disabled(|| search_snapshot(&compiled, text, 0, range, 0));
        assert_eq!(fast, slow);
        assert_eq!(fast.map(|(pos, _, ends)| (pos, ends[0])), Some((10, 14)));
        assert_eq!(fast_entries, 1, "fastmap must enter matcher only at 'z'");
        assert_eq!(matcher_entry_count() - b1, 11, "unskipped control scans all 11 starts");
    });
}

#[test]
fn test_multibyte_charset_matches_character_predicate_oracle() {
    crate::test_utils::init_test_tracing();
    let alphabet = [
        'a', 'b', 'z', 'à', 'á', 'â', 'è', 'é', 'ö', 'ü', 'ý', '你', '好', '世', '中', '😀',
    ];
    let specs: [(&str, CharPredicate); 6] = [
        ("[àáâ]", |c| matches!(c, 'à' | 'á' | 'â')),
        ("[é-ü]", |c| ('é'..='ü').contains(&c)),
        ("[^à]", |c| c != 'à'),
        ("[^é-ü]", |c| !('é'..='ü').contains(&c)),
        ("[aéz]", |c| matches!(c, 'a' | 'é' | 'z')),
        ("[你好世]", |c| matches!(c, '你' | '好' | '世')),
    ];
    for (pattern, pred) in specs {
        let compiled = regex_compile(pattern, false, false).expect("compile");
        for ch in alphabet {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let got = re_match(&compiled, s.as_bytes(), 0, s.len(), &DefaultSyntaxLookup, 0).map(|(e, _)| e);
            assert_eq!(got, pred(ch).then_some(s.len()), "{pattern:?} on {ch:?}");
        }
    }
    assert_eq!(search_span("[àáâ]", "hello á world"), Some((6, 8)));
    assert_eq!(search_span("[àáâ]", "hello world"), None);
    assert_eq!(search_span("[é-ü]", "hello ö world"), Some((6, 8)));
    assert_eq!(search_span("[aéz]", "hello z world"), Some((6, 7)));
    assert_eq!(search_span("[你好世]", "say 好 to the world"), Some((4, 7)));
}

/// A bracket's characters beyond Unicode are their own codes, as GNU's range
/// table holds them: none stands in for another, nor for U+FFFD.
#[test]
fn test_multibyte_charset_beyond_unicode_matches_only_its_own_codes() {
    crate::test_utils::init_test_tracing();
    assert_eq!(search_emacs_multibyte(b"[\xf4\x90\x80\x80]", b"a\xf4\x9f\x98\x80b\xf4\x90\x80\x80"), Some(6));
    assert_eq!(search_emacs_multibyte(b"[\xef\xbf\xb8-\xf0\x90\x80\x88]", b"a\xf4\x90\x80\x80b\xef\xbf\xbd"), Some(6));
    assert_eq!(search_emacs_multibyte(b"[[:nonascii:]]", b"a\xf4\x90\x80\x80"), Some(1));
}

/// GNU's ISPRINT and ISGRAPH read the code: a lone surrogate, a code beyond
/// Unicode and a raw byte have no category, so are neither, where U+FFFD is
/// both.
#[test]
fn test_print_and_graph_refuse_codes_without_a_category() {
    crate::test_utils::init_test_tracing();
    for code in [&b"\xed\xa0\x80"[..], b"\xf4\x90\x80\x80", b"\xc1\xa9"] {
        let before = [code, b"\xef\xbf\xbd"].concat();
        let after = [&b"\xef\xbf\xbd"[..], code].concat();
        for class in [&b"[[:print:]]"[..], b"[[:graph:]]"] {
            assert_eq!(search_emacs_multibyte(class, &before), Some(code.len()), "{class:?} {code:?}");
        }
        for class in [&b"[^[:print:]]"[..], b"[^[:graph:]]"] {
            assert_eq!(search_emacs_multibyte(class, &after), Some(3), "{class:?} {code:?}");
        }
    }
}

/// Every bytecode splice, relocation, clone, or truncation (`\|`, `*`, `+`,
/// `?`, `*?`, `+?`, `??`, `\{n,m\}`) must keep `multibyte_charsets` and
/// `charset_class_bits` keyed to their opcode positions.
#[test]
fn test_charset_side_tables_survive_bytecode_shifts_and_clones() {
    crate::test_utils::init_test_tracing();
    let cases = [
        SpanCase("[é]\\|x", "é", Some((0, 2))),
        SpanCase("[ç-ï]\\|x", "é", Some((0, 2))),
        SpanCase("[ç-ï]\\|x", "z", None),
        SpanCase("[ç-ï]*x", "ééx", Some((0, 5))),
        // Greedy `+` clones the body (`PP*`): the second `é` uses the cloned key.
        SpanCase("[ç-ï]+x", "ééx", Some((0, 5))),
        SpanCase("[ç-ï]+x", "x", None),
        SpanCase("[ç-ï]?x", "éx", Some((0, 3))),
        SpanCase("[ç-ï]*?x", "ééx", Some((0, 5))),
        SpanCase("[ç-ï]+?x", "ééx", Some((0, 5))),
        // Non-greedy `??` truncates and re-emits the body at a new offset.
        SpanCase("[ç-ï]??x", "éx", Some((0, 3))),
        SpanCase("[ç-ï]\\{2\\}x", "ééx", Some((0, 5))),
        SpanCase("[ç-ï]\\{0\\}x", "éx", Some((2, 3))),
        // POSIX class side-table keys must relocate and clone identically.
        SpanCase("[[:alpha:]]\\|0", "é", Some((0, 2))),
        SpanCase("[[:alpha:]]+0", "éé0", Some((0, 5))),
        SpanCase("[[:alpha:]]??0", "é0", Some((0, 3))),
        // ASCII bitmap classes coexist with shifted multibyte classes.
        SpanCase("[a-c]\\|x", "b", Some((0, 1))),
        SpanCase("[a-c]\\|x", "x", Some((0, 1))),
        SpanCase("[a-c]\\|x", "z", None),
        SpanCase("[a-c]*[ç-ï]", "abcé", Some((0, 5))),
    ];
    for SpanCase(pattern, text, expected) in cases {
        assert_eq!(search_span(pattern, text), expected, "{pattern:?} on {text:?}");
    }
    let grouped = regex_compile("\\([ç-ï]\\)\\|z", false, false).expect("compile");
    assert_eq!(search_snapshot(&grouped, "é".as_bytes(), 0, 2, 0), Some(snapshot_from_groups(&[(0, 2), (0, 2)])));
}

#[test]
fn test_stacked_quantifiers_fold_like_gnu() {
    crate::test_utils::init_test_tracing();
    let pairs = [
        ("a**", "a*"), ("a*+", "a*"), ("a+*", "a*"), ("a?*", "a*"), ("a?+", "a*"),
        ("a++", "a+"), ("a*?*", "a*?"), ("a+?+", "a+?"), ("a???", "a??"),
        ("a*?*b", "a*?b"), ("a???b", "a??b"), ("a++b", "a+b"),
    ];
    let texts = ["", "b", "a", "ab", "aaa", "aaab", "bbb", "baaa"];
    for (stacked, canonical) in pairs {
        let got_pat = regex_compile(stacked, false, false).expect("compile stacked");
        let want_pat = regex_compile(canonical, false, false).expect("compile canonical");
        for text in texts {
            let bytes = text.as_bytes();
            let range = bytes.len().cast_signed();
            assert_eq!(
                search_snapshot(&got_pat, bytes, 0, range, 0),
                search_snapshot(&want_pat, bytes, 0, range, 0),
                "search {stacked:?} vs {canonical:?} on {text:?}"
            );
            for pos in 0..=bytes.len() {
                assert_eq!(
                    match_snapshot(&got_pat, bytes, pos, bytes.len(), 0),
                    match_snapshot(&want_pat, bytes, pos, bytes.len(), 0),
                    "match {stacked:?} vs {canonical:?} on {text:?} at {pos}"
                );
            }
        }
    }
}

#[test]
fn cntrl_class_excludes_del_like_gnu() {
    crate::test_utils::init_test_tracing();
    // Test both unfolded (compile-time bitmap) and folded (runtime class predicate)
    // paths so DEL (0x7F) is excluded in both; mirrors json.el's `(rx (in ?\" ?\\ cntrl))`.
    for case_fold in [false, true] {
        let cntrl = regex_compile("[[:cntrl:]]", false, case_fold).expect("compile");
        let json_escape = regex_compile("[\"\\\\[:cntrl:]]", false, case_fold).expect("compile");
        for byte in 0u8..128 {
            let input = [byte];
            assert_eq!(
                re_match(&cntrl, &input, 0, 1, &DefaultSyntaxLookup, 0).is_some(),
                byte < 0x20,
                "[[:cntrl:]] fold={case_fold} byte {byte:#04x}"
            );
            assert_eq!(
                re_match(&json_escape, &input, 0, 1, &DefaultSyntaxLookup, 0).is_some(),
                byte < 0x20 || byte == b'"' || byte == b'\\',
                "json cntrl fold={case_fold} byte {byte:#04x}"
            );
        }
    }
}

#[test]
fn posix_space_class_matches_newline_cr_under_standard_syntax() {
    crate::test_utils::init_test_tracing();
    let syn = DefaultSyntaxLookup;
    let space = regex_compile("[[:space:]]", false, false).expect("compile");
    for byte in 0u8..128 {
        let expected = syn.char_syntax(char::from(byte)) == SyntaxClass::Whitespace;
        assert_eq!(re_match(&space, &[byte], 0, 1, &syn, 0).is_some(), expected, "[[:space:]] byte {byte:#04x}");
    }
    for byte in [b'\n', b'\r', b' ', b'\t', 0x0c] {
        assert!(re_match(&space, &[byte], 0, 1, &syn, 0).is_some(), "[[:space:]] must match {byte:#04x}");
    }
}

#[test]
fn differential_overrides_restore_nested_and_unwound_state() {
    assert!(!force_backtrack() && !force_pike() && !fastmap_force_disabled());
    with_regex_engine_override(RegexEngineOverride::Backtracker, || {
        assert!(force_backtrack() && !force_pike());
        let panic = std::panic::catch_unwind(|| {
            with_regex_engine_override(RegexEngineOverride::PikeVm, || {
                assert!(!force_backtrack() && force_pike());
                panic!("exercise override unwinding");
            });
        });
        assert!(panic.is_err() && force_backtrack() && !force_pike());
    });
    let panic = std::panic::catch_unwind(|| {
        with_fastmap_disabled(|| {
            assert!(fastmap_force_disabled());
            panic!("exercise optimization-override unwinding");
        });
    });
    assert!(panic.is_err() && !force_backtrack() && !force_pike() && !fastmap_force_disabled());
}

#[test]
fn backward_syntax_assertions_share_gnu_stop_semantics_across_engines() {
    crate::test_utils::init_test_tracing();
    let syntax = DefaultSyntaxLookup;
    let text = b"one two three";
    for engine in [RegexEngineOverride::Backtracker, RegexEngineOverride::PikeVm] {
        for (pattern, expected_start) in [(" \\<", 3usize), (" \\_<", 3), (" \\b", 7)] {
            let compiled = regex_compile(pattern, false, false).expect("compile");
            assert!(compiled.pike_eligible, "{pattern:?} must exercise both engines");
            let (start, registers) = with_regex_engine_override(engine, || {
                re_search(&compiled, text, 8, -8, &syntax, 8).expect("backward match")
            });
            let start_i64 = i64::try_from(expected_start).expect("small offset");
            assert_eq!(start, expected_start, "{engine:?} {pattern:?}");
            assert_eq!((registers.start[0], registers.end[0]), (start_i64, start_i64 + 1));
        }
    }
}

#[test]
fn pike_no_catastrophic_backtracking() {
    let cp = regex_compile("a*a*b", false, false).expect("compile");
    assert!(cp.pike_eligible, "a*a*b must be pike-eligible");
    let syn = DefaultSyntaxLookup;
    let mut text = vec![b'a'; 20_000];
    text.push(b'!');
    let before = pike_fallback_count();
    let t0 = std::time::Instant::now();
    assert!(re_match(&cp, &text, 0, text.len(), &syn, 0).is_none());
    assert!(pike_fallback_count() > before, "catastrophic run must fall back to Pike");
    assert!(t0.elapsed() < std::time::Duration::from_secs(2), "a*a*b over 20_000 a's was not linear");
    let mut matching = vec![b'a'; 500];
    matching.push(b'b');
    assert_eq!(re_match(&cp, &matching, 0, matching.len(), &syn, 0).map(|(e, _)| e), Some(501));
}

#[test]
fn pike_capture_in_nullable_loop_is_ineligible() {
    for pattern in ["\\(a*\\)*", "\\(a\\|\\)*", "\\(?:\\(x*\\)\\)*", "\\(.??\\)+"] {
        let cp = regex_compile(pattern, false, false).expect("compile");
        assert!(!cp.pike_eligible, "{pattern:?} has a capture in a nullable loop; must be Pike-ineligible");
    }
}

#[test]
fn rewind_view_is_built_for_every_pattern() {
    for (pattern, posix, keep_string) in [
        ("[a-z]*:", false, true),
        ("[a-z]*:", true, true),
        ("\\(x\\)\\1[a-z]*:", false, true),
        ("x??[a-z]*:", false, true),
        ("a*a", false, false),
    ] {
        let compiled = regex_compile(pattern, posix, false).expect("compile");
        let keep_op = RegexOp::OnFailureKeepStringJump as u8;
        assert_eq!(compiled.buffer.contains(&keep_op), keep_string, "{pattern:?}");
        let view = compiled.rewind_bytecode().expect("a rewind view");
        assert_eq!(view.len(), compiled.buffer.len(), "{pattern:?}");
        assert!(!view.contains(&keep_op), "{pattern:?}: rewind view has no keep-string jump left");
        assert_eq!(matches!(compiled.rewind, RewindView::Rewritten(_)), keep_string, "{pattern:?}");
    }
}

#[test]
fn pike_fallback_only_on_catastrophe() {
    let syn = DefaultSyntaxLookup;
    for (pat, text) in [
        ("\\(foo\\|bar\\)+baz", &b"foobarbaz foo bar"[..]),
        ("[a-z]+\\_>", b"hello world twelve"),
        ("a.*b", b"axxxxxxxxxxb and more"),
    ] {
        let cp = regex_compile(pat, false, false).unwrap();
        let before = pike_fallback_count();
        assert!(re_search(&cp, text, 0, text.len().cast_signed(), &syn, 0).is_some());
        assert_eq!(pike_fallback_count(), before, "{pat:?} should not trip catastrophe fallback");
    }
}

#[test]
fn prefilter_none_for_nonliteral_or_single_byte_head() {
    for pattern in [
        "(\\(\\(?:\\w\\|\\s_\\|\\\\.\\)+\\)\\_>",
        "\\w+foo",
        ".*bar",
        "[a-z]+baz",
        "\\(?:\\w\\|x\\)y",
    ] {
        let cp = regex_compile(pattern, false, false).expect("compile");
        assert!(cp.literal_prefilter().is_none(), "must not build a prefilter for {pattern:?}");
    }
}

#[test]
fn test_pattern_max_match_chars() {
    crate::test_utils::init_test_tracing();
    let max_of = |pat: &str| pattern_max_match_chars(&regex_compile(pat, false, false).unwrap());
    for (pat, expected) in [("hello", Some(5)), ("\\_<byte-compile\\_>", Some(12)), ("^foo$", Some(3)), ("a??", Some(1))] {
        assert_eq!(max_of(pat), expected, "{pat:?}");
    }
    assert_eq!(max_of(&"a".repeat(512)), Some(512));
    assert_eq!(max_of(&"a".repeat(513)), None);
    for (pat, probe) in [("a\\|bb", "bb"), ("\\(ab\\)c", "abc"), ("[abc]x", "bx"), ("\\sw\\s-", "a "), ("é", "é")] {
        let bound = max_of(pat).unwrap_or_else(|| panic!("{pat:?} should have a finite bound"));
        let (pos, end) = search_span(pat, probe).unwrap_or_else(|| panic!("{pat:?} must match {probe:?}"));
        let matched_chars = probe[pos..usize::try_from(end).expect("non-negative end")].chars().count();
        assert!(bound >= matched_chars, "{pat:?}: bound {bound} < matched chars {matched_chars}");
    }
    for unbounded in ["a*", "a+b", "a*?", "a\\{2,5\\}", "\\(x\\)\\1", ".*foo"] {
        assert_eq!(max_of(unbounded), None, "{unbounded:?}");
    }
}

#[test]
fn prefilter_is_built_by_the_first_long_forward_search() {
    let needle = b"unread-command-events";
    let cp = regex_compile("unread-command-events", false, false).expect("compile");
    assert!(cp.prefilter.get().is_none(), "compiling builds no prefilter");
    let mut short = vec![b'x'; PREFILTER_MIN_BUILD_SPAN - 1 - needle.len()];
    short.extend_from_slice(needle);
    assert_eq!(
        search_snapshot(&cp, &short, 0, short.len().cast_signed(), 0).map(|(p, _, _)| p),
        Some(short.len() - needle.len())
    );
    assert!(cp.prefilter.get().is_none(), "a search below PREFILTER_MIN_BUILD_SPAN builds no prefilter");

    let mut long = vec![b'u'; 1000];
    long.extend_from_slice(needle);
    let long_range = long.len().cast_signed();
    dfa::filter::with_dfa_mode(dfa::filter::DfaMode::Off, || {
        let before = matcher_entry_count();
        let found = search_snapshot(&cp, &long, 0, long_range, 0);
        let entries = matcher_entry_count() - before;
        assert_eq!(found, with_fastmap_disabled(|| search_snapshot(&cp, &long, 0, long_range, 0)));
        assert_eq!(found.map(|(pos, _, _)| pos), Some(1000));
        assert_eq!(entries, 1, "prefilter should skip directly to the literal");
    });
    assert!(cp.prefilter.get().is_some_and(Option::is_some), "a long search builds and caches the prefilter");
}

#[test]
fn bounded_bol_search_agrees_with_exhaustive_candidates() {
    crate::test_utils::init_test_tracing();
    for text in ["", "aa\nz", "a\n\nz\n", "é中\n日\nz\nZ"] {
        let positions = char_positions(text);
        for pattern in ["^", "^z", "^\\(\\)", "^\\(z\\)", "^z?", "^$", "^日"] {
            for case_fold in [false, true] {
                let compiled = regex_compile(pattern, false, case_fold).expect("compile");
                for &start in &positions {
                    for &end in positions.iter().filter(|&&end| end >= start) {
                        let expected = positions
                            .iter()
                            .copied()
                            .filter(|&pos| pos >= start && pos <= end)
                            .find_map(|pos| {
                                match_snapshot(&compiled, text.as_bytes(), pos, end, start)
                                    .map(|(_, s, e)| (pos, s, e))
                            });
                        let actual = search_snapshot(&compiled, text.as_bytes(), start, (end - start).cast_signed(), start);
                        assert_eq!(actual, expected, "{pattern:?} in {text:?}, {start}..={end}, fold={case_fold}");
                    }
                }
            }
        }
    }
}
