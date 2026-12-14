//! Little-endian words shared by data and code graphs.
use super::{Counts, Edge, Result};

pub(super) struct Writer(pub(super) Vec<u8>);

impl Writer {
    #[inline]
    pub(super) fn u8(&mut self, n: u8) { self.0.push(n); }
    #[inline]
    pub(super) fn u64(&mut self, n: u64) { self.0.extend_from_slice(&n.to_le_bytes()); }

    /// Text runs, properties and char-table extras have four-byte counts.
    #[inline]
    pub(super) fn short_count(&mut self, n: usize) -> Result<()> {
        let count = u32::try_from(n).map_err(|_| "frozen region count out of range")?;
        self.0.extend_from_slice(&count.to_le_bytes());
        Ok(())
    }

    #[inline]
    pub(super) fn bytes(&mut self, bytes: &[u8]) {
        self.u64(bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }
}

pub(super) struct Reader<'a> {
    remaining: &'a [u8],
    pub(super) encoding: &'a [u8],
}

impl<'a> Reader<'a> {
    /// Skip the part of the header the caller already checked.
    pub(super) fn new(bytes: &'a [u8], skip: usize) -> Result<Self> {
        let remaining = bytes.get(skip..).ok_or("truncated frozen region")?;
        Ok(Self { remaining, encoding: bytes })
    }

    pub(super) fn position(&self) -> usize { self.encoding.len() - self.remaining.len() }
    pub(super) fn done(&self) -> bool { self.remaining.is_empty() }

    #[inline]
    fn word<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (word, rest) = self.remaining.split_first_chunk().ok_or("truncated frozen region")?;
        self.remaining = rest;
        Ok(*word)
    }

    #[inline]
    pub(super) fn u8(&mut self) -> Result<u8> { self.word().map(u8::from_le_bytes) }
    #[inline]
    pub(super) fn u32(&mut self) -> Result<u32> { self.word().map(u32::from_le_bytes) }
    #[inline]
    pub(super) fn u64(&mut self) -> Result<u64> { self.word().map(u64::from_le_bytes) }

    /// Sparse char-table positions can exceed the size of their encoding.
    #[inline]
    pub(super) fn index(&mut self) -> Result<usize> {
        usize::try_from(self.u64()?).map_err(|_| "frozen region count out of range".into())
    }

    /// A count bounds a read or allocation. Each item takes at least one byte.
    #[inline]
    pub(super) fn count(&mut self) -> Result<usize> {
        let n = self.index()?;
        if n > self.encoding.len() { return Err("frozen region count out of range".into()); }
        Ok(n)
    }

    /// Only reserve for complete words. Parse in order so an invalid edge
    /// still reports its own error before a later truncation.
    pub(super) fn edges(&mut self, counts: &Counts) -> Result<Vec<Edge>> {
        let n = self.count()?;
        let mut edges = Vec::with_capacity(n.min(self.remaining.len() / 8));
        for _ in 0..n { edges.push(Edge::parse(self.u64()?, counts)?); }
        Ok(edges)
    }

    #[inline]
    pub(super) fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.count()?;
        let (bytes, rest) = self.remaining.split_at_checked(n).ok_or("truncated frozen region")?;
        self.remaining = rest;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::{Counts, Reader, Result, Writer};

    #[test]
    fn byte_strings_consume_the_length_and_body_once() -> Result<()> {
        let mut writer = Writer(vec![0; 8]);
        writer.bytes(&[1, 2, 3]);
        writer.u8(7);
        let mut reader = Reader::new(&writer.0, 8)?;
        assert_eq!(reader.bytes()?, &[1, 2, 3]);
        assert_eq!(reader.position(), 19);
        assert_eq!(reader.u8()?, 7);
        assert!(reader.done());
        for len in 8..19 {
            let mut short = Reader::new(&writer.0[..len], 8)?;
            assert!(short.bytes().is_err());
        }
        Ok(())
    }

    #[test]
    fn edge_lists_report_the_first_invalid_word_or_truncation() -> Result<()> {
        let counts = Counts::default();
        for (word, expected) in [(3u64, "frozen region edge is invalid"), (1, "truncated frozen region")] {
            let mut writer = Writer(Vec::new());
            writer.u64(2);
            writer.u64(word);
            let mut reader = Reader::new(&writer.0, 0)?;
            assert_eq!(reader.edges(&counts).err().as_deref(), Some(expected));
        }
        Ok(())
    }

    #[test]
    fn short_counts_keep_their_four_bytes_or_refuse_the_object() -> Result<()> {
        let mut writer = Writer(Vec::new());
        writer.short_count(u32::MAX as usize)?;
        assert_eq!(writer.0, [0xff; 4]);
        #[cfg(target_pointer_width = "64")]
        {
            assert!(writer.short_count(u32::MAX as usize + 1).is_err());
            assert_eq!(writer.0, [0xff; 4]);
        }
        let mut reader = Reader::new(&writer.0, 0)?;
        assert_eq!(reader.u32()?, u32::MAX);
        assert!(reader.u32().is_err());
        Ok(())
    }

    #[test]
    fn sparse_indices_can_exceed_the_encoding_but_counts_cannot() -> Result<()> {
        let bytes = 0x10_ffff_u64.to_le_bytes();
        let mut reader = Reader::new(&bytes, 0)?;
        assert_eq!(reader.index()?, 0x10_ffff);
        assert!(reader.u64().is_err());
        assert!(Reader::new(&bytes, 0)?.count().is_err());
        Ok(())
    }
}
