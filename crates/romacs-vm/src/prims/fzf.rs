//! The fzf completion style's matching (lisp/romacs/completion/romacs-fzf.el), each over a
//! whole candidate list in one call.  Candidates are copied into plain
//! buffers first (`romacs_core::fzf::Corpus`), so scoring may use other threads.
//! QUERY is fzf's extended search syntax; CASE as `fzf_query` takes it;
//! PARALLEL, an integer or nil, the candidate count from which scoring is
//! split across threads.  A pass whose completion generation advances
//! (`romacs_vm::advance_completion_generation`) stops and signals
//! `romacs-completion-stale`.
use std::borrow::Cow;
use crate::list_index::fzf::{Index, Source};
use super::{Fault, Leaf, Value};
use super::orderless::elements;
use crate::completion_generation::watch_generation;
use romacs_core::fzf::{self, Corpus, Mode, Scratch};

// The CANDIDATES QUERY matches, best first: higher score, shorter, then
// in their order.  Each is matched as the corresponding element of NAMES
// when given.
defsubr! { name = "romacs--fzf-filter", gnu = "romacs:fzf", effect = Reads,
fn romacs_fzf_filter(cx, candidates: Value, query: Value, case: Value, parallel: Value; optional names: Value) {
    ranked_list(cx, candidates, names, query, case, parallel, Unmatched::Drop)
}}

// COMPLETIONS, those QUERY matches first in their rank, then the others
// in their order: the `display-sort-function' the style composes.  Each
// is matched as the corresponding element of NAMES when given.
defsubr! { name = "romacs--fzf-sort", gnu = "romacs:fzf", effect = Reads,
fn romacs_fzf_sort(cx, completions: Value, query: Value, case: Value, parallel: Value; optional names: Value) {
    ranked_list(cx, completions, names, query, case, parallel, Unmatched::Append)
}}

#[derive(Clone, Copy)]
enum Unmatched { Drop, Append }

fn ranked_list(
    cx: &mut Leaf<'_>, candidates: Value, names: Value, query: Value,
    case: Value, parallel: Value, unmatched: Unmatched,
) -> std::result::Result<Value, Fault> {
    let stale = watch_generation();
    cx.quittable(|cx| filter(cx, [candidates, names], query, case, parallel, unmatched, &stale))
}

type Stale<'a> = dyn Fn() -> bool + Sync + 'a;

fn poll(cx: &mut Leaf<'_>, stale: &Stale<'_>) -> Result<(), Fault> {
    cx.native_poll()?;
    if stale() { Err(superseded(cx)) } else { Ok(()) }
}

fn filter(cx: &mut Leaf<'_>, heads: [Value; 2], query: Value, case: Value, parallel: Value,
          unmatched: Unmatched, stale: &Stale<'_>) -> Result<Value, Fault> {
    let parallel = match parallel.integer_value() {
        Some(n) => Some(usize::try_from(n.max(1)).unwrap_or(usize::MAX)),
        None if parallel == Value::NIL => None,
        None => return Err(Fault::Wrong("integerp", parallel)),
    };
    let (query, mut fold) = cx.fzf_query(query, case, Mode::Fuzzy)?;
    let key = Leaf::fzf_case_key(fold.as_ref());
    let mut index = candidates(cx, heads, key, stale, |cx, names| {
        let mut corpus = Corpus::default();
        for chunk in names.chunks(fzf::CANCEL_STRIDE) {
            poll(cx, stale)?;
            for &name in chunk { cx.fzf_decode(&mut corpus, &mut fold, name)?; }
            corpus.classify();
        }
        poll(cx, stale)?;
        Ok(fzf::Search::new(corpus))
    })?;
    let stop = cx.native_stop();
    let result = match index.search.rank(query, parallel, &|| stale() || stop.due()) {
        Some(order) => ordered(cx, &index.source.values, order, unmatched, stale),
        None => cx.native_poll().and_then(|()| Err(superseded(cx))),
    };
    cx.vm_mut().keep_fzf(index);
    result
}

fn read(cx: &mut Leaf<'_>, head: Value, cells: &mut Vec<Value>, stale: &Stale<'_>) -> Result<Vec<Value>, Fault> {
    let mut walk = crate::tails::TailWalk::new(head);
    let mut tail = head;
    let mut values = vec![];
    while let Some((item, rest)) = cx.pair(tail) {
        if values.len().is_multiple_of(fzf::CANCEL_STRIDE) { poll(cx, stale)?; }
        cells.push(tail);
        values.push(item);
        tail = rest;
        walk.checked_step(tail)?;
    }
    if tail != Value::NIL { return Err(Fault::Wrong("listp", head)); }
    Ok(values)
}

fn same_strings(cx: &mut Leaf<'_>, old: &[Value], new: &[Value], stale: &Stale<'_>) -> Result<bool, Fault> {
    if old.len() != new.len() { return Ok(false); }
    for (a, b) in old.chunks(fzf::CANCEL_STRIDE).zip(new.chunks(fzf::CANCEL_STRIDE)) {
        poll(cx, stale)?;
        if a != b { return Ok(false); }
    }
    Ok(true)
}

fn candidates(cx: &mut Leaf<'_>, heads: [Value; 2], key: Option<(Value, bool)>, stale: &Stale<'_>,
              build: impl FnOnce(&mut Leaf<'_>, &[Value]) -> Result<fzf::Search, Fault>) -> Result<Index, Fault> {
    let previous = match cx.vm_mut().take_fzf(key) {
        Some(index) if index.source.heads == heads => return Ok(index),
        other => other,
    };
    let mut cells = vec![];
    let values = read(cx, heads[0], &mut cells, stale)?;
    let names = if heads[1] == Value::NIL { None } else {
        let names = read(cx, heads[1], &mut cells, stale)?;
        if names.len() != values.len() { return Err(Fault::Wrong("listp", names.first().copied().unwrap_or(Value::NIL))); }
        Some(names)
    };
    let source = Source { heads, values, names };
    // all-completions can return a fresh spine over the very same strings.
    // Reuse only the ranking. The current lists own both watches and output.
    while cx.vm_mut().unwatch_fzf_chunk() { poll(cx, stale)?; }
    let search = match previous {
        Some(old) if same_strings(cx, old.source.strings(), source.strings(), stale)? => old.search,
        _ => build(cx, source.strings())?,
    };
    for chunk in cells.chunks(fzf::CANCEL_STRIDE).chain(source.strings().chunks(fzf::CANCEL_STRIDE)) {
        poll(cx, stale)?;
        cx.vm_mut().watch_fzf(chunk);
    }
    Ok(cx.vm_mut().fzf_index(source, key, search))
}

fn ordered(cx: &mut Leaf<'_>, values: &[Value], order: &[usize], unmatched: Unmatched, stale: &Stale<'_>)
    -> Result<Value, Fault> {
    let mut result = Value::NIL;
    if matches!(unmatched, Unmatched::Append) {
        let mut matched = vec![false; values.len()];
        for chunk in order.chunks(fzf::CANCEL_STRIDE) {
            poll(cx, stale)?;
            for &i in chunk { matched[i] = true; }
        }
        for i in (0..values.len()).rev() {
            if i.is_multiple_of(fzf::CANCEL_STRIDE) { poll(cx, stale)?; }
            if !matched[i] { result = cx.cons(values[i], result); }
        }
    }
    for chunk in order.rchunks(fzf::CANCEL_STRIDE) {
        poll(cx, stale)?;
        for &i in chunk.iter().rev() { result = cx.cons(values[i], result); }
    }
    poll(cx, stale)?;
    Ok(result)
}

fn superseded(cx: &mut Leaf<'_>) -> Fault {
    Fault::Signal(cx.intern("romacs-completion-stale"), Value::NIL)
}

// STRINGS with FACE added, as `add-face-text-property' does, where
// QUERY's terms match: the characters fuzzy terms align, the ranges of
// the others.  A string is matched as the corresponding element of NAMES
// when given, a subsequence of it (a file's name, unquoted), and the
// positions are carried to the string.  The strings themselves, or
// copies when COPY.
defsubr! { name = "romacs--fzf-highlight", gnu = "romacs:fzf", effect = Reads,
fn romacs_fzf_highlight(cx, strings: Value, query: Value, case: Value, face: Value; optional copy: Value, names: Value) {
    let (query, mut fold) = cx.fzf_query(query, case, Mode::Fuzzy)?;
    let strings = elements(cx, strings)?;
    let names = names_for(cx, &strings, names)?;
    let mut scratch = Scratch::default();
    let mut corpus = Corpus::default();
    let mut out = vec![];
    for (&string, &name) in strings.iter().zip(names.iter()) {
        let string = if copy == Value::NIL { string } else {
            let chars = cx.string_view(string)?.chars;
            cx.string_slice(string, 0, chars)?
        };
        corpus.clear();
        cx.fzf_decode(&mut corpus, &mut fold, name)?;
        if let Some((_, positions)) = fzf::match_item(&mut scratch, &query, corpus.item(0), true) {
            let shown: Vec<u32> = cx.string_view(string)?.chars().collect();
            let mut positions = carried(&corpus.original, &shown, positions);
            positions.sort_unstable();
            positions.dedup();
            for (start, end) in runs(&positions) {
                let edit = crate::buffer::PropertyEdit::Face { face, append: false };
                cx.property_begin(&edit, Value::expect_fixnum(start), Value::expect_fixnum(end), string)?;
            }
        }
        out.push(string);
    }
    Ok(cx.list(&out))
}}

/// NAMES as a list parallel to VALUES, VALUES themselves when nil.
fn names_for<'a>(
    cx: &mut Leaf<'_>, values: &'a [Value], names: Value,
) -> std::result::Result<Cow<'a, [Value]>, Fault> {
    if names == Value::NIL { return Ok(Cow::Borrowed(values)); }
    let names = elements(cx, names)?;
    if names.len() != values.len() { return Err(Fault::Wrong("listp", names.first().copied().unwrap_or(Value::NIL))); }
    Ok(Cow::Owned(names))
}

/// POSITIONS in NAME as positions in SHOWN, of which NAME is a
/// subsequence: each name character at the first place left in SHOWN.
fn carried(name: &[u32], shown: &[u32], positions: Vec<usize>) -> Vec<usize> {
    if name == shown { return positions; }
    let mut at = Vec::with_capacity(name.len());
    let mut j = 0;
    for &c in name {
        while j < shown.len() && shown[j] != c { j += 1; }
        at.push(j.min(shown.len().saturating_sub(1)));
        j += 1;
    }
    positions.into_iter().filter_map(|p| at.get(p).copied()).collect()
}

/// Sorted POSITIONS as maximal (START, END) runs.
fn runs(positions: &[usize]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = vec![];
    for &p in positions {
        match out.last_mut() {
            Some(run) if run.1 == p => run.1 = p + 1,
            _ => out.push((p, p + 1)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_pass_stops() {
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let query = cx.string("co");
        let name = cx.string("core");
        let names = cx.list(&[name]);
        let signal = cx.intern("romacs-completion-stale");
        let stale = watch_generation();
        assert!(!stale());
        crate::advance_completion_generation();
        let fresh = watch_generation();
        assert!(stale() && !fresh());
        for parallel in [Value::NIL, Value::expect_fixnum(1)] {
            let old = filter(&mut cx, [names, Value::NIL], query, Value::NIL, parallel, Unmatched::Drop, &stale);
            assert!(matches!(old, Err(Fault::Signal(symbol, Value::NIL)) if symbol == signal));
            let new = filter(&mut cx, [names, Value::NIL], query, Value::NIL, parallel, Unmatched::Drop, &fresh);
            assert!(matches!(new, Ok(order) if cx.pair(order) == Some((name, Value::NIL))));
        }
    }
    #[test]
    fn cancellation_interrupts_both_the_spine_walk_and_decoding() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let query = cx.string("co");
        let name = cx.string("core");
        let signal = cx.intern("romacs-completion-stale");
        // A bad value after the first chunk would signal wrong-type-argument
        // if a superseded pass reached it.
        let mut values = vec![name; 2 * fzf::CANCEL_STRIDE];
        values[fzf::CANCEL_STRIDE] = Value::NIL;
        let names = cx.list(&values);
        for at in [1, 3] {
            let polls = AtomicUsize::new(0);
            let stale = || polls.fetch_add(1, Ordering::Relaxed) == at;
            let result = filter(&mut cx, [names, Value::NIL], query, Value::NIL, Value::NIL, Unmatched::Drop, &stale);
            assert!(matches!(result, Err(Fault::Signal(symbol, Value::NIL)) if symbol == signal));
            assert_eq!(polls.into_inner(), at + 1);
        }
    }

    fn hits(cx: &mut Leaf<'_>, list: Value, names: Value, query: &str) -> Vec<Value> {
        let q = cx.string(query);
        let result = filter(cx, [list, names], q, Value::TRUE, Value::NIL, Unmatched::Drop, &|| false);
        elements(cx, result.ok().expect("filter")).ok().expect("result list")
    }

    #[test]
    fn cancelling_watch_installation_or_removal_never_publishes_partial_state() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let name = cx.string("aaa");
        let other = cx.string("bbb");
        let list = cx.list(&[name; 2 * fzf::CANCEL_STRIDE]);
        let changed = cx.list(&[other]);
        let signal = cx.intern("romacs-completion-stale");
        for (head, at) in [(list, 3), (changed, 1)] {
            let polls = AtomicUsize::new(0);
            let stale = || polls.fetch_add(1, Ordering::Relaxed) == at;
            let result = candidates(&mut cx, [head, Value::NIL], None, &stale, |_, _| {
                Ok(fzf::Search::new(Corpus::default()))
            });
            assert!(matches!(result, Err(Fault::Signal(symbol, Value::NIL)) if symbol == signal));
            assert!(cx.fill_string(name, u32::from(b'z')).is_ok());
            assert!(hits(&mut cx, list, Value::NIL, "aaa").is_empty());
            assert!(cx.fill_string(name, u32::from(b'a')).is_ok());
            assert_eq!(hits(&mut cx, list, Value::NIL, "aaa").len(), 2 * fzf::CANCEL_STRIDE);
        }
    }

    #[test]
    fn a_warm_search_observes_live_strings_spines_and_case_tables() {
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let a = cx.string("AAA");
        let b = cx.string("bbb");
        let list = cx.list(&[a, b]);
        assert_eq!(hits(&mut cx, list, Value::NIL, "a"), [a]);
        let fresh = cx.list(&[a, b]);
        assert_eq!(hits(&mut cx, fresh, Value::NIL, "aa"), [a]);
        assert!(cx.fill_string(b, u32::from(b'a')).is_ok());
        assert_eq!(hits(&mut cx, list, Value::NIL, "aaa"), [a, b]);
        let canon = cx.completion_case_canon().ok().expect("canon table");
        assert!(cx.set_char_table_range(canon, Value::expect_fixnum(65), Value::expect_fixnum(98)).is_ok());
        assert_eq!(hits(&mut cx, list, Value::NIL, "aaa"), [b]);
        let named = cx.list(&[b, a]);
        assert_eq!(hits(&mut cx, list, named, "aa"), [a]);
        assert!(cx.setcar(named, a).is_ok());
        assert!(hits(&mut cx, list, named, "aa").is_empty());
        assert!(cx.setcar(named, b).is_ok());
        assert!(cx.setcar(list, b).is_ok());
        assert_eq!(hits(&mut cx, list, named, "aa"), [b]);
        assert!(cx.setcdr(list, Value::NIL).is_ok());
        assert_eq!(hits(&mut cx, list, Value::NIL, "aa"), [b]);
    }

    #[test]
    fn fresh_spines_reuse_only_identical_strings_until_collection() {
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let a = cx.string("aaa");
        let b = cx.string("aaa");
        let first = cx.list(&[a]);
        let second = cx.list(&[a]);
        let third = cx.list(&[a]);
        let mut builds = 0;
        let mut check = |cx: &mut Leaf<'_>, head, expected, revisit| {
            // On revisiting the new spine even one walk poll fails this test.
            let index = candidates(cx, [head, Value::NIL], None, &|| revisit, |_, _| {
                builds += 1;
                Ok(fzf::Search::new(Corpus::default()))
            }).ok().expect("read source");
            assert_eq!(index.source.heads[0], head);
            assert_eq!(builds, expected);
            cx.vm_mut().keep_fzf(index);
        };
        check(&mut cx, first, 1, false);
        check(&mut cx, second, 1, false);
        assert!(cx.setcar(first, b).is_ok());
        check(&mut cx, second, 1, true);
        assert!(cx.setcar(second, b).is_ok());
        check(&mut cx, second, 2, false);
        check(&mut cx, third, 3, false);
        vm.clear_collection_caches();
        assert!(vm.take_fzf(None).is_none());
    }

    fn minor_after_completion(n: usize) -> u64 {
        let mut vm = crate::Vm::new();
        let mut cx = Leaf::new(&mut vm);
        let mut list = Value::NIL;
        for _ in 0..n {
            let item = cx.string("project-file.rs");
            list = cx.cons(item, list);
        }
        let mut roots = [list];
        vm.collect(&mut roots);
        let mut cx = Leaf::new(&mut vm);
        assert!(hits(&mut cx, roots[0], Value::NIL, "zz").is_empty());
        for _ in 0..2048 { cx.cons(Value::NIL, Value::NIL); }
        let before = crate::host::thread_instructions().expect("instruction counter");
        assert!(vm.collect_minor(&roots));
        let work = crate::host::thread_instructions().expect("instruction counter") - before;
        let mut cx = Leaf::new(&mut vm);
        let replacement = cx.string("zz");
        assert!(cx.setcar(roots[0], replacement).is_ok());
        assert_eq!(hits(&mut cx, roots[0], Value::NIL, "zz"), [replacement]);
        work
    }

    #[test]
    #[cfg_attr(debug_assertions, ignore = "counts instructions of an optimized build")]
    fn a_minor_does_not_walk_the_last_completion_corpus() {
        let small = minor_after_completion(1_000);
        let large = minor_after_completion(100_000);
        eprintln!("minor after 1K and 100K candidates: {small} and {large} instructions");
        assert!(large <= small + 200_000, "minor scaled with the watched corpus");
    }
}
