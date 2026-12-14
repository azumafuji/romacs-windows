//! The host boundary itself: what the engine reads through `host`,
//! `SyntaxLookup`, and `CaseTable`.

use crate::CaseTable;
use crate::SyntaxClass;
use crate::engine::compile::regex_compile;
use crate::engine::dfa;
use crate::engine::matcher::route::with_backtracker_forced;
use crate::engine::search::re_search;
use crate::engine::syntax::{DefaultSyntaxLookup, SyntaxLookup, default_char_has_category};
use crate::engine::translate::CaseTranslation;
use crate::host;
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// `a*ab` over `aaab` matches only after backtracking out of the greedy
/// `a*`, so the matcher reaches its quit poll on retry.
#[test]
fn installed_quit_probe_aborts_a_backtracking_match() {
    let compiled = regex_compile("a*ab", false, false).unwrap();
    let text = b"aaab";
    let run = || {
        with_backtracker_forced(|| {
            dfa::filter::with_dfa_mode(dfa::filter::DfaMode::Off, || {
                re_search(
                    &compiled,
                    text,
                    0,
                    text.len().cast_signed(),
                    &DefaultSyntaxLookup,
                    0,
                )
                .map(|(at, _)| at)
            })
        })
    };
    let previous = host::set_quit_probe(None);
    assert_eq!(run(), Some(0), "no probe: the match completes");
    let _ = host::set_quit_probe(Some(|| true));
    assert_eq!(run(), None, "a pending quit aborts the match");
    let _ = host::set_quit_probe(Some(|| false));
    assert_eq!(
        run(),
        Some(0),
        "a probe with no quit pending lets it complete"
    );
    let _ = host::set_quit_probe(previous);
}

/// `^\\|$` matches at its first start after one jump and no failure, as
/// each attempt of a counted `re-search-forward` does: that jump's poll is
/// the attempt's only one, so it must read the host's quit.
#[test]
fn installed_quit_probe_aborts_a_match_that_polls_once() {
    let compiled = regex_compile("^\\|$", false, false).unwrap();
    let text = b"ab\ncd";
    let run = || {
        with_backtracker_forced(|| {
            dfa::filter::with_dfa_mode(dfa::filter::DfaMode::Off, || {
                re_search(&compiled, text, 0, text.len().cast_signed(), &DefaultSyntaxLookup, 0).map(|(at, _)| at)
            })
        })
    };
    let previous = host::set_quit_probe(None);
    assert_eq!(run(), Some(0), "no probe: the match completes");
    let _ = host::set_quit_probe(Some(|| true));
    assert_eq!(run(), None, "a pending quit aborts the one-jump match");
    let _ = host::set_quit_probe(previous);
}

thread_local! {
    static PROBES: Cell<u32> = const { Cell::new(0) };
}

/// A quit that comes after a search's first poll still stops it: the
/// matcher reads the probe one failure in a few, not only at the first.
/// `a*a*a*ab` fails at every start in the run of `a`s ended by `c`, many
/// times over, before it matches the closing `ab`.
#[test]
fn a_quit_after_the_first_poll_aborts_a_backtracking_search() {
    let compiled = regex_compile("a*a*a*ab", false, false).unwrap();
    let text = format!("{}cab", "a".repeat(20));
    let run = || {
        with_backtracker_forced(|| {
            dfa::filter::with_dfa_mode(dfa::filter::DfaMode::Off, || {
                re_search(&compiled, text.as_bytes(), 0, text.len().cast_signed(), &DefaultSyntaxLookup, 0).map(|(at, _)| at)
            })
        })
    };
    let previous = host::set_quit_probe(None);
    assert_eq!(run(), Some(21), "no probe: the match completes");
    PROBES.with(|n| n.set(0));
    let _ = host::set_quit_probe(Some(|| PROBES.with(|n| { n.set(n.get() + 1); n.get() > 1 })));
    assert_eq!(run(), None, "a quit pending from the second probe aborts the search");
    assert!(PROBES.with(Cell::get) >= 2, "the probe was read again");
    let _ = host::set_quit_probe(previous);
}

/// A lookup over a mutable host table: `x` is a word constituent or not.
struct MutableLookup {
    x_is_word: Cell<bool>,
}

impl SyntaxLookup for MutableLookup {
    fn char_syntax(&self, c: char) -> SyntaxClass {
        if c == 'x' {
            if self.x_is_word.get() {
                SyntaxClass::Word
            } else {
                SyntaxClass::Punctuation
            }
        } else {
            crate::standard_syntax_class_for_char(c)
        }
    }

    fn char_has_category(&self, c: char, cat: u8) -> bool {
        default_char_has_category(c, cat)
    }

    fn position_dependent(&self) -> bool {
        false
    }
}

/// The existence DFA memoizes each character's class per pattern, so it
/// never serves a pattern that reads the host's tables: a memo taken while
/// `x` was punctuation would reject `x` after the host made it a word
/// constituent.
#[test]
fn a_pattern_reading_the_lookup_follows_the_host_table() {
    let lookup = MutableLookup {
        x_is_word: Cell::new(false),
    };
    let compiled = regex_compile("\\sw+;", false, false).unwrap();
    let text = b"x;";
    let run = || {
        dfa::filter::with_dfa_mode(dfa::filter::DfaMode::On, || {
            dfa::filter::with_cold_path(false, || {
                re_search(&compiled, text, 0, text.len().cast_signed(), &lookup, 0).map(|(at, _)| at)
            })
        })
    };
    assert_eq!(
        dfa::filter::prime(&compiled).err(),
        Some(dfa::nfa::DfaIneligible::ReadsLookup)
    );
    assert_eq!(run(), None, "x is punctuation: no word run");
    lookup.x_is_word.set(true);
    assert_eq!(run(), Some(0), "the host's edit is seen at once");
}

/// A case table whose translation of one non-ASCII code can change.
#[derive(Debug)]
struct MutableCaseTable {
    zhe_canon: AtomicU32,
    tick: AtomicU64,
}

impl CaseTable for MutableCaseTable {
    fn translate(&self, c: u32) -> u32 {
        if c == 0x416 { self.zhe_canon.load(Relaxed) } else { c }
    }

    fn write_tick(&self) -> u64 {
        self.tick.load(Relaxed)
    }

    fn folds_into_ascii(&self, _tick: u64, _allow_walk: bool) -> Option<bool> {
        Some(false)
    }
}

/// Codes from 256 up are memoized per translation; an in-place table edit
/// is visible exactly when the table's tick moves.
#[test]
fn case_translation_wide_memo_follows_the_case_table_write_tick() {
    let table = std::sync::Arc::new(MutableCaseTable {
        zhe_canon: AtomicU32::new(0x416),
        tick: AtomicU64::new(7),
    });
    let translation = CaseTranslation::from_case_table(table.clone());
    assert_eq!(translation.translate(0x416), 0x416);
    table.zhe_canon.store(0x436, Relaxed);
    table.tick.store(8, Relaxed);
    assert_eq!(translation.translate(0x416), 0x436);
}
