//! Per-chunk coordinate index. A table counts internal lead bytes or raw
//! high octets at fixed physical offsets. Splits share it, changing only
//! the count to subtract from the original prefix sums.
use super::{BLOCK_BYTES, CHUNK_BYTES, Chunk, Encoding};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Blocks {
    sums: Arc<[u16]>,
    origin: u16,
    base: u16,
}

impl Blocks {
    pub(super) fn after(&self, skipped: usize) -> Self {
        Self {
            base: self.base.saturating_add(block_metric(skipped)),
            ..self.clone()
        }
    }
}

#[inline]
fn sum_u8_64(lanes: [u8; 64]) -> usize {
    let mut s = [0u16; 16];
    for i in 0..16 {
        s[i] = u16::from(lanes[i])
            + u16::from(lanes[i + 16])
            + u16::from(lanes[i + 32])
            + u16::from(lanes[i + 48]);
    }
    s.into_iter().map(usize::from).sum()
}

#[inline]
fn count_lanes_64(lanes: &[[u8; 64]], pred: &impl Fn(u8) -> bool) -> (usize, usize) {
    let (mut h, mut n) = ([0u8; 64], [0u8; 64]);
    let (quads, tail) = lanes.as_chunks::<4>();
    for quad in quads {
        for lane in quad {
            for i in 0..64 {
                h[i] += u8::from(pred(lane[i]));
                n[i] += u8::from(lane[i] == b'\n');
            }
        }
    }
    for lane in tail {
        for i in 0..64 {
            h[i] += u8::from(pred(lane[i]));
            n[i] += u8::from(lane[i] == b'\n');
        }
    }
    (sum_u8_64(h), sum_u8_64(n))
}

#[inline]
fn count_with_nl(bytes: &[u8], pred: impl Fn(u8) -> bool) -> (usize, usize) {
    let (mut hit, mut nl) = (0usize, 0usize);
    let (chunks, rem) = bytes.as_chunks::<64>();
    for group in chunks.chunks(252) {
        let (h, n) = count_lanes_64(group, &pred);
        hit += h;
        nl += n;
    }
    for &b in rem {
        hit += usize::from(pred(b));
        nl += usize::from(b == b'\n');
    }
    (hit, nl)
}

#[expect(clippy::cast_possible_truncation, reason = "Chunk metrics count at most one hit per raw byte")]
fn block_metric(n: usize) -> u16 {
    const { assert!(CHUNK_BYTES <= u16::MAX as usize) }
    debug_assert!(n <= CHUNK_BYTES);
    n as u16
}

#[inline]
pub(super) fn count_with_nl_blocks(
    bytes: &[u8],
    start: usize,
    enc: Encoding,
) -> (usize, usize, Option<Blocks>) {
    let want_blocks = !matches!(enc, Encoding::Raw { multibyte: false });
    let invert = matches!(enc, Encoding::Internal { .. });
    let threshold = if invert { -64 } else { 0 };
    let pred = |b: u8| b.cast_signed() < threshold;
    if !want_blocks || bytes.len() <= BLOCK_BYTES {
        let (hit, nl) = count_with_nl(bytes, pred);
        let metric = if invert { bytes.len() - hit } else { hit };
        return (metric, nl, None);
    }
    let (mut metric, mut nl) = (0usize, 0usize);
    let mut blocks = Vec::with_capacity(bytes.len() / BLOCK_BYTES + 1);
    blocks.push(0u16);
    let (full, rem) = bytes.as_chunks::<BLOCK_BYTES>();
    for block in full {
        let (lanes, _) = block.as_chunks::<64>();
        let (h, n) = count_lanes_64(lanes, &pred);
        metric += if invert { BLOCK_BYTES - h } else { h };
        nl += n;
        blocks.push(block_metric(metric));
    }
    let (rh, rn) = count_with_nl(rem, pred);
    metric += if invert { rem.len() - rh } else { rh };
    nl += rn;
    let trivial = if invert { metric == bytes.len() } else { metric == 0 };
    let index = (!trivial).then(|| Blocks {
        sums: Arc::from(blocks),
        origin: block_metric(start),
        base: 0,
    });
    (metric, nl, index)
}

#[inline]
fn count_pred(bytes: &[u8], pred: impl Fn(u8) -> bool) -> usize {
    bytes.iter().filter(|&&b| pred(b)).count()
}

pub(crate) fn count_raw_metrics(bytes: &[u8]) -> (usize, usize) {
    count_with_nl(bytes, |b| b.cast_signed() < 0)
}

pub(crate) fn count_internal_metrics(bytes: &[u8]) -> (usize, usize) {
    let (cont, nl) = count_with_nl(bytes, |b| b.cast_signed() < -64);
    (bytes.len() - cont, nl)
}

/// From a cached position or indexed edge, return the physical byte holding
/// TARGET, whether it starts there, and the number of octets inspected.
#[inline]
pub(crate) fn walk_raw_bytes(bytes: &[u8], mut g: usize, mut r: usize, target: usize) -> (usize, bool, usize) {
    let start_r = r;
    while g < target && r < bytes.len() {
        let w = 1 + usize::from(bytes[r] >= 0x80);
        if g + w > target { return (r, false, r - start_r + 1); }
        (g, r) = (g + w, r + 1);
    }
    while g > target && r > 0 {
        r -= 1;
        g -= 1 + usize::from(bytes[r] >= 0x80);
        if g < target { return (r, false, start_r - r); }
    }
    (r, g == target, r.abs_diff(start_r))
}

#[derive(Clone, Copy)]
enum Axis {
    Raw,
    Char,
    Gnu,
}

impl Chunk {
    fn total_metric(&self) -> usize {
        if self.is_expanded_raw() {
            self.high_bytes
        } else {
            self.chars
        }
    }

    /// The physical offsets and cumulative metrics at the edges of the
    /// containing block. Only the two outside edges can be partial blocks.
    fn bracket(&self, target: usize, axis: Axis) -> ((usize, usize), (usize, usize)) {
        let end = (self.raw_len(), self.total_metric());
        let Some(blocks) = &self.blocks else {
            return ((0, 0), end);
        };
        let start = self.start - usize::from(blocks.origin);
        let first = start / BLOCK_BYTES;
        let last = (start + self.raw_len()).div_ceil(BLOCK_BYTES);
        let edge = |i: usize| {
            if i == first { return (0, 0); }
            if i == last { return end; }
            (i * BLOCK_BYTES - start, usize::from(blocks.sums[i] - blocks.base))
        };
        if matches!(axis, Axis::Raw) {
            let i = (start + target) / BLOCK_BYTES;
            return (edge(i), edge(i + 1));
        }
        let (mut lo, mut hi) = (first, last);
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            let (raw, metric) = edge(mid);
            let pos = if matches!(axis, Axis::Gnu) { raw + metric } else { metric };
            if pos <= target { lo = mid; } else { hi = mid; }
        }
        (edge(lo), edge(hi))
    }

    /// Cumulative chunk metric (lead bytes for `Internal`, high bytes for
    /// expanded `Raw`) before raw offset `r`, scanning at most `BLOCK_BYTES / 2`.
    pub(super) fn metric_at_raw(&self, r: usize) -> (usize, usize) {
        let r = r.min(self.raw_len());
        if r == 0 {
            return (0, 0);
        }
        if r == self.raw_len() {
            return (self.total_metric(), 0);
        }
        let ((lo_r, lo_m), (hi_r, hi_m)) = self.bracket(r, Axis::Raw);
        let bytes = self.raw_slice();
        let expanded = self.is_expanded_raw();
        let pred = |b: u8| if expanded { b >= 0x80 } else { (b & 0xC0) != 0x80 };
        if r - lo_r <= hi_r - r {
            let d = r - lo_r;
            (lo_m + count_pred(&bytes[lo_r..r], pred), d)
        } else {
            let d = hi_r - r;
            (hi_m - count_pred(&bytes[r..hi_r], pred), d)
        }
    }

    pub(crate) fn raw_multibyte_pos(&self, local: usize) -> (usize, bool) {
        let (idx, ok, _) = self.raw_multibyte_pos_work(local);
        (idx, ok)
    }

    /// Locate GNU offset `local` inside an expanded raw chunk, scanning from
    /// the nearer block boundary.
    pub(crate) fn raw_multibyte_pos_work(&self, local: usize) -> (usize, bool, usize) {
        if local == 0 {
            return (0, true, 0);
        }
        if local >= self.gnu_len() {
            return (self.raw_len(), local == self.gnu_len(), 0);
        }
        let ((lo, left_high), (hi, right_high)) = self.bracket(local, Axis::Gnu);
        let (left, right) = (lo + left_high, hi + right_high);
        let (gnu, raw) = if local - left <= right - local {
            (left, lo)
        } else {
            (right, hi)
        };
        walk_raw_bytes(self.raw_slice(), gnu, raw, local)
    }

    pub(crate) fn char_of_byte_work(&self, local: usize) -> (usize, usize) {
        let local = local.min(self.gnu_len());
        if local == self.gnu_len() {
            return (self.chars, 0);
        }
        match self.enc {
            Encoding::Internal { .. } if self.is_ascii() => (local, 0),
            Encoding::Internal { .. } => {
                let mut idx = local;
                while idx > 0 && (self.raw_slice()[idx] & 0xC0) == 0x80 {
                    idx -= 1;
                }
                self.metric_at_raw(idx)
            }
            Encoding::Raw { multibyte: false } => (local, 0),
            Encoding::Raw { multibyte: true } => {
                let (idx, _, scanned) = self.raw_multibyte_pos_work(local);
                (idx, scanned)
            }
        }
    }

    pub(crate) fn byte_of_char_work(&self, c: usize) -> (usize, usize) {
        if c == 0 {
            return (0, 0);
        }
        if c >= self.chars {
            return (self.gnu_len(), 0);
        }
        match self.enc {
            Encoding::Raw { multibyte: false } => (c, 0),
            Encoding::Raw { multibyte: true } => {
                let (high, scanned) = self.metric_at_raw(c);
                (c + high, scanned)
            }
            Encoding::Internal { .. } if self.is_ascii() => (c, 0),
            Encoding::Internal { .. } => self.internal_byte_of_char_work(c),
        }
    }

    fn internal_byte_of_char_work(&self, c: usize) -> (usize, usize) {
        let ((lo_r, lo_c), (hi_r, hi_c)) = self.bracket(c, Axis::Char);
        let bytes = self.raw_slice();
        if c - lo_c <= hi_c - c {
            let mut seen = lo_c;
            for (offset, &b) in bytes[lo_r..hi_r].iter().enumerate() {
                if (b & 0xC0) != 0x80 {
                    if seen == c {
                        return (lo_r + offset, offset + 1);
                    }
                    seen += 1;
                }
            }
            (hi_r, hi_r - lo_r)
        } else {
            let mut rem = hi_c - c;
            let mut i = hi_r;
            while i > lo_r {
                i -= 1;
                if (bytes[i] & 0xC0) != 0x80 {
                    rem -= 1;
                    if rem == 0 {
                        return (i, hi_r - i);
                    }
                }
            }
            (lo_r, hi_r - lo_r)
        }
    }

}
