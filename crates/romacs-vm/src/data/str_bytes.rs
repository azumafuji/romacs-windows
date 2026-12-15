//! A string's bytes, inline in its own block when they fit (`data.rs`'s
//! `LispString` holds them).

/// The bytes a string holds inline, in its own block: most strings Lisp
/// makes (names, keys, short messages) fit, and take no second allocation.
pub(crate) const INLINE_BYTES: usize = 38;

/// A string's bytes: inline when they fit, else on the heap.
#[derive(Clone, romacs_snapshot::Snapshot)]
pub(crate) enum StrBytes {
    Inline(u8, [u8; INLINE_BYTES]),
    Heap(Vec<u8>),
}
impl StrBytes {
    #[inline]
    pub(crate) fn new() -> Self { Self::Inline(0, [0; INLINE_BYTES]) }
    /// Room for N bytes: inline when they fit.
    #[inline]
    pub(crate) fn with_capacity(n: usize) -> Self {
        if n <= INLINE_BYTES { Self::new() } else { Self::Heap(Vec::with_capacity(n)) }
    }
    #[inline]
    fn inline_len(n: usize) -> Option<u8> {
        u8::try_from(n).ok().filter(|&len| usize::from(len) <= INLINE_BYTES)
    }
    #[inline]
    pub(crate) fn from_slice(bytes: &[u8]) -> Self {
        let Some(len) = Self::inline_len(bytes.len()) else { return Self::Heap(bytes.to_vec()) };
        let mut buf = [0; INLINE_BYTES];
        buf[..bytes.len()].copy_from_slice(bytes);
        Self::Inline(len, buf)
    }
    /// BYTES, kept where they are unless they fit inline.
    pub(crate) fn from_vec(bytes: Vec<u8>) -> Self {
        if bytes.len() <= INLINE_BYTES { Self::from_slice(&bytes) } else { Self::Heap(bytes) }
    }
    pub(crate) fn into_vec(self) -> Vec<u8> {
        match self {
            Self::Inline(len, buf) => buf[..usize::from(len)].to_vec(),
            Self::Heap(bytes) => bytes,
        }
    }
    /// The heap vector, moving inline bytes there first: for an edit
    /// that may grow them.
    fn spill(&mut self) -> &mut Vec<u8> {
        if let Self::Inline(len, buf) = self {
            let mut bytes = Vec::with_capacity(INLINE_BYTES * 2);
            bytes.extend_from_slice(&buf[..usize::from(*len)]);
            *self = Self::Heap(bytes);
        }
        let Self::Heap(bytes) = self else { unreachable!("spilled above") };
        bytes
    }
    #[inline]
    pub(crate) fn extend_from_slice(&mut self, more: &[u8]) {
        if let Self::Inline(len, buf) = self {
            let at = usize::from(*len);
            let end = at + more.len();
            if let Some(new_len) = Self::inline_len(end) {
                buf[at..end].copy_from_slice(more);
                *len = new_len;
                return;
            }
        }
        self.spill().extend_from_slice(more);
    }
    pub(crate) fn push(&mut self, byte: u8) { self.extend_from_slice(&[byte]); }
    /// Grow to N bytes, each new one BYTE.
    pub(crate) fn resize(&mut self, n: usize, byte: u8) {
        if let Self::Inline(len, buf) = self && let Some(new_len) = Self::inline_len(n) {
            let at = usize::from(*len);
            if n > at { buf[at..n].fill(byte); }
            *len = new_len;
            return;
        }
        self.spill().resize(n, byte);
    }
    pub(crate) fn splice(&mut self, range: std::ops::Range<usize>, with: &[u8]) {
        if with.len() == range.len() {
            self[range].copy_from_slice(with);
        } else {
            self.spill().splice(range, with.iter().copied());
        }
    }
    /// Zero the storage, spare capacity included.
    pub(super) fn wipe(&mut self) {
        match self {
            Self::Inline(_, buf) => zeroize::Zeroize::zeroize(buf),
            Self::Heap(bytes) => zeroize::Zeroize::zeroize(bytes),
        }
    }
}
impl std::ops::Deref for StrBytes {
    type Target = [u8];
    #[expect(clippy::inline_always, reason = "ordinary inline added two calls and ten instructions before bcmp for equal_at on short strings in the gate profile")]
    #[inline(always)]
    fn deref(&self) -> &[u8] {
        match self { Self::Inline(len, buf) => &buf[..usize::from(*len)], Self::Heap(bytes) => bytes }
    }
}
impl std::ops::DerefMut for StrBytes {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u8] {
        match self { Self::Inline(len, buf) => &mut buf[..usize::from(*len)], Self::Heap(bytes) => bytes }
    }
}
impl std::fmt::Write for StrBytes {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.extend_from_slice(text.as_bytes());
        Ok(())
    }
}
impl From<Vec<u8>> for StrBytes {
    fn from(bytes: Vec<u8>) -> Self { Self::from_vec(bytes) }
}
impl Extend<u8> for StrBytes {
    fn extend<I: IntoIterator<Item = u8>>(&mut self, bytes: I) {
        for byte in bytes { self.push(byte); }
    }
}

#[cfg(test)]
mod tests {
    use super::{INLINE_BYTES, StrBytes};

    #[test]
    fn inline_storage_grows_to_capacity_then_spills_without_losing_bytes() {
        let mut bytes = StrBytes::from_slice(&[1; INLINE_BYTES - 1]);
        bytes.push(2);
        assert!(matches!(bytes, StrBytes::Inline(..)));
        assert_eq!(bytes[INLINE_BYTES - 1], 2);
        bytes.resize(1, 0);
        bytes.resize(INLINE_BYTES, 3);
        assert!(matches!(bytes, StrBytes::Inline(..)));
        assert_eq!(&bytes[1..], &[3; INLINE_BYTES - 1]);
        bytes.push(4);
        assert!(matches!(bytes, StrBytes::Heap(_)));
        assert_eq!(bytes[0], 1);
        assert_eq!(&bytes[1..INLINE_BYTES], &[3; INLINE_BYTES - 1]);
        assert_eq!(bytes[INLINE_BYTES], 4);
    }

    #[test]
    fn lengths_above_a_byte_use_heap_storage() {
        let data = [7; 256 + INLINE_BYTES];
        let mut bytes = StrBytes::from_slice(&data);
        assert_eq!(&*bytes, &data);
        bytes = StrBytes::new();
        bytes.resize(data.len(), 7);
        assert_eq!(bytes.into_vec(), data);
    }
}
