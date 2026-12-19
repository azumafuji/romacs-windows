//! The document engine behind Romacs's PDF viewer.
//!
//! `MuPDF` opens, renders and reads documents on a fixed pool of worker
//! threads. A `MuPDF` document cannot cross threads, so each worker keeps its
//! own handle per open document, opened lazily from the path and password,
//! and pages render in parallel. Render jobs and blocking queries share one
//! priority queue (`queue.rs`); an open runs on its caller's thread, behind
//! no job. Lisp only sends commands.
//!
//! Coordinates are PDF points with the origin at the page's top-left, and
//! pages are numbered from 1.

#![forbid(unsafe_code)]

// MuPDF is not built for Windows yet (it needs libclang and an MSBuild build
// of MuPDF): there, the engine is `engine_unavailable.rs`, whose every
// operation answers `Error::Unavailable`.
#[cfg(not(windows))]
mod engine;
#[cfg(windows)]
#[path = "engine_unavailable.rs"]
mod engine;
mod error;
#[cfg_attr(windows, expect(dead_code, reason = "only `union` serves Windows, where no page is ever rendered or selected"))]
mod geometry;
mod lines;
#[cfg(not(windows))]
mod mupdf_doc;
#[cfg(not(windows))]
mod oklab;
#[cfg(not(windows))]
mod queue;
#[cfg(not(windows))]
mod registry;
#[cfg(not(windows))]
mod render;
#[cfg(not(windows))]
mod select;
#[cfg(not(windows))]
mod worker;

pub use engine::{Engine, JobHandle, Lease};
pub use error::Error;
pub use lines::{lines, within};

/// One open document, as long as it stays open; ids are never reused.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DocId(pub u64);

/// A rectangle in points: x0 y0 x1 y1, origin at the page's top-left.
pub type Rect = [f32; 4];

/// What `Engine::open` learnt of a document.
#[derive(Clone, Debug, PartialEq)]
pub struct DocInfo {
    pub id: DocId,
    pub pages: u32,
    pub title: Option<String>,
    /// Page 1's (width, height) in points: a view lays pages out at it
    /// until [`Engine::page_sizes`], which reads every page, answers.
    pub first_page: (f32, f32),
}

/// Where a link or heading leads.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A page of the same document, and the y the destination names, if any.
    Page { page: u32, y: Option<f32> },
    /// Anything outside the document.
    Uri(String),
}

/// A link on a page: its active area and where it leads.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub rect: Rect,
    pub target: Target,
}

/// One entry of the outline, flattened: `level` counts from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    pub level: u32,
    pub title: String,
    pub page: Option<u32>,
}

/// A word of a page's text and its box, in reading order.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub rect: Rect,
    /// Which of `MuPDF`'s lines it is on: its block and its line in it.
    pub line: (usize, usize),
}

/// The text between two points and one box per line it covers.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Selection {
    pub text: String,
    pub rects: Vec<Rect>,
}

/// An opaque RGBA8 image, row-major, with no padding between rows, and
/// the area of the page it shows, in points.
#[derive(Clone, Debug, PartialEq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub area: Rect,
}

/// The order pending renders run in: `Visible` first, then `Ahead`, then
/// `Background`, first come first served within a level.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Priority {
    Visible,
    Ahead,
    Background,
}

/// One page to render `width` pixels wide, its height by the page's aspect.
/// `rect`, in points, crops it: only that area of the page is drawn, scaled
/// to `width`, so a small area renders sharper than the whole page could.
/// `invert` shows it dark, its colours' lightness inverted and hues kept.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RenderJob {
    pub doc: DocId,
    pub page: u32,
    pub width: u32,
    pub rect: Option<Rect>,
    pub invert: bool,
    pub priority: Priority,
}
