//! Read a file directly into chunks the text store can adopt.
use std::io::{self, Read};

fn read_some(reader: &mut impl Read, bytes: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(bytes) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

/// Read up to LIMIT bytes. SIZE is only a hint from metadata.
/// A growing file or a virtual file can supply bytes past the reported end.
pub(super) fn read(reader: &mut impl Read, size: u64, mut limit: u64, step: usize) -> io::Result<Vec<Vec<u8>>> {
    let mut size = size.min(limit);
    let mut chunks = Vec::with_capacity(usize::try_from(size).unwrap_or(0).div_ceil(step));
    while limit > 0 {
        if size == 0 {
            let mut probe = [0; 4096];
            let want = step.min(probe.len()).min(usize::try_from(limit).unwrap_or(usize::MAX));
            let n = read_some(reader, &mut probe[..want])?;
            if n == 0 { break; }
            chunks.push(probe[..n].to_vec());
            limit -= n as u64;
            continue;
        }
        let want = usize::try_from(size.min(step as u64)).unwrap_or(step);
        let mut bytes = vec![0; want];
        let mut filled = 0;
        while filled < want {
            let n = read_some(reader, &mut bytes[filled..])?;
            if n == 0 { break; }
            filled += n;
        }
        if filled == 0 { break; }
        bytes.truncate(filled);
        chunks.push(bytes);
        if filled < want { break; }
        size -= filled as u64;
        limit -= filled as u64;
    }
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_reads_and_interrupted_reads_preserve_chunk_boundaries() {
        struct ShortReads(&'static [u8], bool);
        impl Read for ShortReads {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if std::mem::take(&mut self.1) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                self.0.read(&mut buf[..1])
            }
        }
        let mut reader = ShortReads(b"abcdefg", true);
        let chunks = read(&mut reader, 7, 6, 4).unwrap();
        assert_eq!(chunks, [b"abcd".as_slice(), b"ef"]);
        assert_eq!(reader.0, b"g");
    }

    #[test]
    fn metadata_may_be_stale_or_missing() {
        for size in [0, 1, 4, 6, 11] {
            let chunks = read(&mut &b"abcdef"[..], size, 11, 3).unwrap();
            assert_eq!(chunks.concat(), b"abcdef");
            assert!(chunks.iter().all(|c| (1..=3).contains(&c.len())));
        }
    }
}
