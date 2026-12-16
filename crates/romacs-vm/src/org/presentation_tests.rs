#![forbid(unsafe_code)]

use super::presentation::PresentationSpan;
use super::{Config, FontifyOptions, fontify_runs};

const DOC: &str = ":PROPERTIES:\n:ID: x\n:END:\n#+TITLE: Notes\n#+author:\n\
#+begin_src rust :tangle no\nfn main() {}\n#+end_src\n\
#+BEGIN_NOTE\nRead\n#+begin_example\nx\n#+end_example\n#+END_NOTE\n\
#+begin: clocktable\n#+end:\n#+begin_quote\nopen\n\
* H\n:PROPERTIES:\n:A: b\n:END:\n#+title: late\n";

fn cfg(options: FontifyOptions) -> Config {
    Config { options, ..Config::default() }
}

fn presentation() -> Config {
    cfg(FontifyOptions::default().union(FontifyOptions::PRESENTATION))
}

fn at(needle: &str) -> usize {
    DOC.find(needle).unwrap_or_else(|| panic!("{needle:?} in DOC"))
}

fn after(needle: &str) -> usize {
    at(needle) + needle.len()
}

fn block(name: &str, begin: &str, lang: Option<&str>, close: &str, end: usize) -> PresentationSpan {
    let head = format!("#+{name}");
    let begin = at(begin);
    PresentationSpan::Block {
        name: (begin + 8)..(begin + head.len()),
        begin,
        head_end: begin + head.len(),
        lang: lang.map(|l| at(l)..after(l)),
        body: DOC[begin..].find('\n').map_or(DOC.len(), |nl| begin + nl + 1),
        close: at(close),
        end,
    }
}

fn info(line: &str, key_len: usize, value: usize) -> PresentationSpan {
    let hash = at(line);
    PresentationSpan::Info { key: (hash + 2)..(hash + 2 + key_len), hash, value }
}

#[test]
fn presentation_spans_need_the_option() {
    let res = fontify_runs(DOC.as_bytes(), 0, 0..DOC.len(), &Config::default());
    assert!(res.presentation.is_empty());
    let on = fontify_runs(DOC.as_bytes(), 0, 0..DOC.len(), &presentation());
    assert_eq!(on.runs, res.runs, "the option changes no faces");
    assert_eq!(on.src_blocks, res.src_blocks);
}

#[test]
fn presentation_spans_cover_blocks_info_and_leading_drawer() {
    let res = fontify_runs(DOC.as_bytes(), 0, 0..DOC.len(), &presentation());
    let want = [
        PresentationSpan::Properties { open: 0..":PROPERTIES:".len(), line_end: ":PROPERTIES:".len() },
        info("#+TITLE", 5, at("Notes")),
        info("#+author", 6, after("#+author:")),
        block("begin_src", "#+begin_src", Some("rust"), "#+end_src", after("#+end_src\n")),
        block("BEGIN_NOTE", "#+BEGIN_NOTE", None, "#+END_NOTE", after("#+END_NOTE\n")),
        info("#+title: late", 5, at("late")),
    ];
    assert_eq!(res.presentation, want);
    let begins: Vec<usize> = res.presentation.iter().map(PresentationSpan::begin).collect();
    assert!(begins.is_sorted(), "{begins:?}");
}

#[test]
fn presentation_block_end_follows_the_delimiter_option() {
    let res = fontify_runs(DOC.as_bytes(), 0, 0..DOC.len(), &cfg(FontifyOptions::PRESENTATION));
    let ends: Vec<usize> = res
        .presentation
        .iter()
        .filter_map(|s| match s {
            PresentationSpan::Block { end, .. } => Some(*end),
            _ => None,
        })
        .collect();
    assert_eq!(ends, [after("#+end_src"), after("#+END_NOTE")]);
}

#[test]
fn presentation_spans_keep_whole_positions_under_a_clip() {
    let clip = at("fn main")..at("#+BEGIN_NOTE");
    let res = fontify_runs(DOC.as_bytes(), 0, clip, &presentation());
    assert_eq!(res.presentation, [block("begin_src", "#+begin_src", Some("rust"), "#+end_src", after("#+end_src\n"))]);
}

#[test]
fn presentation_skips_drawers_after_a_headline_outside_the_clip() {
    let clip = at(":A: b")..DOC.len();
    let res = fontify_runs(DOC.as_bytes(), 0, clip, &presentation());
    assert_eq!(res.presentation, [info("#+title: late", 5, at("late"))]);
}

#[test]
fn presentation_ignores_trailing_blank_lines_of_an_element() {
    let doc = "#+title: Notes\n\n\n#+begin_quote\nq\n#+end_quote\n\n\nText\n";
    let clip_at = |line: usize| {
        let start = doc.match_indices('\n').nth(line - 1).map_or(0, |(i, _)| i + 1);
        start..start + 1
    };
    for line in [1, 6] {
        let res = fontify_runs(doc.as_bytes(), 0, clip_at(line), &presentation());
        assert!(res.presentation.is_empty(), "blank line {line}: {:?}", res.presentation);
    }
}

#[test]
fn presentation_reports_no_block_inside_another_block() {
    let doc = "#+begin_quote\n#+title: no\n#+begin_src rust\nx\n#+end_src\n#+end_quote\n\
- item\n  #+begin_src sh\n  y\n  #+end_src\n";
    let res = fontify_runs(doc.as_bytes(), 0, 0..doc.len(), &presentation());
    let names: Vec<&str> = res
        .presentation
        .iter()
        .filter_map(|s| match s {
            PresentationSpan::Block { name, .. } => Some(&doc[name.clone()]),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["quote", "src"], "{:?}", res.presentation);
    assert!(res.presentation.iter().all(|s| !matches!(s, PresentationSpan::Info { .. })));
    let inner = doc.find("#+begin_src rust").unwrap_or(0);
    let clip = inner..inner + 1;
    let res = fontify_runs(doc.as_bytes(), 0, clip, &presentation());
    assert_eq!(res.presentation.len(), 1, "only the enclosing quote: {:?}", res.presentation);
}
