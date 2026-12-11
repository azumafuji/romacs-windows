//! A payload's place in a shared region, as records carry it.
//!
//! Apart from [`crate::region`], which needs Unix: a record that names a
//! span is read alike everywhere.

use crate::{Error, Reader, Writer};

/// A payload's place in a region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub offset: u64,
    pub len: u64,
}

impl Span {
    #[must_use]
    pub fn write(self, writer: Writer) -> Writer { writer.u64(self.offset).u64(self.len) }

    /// # Errors
    /// [`Error::Truncated`].
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, Error> { Ok(Self { offset: reader.u64()?, len: reader.u64()? }) }
}
