//! GNU fns.c:272, Levenshtein distance in GNU characters or storage bytes.
//! Strips common prefix/suffix in O(min(N, M)), then runs Myers' (1999)
//! bit-parallel DP in O(N * ceil(M / 64)), vertically striped in 16-word
//! (1024-char) L1-resident tiles for arbitrarily long patterns.
use super::{Fault, Leaf, Value};

/// Words per vertical stripe (16 * 64 = 1024 pattern elements -> 32 KiB L1 table).
const STRIPE_WORDS: usize = 16;
/// Bit-word operations between quit polls.
const POLL_WORD_OPS: usize = 1 << 16;
/// Byte/character chunk size between quit polls during prefix/suffix stripping & decoding.
const POLL_PREPROCESS: usize = 64 * 1024;

fn borrowed_str<'a>(cx: &'a Leaf<'_>, val: Value) -> std::result::Result<crate::lstring::StrView<'a>, Fault> {
    cx.string_ref(val).ok_or_else(|| Fault::Wrong("stringp", val))
}

defsubr! { name = "string-distance", gnu = "fns.c:272", effect = Pure,
fn string_distance(cx, string1: Value, string2: Value; optional bytecompare: Value) {
    let (bytes_mode, empty_dist) = {
        let s1 = borrowed_str(cx, string1)?;
        let s2 = borrowed_str(cx, string2)?;
        let bytes_mode = bytecompare != Value::NIL
            || (!s1.multibyte && !s2.multibyte)
            || (s1.bytes.len() == s1.chars && s2.bytes.len() == s2.chars);
        let empty = if s1.bytes.is_empty() || s2.bytes.is_empty() {
            Some(if bytes_mode {
                s1.bytes.len().max(s2.bytes.len())
            } else {
                s1.chars.max(s2.chars)
            })
        } else {
            None
        };
        (bytes_mode, empty)
    };
    let dist = if let Some(d) = empty_dist {
        d
    } else {
        cx.quittable(|cx| {
            if bytes_mode {
                distance_bytes_entry(cx, string1, string2)
            } else {
                distance_chars_entry(cx, string1, string2)
            }
        })?
    };
    super::checked_fixnum(dist)
}}

fn distance_bytes_entry(cx: &mut Leaf<'_>, left: Value, right: Value) -> std::result::Result<usize, Fault> {
    let (off, l1, l2) = strip_affixes_u8_polled(cx, left, right)?;
    if l1 == 0 || l2 == 0 {
        return Ok(l1.max(l2));
    }
    let (pattern, pattern_len, text, text_len) = if l1 <= l2 {
        (left, l1, right, l2)
    } else {
        (right, l2, left, l1)
    };
    if pattern_len <= 64 && text_len <= POLL_WORD_OPS {
        let p = &borrowed_str(cx, pattern)?.bytes[off..off + pattern_len];
        let t = &borrowed_str(cx, text)?.bytes[off..off + text_len];
        return Ok(myers_single_u8(p, t));
    }
    myers_u8_polled(cx, off, (pattern, pattern_len), (text, text_len))
}

fn distance_chars_entry(cx: &mut Leaf<'_>, left: Value, right: Value) -> std::result::Result<usize, Fault> {
    let (m1, m2, len1, len2) = {
        let s1 = borrowed_str(cx, left)?;
        let s2 = borrowed_str(cx, right)?;
        (s1.multibyte, s2.multibyte, s1.bytes.len(), s2.bytes.len())
    };
    let (r1, r2) = if m1 && m2 {
        strip_multibyte_ranges_polled(cx, left, right)?
    } else {
        (0..len1, 0..len2)
    };
    let a = decode_chars_polled(cx, left, &r1, m1)?;
    let b = decode_chars_polled(cx, right, &r2, m2)?;
    let (off, l1, l2) = strip_affixes_u32_polled(cx, &a, &b)?;
    if l1 == 0 || l2 == 0 {
        return Ok(l1.max(l2));
    }
    let (pat, txt) = if l1 <= l2 {
        (&a[off..off + l1], &b[off..off + l2])
    } else {
        (&b[off..off + l2], &a[off..off + l1])
    };
    if pat.len() <= 64 && txt.len() <= POLL_WORD_OPS {
        return Ok(myers_single_u32(pat, txt));
    }
    myers_u32_polled(cx, pat, txt)
}

fn decode_chars_polled(
    cx: &mut Leaf<'_>,
    val: Value,
    range: &std::ops::Range<usize>,
    multibyte: bool,
) -> std::result::Result<Vec<u32>, Fault> {
    let mut out = Vec::new();
    let len = range.len();
    let est = if multibyte { len / 2 } else { len };
    out.try_reserve(est).map_err(|_| Fault::Error("Memory exhausted".into()))?;
    let mut at = range.start;
    while at < range.end {
        if at > range.start { cx.native_poll()?; }
        let s = borrowed_str(cx, val)?.bytes;
        let mut end = (at + POLL_PREPROCESS).min(range.end);
        while multibyte && end < range.end && (s[end] & 0xc0 == 0x80) {
            end += 1;
        }
        for c in crate::lstring::chars_of(&s[at..end], multibyte) {
            out.try_reserve(1).map_err(|_| Fault::Error("Memory exhausted".into()))?;
            out.push(c);
        }
        at = end;
    }
    Ok(out)
}

fn common_prefix_u8_polled(cx: &mut Leaf<'_>, s1: Value, s2: Value) -> std::result::Result<usize, Fault> {
    let total = borrowed_str(cx, s1)?.bytes.len().min(borrowed_str(cx, s2)?.bytes.len());
    let mut at = 0;
    while at < total {
        if at > 0 { cx.native_poll()?; }
        let end = (at + POLL_PREPROCESS).min(total);
        let b1 = &borrowed_str(cx, s1)?.bytes[at..end];
        let b2 = &borrowed_str(cx, s2)?.bytes[at..end];
        let m = common_prefix_u8(b1, b2);
        at += m;
        if at < end { break; }
    }
    Ok(at)
}

fn common_suffix_u8_polled(cx: &mut Leaf<'_>, s1: Value, s2: Value, pre: usize) -> std::result::Result<usize, Fault> {
    let (n1, n2) = (borrowed_str(cx, s1)?.bytes.len(), borrowed_str(cx, s2)?.bytes.len());
    let total = (n1 - pre).min(n2 - pre);
    let mut s = 0;
    while s < total {
        if s > 0 { cx.native_poll()?; }
        let step = (total - s).min(POLL_PREPROCESS);
        let b1 = &borrowed_str(cx, s1)?.bytes[n1 - s - step..n1 - s];
        let b2 = &borrowed_str(cx, s2)?.bytes[n2 - s - step..n2 - s];
        let m = common_suffix_u8(b1, b2);
        s += m;
        if m < step { break; }
    }
    Ok(s)
}

fn strip_affixes_u8_polled(cx: &mut Leaf<'_>, s1: Value, s2: Value) -> std::result::Result<(usize, usize, usize), Fault> {
    let (n1, n2) = (borrowed_str(cx, s1)?.bytes.len(), borrowed_str(cx, s2)?.bytes.len());
    if n1.min(n2) <= POLL_PREPROCESS {
        let b1 = borrowed_str(cx, s1)?.bytes;
        let b2 = borrowed_str(cx, s2)?.bytes;
        return Ok(strip_affixes_u8(b1, b2));
    }
    let pre = common_prefix_u8_polled(cx, s1, s2)?;
    let suf = common_suffix_u8_polled(cx, s1, s2, pre)?;
    Ok((pre, n1 - pre - suf, n2 - pre - suf))
}

fn strip_multibyte_ranges_polled(
    cx: &mut Leaf<'_>,
    s1: Value,
    s2: Value,
) -> std::result::Result<(std::ops::Range<usize>, std::ops::Range<usize>), Fault> {
    let (n1, n2) = (borrowed_str(cx, s1)?.bytes.len(), borrowed_str(cx, s2)?.bytes.len());
    let mut pre = common_prefix_u8_polled(cx, s1, s2)?;
    {
        let a = borrowed_str(cx, s1)?.bytes;
        let b = borrowed_str(cx, s2)?.bytes;
        while pre > 0
            && (a.get(pre).is_some_and(|&c| c & 0xc0 == 0x80)
                || b.get(pre).is_some_and(|&c| c & 0xc0 == 0x80))
        {
            pre -= 1;
        }
    }
    let mut suf = common_suffix_u8_polled(cx, s1, s2, pre)?;
    {
        let a = borrowed_str(cx, s1)?.bytes;
        let b = borrowed_str(cx, s2)?.bytes;
        while suf > 0 && (a[n1 - suf] & 0xc0 == 0x80 || b[n2 - suf] & 0xc0 == 0x80) {
            suf -= 1;
        }
    }
    Ok((pre..n1 - suf, pre..n2 - suf))
}

fn strip_affixes_u8(a: &[u8], b: &[u8]) -> (usize, usize, usize) {
    let pre = common_prefix_u8(a, b);
    let (ra, rb) = (&a[pre..], &b[pre..]);
    let suf = common_suffix_u8(ra, rb);
    (pre, ra.len() - suf, rb.len() - suf)
}

fn common_prefix_u8(a: &[u8], b: &[u8]) -> usize {
    let len = a.len().min(b.len());
    let mut i = 0;
    while i + 8 <= len && a[i..i + 8] == b[i..i + 8] {
        i += 8;
    }
    while i < len && a[i] == b[i] {
        i += 1;
    }
    i
}

fn common_suffix_u8(a: &[u8], b: &[u8]) -> usize {
    let len = a.len().min(b.len());
    let (na, nb) = (a.len(), b.len());
    let mut s = 0;
    while s + 8 <= len && a[na - s - 8..na - s] == b[nb - s - 8..nb - s] {
        s += 8;
    }
    while s < len && a[na - s - 1] == b[nb - s - 1] {
        s += 1;
    }
    s
}

fn strip_affixes_u32_polled(cx: &mut Leaf<'_>, a: &[u32], b: &[u32]) -> std::result::Result<(usize, usize, usize), Fault> {
    let min_len = a.len().min(b.len());
    let mut pre = 0;
    while pre < min_len {
        if pre > 0 { cx.native_poll()?; }
        let end = (pre + POLL_PREPROCESS).min(min_len);
        let m = a[pre..end].iter().zip(&b[pre..end]).take_while(|(x, y)| x == y).count();
        pre += m;
        if pre < end { break; }
    }
    let (ra, rb) = (&a[pre..], &b[pre..]);
    let rem_min = ra.len().min(rb.len());
    let mut suf = 0;
    while suf < rem_min {
        if suf > 0 { cx.native_poll()?; }
        let step = (rem_min - suf).min(POLL_PREPROCESS);
        let sa = &ra[ra.len() - suf - step..ra.len() - suf];
        let sb = &rb[rb.len() - suf - step..rb.len() - suf];
        let m = sa.iter().rev().zip(sb.iter().rev()).take_while(|(x, y)| x == y).count();
        suf += m;
        if m < step { break; }
    }
    Ok((pre, ra.len() - suf, rb.len() - suf))
}

/// One 64-bit Myers/Hyyrö bit-parallel DP word step.
#[inline]
fn myers_word(eq: u64, pv: &mut u64, mv: &mut u64, plus_in: u64, minus_in: u64) -> (u64, u64) {
    let xv = eq | *mv;
    let eq_eff = eq | minus_in;
    let xh = (((eq_eff & *pv).wrapping_add(*pv)) ^ *pv) | eq_eff;
    let mut ph = *mv | !(xh | *pv);
    let mut mh = *pv & xh;
    let out = (ph, mh);
    ph = (ph << 1) | plus_in;
    mh = (mh << 1) | minus_in;
    *pv = mh | !(xv | ph);
    *mv = ph & xv;
    out
}

fn myers_single_u8(pat: &[u8], txt: &[u8]) -> usize {
    let mut peq = [0u64; 256];
    for (i, &c) in pat.iter().enumerate() {
        peq[usize::from(c)] |= 1u64 << i;
    }
    let (mut pv, mut mv, mut score) = (!0u64, 0u64, pat.len());
    let last_bit = 1u64 << (pat.len() - 1);
    for &c in txt {
        let (ph, mh) = myers_word(peq[usize::from(c)], &mut pv, &mut mv, 1, 0);
        score += usize::from(ph & last_bit != 0);
        score -= usize::from(mh & last_bit != 0);
    }
    score
}

fn myers_u8_polled(
    cx: &mut Leaf<'_>,
    off: usize,
    (pattern, pattern_len): (Value, usize),
    (text, text_len): (Value, usize),
) -> std::result::Result<usize, Fault> {
    if pattern_len <= 64 {
        let mut peq = [0u64; 256];
        for (i, &c) in borrowed_str(cx, pattern)?.bytes[off..off + pattern_len].iter().enumerate() {
            peq[usize::from(c)] |= 1u64 << i;
        }
        let (mut pv, mut mv, mut score) = (!0u64, 0u64, pattern_len);
        let last_bit = 1u64 << (pattern_len - 1);
        let mut at = 0;
        while at < text_len {
            if at > 0 { cx.native_poll()?; }
            let end = (at + POLL_WORD_OPS).min(text_len);
            for &c in &borrowed_str(cx, text)?.bytes[off + at..off + end] {
                let (ph, mh) = myers_word(peq[usize::from(c)], &mut pv, &mut mv, 1, 0);
                score += usize::from(ph & last_bit != 0);
                score -= usize::from(mh & last_bit != 0);
            }
            at = end;
        }
        return Ok(score);
    }
    myers_multi_u8(cx, off, (pattern, pattern_len), (text, text_len))
}

fn build_peq_u8_stripe(pat: &[u8], words: usize, peq: &mut [u64]) {
    peq.fill(0);
    for (i, &c) in pat.iter().enumerate() {
        peq[usize::from(c) * words + (i >> 6)] |= 1u64 << (i & 63);
    }
}

fn alloc_carry_vecs(cx: &mut Leaf<'_>, text_len: usize) -> std::result::Result<(Vec<u64>, Vec<u64>), Fault> {
    let n = text_len.div_ceil(64);
    let mut plus_carry = Vec::new();
    let mut minus_carry = Vec::new();
    plus_carry.try_reserve_exact(n).map_err(|_| Fault::Error("Memory exhausted".into()))?;
    minus_carry.try_reserve_exact(n).map_err(|_| Fault::Error("Memory exhausted".into()))?;
    for start in (0..n).step_by(POLL_WORD_OPS) {
        if start > 0 { cx.native_poll()?; }
        let end = (start + POLL_WORD_OPS).min(n);
        plus_carry.resize(end, !0u64);
        minus_carry.resize(end, 0u64);
    }
    Ok((plus_carry, minus_carry))
}

#[derive(Clone, Copy)]
struct StripeCfg {
    base_j: usize,
    words: usize,
    is_last: bool,
    last_bit: u64,
}

fn myers_multi_u8(
    cx: &mut Leaf<'_>,
    off: usize,
    (pattern, pattern_len): (Value, usize),
    (text, text_len): (Value, usize),
) -> std::result::Result<usize, Fault> {
    let striped = pattern_len > STRIPE_WORDS * 64;
    let (mut plus_carry, mut minus_carry) = if striped { alloc_carry_vecs(cx, text_len)? } else { (Vec::new(), Vec::new()) };
    let mut peq = Vec::new();
    let cap = 256 * pattern_len.div_ceil(64).min(STRIPE_WORDS);
    peq.try_reserve_exact(cap).map_err(|_| Fault::Error("Memory exhausted".into()))?;
    peq.resize(cap, 0u64);
    let mut score = pattern_len;
    let mut stripe_start = 0;
    while stripe_start < pattern_len {
        let stripe_len = (pattern_len - stripe_start).min(STRIPE_WORDS * 64);
        let words = stripe_len.div_ceil(64);
        let is_last = stripe_start + stripe_len == pattern_len;
        let last_bit = 1u64 << ((stripe_len - 1) & 63);
        let peq_slice = &mut peq[..256 * words];
        {
            let pattern_bytes = &borrowed_str(cx, pattern)?.bytes[off + stripe_start..off + stripe_start + stripe_len];
            build_peq_u8_stripe(pattern_bytes, words, peq_slice);
        }
        let (mut pv, mut mv) = ([!0u64; STRIPE_WORDS], [0u64; STRIPE_WORDS]);
        let chunk = (POLL_WORD_OPS / words).max(1);
        let mut at = 0;
        while at < text_len {
            if at > 0 || stripe_start > 0 { cx.native_poll()?; }
            let end = (at + chunk).min(text_len);
            let text_bytes = &borrowed_str(cx, text)?.bytes[off + at..off + end];
            let cfg = StripeCfg { base_j: at, words, is_last, last_bit };
            step_stripe_u8(
                text_bytes, cfg, peq_slice, (&mut pv, &mut mv),
                striped.then_some((&mut plus_carry, &mut minus_carry)),
                &mut score,
            );
            at = end;
        }
        stripe_start += stripe_len;
    }
    Ok(score)
}

fn step_stripe_u8(
    text_bytes: &[u8],
    cfg: StripeCfg,
    peq: &[u64],
    (pv, mv): (&mut [u64; STRIPE_WORDS], &mut [u64; STRIPE_WORDS]),
    mut carries: Option<(&mut [u64], &mut [u64])>,
    score: &mut usize,
) {
    for (k, &c) in text_bytes.iter().enumerate() {
        let j = cfg.base_j + k;
        let (mut plus_in, mut minus_in) = match &carries {
            Some((plus, minus)) => {
                let mask = 1u64 << (j & 63);
                (u64::from(plus[j >> 6] & mask != 0), u64::from(minus[j >> 6] & mask != 0))
            }
            None => (1, 0),
        };
        let row = &peq[usize::from(c) * cfg.words..][..cfg.words];
        let mut last_out = (0u64, 0u64);
        for b in 0..cfg.words {
            let (ph, mh) = myers_word(row[b], &mut pv[b], &mut mv[b], plus_in, minus_in);
            plus_in = ph >> 63;
            minus_in = mh >> 63;
            last_out = (ph, mh);
        }
        if cfg.is_last {
            *score += usize::from(last_out.0 & cfg.last_bit != 0);
            *score -= usize::from(last_out.1 & cfg.last_bit != 0);
        } else if let Some((plus, minus)) = &mut carries {
            let (wi, mask) = (j >> 6, 1u64 << (j & 63));
            if plus_in != 0 { plus[wi] |= mask; } else { plus[wi] &= !mask; }
            if minus_in != 0 { minus[wi] |= mask; } else { minus[wi] &= !mask; }
        }
    }
}

fn build_peq_single_u32(pat: &[u32]) -> ([u64; 128], crate::HashMap<u32, u64>) {
    let mut ascii = [0u64; 128];
    let mut other = crate::HashMap::default();
    for (i, &c) in pat.iter().enumerate() {
        let bit = 1u64 << i;
        if c < 128 {
            ascii[c as usize] |= bit;
        } else {
            *other.entry(c).or_insert(0) |= bit;
        }
    }
    (ascii, other)
}

fn myers_single_u32(pat: &[u32], txt: &[u32]) -> usize {
    let (ascii, other) = build_peq_single_u32(pat);
    let (mut pv, mut mv, mut score) = (!0u64, 0u64, pat.len());
    let last_bit = 1u64 << (pat.len() - 1);
    for &c in txt {
        let eq = if c < 128 { ascii[c as usize] } else { other.get(&c).copied().unwrap_or(0) };
        let (ph, mh) = myers_word(eq, &mut pv, &mut mv, 1, 0);
        score += usize::from(ph & last_bit != 0);
        score -= usize::from(mh & last_bit != 0);
    }
    score
}

fn myers_u32_polled(cx: &mut Leaf<'_>, pat: &[u32], txt: &[u32]) -> std::result::Result<usize, Fault> {
    if pat.len() <= 64 {
        let (ascii, other) = build_peq_single_u32(pat);
        let (mut pv, mut mv, mut score) = (!0u64, 0u64, pat.len());
        let last_bit = 1u64 << (pat.len() - 1);
        for (idx, chunk) in txt.chunks(POLL_WORD_OPS).enumerate() {
            if idx > 0 { cx.native_poll()?; }
            for &c in chunk {
                let eq = if c < 128 { ascii[c as usize] } else { other.get(&c).copied().unwrap_or(0) };
                let (ph, mh) = myers_word(eq, &mut pv, &mut mv, 1, 0);
                score += usize::from(ph & last_bit != 0);
                score -= usize::from(mh & last_bit != 0);
            }
        }
        return Ok(score);
    }
    myers_multi_u32(cx, pat, txt)
}

struct PeqU32Stripe {
    ascii: [[u64; STRIPE_WORDS]; 128],
    other: crate::HashMap<u32, [u64; STRIPE_WORDS]>,
}

impl PeqU32Stripe {
    fn from_stripe(pat: &[u32]) -> Self {
        let mut ascii = [[0u64; STRIPE_WORDS]; 128];
        let mut other: crate::HashMap<u32, [u64; STRIPE_WORDS]> = crate::HashMap::default();
        for (i, &c) in pat.iter().enumerate() {
            let (w, bit) = (i >> 6, 1u64 << (i & 63));
            if c < 128 {
                ascii[c as usize][w] |= bit;
            } else {
                other.entry(c).or_insert([0u64; STRIPE_WORDS])[w] |= bit;
            }
        }
        Self { ascii, other }
    }

    #[inline]
    fn get(&self, c: u32) -> &[u64; STRIPE_WORDS] {
        const ZERO: &[u64; STRIPE_WORDS] = &[0u64; STRIPE_WORDS];
        if c < 128 {
            &self.ascii[c as usize]
        } else {
            self.other.get(&c).unwrap_or(ZERO)
        }
    }
}

fn myers_multi_u32(cx: &mut Leaf<'_>, pat: &[u32], txt: &[u32]) -> std::result::Result<usize, Fault> {
    let striped = pat.len() > STRIPE_WORDS * 64;
    let (mut plus_carry, mut minus_carry) = if striped { alloc_carry_vecs(cx, txt.len())? } else { (Vec::new(), Vec::new()) };
    let mut score = pat.len();
    let mut stripe_start = 0;
    while stripe_start < pat.len() {
        let stripe_len = (pat.len() - stripe_start).min(STRIPE_WORDS * 64);
        let words = stripe_len.div_ceil(64);
        let is_last = stripe_start + stripe_len == pat.len();
        let last_bit = 1u64 << ((stripe_len - 1) & 63);
        let peq = PeqU32Stripe::from_stripe(&pat[stripe_start..stripe_start + stripe_len]);
        let (mut pv, mut mv) = ([!0u64; STRIPE_WORDS], [0u64; STRIPE_WORDS]);
        let chunk = (POLL_WORD_OPS / words).max(1);
        for (idx, part) in txt.chunks(chunk).enumerate() {
            if idx > 0 || stripe_start > 0 { cx.native_poll()?; }
            let cfg = StripeCfg { base_j: idx * chunk, words, is_last, last_bit };
            step_stripe_u32(
                part, cfg, &peq, (&mut pv, &mut mv),
                striped.then_some((&mut plus_carry, &mut minus_carry)),
                &mut score,
            );
        }
        stripe_start += stripe_len;
    }
    Ok(score)
}

fn step_stripe_u32(
    txt: &[u32],
    cfg: StripeCfg,
    peq: &PeqU32Stripe,
    (pv, mv): (&mut [u64; STRIPE_WORDS], &mut [u64; STRIPE_WORDS]),
    mut carries: Option<(&mut [u64], &mut [u64])>,
    score: &mut usize,
) {
    for (k, &c) in txt.iter().enumerate() {
        let j = cfg.base_j + k;
        let (mut plus_in, mut minus_in) = match &carries {
            Some((plus, minus)) => {
                let mask = 1u64 << (j & 63);
                (u64::from(plus[j >> 6] & mask != 0), u64::from(minus[j >> 6] & mask != 0))
            }
            None => (1, 0),
        };
        let row = peq.get(c);
        let mut last_out = (0u64, 0u64);
        for b in 0..cfg.words {
            let (ph, mh) = myers_word(row[b], &mut pv[b], &mut mv[b], plus_in, minus_in);
            plus_in = ph >> 63;
            minus_in = mh >> 63;
            last_out = (ph, mh);
        }
        if cfg.is_last {
            *score += usize::from(last_out.0 & cfg.last_bit != 0);
            *score -= usize::from(last_out.1 & cfg.last_bit != 0);
        } else if let Some((plus, minus)) = &mut carries {
            let (wi, mask) = (j >> 6, 1u64 << (j & 63));
            if plus_in != 0 { plus[wi] |= mask; } else { plus[wi] &= !mask; }
            if minus_in != 0 { minus[wi] |= mask; } else { minus[wi] &= !mask; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vm;

    fn naive_distance<T: PartialEq>(a: &[T], b: &[T]) -> usize {
        let mut col: Vec<usize> = (0..=a.len()).collect();
        for (x, c2) in b.iter().enumerate() {
            col[0] = x + 1;
            let mut lastdiag = x;
            for (y, c1) in a.iter().enumerate() {
                let old = col[y + 1];
                col[y + 1] = (col[y + 1] + 1).min(col[y] + 1).min(lastdiag + usize::from(c1 != c2));
                lastdiag = old;
            }
        }
        col[a.len()]
    }

    fn next_rng(state: &mut u64) -> u64 {
        *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        *state >> 32
    }

    fn run_u8(a: &[u8], b: &[u8]) -> usize {
        let (off, l1, l2) = strip_affixes_u8(a, b);
        if l1 == 0 || l2 == 0 { return l1.max(l2); }
        let (pat, txt) = if l1 <= l2 { (&a[off..off + l1], &b[off..off + l2]) } else { (&b[off..off + l2], &a[off..off + l1]) };
        if pat.len() <= 64 { return myers_single_u8(pat, txt); }
        let striped = pat.len() > STRIPE_WORDS * 64;
        let (mut plus, mut minus) = if striped {
            (vec![!0u64; txt.len().div_ceil(64)], vec![0u64; txt.len().div_ceil(64)])
        } else {
            (Vec::new(), Vec::new())
        };
        let mut peq = vec![0u64; 256 * pat.len().div_ceil(64).min(STRIPE_WORDS)];
        let mut score = pat.len();
        let mut s = 0;
        while s < pat.len() {
            let slen = (pat.len() - s).min(STRIPE_WORDS * 64);
            let words = slen.div_ceil(64);
            let peq_slice = &mut peq[..256 * words];
            build_peq_u8_stripe(&pat[s..s + slen], words, peq_slice);
            let (mut pv, mut mv) = ([!0u64; STRIPE_WORDS], [0u64; STRIPE_WORDS]);
            let cfg = StripeCfg { base_j: 0, words, is_last: s + slen == pat.len(), last_bit: 1u64 << ((slen - 1) & 63) };
            step_stripe_u8(
                txt, cfg, peq_slice, (&mut pv, &mut mv),
                striped.then_some((&mut plus, &mut minus)),
                &mut score,
            );
            s += slen;
        }
        score
    }

    fn run_u32(a: &[u32], b: &[u32]) -> usize {
        let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        let (ra, rb) = (&a[pre..], &b[pre..]);
        let suf = ra.iter().rev().zip(rb.iter().rev()).take_while(|(x, y)| x == y).count();
        let (off, l1, l2) = (pre, ra.len() - suf, rb.len() - suf);
        if l1 == 0 || l2 == 0 { return l1.max(l2); }
        let (pat, txt) = if l1 <= l2 { (&a[off..off + l1], &b[off..off + l2]) } else { (&b[off..off + l2], &a[off..off + l1]) };
        if pat.len() <= 64 { return myers_single_u32(pat, txt); }
        let striped = pat.len() > STRIPE_WORDS * 64;
        let (mut plus, mut minus) = if striped {
            (vec![!0u64; txt.len().div_ceil(64)], vec![0u64; txt.len().div_ceil(64)])
        } else {
            (Vec::new(), Vec::new())
        };
        let mut score = pat.len();
        let mut s = 0;
        while s < pat.len() {
            let slen = (pat.len() - s).min(STRIPE_WORDS * 64);
            let words = slen.div_ceil(64);
            let peq = PeqU32Stripe::from_stripe(&pat[s..s + slen]);
            let (mut pv, mut mv) = ([!0u64; STRIPE_WORDS], [0u64; STRIPE_WORDS]);
            let cfg = StripeCfg { base_j: 0, words, is_last: s + slen == pat.len(), last_bit: 1u64 << ((slen - 1) & 63) };
            step_stripe_u32(
                txt, cfg, &peq, (&mut pv, &mut mv),
                striped.then_some((&mut plus, &mut minus)),
                &mut score,
            );
            s += slen;
        }
        score
    }

    #[test]
    fn fuzz_myers_matches_naive_across_word_and_stripe_boundaries() {
        let mut rng = 0x5eed_cafe_1234_5678u64;
        let critical = [0, 1, 2, 63, 64, 65, 127, 128, 129, 191, 192, 193];
        for &m in &critical {
            for &n in &critical {
                for alpha in [2u8, 4, 26] {
                    let a: Vec<u8> = (0..m).map(|_| u8::try_from(next_rng(&mut rng) % u64::from(alpha)).unwrap() + b'a').collect();
                    let b: Vec<u8> = (0..n).map(|_| u8::try_from(next_rng(&mut rng) % u64::from(alpha)).unwrap() + b'a').collect();
                    assert_eq!(run_u8(&a, &b), naive_distance(&a, &b), "u8 m={m} n={n} alpha={alpha}");
                }
            }
        }
        for case in 0..1200 {
            let m = usize::try_from(next_rng(&mut rng) % 210).unwrap();
            let n = usize::try_from(next_rng(&mut rng) % 210).unwrap();
            let alpha = match case % 4 { 0 => 2, 1 => 3, 2 => 16, _ => 256 };
            let a: Vec<u8> = (0..m).map(|_| u8::try_from(next_rng(&mut rng) % alpha).unwrap()).collect();
            let b: Vec<u8> = (0..n).map(|_| u8::try_from(next_rng(&mut rng) % alpha).unwrap()).collect();
            assert_eq!(run_u8(&a, &b), naive_distance(&a, &b), "fuzz u8 case {case}");
            let u1: Vec<u32> = a.iter().map(|&x| if x & 1 == 0 { u32::from(x) } else { 0x003f_ff80 + u32::from(x & 0x7f) }).collect();
            let u2: Vec<u32> = b.iter().map(|&x| if x & 1 == 0 { u32::from(x) } else { 0x003f_ff80 + u32::from(x & 0x7f) }).collect();
            assert_eq!(run_u32(&u1, &u2), naive_distance(&u1, &u2), "fuzz u32 case {case}");
        }
        // Explicitly test striped multi-word (> 1024 pattern chars) boundaries: 1023, 1024, 1025, 2049!
        for &(m, n) in &[(1023, 1025), (1024, 1024), (1025, 1025), (1025, 1100), (2049, 2050)] {
            let a: Vec<u8> = (0..m).map(|_| u8::try_from(next_rng(&mut rng) % 3).unwrap() + b'a').collect();
            let b: Vec<u8> = (0..n).map(|_| u8::try_from(next_rng(&mut rng) % 3).unwrap() + b'a').collect();
            assert_eq!(run_u8(&a, &b), naive_distance(&a, &b), "striped u8 m={m} n={n}");
            let u1: Vec<u32> = a.iter().map(|&x| 0x03b1 + u32::from(x - b'a')).collect();
            let u2: Vec<u32> = b.iter().map(|&x| 0x03b1 + u32::from(x - b'a')).collect();
            assert_eq!(run_u32(&u1, &u2), naive_distance(&u1, &u2), "striped u32 m={m} n={n}");
        }
    }

    #[test]
    fn string_distance_lisp_unicode_raw_and_bytecompare_parity() {
        let mut vm = Vm::new();
        let got = vm.eval_source_raw(
            "(let ((u (unibyte-string ?a 200))
                   (m1 (string ?a 200))
                   (m2 (string ?a #x3fffc8)))
               (list (string-distance u m1)
                     (string-distance u m2)
                     (string-distance u m1 t)
                     (string-distance u m2 t)
                     (string-distance m1 m2)
                     (string-distance \"\" \"\")
                     (string-distance \"\" \"abc\")
                     (string-distance \"αβγδε\" \"αβΧδε\")
                     (string-distance \"αβγδε\" \"αβΧδε\" t)))",
        ).unwrap();
        assert_eq!(vm.display(got).unwrap(), "(0 1 2 2 1 0 3 1 1)");
    }

    #[test]
    fn string_distance_prefix_poll_reaches_quit_inside_the_leaf() {
        let mut vm = Vm::new();
        let quit = vm.intern("quit");
        let signal = std::sync::Arc::new(crate::QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        let mut cx = Leaf::new(&mut vm);
        let prefix = "a".repeat(POLL_PREPROCESS + 1);
        let left = cx.string(&prefix);
        let right = cx.string(&prefix);
        assert!(signal.interrupt());
        let result = string_distance(&mut cx, left, right, Value::NIL);
        assert!(matches!(result, Err(Fault::Signal(condition, _)) if condition == quit));
    }

    #[test]
    fn string_distance_quits_during_preprocessing() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(setq sd-a (make-string 200000 ?a) sd-b (make-string 200000 ?a))").unwrap();
        let signal = std::sync::Arc::new(crate::QuitSignal::new());
        vm.share_quit_signal(signal.clone());
        vm.enter_busy();
        assert!(signal.interrupt());
        let err = vm.eval_source_raw("(string-distance sd-a sd-b)").unwrap_err();
        assert!(err.contains("quit"), "expected quit during prefix stripping, got {err}");
    }
}
