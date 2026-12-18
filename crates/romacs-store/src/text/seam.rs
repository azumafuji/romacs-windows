//! Joining the small chunks an edit leaves where it cut the tree.
//!
//! A cut leaves views of the chunk it passed through, so scattered edits
//! left a chunk each and every walk over the text (a search, a copy, a
//! skip) paid for each. Where two trees meet, neighbours that fit in
//! `COPY_BYTES` together join as an insertion grows its chunk: in place
//! when the text alone holds it, else by a copy no bigger than the one a
//! held snapshot already costs a key.

use crate::chunk::{COPY_BYTES, Chunk};
use crate::tree::{Item, Tree};

/// Append RIGHT to LEFT, joining the chunks either side of the seam to
/// their outer neighbours and to each other where they fit.
pub(super) fn append_joined(left: &mut Tree<Chunk>, mut right: Tree<Chunk>) {
    if let Some((last, at)) = left.last() && at > 0 && last.raw_len() < COPY_BYTES {
        join_next(left, at - 1);
    }
    join_next(&mut right, 0);
    if let (Some((last, at)), Some((first, len))) = (left.last(), right.first()) && joins(last, first) {
        let first = first.clone();
        if grow(left, at, &first) {
            right = right.split_off(len);
        }
    }
    left.append(right);
}

/// Grow the chunk holding AT by the one after it, which goes, when they fit.
fn join_next(tree: &mut Tree<Chunk>, at: usize) {
    let Some(((chunk, start), Some((next, next_at)))) = tree.seek_pair(at) else { return };
    if !joins(chunk, next) { return; }
    let next = next.clone();
    if grow(tree, start, &next) {
        let mut gone = tree.split_off(next_at + next.gnu_len());
        tree.append(gone.split_off(next.gnu_len()));
    }
}

/// Grow the chunk holding AT by NEXT's bytes in one path update.
fn grow(tree: &mut Tree<Chunk>, at: usize, next: &Chunk) -> bool {
    let summary = next.summary();
    tree.grow_at(at, |chunk, _| join(chunk, next), |s, retired| s.grow(&summary, retired))
}

/// CHUNKS in order, each joined onto the one before where they fit.
pub(super) fn join_runs(chunks: impl IntoIterator<Item = Chunk>) -> Vec<Chunk> {
    let mut out: Vec<Chunk> = Vec::new();
    for chunk in chunks {
        if !out.last_mut().is_some_and(|last| joins(last, &chunk) && join(last, &chunk).is_some()) {
            out.push(chunk);
        }
    }
    out
}

/// Whether B fits onto the end of A within a copyable span.
fn joins(a: &Chunk, b: &Chunk) -> bool {
    a.raw_len() + b.raw_len() <= COPY_BYTES
        && b.unindexed_bytes().is_some()
        && a.can_grow(b.raw_len(), b.enc, b.is_ascii())
}

/// Grow A by B's bytes, returning the low-run charge retired; None
/// leaves A as it was.
fn join(a: &mut Chunk, b: &Chunk) -> Option<u32> {
    a.try_insert(a.gnu_len(), b.unindexed_bytes()?, b.enc, b.summary())
}

#[cfg(test)]
mod tests {
    use super::super::{Piece, Text};
    use crate::chunk::{BLOCK_BYTES, COPY_BYTES};
    use std::fmt::Write;

    /// Org-like paragraphs, every fifth headed: the scan probes' text.
    fn paragraphs(n: usize, word: &str) -> Vec<u8> {
        let mut out = String::new();
        for k in 0..n {
            if k % 5 == 0 { writeln!(out, "* Section {k}").expect("write string"); }
            write!(out, "{word} {{{{{{m({k})}}}}}} text.\n\n").expect("write string");
        }
        out.into_bytes()
    }

    /// Where each `{{{m` starts in BYTES.
    fn macro_starts(bytes: &[u8]) -> Vec<usize> {
        bytes.windows(4).enumerate().filter(|(_, w)| w == b"{{{m").map(|(i, _)| i).collect()
    }

    /// What happens at each `{{{m`: the byte before it goes, the macro
    /// call is replaced too, or a byte goes in before it.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Edit { Delete, Replace, Insert }

    /// EDIT at each `{{{m`, front to back, with a snapshot held across
    /// each when HOLD (some kept to check at the end).
    fn edit_each(text: &mut Text, bytes: &[u8], hold: bool, edit: Edit) -> (Vec<u8>, Vec<(Text, Vec<u8>)>) {
        let (mut want, mut kept, mut from, mut shift) = (Vec::new(), Vec::new(), 0, 0isize);
        let mut _held = None;
        for (k, at) in macro_starts(bytes).into_iter().enumerate() {
            if hold {
                _held = Some(text.clone());
                if k % 1009 == 0 { kept.push((text.clone(), text.bytes(0..text.len_bytes()).into_owned())); }
            }
            let here = at.checked_add_signed(shift).expect("inside the text");
            if edit == Edit::Insert {
                text.insert(here, &Piece::plain("x"));
                want.extend_from_slice(&bytes[from..at]);
                want.push(b'x');
                (from, shift) = (at, shift + 1);
                continue;
            }
            text.remove(here - 1..here, true);
            want.extend_from_slice(&bytes[from..at - 1]);
            (from, shift) = (at, shift - 1);
            if edit == Edit::Replace {
                text.remove(here - 1..here + 3, false);
                text.insert(here - 1, &Piece::plain("x"));
                want.push(b'x');
                (from, shift) = (at + 4, shift - 3);
            }
        }
        want.extend_from_slice(&bytes[from..]);
        (want, kept)
    }

    /// The edited text reads and counts as the same bytes built whole.
    fn check_same(text: &Text, want: &[u8]) {
        let fresh = Text::new(&Piece::from_bytes(want.to_vec(), true), true);
        assert_eq!(text.bytes(0..text.len_bytes()).as_ref(), want);
        assert_eq!((text.len_chars(), text.len_lines()), (fresh.len_chars(), fresh.len_lines()));
        for at in (0..want.len()).step_by(997) {
            let b = fresh.byte_of_char(fresh.char_of_byte(at));
            assert_eq!((text.char_of_byte(at), text.byte_of_char(text.char_of_byte(at))), (fresh.char_of_byte(at), b));
            assert_eq!(text.line_of_byte(at), fresh.line_of_byte(at));
        }
    }

    #[test]
    fn bulk_deletion_keeps_chunks_bounded() {
        for (word, span) in [("Para", COPY_BYTES), ("Παρά", BLOCK_BYTES)] {
            let bytes = paragraphs(8_000, word);
            let cuts: Vec<_> = macro_starts(&bytes).into_iter().map(|at| at - 1..at).collect();
            let want = String::from_utf8(bytes.clone()).expect("paragraphs").replace(" {{{m", "{{{m");
            let mut text = Text::new(&Piece::from_bytes(bytes.clone(), true), true);
            let snapshot = text.clone();
            text.remove_spans(&cuts);
            check_same(&text, want.as_bytes());
            check_same(&snapshot, &bytes);
            let chunks = text.tree.count();
            let bound = 2 * want.len() / span + 4;
            assert!(chunks <= bound, "{word}: {chunks} chunks > {bound}");
        }
    }

    /// Scattered edits leave about one chunk per copyable span (one per
    /// block where text is not ASCII), not one per edit: on chunks the
    /// text alone holds, on chunks the source piece shares as the op log
    /// does, and with a snapshot held across every edit, which each
    /// still reads as it was.
    #[test]
    fn scattered_edits_keep_chunks_bounded() {
        let mut over = Vec::new();
        for (n, word, span) in [(2_000, "Para", COPY_BYTES), (8_000, "Para", COPY_BYTES), (32_000, "Para", COPY_BYTES), (8_000, "Παρά", BLOCK_BYTES)] {
            for edit in [Edit::Delete, Edit::Replace, Edit::Insert] {
                for (shared, hold) in [(false, false), (true, false), (true, true)] {
                    let bytes = paragraphs(n, word);
                    let piece = Piece::from_bytes(bytes.clone(), true);
                    let mut text = Text::new(&piece, true);
                    if !shared { drop(piece); }
                    let (want, kept) = edit_each(&mut text, &bytes, hold, edit);
                    check_same(&text, &want);
                    for (snapshot, seen) in &kept {
                        assert_eq!(snapshot.bytes(0..snapshot.len_bytes()).as_ref(), seen.as_slice());
                    }
                    let (chunks, bound) = (text.tree.count(), 2 * want.len() / span + 4);
                    if chunks > bound {
                        over.push(format!("n={n} {word} {edit:?} shared={shared} hold={hold}: {chunks} chunks > {bound}"));
                    }
                }
            }
        }
        assert!(over.is_empty(), "{}", over.join("\n"));
    }
}
