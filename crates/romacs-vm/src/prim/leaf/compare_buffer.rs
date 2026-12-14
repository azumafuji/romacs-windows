//! Compare equal byte runs without copying either buffer. Decode only a
//! differing character, mixed encodings or a chunk with expanded raw bytes.
use super::{Fault, Leaf, Value, completion::canonical};
use crate::{char_table::TableReader, coordinates::CharOffset};
use romacs_store::text::Cursor;
use std::cmp::Ordering;

/// Bytes (or decoded characters) per native quit poll.
const CHUNK: usize = 1 << 12;

struct Span {
    buffer: Value,
    at: usize,
    end: usize,
    start_char: CharOffset,
    chars: usize,
    multibyte: bool,
}

impl Span {
    fn read(cx: &mut Leaf<'_>, [buffer, start, end]: [Value; 3]) -> Result<Self, Fault> {
        let buffer = if buffer == Value::NIL {
            cx.current_buffer()?
        } else {
            let found = cx.lifecycle_get(buffer)?;
            if found == Value::NIL {
                return Err(Fault::Error(match cx.vm.str_view(buffer) {
                    Some(_) => format!("No buffer named {}", cx.string_text(buffer)?),
                    None => "Invalid buffer argument".into(),
                }));
            }
            if !cx.lifecycle_live_p(found) { return Err(Fault::Error("Selecting deleted buffer".into())); }
            found
        };
        let text = cx.vm.text(buffer).map_err(Fault::Error)?;
        let (begv, zv) = text.bounds().map_err(Fault::Error)?;
        let a = if start == Value::NIL { begv } else { cx.fix_position(start)? };
        let b = if end == Value::NIL { zv } else { cx.fix_position(end)? };
        let (a, b) = (a.min(b), a.max(b));
        let bad = || Fault::Range(start, end);
        if a < begv || b > zv { return Err(bad()); }
        let start_char = CharOffset::from_position(a).ok_or_else(bad)?;
        let chars = usize::try_from(b - a).map_err(|_| bad())?;
        let at = text.byte_of_char(start_char).map_err(Fault::Error)?.0;
        let end = text.byte_of_position(b).map_err(Fault::Error)?.0;
        Ok(Self { buffer, at, end, start_char, chars, multibyte: text.multibyte() })
    }

    fn bytes<'a>(&self, cursor: &mut Cursor<'a>) -> Option<&'a [u8]> {
        let (chunk, base) = cursor.internal_bytes_at(self.at)?;
        Some(&chunk[self.at - base..(self.end - base).min(chunk.len())])
    }

    fn code(&self, cursor: &mut Cursor<'_>) -> Result<(u32, usize), Fault> {
        let (code, width) = cursor.char_at(self.at).ok_or_else(|| Fault::Error("invalid buffer position".into()))?;
        let raw = !self.multibyte && code >= 0x80;
        Ok((if raw { code + crate::lstring::BYTE8_OFFSET } else { code }, width))
    }
}

/// A byte limit or the first mismatching byte can fall inside a character.
/// Leave that whole character for the next step.
#[inline]
fn equal_bytes(a: &[u8], b: &[u8], budget: usize, multibyte: bool) -> usize {
    let len = a.len().min(b.len()).min(budget);
    let mut n = if a[..len] == b[..len] {
        len
    } else {
        a[..len].iter().zip(b).position(|(x, y)| x != y).unwrap_or(len)
    };
    if multibyte {
        while n > 0 && n < a.len() && (a[n] & 0xC0) == 0x80 { n -= 1; }
    }
    n
}

/// GNU signs the one-based position of the first mismatch by the ordering.
fn difference(order: Ordering, offset: usize) -> Value {
    Value::expect_fixnum(match order {
        Ordering::Less => -CharOffset(offset).position(),
        Ordering::Greater => CharOffset(offset).position(),
        Ordering::Equal => 0,
    })
}

enum Fold<T> {
    Exact,
    Pending,
    Canon { table: T, native: bool },
}

pub(crate) struct Comparison {
    left: Span,
    right: Span,
    fold: Fold<Value>,
}

impl Leaf<'_> {
    pub(crate) fn substring_comparison(&mut self, left: [Value; 3], right: [Value; 3]) -> Result<Comparison, Fault> {
        let symbol = self.intern("case-fold-search");
        let fold = if self.variable_value(symbol)?.is_some_and(|v| v != Value::NIL) { Fold::Pending } else { Fold::Exact };
        Ok(Comparison { left: Span::read(self, left)?, right: Span::read(self, right)?, fold })
    }
}

enum Step {
    Equal(usize),
    Order(Ordering),
    NeedCanon,
}

impl Comparison {
    /// Advance over a common run or one character. A mismatch leaves the
    /// offsets on the differing pair, including when a table must be built.
    #[inline]
    fn step(
        &mut self, a: &mut Cursor<'_>, b: &mut Cursor<'_>,
        fold: &Fold<TableReader<'_>>, budget: usize,
    ) -> Result<Step, Fault> {
        let (left, right) = (&mut self.left, &mut self.right);
        if left.multibyte == right.multibyte
            && let (Some(x), Some(y)) = (left.bytes(a), right.bytes(b))
        {
            let n = equal_bytes(x, y, budget, left.multibyte);
            if n > 0 {
                left.at += n;
                right.at += n;
                return Ok(Step::Equal(n));
            }
        }
        let (mut x, dx) = left.code(a)?;
        let (mut y, dy) = right.code(b)?;
        if x != y {
            match fold {
                Fold::Pending => return Ok(Step::NeedCanon),
                Fold::Canon { table, native } => {
                    x = canonical(x, table.get(x).map_err(Fault::Error)?, *native);
                    y = canonical(y, table.get(y).map_err(Fault::Error)?, *native);
                }
                Fold::Exact => {}
            }
            if x != y { return Ok(Step::Order(x.cmp(&y))); }
        }
        left.at += dx;
        right.at += dy;
        Ok(Step::Equal(1))
    }

    /// Equal runs do not need a canon table. Build it on the first mismatch,
    /// then reacquire both cursors without advancing past that character.
    pub(crate) fn next_chunk(&mut self, cx: &mut Leaf<'_>) -> Result<Option<Value>, Fault> {
        let mut budget = CHUNK;
        loop {
            let first = cx.vm.text(self.left.buffer).map_err(Fault::Error)?.store_text();
            let second = cx.vm.text(self.right.buffer).map_err(Fault::Error)?.store_text();
            let (mut a, mut b) = (first.cursor(), second.cursor());
            let fold = match self.fold {
                Fold::Canon { table, native } => Fold::Canon { table: cx.vm.char_table_reader(table), native },
                Fold::Exact => Fold::Exact,
                Fold::Pending => Fold::Pending,
            };
            while self.left.at < self.left.end && self.right.at < self.right.end && budget > 0 {
                match self.step(&mut a, &mut b, &fold, budget)? {
                    Step::Equal(n) => budget -= n,
                    Step::NeedCanon => break,
                    Step::Order(order) => {
                        let offset = first.char_of_byte(self.left.at) - self.left.start_char.0;
                        return Ok(Some(difference(order, offset)));
                    }
                }
            }
            if self.left.at == self.left.end || self.right.at == self.right.end {
                let (x, y) = (self.left.chars, self.right.chars);
                return Ok(Some(difference(x.cmp(&y), x.min(y))));
            }
            if budget == 0 { return Ok(None); }
            let table = cx.completion_case_canon()?;
            cx.vm.flatten_table(table);
            self.fold = Fold::Canon { table, native: cx.native_case_mapping(table, 2) };
        }
    }
}
