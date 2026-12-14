//! The engine's errors: values, never panics.

use std::fmt;

use crate::DocId;

/// Why a document operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// `MuPDF` refused: its own message.
    MuPdf(String),
    /// The document is encrypted and no password, or a wrong one, was given.
    NeedsPassword,
    /// No open document has this id: never opened, or closed.
    NotOpen(DocId),
    /// The page is not in 1..=pages.
    PageOutOfRange { page: u32, pages: u32 },
    /// A render was asked for zero pixels, or the page has no area.
    EmptyRender,
    /// The job was dropped unrun: its document closed or the engine stopped.
    Dropped,
    /// `MuPDF`'s wrapper panicked on this document; the worker's handle was reset.
    Panicked(String),
    /// This build has no document engine: `MuPDF` is not built for its
    /// platform (Windows, for now). Nothing was opened or rendered.
    Unavailable,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::MuPdf(message) => write!(f, "MuPDF: {message}"),
            Error::NeedsPassword => f.write_str("the document needs a password"),
            Error::NotOpen(DocId(id)) => write!(f, "document {id} is not open"),
            Error::PageOutOfRange { page, pages } => {
                write!(f, "page {page} is not in 1..={pages}")
            }
            Error::EmptyRender => f.write_str("nothing to render: zero width, an empty page or an area off it"),
            Error::Dropped => f.write_str("the job was dropped: its document closed"),
            Error::Panicked(message) => write!(f, "the document engine panicked: {message}"),
            Error::Unavailable => f.write_str("this build has no document engine: MuPDF is not built for Windows yet"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(not(windows))]
impl From<mupdf::Error> for Error {
    fn from(error: mupdf::Error) -> Self {
        match error {
            mupdf::Error::MuPdf(inner) => Error::MuPdf(inner.message),
            other => Error::MuPdf(other.to_string()),
        }
    }
}
