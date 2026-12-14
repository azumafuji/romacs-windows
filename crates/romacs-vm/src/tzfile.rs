//! `TZif` zone files as glibc's tzfile.c uses them: the transition table,
//! and the POSIX footer for times after it.
use crate::posix_tz::{Local, PosixTz};

#[derive(Clone, Copy, Debug)]
struct Type { offset: i64, dst: bool, name: usize }

#[derive(Clone, Debug)]
pub(crate) struct TzFile {
    transitions: Vec<i64>,
    indices: Vec<usize>,
    types: Vec<Type>,
    names: Vec<u8>,
    footer: Option<PosixTz>,
}

fn be(bytes: &[u8], at: usize, width: usize) -> Option<i64> {
    let b = bytes.get(at..)?.get(..width)?;
    Some(if width == 8 { i64::from_be_bytes(b.try_into().ok()?) } else { i64::from(i32::from_be_bytes(b.try_into().ok()?)) })
}

/// The six unsigned `TZif` counters in header order: UT, standard,
/// leaps, transition times, local time types and abbreviation bytes.
fn counts(bytes: &[u8]) -> Option<[usize; 6]> {
    let header = bytes.get(..44)?;
    if &header[..4] != b"TZif" { return None; }
    let mut result = [0; 6];
    for (count, word) in result.iter_mut().zip(header[20..].as_chunks::<4>().0) {
        *count = usize::try_from(u32::from_be_bytes(*word)).ok()?;
    }
    Some(result)
}

impl TzFile {
    /// The version 2+ body when present, else version 1. None for a file
    /// this reader does not take: not `TZif`, truncated, or with leap seconds
    /// (whose timescale it would misread).
    pub(crate) fn parse(bytes: &[u8]) -> Option<TzFile> {
        let size = |c: [usize; 6], width: usize| -> Option<usize> {
            c[3].checked_mul(width + 1)?.checked_add(c[4].checked_mul(6)?)?.checked_add(c[5])?
                .checked_add(c[2].checked_mul(width + 4)?)?.checked_add(c[1])?.checked_add(c[0])
        };
        let first = counts(bytes)?;
        let (start, width, c) = if matches!(bytes.get(4), Some(b'2' | b'3' | b'4')) {
            let second = 44usize.checked_add(size(first, 4)?)?;
            (second.checked_add(44)?, 8, counts(bytes.get(second..)?)?)
        } else {
            (44, 4, first)
        };
        let [_, _, leaps, times, types, chars] = c;
        if leaps != 0 || types == 0 { return None; }
        let end = start.checked_add(size(c, width)?)?;
        bytes.get(..end)?;
        let transitions = (0..times).map(|i| be(bytes, start + i * width, width)).collect::<Option<Vec<_>>>()?;
        let indices: Vec<usize> = bytes[start + times * width..start + times * (width + 1)].iter().map(|&b| usize::from(b)).collect();
        if indices.iter().any(|&i| i >= types) { return None; }
        let info = start + times * (width + 1);
        let (records, abbreviations) = bytes[info..end].split_at(types * 6);
        let names = abbreviations[..chars].to_vec();
        let types = records.chunks_exact(6).map(|row| {
            Some(Type { offset: be(row, 0, 4)?, dst: row[4] != 0, name: usize::from(row[5]) })
        }).collect::<Option<Vec<_>>>()?;
        let footer = if width == 8 {
            std::str::from_utf8(&bytes[end..]).ok().map(|s| s.trim_matches('\n'))
                .filter(|s| !s.is_empty()).map(PosixTz::parse)
        } else { None };
        Some(TzFile { transitions, indices, types, names, footer })
    }

    fn local(&self, t: &Type) -> Option<Local> {
        let tail = self.names.get(t.name..)?;
        let name = &tail[..tail.iter().position(|&b| b == 0)?];
        Some(Local { name: String::from_utf8_lossy(name).into_owned(), offset: t.offset, dst: t.dst })
    }

    /// `__tzfile_compute`: the zone at UTC time T. Before the first transition
    /// it is the first standard type; from the last one on, the footer rule.
    pub(crate) fn at(&self, t: i64) -> Option<Local> {
        if self.transitions.is_empty() || t < self.transitions[0] {
            let first = self.types.iter().find(|ty| !ty.dst).unwrap_or(&self.types[0]);
            return self.local(first);
        }
        if t >= *self.transitions.last()? && let Some(footer) = &self.footer {
            return Some(footer.at(t));
        }
        let i = self.transitions.partition_point(|&x| x <= t) - 1;
        self.local(&self.types[self.indices[i]])
    }
}

#[test]
fn signed_offsets_and_unsigned_header_counts() {
    let mut bytes = vec![0; 44];
    bytes[..4].copy_from_slice(b"TZif");
    bytes[39] = 1;
    bytes[43] = 4;
    bytes.extend((-3600_i32).to_be_bytes());
    bytes.extend(b"\0\0STD\0");
    let at = |data: &[u8]| TzFile::parse(data).and_then(|tz| tz.at(0));
    assert_eq!(at(&bytes), Some(Local { offset: -3600, name: "STD".into(), dst: false }));
    assert_eq!(at(&bytes[..bytes.len() - 1]), None);
    bytes[28] = 1;
    assert_eq!(at(&bytes), None);
    bytes[28] = 0;
    bytes[32] = 0x80;
    assert_eq!(at(&bytes), None);
    bytes[4] = b'2';
    assert_eq!(at(&bytes), None);
}
