#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use crate::offset_tree::OffsetTree;

use super::{
    Anchor, CheckboxState, Config, ElementKind, EmphasisKind, FaceKind, FontifyOptions,
    GreaterBlockKind, Index, IndexedBlockKind, LinkKind, ListKind, ObjectKind, OrgRun, OrgSummary,
    RunFlags, TimestampKind, element_at, element_chain_at, fontify_runs, object_at, parse_elements,
    parse_objects, parse_section,
};

fn assert_runs_valid(runs: &[OrgRun], clip_start: usize, clip_end: usize) {
    let mut prev_end = clip_start;
    for r in runs {
        assert!(r.start < r.end, "empty/inverted run {r:?}");
        assert!(r.start >= prev_end, "overlapping/unsorted runs: prev_end={prev_end}, cur={r:?}");
        assert!(r.end <= clip_end, "run past clip_end={clip_end}: {r:?}");
        prev_end = r.end;
    }
}

fn verify_monoid_queries(tree: &OffsetTree<Anchor, OrgSummary>, model: &[(usize, Anchor)], seed: &mut u64) {
    let mut next = |m: usize| -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        usize::try_from(*seed % (m.max(1) as u64)).unwrap_or(0)
    };
    for _ in 0..200 {
        let idx = next(model.len());
        let lvl = u8::try_from(1 + next(6)).unwrap_or(1);
        let got_prev = tree.find_prev_where(
            idx,
            |s| s.min_heading_level < lvl,
            |a| a.heading_level().is_some_and(|l| l < lvl),
        );
        let exp_prev = (0..idx)
            .rev()
            .find(|&i| model[i].1.heading_level().is_some_and(|l| l < lvl))
            .map(|i| (i, model[i].0, &model[i].1));
        assert_eq!(got_prev, exp_prev, "find_prev_where idx={idx} lvl={lvl}");

        let got_next = tree.find_next_where(
            idx,
            |s| s.min_heading_level <= lvl,
            |a| a.heading_level().is_some_and(|l| l <= lvl),
        );
        let exp_next = ((idx + 1)..model.len())
            .find(|&i| model[i].1.heading_level().is_some_and(|l| l <= lvl))
            .map(|i| (i, model[i].0, &model[i].1));
        assert_eq!(got_next, exp_next, "find_next_where idx={idx} lvl={lvl}");
    }
}

#[test]
fn offset_tree_monoid_stress_10k_headlines_and_random_edits() {
    let mut seed: u64 = 0x517C_C1B7_2722_0A95;
    let mut next = |m: usize| -> usize {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % (m.max(1) as u64)).unwrap_or(0)
    };

    let mut model: Vec<(usize, Anchor)> = Vec::with_capacity(10_500);
    let mut pos = 0usize;
    for _ in 0..10_500 {
        pos += 20 + next(80);
        let anchor = if next(5) == 0 {
            Anchor::block_open(IndexedBlockKind::Src, 15)
        } else {
            Anchor::headline(u8::try_from(1 + next(6)).unwrap_or(1), 12)
        };
        model.push((pos, anchor));
    }

    let mut tree: OffsetTree<Anchor, OrgSummary> = OffsetTree::from_sorted(model.iter().copied());
    tree.assert_invariants();
    assert_eq!(tree.len(), model.len());
    let mut q_seed = 0x1234_5678_9ABC_DEF0u64;
    verify_monoid_queries(&tree, &model, &mut q_seed);

    // Random edit_remove_and_shift + replace_range fuzzing with monoid invariant checks.
    for step in 0..2000 {
        let max_pos = model.last().map_or(100, |(p, _)| *p + 100);
        match next(3) {
            0 => {
                let start = next(max_pos + 1);
                let end = start + next(500);
                let inserted = next(500);
                tree.edit_remove_and_shift(start, end, inserted);
                model.retain(|(p, _)| *p <= start || *p > end);
                for (p, _) in &mut model {
                    if *p > end {
                        *p = *p - end + start + inserted;
                    }
                }
            }
            1 => {
                let n = model.len();
                let lo = next(n + 1);
                let hi = (lo + next(25)).min(n);
                let prev_pos = lo.checked_sub(1).map_or(0, |i| model[i].0);
                let upper = if hi < n { model[hi].0 } else { prev_pos + 400 };
                let mut cur = prev_pos;
                let mut added = Vec::new();
                for _ in 0..next(25) {
                    let span = upper.saturating_sub(cur);
                    cur += if span == 0 { 0 } else { next((span / 4).max(1) + 1).min(span) };
                    let a = if next(4) == 0 {
                        Anchor::block_open(IndexedBlockKind::Drawer, 10)
                    } else {
                        Anchor::headline(u8::try_from(1 + next(5)).unwrap_or(1), 8)
                    };
                    added.push((cur, a));
                }
                let _ = tree.replace_range(lo..hi, added.clone());
                model.splice(lo..hi, added);
            }
            _ => {
                // Range visit check.
                let a = next(max_pos + 1);
                let b = a + next(2000);
                let mut got = Vec::new();
                tree.for_each_in_range(a, b, |i, p, v| {
                    got.push((i, p, *v));
                    true
                });
                let exp: Vec<(usize, usize, Anchor)> = model
                    .iter()
                    .enumerate()
                    .filter(|(_, (p, _))| *p >= a && *p < b)
                    .map(|(i, &(p, v))| (i, p, v))
                    .collect();
                assert_eq!(got, exp, "for_each_in_range step={step}");
            }
        }
        if step % 30 == 0 {
            tree.assert_invariants();
            let exp_headings = u32::try_from(model.iter().filter(|(_, a)| a.is_headline()).count()).unwrap();
            assert_eq!(tree.summary().heading_count, exp_headings, "heading_count step={step}");
        }
    }
    tree.assert_invariants();
    assert_eq!(tree.to_vec(), model);
}

#[test]
fn index_chunk_split_invariance_and_gnu_headline_ends_blocks() {
    let doc = concat!(
        "Preamble text.\n\n",
        "* H1\n",
        ":PROPERTIES:\n",
        ":ID: abc\n",
        ":END:\n",
        "#+begin_src org\n",
        ",* comma-escaped line inside src\n",
        "#+end_src\n",
        "** H2\n",
        "#+begin_example\n",
        ",* comma-escaped inside example\n",
        "#+end_example\n",
        "*** H3\n",
        "#+begin_quote\n",
        "Quoted paragraph.\n",
        "#+end_quote\n",
        "* H4\n",
        "[fn:1] Footnote definition line.\n",
    );
    let bytes = doc.as_bytes();
    let mut full = Index::default();
    assert!(!full.built());
    assert_eq!(full.anchor_count(), 0);
    full.sync_slice(bytes);
    full.assert_invariants();
    assert!(full.built());
    assert_eq!(full.len_bytes(), bytes.len());
    assert!(full.anchor_count() >= 4);
    assert_eq!(full.heading_count(), 4);

    for chunk_size in [1usize, 3, 7, 19, 64, 4096] {
        let mut chunked = Index::default();
        chunked.sync(bytes.len(), &mut |range, visit| {
            let mut cur = range.start;
            while cur < range.end {
                let end = (cur + chunk_size).min(range.end);
                if !visit(&bytes[cur..end]) {
                    break;
                }
                cur = end;
            }
        });
        assert_eq!(chunked.anchors_vec(), full.anchors_vec(), "chunk_size={chunk_size}");
    }

    // GNU Org rule: unescaped `^\*+ ` ALWAYS starts a headline and ends any unclosed block.
    let unescaped = "* A\n#+begin_src org\n* B inside src\n#+end_src\n";
    let mut idx_u = Index::default();
    idx_u.sync_slice(unescaped.as_bytes());
    assert_eq!(idx_u.heading_count(), 2);
    let cfg = Config::default();
    let elems_u = parse_elements(unescaped.as_bytes(), 0, &cfg);
    assert_eq!(elems_u.iter().filter(|e| matches!(e.kind, ElementKind::Headline(_))).count(), 2);
    assert_eq!(elems_u.iter().filter(|e| matches!(e.kind, ElementKind::SrcBlock { .. })).count(), 0);

    // Verify O(log N) parent / subtree_end / section_range_at / fontify_window / headings_in_range.
    let h1_pos = doc.find("* H1").unwrap();
    let h2_pos = doc.find("** H2").unwrap();
    let h3_pos = doc.find("*** H3").unwrap();
    let h4_pos = doc.find("* H4").unwrap();
    let src_open = doc.find("#+begin_src").unwrap();
    let src_mid = doc.find(",* comma-escaped line inside src").unwrap();
    let src_end = doc.find("** H2").unwrap();

    let h3 = full.heading_at_or_before(h3_pos + 2).unwrap();
    assert_eq!((h3.beg, h3.level), (h3_pos, 3));
    let h2 = full.parent_heading(h3.idx).unwrap();
    assert_eq!((h2.beg, h2.level), (h2_pos, 2));
    let h1 = full.parent_heading(h2.idx).unwrap();
    assert_eq!((h1.beg, h1.level), (h1_pos, 1));
    assert_eq!(full.parent_heading(h1.idx), None);

    assert_eq!(full.subtree_end(h1.idx, bytes.len()), h4_pos);
    assert_eq!(full.subtree_end(h2.idx, bytes.len()), h4_pos);
    assert_eq!(full.subtree_end(h3.idx, bytes.len()), h4_pos);

    let sec_pre = full.section_range_at(5, bytes.len());
    assert_eq!((sec_pre.heading, sec_pre.beg, sec_pre.end), (None, 0, h1_pos));
    let sec_h1 = full.section_range_at(src_mid, bytes.len());
    assert_eq!((sec_h1.heading.map(|h| h.beg), sec_h1.beg, sec_h1.end), (Some(h1_pos), h1_pos, h2_pos));

    let win = full.fontify_window(src_mid, src_mid + 5, bytes.len());
    assert_eq!(win, src_open..src_end);

    let mut seen = Vec::new();
    full.headings_in_range(h1_pos, h4_pos, |h| {
        seen.push(h.level);
        seen.len() < 2
    });
    assert_eq!(seen, vec![1, 2]);
}

fn random_org_edit(text: &mut String, index: &mut Index, next: &mut impl FnMut(usize) -> usize) {
    let snippets = [
        "\n", "x", "* New H1\n", "** New H2\n",
        "DEADLINE: <2035-06-05 Tue>\n", "SCHEDULED: <2035-05-01 Tue +1d>\n",
        "#+begin_src elisp\n", "#+end_src\n", "#+begin_quote\n", "#+end_quote\n",
        ":PROPERTIES:\n", ":LOGBOOK:\n", ":END:\n",
        "\\begin{align}\n", "\\end{align}\n", "[fn:9] note\n", "plain line\n",
    ];
    let len = text.len();
    let start = next(len + 1);
    let (end, insert) = if next(3) == 0 && start < len {
        ((start + 1 + next(32)).min(len), "")
    } else if next(4) == 0 && start < len {
        ((start + 1 + next(12)).min(len), snippets[next(snippets.len())])
    } else {
        (start, snippets[next(snippets.len())])
    };
    text.replace_range(start..end, insert);
    index.edit(start, end, insert.len());
    // Occasionally batch two edits before syncing.
    if next(5) == 0 {
        let len2 = text.len();
        let s2 = next(len2 + 1);
        let ins2 = snippets[next(snippets.len())];
        text.replace_range(s2..s2, ins2);
        index.edit(s2, s2, ins2.len());
    }
}

#[test]
fn index_incremental_edit_and_sync_fuzz_matches_full_rebuild() {
    let mut text = String::from(concat!(
        "* Top\nIntro text.\n\n** Child A\n",
        ":PROPERTIES:\n:KEY: val\n:END:\n",
        "#+begin_src rust\n* fake inside src\nfn main() {}\n#+end_src\n\n",
        "** Child B\n#+begin_quote\nA quote.\n#+end_quote\n",
        "* Bottom\nTail paragraph.\n",
    ));
    let mut index = Index::default();
    index.sync_slice(text.as_bytes());

    let mut seed: u64 = 0xA24B_AED4_963E_E407;
    let mut next = |m: usize| -> usize {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % (m.max(1) as u64)).unwrap_or(0)
    };

    for step in 0..2000 {
        random_org_edit(&mut text, &mut index, &mut next);
        index.sync_slice(text.as_bytes());
        index.assert_invariants();

        let mut fresh = Index::default();
        fresh.sync_slice(text.as_bytes());
        assert_eq!(
            index.anchors_vec(),
            fresh.anchors_vec(),
            "mismatch at step {step} in:\n---\n{text}\n---"
        );
        index.planning.assert_invariants();
        assert_eq!(index.planning.to_vec(), fresh.planning.to_vec(), "planning step {step}");
        assert_eq!(index.heading_count(), fresh.heading_count(), "heading_count step {step}");
    }
}

#[test]
fn scanner_parses_all_org_elements_accurately() {
    let doc = concat!(
        "* TODO [#A] COMMENT Big Task :work:urgent:\n",
        "SCHEDULED: <2026-01-10 Sat> DEADLINE: <2026-01-20 Tue>\n",
        ":PROPERTIES:\n",
        ":CUSTOM_ID: task-1\n",
        ":EFFORT: 2:00\n",
        ":END:\n",
        ":LOGBOOK:\n",
        "CLOCK: [2026-01-10 Sat 09:00]--[2026-01-10 Sat 10:30] =>  1:30\n",
        ":END:\n\n",
        "#+CAPTION[short]: Rust example\n",
        "#+NAME: ex1\n",
        "#+begin_src rust -i -n :exports both\n",
        "fn main() {}\n",
        "#+end_src\n\n",
        "#+begin_example\n",
        "raw text\n",
        "#+end_example\n\n",
        "#+begin_export html\n",
        "<b>hi</b>\n",
        "#+end_export\n\n",
        "#+begin_comment\n",
        "hidden\n",
        "#+end_comment\n\n",
        "#+begin_quote\n",
        "Quoted line.\n",
        "#+end_quote\n\n",
        "#+begin: clocktable :maxlevel 2\n",
        "Body\n",
        "#+end:\n\n",
        "#+TITLE: My Doc\n",
        "#+call: myfn[in](x=1)[out]\n",
        "# a comment\n",
        ": fixed width\n",
        "-----\n",
        "| a | b |\n",
        "|---+---|\n",
        "| 1 | 2 |\n",
        "#+TBLFM: $2=$1*2\n\n",
        "- [@5] [X] Term :: Description line\n",
        "  continued line\n",
        "- [ ] Second item\n\n",
        "\\begin{equation}\n",
        "x = 1\n",
        "\\end{equation}\n\n",
        "%%(diary-anniversary 1 1 2000) New Year\n\n",
        "[fn:1] Footnote body.\n\n\n",
        "Plain paragraph.\n",
    );
    let cfg = Config::default();
    let (sec_opt, elems) = parse_section(doc.as_bytes(), 0, &cfg);
    assert!(matches!(sec_opt.as_ref().map(|s| &s.kind), Some(ElementKind::Section)));
    assert_eq!(elems.len(), parse_elements(doc.as_bytes(), 0, &cfg).len());
    assert_scanner_elements_core(doc, &elems, &cfg);
}

fn assert_scanner_blocks_and_lists(doc: &str, elems: &[super::elements::Element], cfg: &Config) {
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::Drawer { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::ExampleBlock { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::ExportBlock { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::CommentBlock { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::GreaterBlock { kind: GreaterBlockKind::Quote, .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::DynamicBlock { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::Keyword { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::BabelCall { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::Comment { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::FixedWidth { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::HorizontalRule)));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::LatexEnvironment { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::DiarySexp { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::FootnoteDefinition { .. })));
    assert!(elems.iter().any(|e| matches!(e.kind, ElementKind::Paragraph)));

    let table = elems.iter().find(|e| matches!(e.kind, ElementKind::Table { .. })).unwrap();
    if let ElementKind::Table { ref rows, ref tblfm } = table.kind {
        assert_eq!(rows.len(), 3);
        assert_eq!(tblfm.len(), 1);
    }
    let list = elems.iter().find(|e| matches!(e.kind, ElementKind::PlainList { .. })).unwrap();
    if let ElementKind::PlainList { kind, ref items } = list.kind {
        assert_eq!(kind, ListKind::Descriptive);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].checkbox.as_ref().unwrap().1, CheckboxState::On);
        assert_eq!(items[1].checkbox.as_ref().unwrap().1, CheckboxState::Off);
        assert_eq!(&doc[items[0].tag.clone().unwrap()], "Term");
        assert!(items[0].counter_set.is_some());
    }
    let clock_pos = doc.find("CLOCK:").unwrap();
    let clock_elem = element_at(doc.as_bytes(), 0, clock_pos, cfg).unwrap();
    assert!(matches!(clock_elem.kind, ElementKind::Clock { running: false, .. }));
}

fn assert_scanner_elements_core(doc: &str, elems: &[super::elements::Element], cfg: &Config) {
    let ElementKind::Headline(ref hl) = elems[0].kind else { panic!("expected headline") };
    assert_eq!(hl.level, 1);
    assert_eq!(&doc[hl.todo.as_ref().unwrap().0.clone()], "TODO");
    assert!(!hl.todo.as_ref().unwrap().1);
    assert_eq!(hl.priority.as_ref().unwrap().1, b'A');
    assert!(hl.commented.is_some());
    assert_eq!(&doc[hl.title.clone()], "Big Task");
    assert_eq!(hl.tag_ranges.len(), 2);
    assert_eq!(&doc[hl.tag_ranges[0].clone()], "work");
    assert_eq!(&doc[hl.tag_ranges[1].clone()], "urgent");

    let ElementKind::Planning(ref pl) = elems[1].kind else { panic!("expected planning") };
    assert!(pl.scheduled.is_some() && pl.deadline.is_some() && pl.closed.is_none());

    let ElementKind::PropertyDrawer { ref properties } = elems[2].kind else { panic!("expected property drawer") };
    assert_eq!(properties.len(), 2);
    let effort_pos = doc.find(":EFFORT:").unwrap() + 2;
    let chain = element_chain_at(doc.as_bytes(), 0, effort_pos, cfg);
    assert_eq!(chain.len(), 2);
    assert!(matches!(chain[0].kind, ElementKind::PropertyDrawer { .. }));
    assert!(matches!(chain[1].kind, ElementKind::NodeProperty { .. }));

    let src = elems.iter().find(|e| matches!(e.kind, ElementKind::SrcBlock { .. })).unwrap();
    assert_eq!(src.affiliated.len(), 2);
    assert!(src.affiliated[0].dual);
    assert_eq!(&doc[src.affiliated[0].opt_value.clone().unwrap()], "short");
    assert!(src.post_affiliated > src.begin);
    if let ElementKind::SrcBlock { ref language, preserve_indent, ref parameters, .. } = src.kind {
        assert_eq!(&doc[language.clone().unwrap()], "rust");
        assert!(preserve_indent);
        assert_eq!(&doc[parameters.clone().unwrap()], ":exports both");
    }
    assert_scanner_blocks_and_lists(doc, elems, cfg);
}

#[test]
fn objects_parses_all_org_inline_objects_and_boundaries() {
    let text = concat!(
        "See *bold*, /italic/, _under_, ~code~, =verb=, +strike+, not a*b*c! ",
        "Links: [[https://orgmode.org][Org]], [[file:a.org]], <https://gnu.org>, https://example.com/a(1). ",
        "Footnotes: [fn:1], [fn:2:inline [nested] def], [fn::anon]. ",
        "Dates: <2026-01-10 Sat +1w>--<2026-01-12 Mon> and [2026-01-11 Sun]. ",
        "Cite [cite/t:@knuth84], snippet @@html:<br>@@, macro {{{kbd(C-c)}}}, ",
        "src_rust[:exports code]{1+1}, call_foo[in](a=1)[out], <<tgt>>, <<<radio>>>, ",
        "[1/2] [100%] \\alpha a_{bc} x^2 $x+1$ \\(y\\) \\\\\n",
    );
    let cfg = Config::default();
    let objs = parse_objects(text.as_bytes(), 0, &cfg);

    let emph: Vec<EmphasisKind> = objs
        .iter()
        .filter_map(|o| match o.kind {
            ObjectKind::Emphasis { kind, .. } => Some(kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        emph,
        vec![
            EmphasisKind::Bold,
            EmphasisKind::Italic,
            EmphasisKind::Underline,
            EmphasisKind::Code,
            EmphasisKind::Verbatim,
            EmphasisKind::StrikeThrough,
        ]
    );

    let links: Vec<(LinkKind, &str, Option<&str>)> = objs
        .iter()
        .filter_map(|o| match &o.kind {
            ObjectKind::Link { kind, path, description } => {
                Some((*kind, &text[path.clone()], description.as_ref().map(|d| &text[d.clone()])))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        links,
        vec![
            (LinkKind::Bracket, "https://orgmode.org", Some("Org")),
            (LinkKind::Bracket, "file:a.org", None),
            (LinkKind::Angle, "https://gnu.org", None),
            (LinkKind::Plain, "https://example.com/a(1)", None),
        ]
    );

    assert_eq!(objs.iter().filter(|o| matches!(o.kind, ObjectKind::FootnoteReference { .. })).count(), 3);
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Timestamp { kind: TimestampKind::ActiveRange, active: true })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Timestamp { kind: TimestampKind::Inactive, active: false })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Citation { style: Some(_), .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::ExportSnippet { .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Macro { .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::InlineSrcBlock { .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::InlineBabelCall { .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Target { .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::RadioTarget { .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::StatisticsCookie { is_percent: false, done: false })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::StatisticsCookie { is_percent: true, done: true })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Entity { .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Subscript { braced: true, .. })));
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::Superscript { braced: false, .. })));
    assert_eq!(objs.iter().filter(|o| matches!(o.kind, ObjectKind::LatexFragment)).count(), 2);
    assert!(objs.iter().any(|o| matches!(o.kind, ObjectKind::LineBreak)));

    let bold_inner = text.find("bold").unwrap();
    let hit = object_at(text.as_bytes(), 0, bold_inner, &cfg).unwrap();
    assert!(matches!(hit.kind, ObjectKind::Emphasis { kind: EmphasisKind::Bold, .. }));
}

#[test]
fn fontify_runs_covers_all_faces_flags_and_disjoint_invariant() {
    let doc = concat!(
        "#+TITLE: Demo Title\n",
        "#+AUTHOR: Alice\n\n",
        "** DONE [#B] Heading with *bold* and [[https://a.org][link]] [2/2] :tag:\n",
        "SCHEDULED: <2026-01-10 Sat>\n",
        ":PROPERTIES:\n",
        ":ID: 42\n",
        ":END:\n",
        "#+begin_src rust -i\n",
        "let x = 1;\n",
        "#+end_src\n",
        "#+begin_quote\n",
        "A quote with =verb=.\n",
        "#+end_quote\n",
    );
    let cfg = Config {
        options: FontifyOptions::NONE
            .union(FontifyOptions::HIDE_LEADING_STARS)
            .union(FontifyOptions::HIDE_EMPHASIS_MARKERS)
            .union(FontifyOptions::LINK_DESCRIPTIVE)
            .union(FontifyOptions::FONTIFY_QUOTE_AND_VERSE),
        ..Config::default()
    };
    let res = fontify_runs(doc.as_bytes(), 0, 0..doc.len(), &cfg);
    assert_runs_valid(&res.runs, 0, doc.len());

    assert!(res.runs.iter().any(|r| r.face == FaceKind::DocumentInfoKeyword));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::DocumentTitle));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::DocumentInfo));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Hide));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Done));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Priority));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Tag));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::CheckboxStatisticsDone));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Bold && r.flags.contains(RunFlags::INVISIBLE_EMPHASIS)));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Link && r.flags.contains(RunFlags::INVISIBLE_ORG_LINK)));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Drawer));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::PropertyValue));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::BlockBeginLine));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::BlockEndLine));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Quote));
    assert!(res.runs.iter().any(|r| r.face == FaceKind::Verbatim));

    assert_eq!(res.src_blocks.len(), 1);
    assert_eq!(&doc[res.src_blocks[0].lang.clone()], "rust");
    assert_eq!(&doc[res.src_blocks[0].body.clone()], "let x = 1;\n");
    assert!(res.src_blocks[0].preserve_indent);

    // Every FaceKind in ALL has a non-empty GNU face name.
    for kind in FaceKind::ALL {
        assert!(!kind.name().is_empty());
    }
}

#[test]
fn trailing_whitespace_headlines_never_panic_and_gnu_parity_edge_cases() {
    let cfg = Config::default();
    for sample in ["* ", "* \n", "* TODO ", "* DONE ", "* [#A] ", "* COMMENT ", "* \t", "**   :tag:"] {
        let b = sample.as_bytes();
        let elems = parse_elements(b, 0, &cfg);
        assert_eq!(elems.len(), 1, "expected 1 headline for {sample:?}");
        assert!(matches!(elems[0].kind, ElementKind::Headline(_)));
        assert!(element_at(b, 0, 0, &cfg).is_some());
        let res = fontify_runs(b, 0, 0..b.len(), &cfg);
        assert_runs_valid(&res.runs, 0, b.len());
    }

    // GNU `$a $b$` parses as `$b$` only (no `$` inside body).
    let dollar = "$a $b$";
    let objs = parse_objects(dollar.as_bytes(), 0, &cfg);
    assert_eq!(objs.len(), 1);
    assert_eq!(&dollar[objs[0].begin..objs[0].end], "$b$");

    // GNU emphasis post-char includes `\`.
    let bs_emph = "*bold*\\";
    let e_objs = parse_objects(bs_emph.as_bytes(), 0, &cfg);
    assert_eq!(e_objs.len(), 1);
    assert!(matches!(e_objs[0].kind, ObjectKind::Emphasis { kind: EmphasisKind::Bold, .. }));

    // Strict `\end{env}` must be sole non-whitespace content on its closing line.
    let bad_latex = "\\begin{eq}\nfoo \\end{eq}\n";
    assert!(!parse_elements(bad_latex.as_bytes(), 0, &cfg).iter().any(|e| matches!(e.kind, ElementKind::LatexEnvironment { .. })));

    // Unicode drawer names and footnote labels.
    let uni = ":ΔΟΚΙΜΗ:\nbody\n:END:\n\n[fn:σημείωση] note\n\n\nSee [fn:σημείωση].\n";
    let u_elems = parse_elements(uni.as_bytes(), 0, &cfg);
    assert!(u_elems.iter().any(|e| matches!(e.kind, ElementKind::Drawer { .. })));
    assert!(u_elems.iter().any(|e| matches!(e.kind, ElementKind::FootnoteDefinition { .. })));
    let u_objs = parse_objects(uni.as_bytes(), 0, &cfg);
    assert!(u_objs.iter().any(|o| matches!(o.kind, ObjectKind::FootnoteReference { label: Some(_), .. })));
}

#[test]
fn unclosed_block_at_eof_keeps_edits_in_other_sections_strictly_local() {
    use std::fmt::Write;
    let mut doc = String::new();
    for i in 0..200 {
        let _ = writeln!(doc, "* Section {i}\nBody paragraph {i}.\n");
    }
    doc.push_str("#+begin_src rust\nfn unclosed() {}\n");

    let mut idx = Index::default();
    idx.sync_slice(doc.as_bytes());
    assert_eq!(idx.heading_count(), 200);

    // Editing section 0 must touch ONLY section 0 (<256 bytes), NEVER rebuild the whole doc.
    let edit_at = doc.find("Body paragraph 0").unwrap();
    doc.replace_range(edit_at..edit_at + 4, "BODY");
    idx.edit(edit_at, edit_at + 4, 4);
    idx.sync_slice(doc.as_bytes());
    let dmg = idx.drain_unfontify(None);
    assert!(matches!(dmg.as_slice(), [r] if r.end < 256), "expected strictly local damage despite unclosed EOF block, got {dmg:?}");

    let mut fresh = Index::default();
    fresh.sync_slice(doc.as_bytes());
    assert_eq!(idx.anchors_vec(), fresh.anchors_vec());

    // Closing the block at EOF updates only the last section and matches full rebuild.
    let end = doc.len();
    doc.push_str("#+end_src\n");
    idx.edit(end, end, 10);
    idx.sync_slice(doc.as_bytes());
    let dmg2 = idx.drain_unfontify(None);
    assert!(matches!(dmg2.as_slice(), [r] if r.start > doc.len() / 2), "expected tail-section damage, got {dmg2:?}");
    let mut fresh2 = Index::default();
    fresh2.sync_slice(doc.as_bytes());
    assert_eq!(idx.anchors_vec(), fresh2.anchors_vec());
}

#[test]
fn pathological_unclosed_openers_remain_strictly_linear() {
    let cfg = Config::default();
    let cases = [
        ("80KB unclosed \\(", "\\(".repeat(40_000)),
        ("80KB unclosed [cite:", "[cite:".repeat(13_500)),
        ("80KB unclosed [[a][", "[[a][".repeat(16_000)),
        ("80KB unclosed [fn:", "[fn:".repeat(20_000)),
        ("80KB unclosed  *a", " *a".repeat(27_000)),
        ("80KB unclosed  $a", " $a".repeat(27_000)),
        ("80KB unclosed src_a{", "src_a{".repeat(13_500)),
        ("80KB unclosed x_{", "x_{".repeat(27_000)),
    ];
    let mut report = String::from("\n=== PATHOLOGICAL O(N) REGRESSION TIMINGS ===\n");
    for (label, input) in cases {
        let start = Instant::now();
        let objs = parse_objects(input.as_bytes(), 0, &cfg);
        let dur = start.elapsed();
        assert!(dur.as_millis() < 250, "{label} took {dur:?} (possible quadratic blowup)");
        let _ = std::fmt::Write::write_fmt(&mut report, format_args!("  {label:<24}: {dur:?} ({} objs)\n", objs.len()));
    }
    let elem_cases = [
        ("4000 unclosed #+begin_src", "#+begin_src rust\n".repeat(4000)),
        ("4000 unclosed :DRAWER:", ":DRAWER:\n".repeat(4000)),
        ("4000 unclosed \\begin{eq}", "\\begin{eq}\n".repeat(4000)),
        ("4000 orphan #+NAME: x", "#+NAME: x\n".repeat(4000)),
    ];
    for (label, input) in elem_cases {
        let start = Instant::now();
        let elems = parse_elements(input.as_bytes(), 0, &cfg);
        let dur = start.elapsed();
        assert!(dur.as_millis() < 250, "{label} took {dur:?} (possible quadratic blowup)");
        let _ = std::fmt::Write::write_fmt(&mut report, format_args!("  {label:<24}: {dur:?} ({} elems)\n", elems.len()));
    }
    eprint!("{report}");
}

fn build_synthetic_org_corpus(sections: usize) -> Vec<u8> {
    use std::fmt::Write;
    let mut out = String::with_capacity(sections * 300);
    out.push_str("#+TITLE: Synthetic Org Benchmark\n#+STARTUP: overview\n\n");
    for i in 0..sections {
        let stars = match i % 4 { 0 => "*", 1 => "**", 2 => "***", _ => "****" };
        let _ = writeln!(out, "{stars} TODO [#A] Heading {i} with *bold* and [[https://orgmode.org][Org]] :tag{}:", i % 5);
        out.push_str("Paragraph with ~code~, =verbatim=, {{{kbd(C-c)}}}, and [fn:1].\n\n");
        if i % 8 == 0 {
            out.push_str("#+begin_src rust\nfn demo() -> usize { 42 }\n#+end_src\n\n");
        }
        if i % 16 == 0 {
            out.push_str("| col1 | col2 |\n|------+------|\n| ~a~  | {{{kbd(n)}}} |\n\n");
        }
    }
    out.into_bytes()
}

#[test]
fn real_org_news_and_100x_scaling_benchmark() {
    let cfg = Config::default();
    let gnu_news = std::env::var_os("ROMACS_GNU_SOURCE")
        .map(|root| std::path::PathBuf::from(root).join("etc/ORG-NEWS"))
        .and_then(|p| std::fs::read(p).ok());
    let (label, corpus, expected_headlines) = match gnu_news {
        Some(bytes) => ("ORG-NEWS", bytes, 1282u32),
        None => ("synthetic-1282", build_synthetic_org_corpus(1282), 1282u32),
    };

    let mut idx1 = Index::default();
    let start_1x = Instant::now();
    idx1.sync_slice(&corpus);
    let dur_sync_1x = start_1x.elapsed();
    idx1.assert_invariants();
    assert_eq!(idx1.heading_count(), expected_headlines);

    let start_font_1x = Instant::now();
    let font1 = fontify_runs(&corpus, 0, 0..corpus.len(), &cfg);
    let dur_font_1x = start_font_1x.elapsed();
    assert_runs_valid(&font1.runs, 0, corpus.len());
    assert!(!font1.src_blocks.is_empty());
    assert!(font1.runs.iter().any(|r| r.face == FaceKind::Link));
    assert!(font1.runs.iter().any(|r| r.face == FaceKind::Code || r.face == FaceKind::Verbatim));
    assert!(font1.runs.iter().any(|r| r.face == FaceKind::Table));
    assert!(font1.runs.iter().any(|r| r.face == FaceKind::Macro));

    let mut edited = corpus.clone();
    let insert_at = 200.min(edited.len());
    let ins = b"\n* Inserted Heading\n#+begin_src rust\nfn f() {}\n#+end_src\n";
    edited.splice(insert_at..insert_at, ins.iter().copied());
    idx1.edit(insert_at, insert_at, ins.len());
    idx1.sync_slice(&edited);
    let mut fresh_edited = Index::default();
    fresh_edited.sync_slice(&edited);
    assert_eq!(idx1.anchors_vec(), fresh_edited.anchors_vec());
    assert_eq!(idx1.heading_count(), expected_headlines + 1);

    eprintln!(
        "\n=== ORG-NATIVE PURE-RUST BENCHMARK ({label}) ===\n\
         1x  ({} KB, {expected_headlines} headlines): sync={dur_sync_1x:?}, fontify={dur_font_1x:?} ({} runs, {} src blocks)",
        corpus.len() / 1024,
        font1.runs.len(),
        font1.src_blocks.len(),
    );
    bench_10x_and_100x_org_news(&corpus, &cfg);
}

fn stream_org_news(hundred_x: &[u8]) -> (Index, Duration) {
    let mut idx100 = Index::default();
    let timer_stream = Instant::now();
    idx100.sync(hundred_x.len(), &mut |range, visit| {
        let mut cur = range.start;
        while cur < range.end {
            let end = (cur + 4096).min(range.end);
            if !visit(&hundred_x[cur..end]) {
                break;
            }
            cur = end;
        }
    });
    let dur_stream_100x = timer_stream.elapsed();
    assert_eq!(idx100.heading_count(), 128_200);
    (idx100, dur_stream_100x)
}

fn query_org_news(idx100: &Index, hundred_x: &[u8], cfg: &Config) -> (Duration, Duration) {
    let bottom = hundred_x.len() - 500;
    let timer_query = Instant::now();
    let mut q_acc = 0usize;
    for _ in 0..1000 {
        let h = idx100.heading_at_or_before(bottom).unwrap();
        let p = idx100.parent_heading(h.idx);
        let se = idx100.subtree_end(h.idx, hundred_x.len());
        let sec = idx100.section_range_at(bottom, hundred_x.len());
        q_acc = q_acc.wrapping_add(p.map_or(0, |x| x.beg) + se + sec.end);
    }
    let dur_query_1000x = timer_query.elapsed();
    assert!(q_acc > 0);

    let timer_parse = Instant::now();
    let sec = idx100.section_range_at(bottom, hundred_x.len());
    let bottom_elem = element_at(&hundred_x[sec.beg..sec.end], sec.beg, bottom, cfg);
    let bottom_obj = object_at(&hundred_x[sec.beg..sec.end], sec.beg, bottom, cfg);
    let dur_elem_bottom = timer_parse.elapsed();
    assert!(bottom_elem.is_some());
    let _ = bottom_obj;
    (dur_query_1000x, dur_elem_bottom)
}

fn bench_10x_and_100x_org_news(org_news: &[u8], cfg: &Config) {
    let ten_x = org_news.repeat(10);
    let mut idx10 = Index::default();
    let timer_10x = Instant::now();
    idx10.sync_slice(&ten_x);
    let dur_10x = timer_10x.elapsed();
    assert_eq!(idx10.heading_count(), 12_820);

    let mut hundred_x = org_news.repeat(100);
    let (mut idx100, dur_stream_100x) = stream_org_news(&hundred_x);
    let edit_pos = 120;
    hundred_x[edit_pos] = b'X';
    let timer_edit = Instant::now();
    idx100.edit(edit_pos, edit_pos + 1, 1);
    idx100.sync_slice(&hundred_x);
    let dur_edit_100x = timer_edit.elapsed();
    let dmg = idx100.drain_unfontify(None);
    assert!(matches!(dmg.as_slice(), [r] if r.end < 4096), "expected tiny local damage, got {dmg:?}");

    let (dur_query_1000x, dur_elem_bottom) = query_org_news(&idx100, &hundred_x, cfg);
    let vp_start = hundred_x.len() - 4096;
    let vp_end = hundred_x.len();
    let timer_vp = Instant::now();
    let win = idx100.fontify_window(vp_start, vp_end, hundred_x.len());
    let vp_res = fontify_runs(&hundred_x[win.clone()], win.start, vp_start..vp_end, cfg);
    let dur_vp_100x = timer_vp.elapsed();
    assert_runs_valid(&vp_res.runs, vp_start, vp_end);

    let timer_full_font = Instant::now();
    let full_res = fontify_runs(&hundred_x, 0, 0..hundred_x.len(), cfg);
    let dur_full_font_100x = timer_full_font.elapsed();
    assert_runs_valid(&full_res.runs, 0, hundred_x.len());

    eprintln!(
        "10x ORG-NEWS ({} KB, {} headlines): sync={dur_10x:?}\n\
         100x ORG-NEWS ({} KB, {} headlines):\n\
           streaming 4KB-chunk Index::sync : {dur_stream_100x:?}\n\
           top 1-byte edit + inc sync      : {dur_edit_100x:?} (damage={dmg:?})\n\
           O(log N) queries (avg of 1000)  : {:?} / 4-query bundle\n\
           element_at + object_at (bottom) : {dur_elem_bottom:?}\n\
           4KB viewport fontify (bottom)   : {dur_vp_100x:?} ({} runs)\n\
           FULL 36.6 MB fontify_runs       : {dur_full_font_100x:?} ({} runs, {} src blocks)\n",
        ten_x.len() / 1024,
        idx10.heading_count(),
        hundred_x.len() / 1024,
        idx100.heading_count(),
        dur_query_1000x / 1000,
        vp_res.runs.len(),
        full_res.runs.len(),
        full_res.src_blocks.len(),
    );
}

#[test]
fn org_export_snippet_linear_and_polled_mid_scan_quit() {
    let cfg = Config::default();
    let at_spam = "@".repeat(10_000);
    let t0 = Instant::now();
    let objs = parse_objects(at_spam.as_bytes(), 0, &cfg);
    assert!(objs.is_empty());
    assert!(t0.elapsed().as_millis() < 200, "expected O(N) on 10k '@', took {:?}", t0.elapsed());

    let big_doc = "* H\nParagraph *bold* and [[https://example.org][link]].\n".repeat(400);
    let big_bytes = big_doc.as_bytes();
    let stop = crate::quit::NativeStop::with_test_signal(std::sync::Arc::new(crate::QuitSignal::new()));

    let (res_elem, polls_elem) = crate::quit::query_polls::count(Some(2), || {
        let mut cache = super::scanner_cache::ScanCache::default();
        let mut poll = super::OrgPoll::new(Some(&stop));
        super::scanner::parse_elements_in_range(big_bytes, 0, 0..big_bytes.len(), super::scanner::RangeStart::Document, &cfg, &mut cache, &mut poll)
    });
    assert_eq!(res_elem, Err(super::OrgInterrupted));
    assert_eq!(polls_elem, 2);

    let (res_chain, polls_chain) = crate::quit::query_polls::count(Some(2), || {
        let mut poll = super::OrgPoll::new(Some(&stop));
        super::scanner::element_chain_at_in_polled(big_bytes, 0, big_bytes.len() - 5, super::scanner::RangeStart::Document, &cfg, &mut poll)
    });
    assert_eq!(res_chain, Err(super::OrgInterrupted));
    assert_eq!(polls_chain, 2);

    let (res_obj, polls_obj) = crate::quit::query_polls::count(Some(2), || {
        let mut poll = super::OrgPoll::new(Some(&stop));
        super::objects::parse_objects_polled(big_bytes, 0, &cfg, &mut poll)
    });
    assert_eq!(res_obj, Err(super::OrgInterrupted));
    assert_eq!(polls_obj, 2);

    let (res_font, polls_font) = crate::quit::query_polls::count(Some(2), || {
        let mut poll = super::OrgPoll::new(Some(&stop));
        super::fontify::fontify_runs_in_polled(big_bytes, 0, 0..big_bytes.len(), super::scanner::RangeStart::Document, &cfg, &mut poll)
    });
    assert_eq!(res_font, Err(super::OrgInterrupted));
    assert_eq!(polls_font, 2);
}

#[test]
fn org_deeply_nested_special_blocks_iterative_and_fast() {
    use std::fmt::Write as _;
    let cfg = Config::default();
    let depth = 200usize;
    let mut doc = String::new();
    for i in 0..depth {
        let _ = writeln!(doc, "#+begin_b{i}");
    }
    let body_pos = doc.len();
    doc.push_str("*bold*\n");
    for i in (0..depth).rev() {
        let _ = writeln!(doc, "#+end_b{i}");
    }
    let bytes = doc.as_bytes();
    let t0 = Instant::now();
    let chain = element_chain_at(bytes, 0, body_pos + 1, &cfg);
    assert_eq!(chain.len(), depth + 1);
    assert!(matches!(chain.last().expect("paragraph").kind, ElementKind::Paragraph));
    let fres = fontify_runs(bytes, 0, 0..bytes.len(), &cfg);
    assert!(fres.runs.iter().any(|r| r.face == FaceKind::Bold));
    assert!(t0.elapsed().as_millis() < 500, "nested blocks too slow: {:?}", t0.elapsed());
}

#[test]
fn org_index_pending_unfontify_survives_interrupted_sync_and_edits() {
    let mut idx = Index::default();
    let doc = b"* H\n*bold*\n";
    idx.sync_slice(doc);
    assert!(idx.built());
    idx.mark_sync_interrupted(true, doc.len());
    assert!(!idx.built());
    // Inserting 17 bytes at byte 0 shifts old stale bytes 0..11 to 17..28.
    idx.edit(0, 0, 17);
    assert_eq!(idx.drain_unfontify(Some(19..24)), [17..19, 24..(doc.len() + 17)]);
    // Partial chunk commit clears 19..21, leaves 21..24 pending.
    idx.clear_pending_unfontify_range(19..21);
    assert!(matches!(idx.drain_unfontify(None).as_slice(), [r] if *r == (21..24)));
    assert!(idx.drain_unfontify(None).is_empty());
}

#[test]
fn next_heading_skips_intervening_source_blocks() {
    // ORG-04b: next_heading_after skips 10,000 intervening src blocks in O(log N).
    let mut doc = String::from("* First\n");
    doc.push_str(&"#+begin_src txt\nx\n#+end_src\n".repeat(10_000));
    let second_beg = doc.len();
    doc.push_str("* Second\n");
    let mut idx = Index::default();
    idx.sync_slice(doc.as_bytes());
    let t0 = Instant::now();
    for _ in 0..1000 {
        let next = idx.next_heading_after(0).expect("second heading");
        assert_eq!(next.beg, second_beg);
    }
    assert!(t0.elapsed().as_millis() < 200, "next_heading_after not O(log N): {:?}", t0.elapsed());
    assert!(idx.next_heading_after(second_beg).is_none());
}

#[test]
fn org_r2_inline_src_call_linear_and_link_restrictions() {
    let cfg = Config::default();

    // ORG-04a: "src_!" / "call_!" with or without trailing unclosed delimiters stay O(N).
    for (pat, tail) in [("src_!", ""), ("call_!", ""), ("src_!", "{"), ("call_!", "("), ("src_!", "["), ("src_!", "[x]{")] {
        let mut spam = pat.repeat(10_000);
        spam.push_str(tail);
        let t0 = Instant::now();
        let objs = parse_objects(spam.as_bytes(), 0, &cfg);
        assert!(objs.is_empty(), "{pat}+{tail} should not produce objects");
        assert!(t0.elapsed().as_millis() < 200, "quadratic on {pat}+{tail}: {:?}", t0.elapsed());
    }

    // ORG-05: find_subslice_cached polls inside long bracket-link descriptions.
    let mut long_link = String::from("[[x][");
    for _ in 0..20_000 {
        long_link.push_str("]a");
    }
    long_link.push_str("]]\n");
    let stop = crate::quit::NativeStop::with_test_signal(std::sync::Arc::new(crate::QuitSignal::new()));
    let (res, polls) = crate::quit::query_polls::count(Some(3), || {
        let mut poll = super::OrgPoll::new(Some(&stop));
        super::objects::parse_objects_in_polled(long_link.as_bytes(), 0, &cfg, false, &mut poll)
    });
    assert_eq!(res, Err(super::OrgInterrupted), "chunked find_subslice_cached must observe mid-scan quit");
    assert_eq!(polls, 3);

    // ORG-05: in_link excludes nested links, radio targets, and line breaks.
    let mut poll = super::OrgPoll::new(None);
    let inner = super::objects::parse_objects_in_polled(
        b"[[x][z]] <https://a.org> https://a.org <<<rad>>> *bold* \\\\\n",
        0,
        &cfg,
        true,
        &mut poll,
    )
    .expect("no stop");
    assert_eq!(inner.len(), 1);
    assert!(matches!(inner[0].kind, ObjectKind::Emphasis { kind: EmphasisKind::Bold, .. }));

    // ORG-07: `.https://example.org` recognizes plain link after punctuation.
    let dot_objs = parse_objects(b".https://example.org\n", 0, &cfg);
    assert_eq!(dot_objs.len(), 1);
    assert_eq!(dot_objs[0].begin, 1);
    assert!(matches!(dot_objs[0].kind, ObjectKind::Link { kind: LinkKind::Plain, .. }));
}

/// Property drawers only where GNU admits them (`org-element--next-mode`
/// and `org-property-drawer-re`); expectations come from pinned GNU Org.
#[test]
fn property_drawer_only_where_gnu_admits_it() {
    fn shape(elems: &[super::elements::Element]) -> String {
        elems.iter().filter_map(|e| match e.kind {
            ElementKind::PropertyDrawer { .. } => Some('P'),
            ElementKind::Drawer { .. } => Some('D'),
            ElementKind::Planning(_) => Some('S'),
            ElementKind::Paragraph => Some('T'),
            _ => None,
        }).collect()
    }
    let cfg = Config::default();
    let p = ":PROPERTIES:\n:ID: x\n:END:\n";
    let cases = [
        (format!("* H\n{p}"), "P"),
        (format!("* H\n\n{p}"), "D"),
        (format!("* H\nSCHEDULED: <2026-12-16 Wed>\n{p}"), "SP"),
        (format!("* H\nSCHEDULED: <2026-12-16 Wed>\n\n{p}"), "SP"),
        (format!("* H\n\nSCHEDULED: <2026-12-16 Wed>\n{p}"), "TD"),
        (format!("* H\n# c\n{p}"), "D"),
        (format!("* H\n#+NAME: n\n{p}"), "D"),
        (format!("* H\n{p}{p}"), "PD"),
        (format!("* H\nBody\n{p}"), "TD"),
        (p.to_owned(), "P"),
        (format!("\n\n{p}"), "P"),
        (format!("# c\n\n{p}"), "P"),
        (format!("# c\n#+TITLE: t\n{p}"), "D"),
        (format!("Intro\n{p}"), "TD"),
        ("* H\n  :PROPERTIES:\n  :ID: x\n  :END:\n".to_owned(), "P"),
        ("* H\n:PROPERTIES:\n:::\n\t:A:\tv\n:END:\n".to_owned(), "P"),
        ("* H\n:PROPERTIES:\n:END:\n".to_owned(), "P"),
        ("* H\n:PROPERTIES:\nfoo\n:END:\n".to_owned(), "D"),
        ("* H\n:PROPERTIES:\n\n:ID: x\n:END:\n".to_owned(), "D"),
        ("* H\n:PROPERTIES:\n:ID:x\n:END:\n".to_owned(), "D"),
        ("* H\n:PROPERTIES:\n:a:b c\n:END:\n".to_owned(), "D"),
    ];
    for (doc, want) in &cases {
        let b = doc.as_bytes();
        assert_eq!(shape(&parse_elements(b, 0, &cfg)), *want, "parse {doc:?}");
        let first = want.chars().find(|&c| c == 'P' || c == 'D');
        let drawer = doc.find(":PROPERTIES:").unwrap();
        let chain = element_chain_at(b, 0, drawer + 1, &cfg);
        assert_eq!(chain.iter().rev().find_map(|e| shape(std::slice::from_ref(e)).pop()), first, "at-point {doc:?}");
        if let Some(key) = doc.find(":ID: x") {
            let runs = fontify_runs(b, 0, 0..b.len(), &cfg).runs;
            let keyed = runs.iter().any(|r| r.face == FaceKind::SpecialKeyword && r.start <= key && key < r.end);
            assert_eq!(keyed, first == Some('P'), "fontify {doc:?}");
        }
    }

    // Section slices as the prims pass them: only a headline start admits one.
    let body = format!("SCHEDULED: <2026-12-16 Wed>\n{p}");
    let base = 4;
    let parse = |start| {
        let mut cache = super::scanner_cache::ScanCache::default();
        let mut poll = super::OrgPoll::new(None);
        super::scanner::parse_elements_in_range(body.as_bytes(), base, 0..body.len(), start, &cfg, &mut cache, &mut poll)
            .expect("unstopped poll cannot interrupt")
    };
    assert_eq!(shape(&parse(super::scanner::RangeStart::Headline)), "SP");
    assert_eq!(shape(&parse(super::scanner::RangeStart::Body)), "TD");

    // The key runs to the colon ending the first word, as in GNU.
    for (line, key, value) in [(":a:b: v", "a:b", "v"), (":::", ":", ""), ("  :ID:\tx  ", "ID", "x")] {
        let doc = format!("* H\n:PROPERTIES:\n{line}\n:END:\n");
        let elems = parse_elements(doc.as_bytes(), 0, &cfg);
        let ElementKind::PropertyDrawer { ref properties } = elems[1].kind else { panic!("expected property drawer in {doc:?}") };
        let ElementKind::NodeProperty { key: ref k, value: ref v } = properties[0].kind else { panic!("expected node property") };
        assert_eq!((&doc[k.clone()], &doc[v.clone()]), (key, value), "{doc:?}");
    }
}
