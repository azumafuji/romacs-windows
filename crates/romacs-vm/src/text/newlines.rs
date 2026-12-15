//! Forward and backward newline scans on bytes and stored text.
use super::TextBody;

/// Newline scans of text read where it lies, a slice or a buffer's store:
/// a newline byte is never part of another character.
pub(crate) trait Newlines {
    /// The first newline in FROM..TO.
    fn next_newline(&self, from: usize, to: usize) -> Option<usize>;
    /// The last newline in TO..FROM.
    fn previous_newline(&self, from: usize, to: usize) -> Option<usize>;
    /// Up to COUNT newlines of FROM..TO, from FROM on (GNU `find_newline`).
    fn newlines_after(&self, from: usize, to: usize, count: usize) -> Found;
    /// Up to COUNT newlines of TO..FROM, from FROM back.
    fn newlines_before(&self, from: usize, to: usize, count: usize) -> Found;
}

/// A search for newlines: how many it found and where the last of them is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) count: usize,
    pub(crate) last: Option<usize>,
}

/// N lines of motion, either way, as the newlines to find.
pub(crate) fn newline_count(n: i64) -> usize {
    usize::try_from(n.unsigned_abs()).unwrap_or(usize::MAX)
}

impl Found {
    /// How many it found, as lines.
    pub(crate) fn lines(self) -> i64 {
        i64::try_from(self.count).unwrap_or(i64::MAX)
    }
    fn forward(self, bytes: &[u8], base: usize, count: usize) -> Self {
        let (mut found, mut at) = (self, base);
        for block in bytes.chunks(NEWLINE_BLOCK) {
            let wanted = count - found.count;
            if wanted == 0 { break; }
            let (here, last) = if wanted <= FEW_NEWLINES {
                match few(memchr::memchr_iter(b'\n', block), wanted) {
                    Ok(i) => return Found { count, last: Some(at + i) },
                    Err(seen) => seen,
                }
            } else {
                (newlines_in(block), None)
            };
            if here >= wanted {
                let i = memchr::memchr_iter(b'\n', block).nth(wanted - 1).unwrap_or(0);
                return Found { count, last: Some(at + i) };
            }
            if here > 0 {
                found = Found {
                    count: found.count + here,
                    last: last.or_else(|| memchr::memrchr(b'\n', block)).map(|i| at + i),
                };
            }
            at += block.len();
        }
        found
    }
    fn backward(self, bytes: &[u8], base: usize, count: usize) -> Self {
        let (mut found, mut end) = (self, base + bytes.len());
        for block in bytes.rchunks(NEWLINE_BLOCK) {
            let wanted = count - found.count;
            if wanted == 0 { break; }
            let at = end - block.len();
            let (here, last) = if wanted <= FEW_NEWLINES {
                match few(memchr::memrchr_iter(b'\n', block), wanted) {
                    Ok(i) => return Found { count, last: Some(at + i) },
                    Err(seen) => seen,
                }
            } else {
                (newlines_in(block), None)
            };
            if here >= wanted {
                let i = memchr::memrchr_iter(b'\n', block).nth(wanted - 1).unwrap_or(0);
                return Found { count, last: Some(at + i) };
            }
            if here > 0 {
                found = Found {
                    count: found.count + here,
                    last: last.or_else(|| memchr::memchr(b'\n', block)).map(|i| at + i),
                };
            }
            end = at;
        }
        found
    }
}

const NEWLINE_BLOCK: usize = 1024;
const FEW_NEWLINES: usize = 8;

fn few(newlines: impl Iterator<Item = usize>, wanted: usize) -> std::result::Result<usize, (usize, Option<usize>)> {
    let (mut seen, mut last) = (0, None);
    for i in newlines {
        seen += 1;
        if seen == wanted { return Ok(i); }
        last = Some(i);
    }
    Err((seen, last))
}

fn newlines_in(bytes: &[u8]) -> usize {
    memchr::memchr_iter(b'\n', bytes).count()
}

impl Newlines for [u8] {
    fn next_newline(&self, from: usize, to: usize) -> Option<usize> {
        memchr::memchr(b'\n', &self[from..to]).map(|i| from + i)
    }
    fn previous_newline(&self, from: usize, to: usize) -> Option<usize> {
        memchr::memrchr(b'\n', &self[to..from]).map(|i| to + i)
    }
    fn newlines_after(&self, from: usize, to: usize, count: usize) -> Found {
        Found::default().forward(&self[from..to], from, count)
    }
    fn newlines_before(&self, from: usize, to: usize, count: usize) -> Found {
        Found::default().backward(&self[to..from], to, count)
    }
}
impl Newlines for Vec<u8> {
    fn next_newline(&self, from: usize, to: usize) -> Option<usize> {
        self.as_slice().next_newline(from, to)
    }
    fn previous_newline(&self, from: usize, to: usize) -> Option<usize> {
        self.as_slice().previous_newline(from, to)
    }
    fn newlines_after(&self, from: usize, to: usize, count: usize) -> Found {
        self.as_slice().newlines_after(from, to, count)
    }
    fn newlines_before(&self, from: usize, to: usize, count: usize) -> Found {
        self.as_slice().newlines_before(from, to, count)
    }
}
impl Newlines for romacs_store::Text {
    fn next_newline(&self, from: usize, to: usize) -> Option<usize> {
        self.newline_after(from, to)
    }
    fn previous_newline(&self, from: usize, to: usize) -> Option<usize> {
        self.newline_before(from, to)
    }
    fn newlines_after(&self, from: usize, to: usize, count: usize) -> Found {
        let len = self.len_bytes();
        let to = to.min(len);
        if count == 0 || from >= to {
            return Found::default();
        }
        if count <= 4 {
            return scan_newlines_forward_small(self, from, to, count);
        }
        let l0 = self.line_of_byte(from);
        let l1 = self.line_of_byte(to);
        let taken = (l1 - l0).min(count);
        if taken == 0 {
            return Found::default();
        }
        Found {
            count: taken,
            last: Some(self.byte_of_line(l0 + taken) - 1),
        }
    }
    fn newlines_before(&self, from: usize, to: usize, count: usize) -> Found {
        let from = from.min(self.len_bytes());
        if count == 0 || from <= to {
            return Found::default();
        }
        if count <= 4 {
            return scan_newlines_backward_small(self, from, to, count);
        }
        let l0 = self.line_of_byte(to);
        let l1 = self.line_of_byte(from);
        let taken = (l1 - l0).min(count);
        if taken == 0 {
            return Found::default();
        }
        Found {
            count: taken,
            last: Some(self.byte_of_line(l1 - taken + 1) - 1),
        }
    }
}

fn scan_newlines_forward_small(
    text: &romacs_store::Text,
    mut pos: usize,
    to: usize,
    count: usize,
) -> Found {
    let mut found = Found::default();
    while found.count < count {
        let Some(nl) = text.newline_after(pos, to) else {
            break;
        };
        found.count += 1;
        found.last = Some(nl);
        pos = nl + 1;
    }
    found
}

fn scan_newlines_backward_small(
    text: &romacs_store::Text,
    mut pos: usize,
    to: usize,
    count: usize,
) -> Found {
    let mut found = Found::default();
    while found.count < count {
        let Some(nl) = text.newline_before(pos, to) else {
            break;
        };
        found.count += 1;
        found.last = Some(nl);
        pos = nl;
    }
    found
}
impl Newlines for TextBody {
    fn next_newline(&self, from: usize, to: usize) -> Option<usize> {
        self.store.text().next_newline(from, to)
    }
    fn previous_newline(&self, from: usize, to: usize) -> Option<usize> {
        self.store.text().previous_newline(from, to)
    }
    fn newlines_after(&self, from: usize, to: usize, count: usize) -> Found {
        self.store.text().newlines_after(from, to, count)
    }
    fn newlines_before(&self, from: usize, to: usize, count: usize) -> Found {
        self.store.text().newlines_before(from, to, count)
    }
}
