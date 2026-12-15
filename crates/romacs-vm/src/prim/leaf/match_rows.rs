//! The rows a filter keeps, for `romacs-match-rows` (`prims/insert_rows.rs`):
//! fzf's extended search in its exact mode, over a row's cells as a line.
use super::completion::CaseFold;
use super::insert_rows::ROWS_A_POLL;
use super::{Fault, Leaf, Value};
use romacs_core::fzf::{self, Corpus, Mode, Scratch, Word};

type R<T> = std::result::Result<T, Fault>;

/// Decimal digits of N in BUFFER.
fn decimal(n: i64, buffer: &mut Vec<u8>) {
    use std::io::Write as _;
    buffer.clear();
    // A vector takes whatever is written.
    let _ = write!(buffer, "{n}");
}

impl Leaf<'_> {
    /// The rows of ROWS, COUNT of them from START, whose CELLS (their
    /// indices) QUERY matches.  A press quits.
    pub(crate) fn match_rows(&mut self, rows: Value, query: Value, cells: Value, start: usize, count: usize) -> R<Vec<Value>> {
        self.quittable(|cx| cx.matching_rows(rows, query, cells, start, count))
    }

    fn matching_rows(&mut self, rows: Value, query: Value, cells: Value, start: usize, count: usize) -> R<Vec<Value>> {
        let case_mode = self.intern("smart");
        let (query, mut fold) = self.fzf_query(query, case_mode, Mode::Exact)?;
        let cells = self.elements(cells)?.iter()
            .map(|&n| n.index_value().ok_or_else(|| Fault::Wrong("natnump", n)))
            .collect::<R<Vec<_>>>()?;
        let words = if fold.as_ref().is_none_or(CaseFold::plain_ascii) { query.ascii_words() } else { None };
        let rows: Vec<Value> = self.elements(rows)?.iter().skip(start).take(count).copied().collect();
        let (mut kept, mut corpus, mut scratch) = (vec![], Corpus::default(), Scratch::default());
        for (n, row) in rows.into_iter().enumerate() {
            if n % ROWS_A_POLL == 0 { self.native_poll()?; }
            let answer = match &words { Some(words) => self.words_in_row(words, row, &cells)?, None => None };
            let matched = if let Some(matched) = answer {
                matched
            } else {
                self.row_line(&mut corpus, &mut fold, row, &cells)?;
                fzf::match_item(&mut scratch, &query, corpus.item(0), false).is_some()
            };
            if matched {
                kept.push(row);
            }
        }
        Ok(kept)
    }

    /// Whether every word is in a cell of ROW, None when a cell is not ASCII.
    fn words_in_row(&self, words: &[Word], row: Value, cells: &[usize]) -> R<Option<bool>> {
        let row = self.elements(row)?;
        let mut digits = vec![];
        let mut left = words.len();
        let mut found = [false; 8];
        if left > found.len() {
            return Ok(None);
        }
        for &cell in cells {
            let value = row.get(cell).copied().unwrap_or(Value::NIL);
            let text = match (value.integer_value(), self.vm.str_view(value)) {
                (Some(n), _) => { decimal(n, &mut digits); &digits[..] }
                (None, Some(view)) if view.bytes().is_ascii() => view.bytes(),
                (None, None) if value == Value::NIL => continue,
                _ => return Ok(None),
            };
            for (found, word) in found.iter_mut().zip(words) {
                if !*found && word.occurs_in(text) {
                    *found = true;
                    left -= 1;
                }
            }
        }
        Ok(Some(left == 0))
    }

    /// CORPUS's one candidate: ROW's CELLS, a space between them.
    fn row_line(&mut self, corpus: &mut Corpus, fold: &mut Option<CaseFold>, row: Value, cells: &[usize]) -> R<()> {
        corpus.clear();
        let row = self.elements(row)?.into_owned();
        let ascii = |corpus: &mut Corpus, fold: &Option<CaseFold>, text: &[u8]| {
            for &b in text {
                corpus.original.push(u32::from(b));
                if let Some(fold) = fold { corpus.folded.push(fold.ascii[b as usize]); }
            }
        };
        let mut digits = vec![];
        for (i, &cell) in cells.iter().enumerate() {
            if i > 0 { ascii(corpus, fold, b" "); }
            let value = row.get(cell).copied().unwrap_or(Value::NIL);
            match value.integer_value() {
                Some(n) => { decimal(n, &mut digits); ascii(corpus, fold, &digits); }
                // A cell of another type has no text to match.
                None if self.vm.str_view(value).is_some() => self.fzf_extend(corpus, fold, value)?,
                None => {}
            }
        }
        corpus.end();
        Ok(())
    }
}
