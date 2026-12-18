//! An insert that fits the chunk holding its position goes into that chunk:
//! one path update, where a split and two merges walk the tree three times
//! and leave a node per insert behind (undo's reinsertions, one per line a
//! filter deleted, cost about 40K instructions each that way).
use super::seam::append_joined;
use super::{Piece, PieceData, Text};
use crate::chunk::{BLOCK_BYTES, Chunk, Encoding};
use crate::tree::Tree;

impl Text {
    /// Insert at a checked character boundary. Prefer one path update,
    /// falling back to a split and fresh priorities for the inserted tree.
    pub(crate) fn insert(&mut self, at: usize, piece: &Piece) {
        if piece.is_empty() {
            return;
        }
        let lower = piece.needs_lower(self.multibyte);
        let flat = if lower { None } else { piece.flat() };
        if let Some((bytes, enc)) = flat {
            let probe = at.saturating_sub(1);
            if self.tree.grow_at(
                probe,
                |chunk, local| chunk.try_insert(local + (at - probe), bytes, enc, piece.summary),
                |s, retired| s.grow(&piece.summary, retired),
            ) {
                return;
            }
        }
        // Copy a small paste at its own size so later edits can extend it
        // without sharing the op log's backing.
        let mid = match flat {
            Some((bytes, enc)) if bytes.len() <= BLOCK_BYTES && matches!(piece.data, PieceData::Chunks(_)) => {
                Tree::from_items([Chunk::fresh(bytes, enc, piece.summary, bytes.len())])
            }
            _ if lower => piece.lower(self.multibyte).to_tree(),
            _ => piece.to_tree(),
        };
        let rest = self.tree.split_off(at);
        append_joined(&mut self.tree, mid);
        append_joined(&mut self.tree, rest);
    }
}

impl Piece {
    /// The piece's bytes when they lie in one place with no block table.
    fn flat(&self) -> Option<(&[u8], Encoding)> {
        match &self.data {
            PieceData::Inline { buf, len, enc } => Some((&buf[..usize::from(*len)], *enc)),
            PieceData::Chunks(chunks) => match &**chunks {
                [chunk] => chunk.unindexed_bytes().map(|bytes| (bytes, chunk.enc)),
                _ => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CHUNK_BYTES;

    fn lines(n: usize) -> Vec<u8> {
        (0..n).flat_map(|i| format!("line {i} {}\n", "x".repeat(i % 37)).into_bytes()).collect()
    }

    /// A filter's deletions forward, then undo's reinsertions backward,
    /// with a snapshot held across each: the text comes back, the
    /// snapshots never change, and the tree stays shallow.
    #[test]
    fn undo_reinsertions_land_in_their_chunks() {
        let whole = lines(20_000);
        let mut text = Text::new(&Piece::from_bytes(whole.clone(), true), true);
        let mut gone = Vec::new();
        let mut at = 0;
        while let Some(nl) = whole[at..].iter().position(|&b| b == b'\n') {
            let end = at + nl + 1;
            if (at / 7) % 5 == 0 {
                let cut = at - gone.iter().map(|(_, p): &(usize, Piece)| p.len()).sum::<usize>();
                gone.push((cut, text.remove(cut..cut + (end - at), true).expect("kept")));
            }
            at = end;
        }
        for (cut, piece) in gone.iter().rev() {
            let before = text.clone();
            let seen = before.bytes(0..before.len_bytes()).into_owned();
            text.insert(*cut, piece);
            assert_eq!(before.bytes(0..before.len_bytes()), seen.as_slice());
        }
        assert_eq!(text.bytes(0..text.len_bytes()), whole.as_slice());
        assert_eq!((text.len_chars(), text.tree.summary().newlines), (whole.len(), 20_000));
        assert!(text.depth() < 48, "depth {}: the heap order broke", text.depth());
    }

    /// Keys typed into a full chunk with a snapshot held before each: the
    /// first splits it and joins the short piece before it, the rest go
    /// into that small chunk, and no snapshot changes.
    #[test]
    fn keys_under_held_snapshots_copy_a_small_chunk() {
        let mut text = Text::new(&Piece::from_bytes(vec![b'a'; CHUNK_BYTES], true), true);
        let mut held = Vec::new();
        for i in 0..100 {
            held.push(text.clone());
            text.insert(100 + i, &Piece::internal(b"k").expect("held"));
        }
        assert_eq!(text.tree.count(), 2, "one split, the keys joined to the piece before them");
        assert_eq!(&text.bytes(98..202)[..], [&b"aa"[..], &[b'k'; 100], b"aa"].concat().as_slice());
        assert!(held.iter().enumerate().all(|(i, t)| t.len_bytes() == CHUNK_BYTES + i));
    }

    #[test]
    fn multibyte_and_raw_inserts_keep_their_metrics() {
        let mut text = Text::new(&Piece::internal("aé\nb".as_bytes()).expect("held"), true);
        text.insert(1, &Piece::internal("ü\n".as_bytes()).expect("held"));
        assert_eq!(text.bytes(0..text.len_bytes()), "aü\né\nb".as_bytes());
        assert_eq!((text.len_chars(), text.tree.summary().newlines), (6, 2));
        assert_eq!((text.char_of_byte(3), text.byte_of_char(4)), (2, 6));
        let mut raw = Text::new(&Piece::raw_multibyte(b"ab\xff"), true);
        raw.insert(1, &Piece::raw_multibyte(b"\xfe"));
        assert_eq!((raw.len_chars(), raw.len_bytes()), (4, 6));
        assert_eq!(raw.code_at(1), Text::new(&Piece::raw_multibyte(b"\xfe"), true).code_at(0));
    }
}
