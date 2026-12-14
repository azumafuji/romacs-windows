//! A document's top-level block starts, kept across its edits, so a region
//! is parsed as the blocks that hold it and an edit reparses the blocks it
//! touched. Positions are character offsets into the document. The text is
//! read through a READ function: the index holds none of it.
#[path = "offset_tree.rs"]
mod offset_tree;

use super::spans::{spans, spans_with};
use super::FrontMatter;
use offset_tree::OffsetTree;
use std::collections::HashMap;
use std::ops::Range;

/// The text of a range of characters.
pub(crate) type Read<'a> = dyn FnMut(Range<usize>) -> String + 'a;

/// How an incremental sync changed the set of defined reference labels.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DefChange {
    Unchanged,
    Gained,
    Lost,
}

#[derive(Clone, Debug, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Index {
    /// The top-level blocks' line starts, ascending; right outside `dirty`.
    starts: OffsetTree<()>,
    /// The hull of what changed since the starts were last right.
    dirty: Option<Range<usize>>,
    /// The document's link reference definitions: where each starts and the
    /// label it defines, ascending, as `starts` are kept.
    defs: OffsetTree<String>,
    /// How many definitions define each label.
    labels: HashMap<String, usize>,
    /// The document's length, in characters, as its edits leave it.
    len: usize,
    built: bool,
    /// First Markdown character (zero without metadata), unknown until a leading YAML fence closes.
    body_start: Option<usize>,
}

impl Index {
    /// START..END of the document was replaced by INSERTED characters.
    pub(crate) fn edit(&mut self, start: usize, end: usize, inserted: usize) {
        if !self.built {
            return;
        }
        let new_end = start + inserted;
        let shift = |p: usize| if p >= end { p - end + new_end } else if p > start { new_end } else { p };
        self.starts.edit_remove_and_shift(start, end, inserted);
        self.defs.edit_clamp_and_shift(start, end, inserted);
        let changed = match self.dirty.take() {
            Some(d) => shift(d.start).min(start)..shift(d.end).max(new_end),
            None => start..new_end,
        };
        self.dirty = Some(changed);
        self.len = self.len + inserted - (end - start);
    }

    /// Whether the document has been read since this index was made.
    pub(crate) fn built(&self) -> bool {
        self.built
    }

    /// The body excludes only a closed front matter block.
    pub(crate) fn body_start(&self) -> usize {
        self.body_start.unwrap_or(0)
    }

    /// Whether a reference to LABEL (a `label_key`) resolves in the document.
    pub(crate) fn defines(&self, label: &str) -> bool {
        self.labels.get(label).is_some_and(|&n| n > 0)
    }

    /// Make the starts right for a document of LEN characters, reading it
    /// through READ: the whole once, then what changed and the blocks
    /// around it until an old start is found again. Returns the span whose
    /// faces may have changed; None when nothing had.
    pub(crate) fn sync(&mut self, len: usize, read: &mut Read<'_>) -> Option<Range<usize>> {
        if !self.built || self.len != len {
            return Some(self.rebuild(len, read));
        }
        let dirty = self.dirty.take()?;
        // From the block before the one the change starts in: what arrives
        // can join a block to the one above it.
        let held = self.starts.partition_point_le(dirty.start);
        let keep = held.saturating_sub(2);
        let from = if held >= 2 { self.starts.get_pos(keep).unwrap_or(0) } else { 0 };
        // To an old start after the change found again; one past it first.
        let after = self.starts.partition_point_le(dirty.end);
        let mut k = after + 1;
        loop {
            let cut = self.starts.get_pos(k);
            let end = self.starts.get_pos(k + 1).unwrap_or(len);
            let text = read(from..end);
            let parsed = spans_with(&text, from == 0, &|_| false);
            // An opening delimiter may now match beyond this slice, or a
            // new closer here may match an earlier, still unmatched opener.
            if (parsed.body_start.is_none() && end < len)
                || (from > 0 && self.body_start.is_none() && text.lines().any(FrontMatter::closes))
            {
                return Some(self.rebuild(len, read));
            }
            if from == 0 {
                self.body_start = parsed.body_start.map(|end| text[..end].chars().count());
            }
            let found = char_starts(&text, &parsed.tops, from);
            if cut.is_none_or(|c| found.binary_search(&c).is_ok()) {
                return Some(self.commit_sync(
                    SyncWindow { keep, held, after, k, from, cut, len },
                    &text,
                    &found,
                    parsed.labels,
                    read,
                ));
            }
            // Not found again: look twice as far.
            k = (k + (k - after).max(1)).min(self.starts.len());
        }
    }

    fn commit_sync(
        &mut self,
        win: SyncWindow,
        text: &str,
        found: &[usize],
        parsed_labels: Vec<(usize, String)>,
        read: &mut Read<'_>,
    ) -> Range<usize> {
        let cut_at = win.cut.unwrap_or(win.len);
        // The preceding block was read to detect a join. If the edited block
        // still starts where it did, the preceding block ends there as before
        // and its text has not changed.
        let damage_from = win.held
            .checked_sub(1)
            .and_then(|i| self.starts.get_pos(i))
            .filter(|start| found.binary_search(start).is_ok())
            .unwrap_or(win.from);
        let damage_to = self.next_block_intact(win.after, win.k, found, cut_at).unwrap_or(cut_at);
        let new_starts: Vec<(usize, ())> = found.iter().copied().take_while(|&s| s < cut_at).map(|s| (s, ())).collect();
        let k_clamped = win.k.min(self.starts.len());
        self.starts.replace_range(win.keep..k_clamped, new_starts);
        let new_defs = if parsed_labels.is_empty() {
            Vec::new()
        } else {
            defs(text, parsed_labels, win.from).into_iter().take_while(|(at, _)| *at < cut_at).collect()
        };
        match self.update_defs(win.from, win.cut, new_defs) {
            // A parse keeps only a label's first definition, so one gone may
            // hide another outside the span: read it all.
            DefChange::Lost => self.rebuild(win.len, read),
            DefChange::Gained => 0..win.len,
            DefChange::Unchanged => damage_from..damage_to,
        }
    }

    /// Replace definitions in `[from, cut)` (or `[from, ∞)` when CUT is None)
    /// and update `labels` refcounts incrementally.
    fn update_defs(&mut self, from: usize, cut: Option<usize>, new_defs: Vec<(usize, String)>) -> DefChange {
        let lo = self.defs.partition_point_lt(from);
        let hi = cut.map_or_else(|| self.defs.len(), |c| self.defs.partition_point_lt(c));
        if lo == hi && new_defs.is_empty() {
            return DefChange::Unchanged;
        }
        let mut added: Vec<String> = new_defs.iter().map(|(_, label)| label.clone()).collect();
        let removed = self.defs.replace_range(lo..hi, new_defs);
        apply_label_diff(&mut self.labels, &removed, &mut added)
    }

    /// The start of the block after the change, when that block was read
    /// only to find its end again: the first look (K one past AFTER) found
    /// both its start and its end (CUT_AT) where they were, and no start
    /// between them, so its text and extent are as before and it needs no
    /// new faces.
    fn next_block_intact(&self, after: usize, k: usize, found: &[usize], cut_at: usize) -> Option<usize> {
        let start = self.starts.get_pos(after)?;
        let alone = found.iter().all(|&s| s <= start || s >= cut_at);
        (k == after + 1 && found.binary_search(&start).is_ok() && alone).then_some(start)
    }

    fn rebuild(&mut self, len: usize, read: &mut Read<'_>) -> Range<usize> {
        let text = read(0..len);
        let parsed = spans(&text);
        self.body_start = parsed.body_start.map(|end| text[..end].chars().count());
        self.starts = OffsetTree::from_sorted(char_starts(&text, &parsed.tops, 0).into_iter().map(|s| (s, ())));
        let new_defs = defs(&text, parsed.labels, 0);
        self.labels = counts(&new_defs);
        self.defs = OffsetTree::from_sorted(new_defs);
        (self.len, self.built, self.dirty) = (len, true, None);
        0..len
    }

    /// The blocks holding BEG..END: from the start of the block BEG is in
    /// to the start of the first block at or after END, or the end.
    pub(crate) fn blocks(&self, beg: usize, end: usize) -> Range<usize> {
        let lo = self.starts.partition_point_le(beg);
        let from = lo.checked_sub(1).and_then(|i| self.starts.get_pos(i)).unwrap_or(0);
        let hi = self.starts.partition_point_lt(end.max(beg + 1));
        from..self.starts.get_pos(hi).unwrap_or(self.len)
    }

    /// The top-level block starts.
    #[cfg(test)]
    pub(crate) fn starts(&self) -> Vec<usize> {
        self.starts.positions()
    }

    /// The link reference definitions.
    #[cfg(test)]
    pub(crate) fn defs(&self) -> Vec<(usize, String)> {
        self.defs.to_vec()
    }
}

struct SyncWindow {
    keep: usize,
    held: usize,
    after: usize,
    k: usize,
    from: usize,
    cut: Option<usize>,
    len: usize,
}

/// Apply removed and added definition labels to LABELS and report whether the
/// set of defined labels lost any key, gained any key, or stayed identical.
fn apply_label_diff(
    labels: &mut HashMap<String, usize>,
    removed: &[String],
    added: &mut Vec<String>,
) -> DefChange {
    for label in removed {
        if let Some(count) = labels.get_mut(label) {
            *count = count.saturating_sub(1);
        }
    }
    let mut gained = false;
    for label in added.drain(..) {
        match labels.get_mut(&label) {
            Some(count) => *count += 1,
            None => {
                labels.insert(label, 1);
                gained = true;
            }
        }
    }
    let mut lost = false;
    for label in removed {
        if labels.get(label) == Some(&0) {
            labels.remove(label);
            lost = true;
        }
    }
    if lost {
        DefChange::Lost
    } else if gained {
        DefChange::Gained
    } else {
        DefChange::Unchanged
    }
}

/// LABELS, (byte offset into TEXT, label) ascending, with their offsets as
/// characters from BASE.
fn defs(text: &str, labels: Vec<(usize, String)>, base: usize) -> Vec<(usize, String)> {
    let offsets: Vec<usize> = labels.iter().map(|(at, _)| *at).collect();
    char_starts(text, &offsets, base).into_iter().zip(labels).map(|(at, (_, label))| (at, label)).collect()
}

/// How many of DEFS define each label.
fn counts(defs: &[(usize, String)]) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for (_, label) in defs {
        *counts.entry(label.clone()).or_insert(0) += 1;
    }
    counts
}

/// TOPS, byte offsets into TEXT, as character offsets from BASE.
fn char_starts(text: &str, tops: &[usize], base: usize) -> Vec<usize> {
    if text.is_ascii() {
        return tops.iter().map(|&t| base + t).collect();
    }
    let (mut byte, mut chars) = (0, 0);
    tops.iter()
        .map(|&t| {
            chars += text[byte..t].chars().count();
            byte = t;
            base + chars
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync_str(index: &mut Index, text: &str) -> Option<Range<usize>> {
        index.sync(text.chars().count(), &mut |r| text.chars().skip(r.start).take(r.end - r.start).collect())
    }

    #[test]
    fn incremental_label_diff_handles_replace_gain_loss_and_duplicates() {
        let mut text = String::new();
        for i in 0..80 {
            text.push_str(&format!("Paragraph {i}.\n\n"));
        }
        for i in 0..40 {
            text.push_str(&format!("[d{i}]: https://example.org/{i}\n\n"));
        }
        text.push_str("[d0]: https://example.org/dup0\n\nTail block.\n\nAfter tail.\n\n");

        let mut index = Index::default();
        sync_str(&mut index, &text);
        assert!(index.defines("d0"));
        assert!(index.defines("d39"));

        // Edit URL of an existing def in place: label neither gained nor lost -> local damage.
        let at = text.find("https://example.org/5").unwrap();
        text.replace_range(at..at + 21, "https://example.com/5");
        index.edit(at, at + 21, 21);
        let dmg = sync_str(&mut index, &text).unwrap();
        assert!(dmg.start > 0 && dmg.end < text.len(), "expected local damage, got {dmg:?}");
        assert!(index.defines("d5"));

        // Add a brand-new label -> gained -> 0..len damage.
        let end = text.len();
        let added = "[newlbl]: https://example.org/new\n\n";
        text.push_str(added);
        index.edit(end, end, added.len());
        assert_eq!(sync_str(&mut index, &text), Some(0..text.len()));
        assert!(index.defines("newlbl"));

        // Delete one of two definitions for d0 -> still defined, local damage.
        let dup = text.find("[d0]: https://example.org/dup0\n\n").unwrap();
        let dup_len = "[d0]: https://example.org/dup0\n\n".len();
        text.replace_range(dup..dup + dup_len, "");
        index.edit(dup, dup + dup_len, 0);
        let dmg = sync_str(&mut index, &text).unwrap();
        assert!(dmg.start > 0, "expected local damage when duplicate remains, got {dmg:?}");
        assert!(index.defines("d0"));

        // Batch two edits spanning a def before syncing: label lost -> full rebuild.
        let d10 = text.find("[d10]: https://example.org/10\n\n").unwrap();
        let d10_len = "[d10]: https://example.org/10\n\n".len();
        text.replace_range(d10..d10 + d10_len, "");
        index.edit(d10, d10 + d10_len, 0);
        text.insert(5, 'Z');
        index.edit(5, 5, 1);
        assert_eq!(sync_str(&mut index, &text), Some(0..text.len()));
        assert!(!index.defines("d10"));

        let mut fresh = Index::default();
        sync_str(&mut fresh, &text);
        assert_eq!(index.starts(), fresh.starts());
        assert_eq!(index.defs(), fresh.defs());
    }
}
