//! A nonblocking write can park in the middle of any encoded character.
//! Keep the pending octets separate from the next source position.
use super::{EolMode, Fault, Leaf, OUTPUT_BATCH, PreparedWrite, UTF8_BOM};
use super::{encode_buffer_slice, encode_string_batch, slice_gnu_len, write_some};
use std::io::{self, IoSlice};
use std::ops::Range;

enum Source {
    Encoded,
    String { bytes: Vec<u8>, at: usize, multibyte: bool, eol: EolMode },
    Buffer { text: romacs_store::Text, rest: Range<usize>, eol: EolMode },
}

pub(crate) struct WriteCursor {
    source: Source,
    pending: Vec<u8>,
    sent: usize,
    written: usize,
}

impl Leaf<'_> {
    /// Capture the validated region before the first wait on the descriptor.
    pub(crate) fn fileio_cursor(&mut self, prepared: PreparedWrite) -> Result<WriteCursor, Fault> {
        let (source, bom) = match prepared {
            PreparedWrite::Encoded(bytes) => return Ok(WriteCursor {
                source: Source::Encoded, pending: bytes, sent: 0, written: 0,
            }),
            PreparedWrite::PlainString { string, eol, bom } => {
                let view = self.vm.str_view(string).ok_or_else(|| Fault::Wrong("stringp", string))?;
                let bytes = view.bytes.to_vec();
                (Source::String { bytes, at: 0, multibyte: view.multibyte, eol }, bom)
            }
            PreparedWrite::PlainBuffer { from, to, eol, bom } => {
                let text = self.vm.current_text().map_err(Fault::Error)?.store_text().clone();
                (Source::Buffer { text, rest: from..to, eol }, bom)
            }
        };
        let mut pending = Vec::with_capacity(OUTPUT_BATCH);
        if bom { pending.extend_from_slice(UTF8_BOM); }
        Ok(WriteCursor { source, pending, sent: 0, written: 0 })
    }
}

impl Source {
    fn fill(&mut self, out: &mut Vec<u8>) {
        match self {
            Self::Encoded => {}
            Self::String { bytes, at, multibyte, eol } => {
                *at += encode_string_batch(&bytes[*at..], *multibyte, *eol, out);
            }
            Self::Buffer { text, rest, eol } => {
                for (slice, pos) in text.cursor().chunks_in(rest.clone()) {
                    encode_buffer_slice(slice, *eol, out);
                    rest.start = pos + slice_gnu_len(slice, text.is_multibyte());
                    if out.len() >= OUTPUT_BATCH { break; }
                }
            }
        }
    }
}

impl WriteCursor {
    /// Bytes accepted by the descriptor, including a BOM when present.
    pub(crate) fn written(&self) -> usize {
        self.written
    }

    /// Return true on completion or false when the caller must wait for POLLOUT.
    pub(crate) fn advance(&mut self, file: &mut std::fs::File) -> io::Result<bool> {
        let start = self.written;
        loop {
            if self.sent == self.pending.len() {
                self.pending.clear();
                self.sent = 0;
                self.source.fill(&mut self.pending);
                if self.pending.is_empty() { return Ok(true); }
            }
            let room = OUTPUT_BATCH - (self.written - start);
            if room == 0 { return Ok(false); }
            let rest = &self.pending[self.sent..];
            let bytes = IoSlice::new(&rest[..room.min(rest.len())]);
            match write_some(file, &[bytes]) {
                Ok(n) => {
                    self.sent += n;
                    self.written += n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e),
            }
        }
    }
}
