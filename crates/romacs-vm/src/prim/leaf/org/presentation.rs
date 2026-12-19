//! Lisp records for the display spans `romacs-org--fontify-region` reports
//! when its FLAGS ask for presentation (bit 256).
#![forbid(unsafe_code)]

use super::fontify::slice_bytes;
use super::{POLL_STRIDE, R};
use crate::Value;
use crate::buffer::bulk_runs::ByteCharMapper;
use crate::org::PresentationSpan;
use crate::prim::{Fault, Leaf};

/// A [`PresentationSpan`] in 1-based character positions, its names copied.
pub(super) enum MappedSpan {
    Block { name: Vec<u8>, lang: Option<Vec<u8>>, pos: [i64; 5] },
    Info { key: Vec<u8>, pos: [i64; 2] },
    Properties { pos: [i64; 3] },
}

/// Map `spans` from one chunk, skipping any a previous chunk reported:
/// spans arrive in ascending order of [`PresentationSpan::begin`].
pub(super) fn collect_spans(
    slice: &[u8],
    base: usize,
    spans: &[PresentationSpan],
    mapper: &mut ByteCharMapper<'_>,
    last_begin: &mut Option<usize>,
    out: &mut Vec<MappedSpan>,
) {
    for span in spans {
        if last_begin.is_some_and(|last| span.begin() <= last) {
            continue;
        }
        *last_begin = Some(span.begin());
        let mut at = |b: usize| mapper.char_of_byte(b);
        out.push(match span {
            PresentationSpan::Block { name, begin, head_end, lang, body, close, end } => MappedSpan::Block {
                name: slice_bytes(slice, base, name).to_ascii_lowercase(),
                lang: lang.as_ref().map(|l| slice_bytes(slice, base, l).to_vec()),
                pos: [at(*begin), at(*head_end), at(*body), at(*close), at(*end)],
            },
            PresentationSpan::Info { key, hash, value } => MappedSpan::Info {
                key: slice_bytes(slice, base, key).to_ascii_lowercase(),
                pos: [at(*hash), at(*value)],
            },
            PresentationSpan::Properties { open, line_end } => MappedSpan::Properties {
                pos: [at(open.start), at(open.end), at(*line_end)],
            },
        });
    }
}

impl Leaf<'_> {
    /// Cons the records for `spans` in order onto `tail`:
    /// `(:block TYPE BEG HEAD-END LANG BODY CLOSE END)`,
    /// `(:info KEY HASH VALUE)` and `(:properties BEG END LINE-END)`.
    pub(super) fn org_presentation_records(&mut self, spans: Vec<MappedSpan>, tail: Value) -> R<Value> {
        let mut list = tail;
        for (idx, span) in spans.into_iter().rev().enumerate() {
            if idx != 0 && idx.is_multiple_of(POLL_STRIDE) {
                self.vm.native_poll()?;
            }
            let record = match span {
                MappedSpan::Block { name, lang, pos: [beg, head, body, close, end] } => {
                    let kind = self.intern(":block");
                    let name = self.make_string(name, true);
                    let lang = lang.map_or(Value::NIL, |l| self.make_string(l, true));
                    let [beg, head, body, close, end] = int_values([beg, head, body, close, end])?;
                    self.list(&[kind, name, beg, head, lang, body, close, end])
                }
                MappedSpan::Info { key, pos } => {
                    let kind = self.intern(":info");
                    let key = self.make_string(key, true);
                    let [hash, value] = int_values(pos)?;
                    self.list(&[kind, key, hash, value])
                }
                MappedSpan::Properties { pos } => {
                    let kind = self.intern(":properties");
                    let [beg, end, line_end] = int_values(pos)?;
                    self.list(&[kind, beg, end, line_end])
                }
            };
            list = self.cons(record, list);
        }
        Ok(list)
    }
}

fn int_values<const N: usize>(pos: [i64; N]) -> R<[Value; N]> {
    let mut out = [Value::NIL; N];
    for (dst, n) in out.iter_mut().zip(pos) {
        *dst = Value::integer(n).map_err(Fault::Error)?;
    }
    Ok(out)
}
